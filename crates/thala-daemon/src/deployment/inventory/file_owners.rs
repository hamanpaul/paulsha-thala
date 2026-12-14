use super::{IncompleteReason, InventorySourceOutcome, ResourceKind, ResourceRecord};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

// 核心虛擬檔案系統不代表持久檔案；其他類型仍須盤點。
const VIRTUAL_FILESYSTEMS: &[&str] = &[
    "proc",
    "sysfs",
    "cgroup",
    "cgroup2",
    "devpts",
    "securityfs",
    "debugfs",
    "tracefs",
    "bpf",
    "pstore",
    "configfs",
    "fusectl",
    "binfmt_misc",
    "nsfs",
    "efivarfs",
    "rpc_pipefs",
];

fn invalid(message: &str) -> IncompleteReason {
    IncompleteReason::Other(message.into())
}

fn absolute(path: &Path) -> Result<PathBuf, IncompleteReason> {
    if !path.is_absolute() {
        return Err(invalid("路徑必須是絕對路徑"));
    }
    let mut result = PathBuf::from("/");
    for part in path.components() {
        match part {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(p) => result.push(p),
            Component::ParentDir => {
                result.pop();
            }
            Component::Prefix(_) => return Err(invalid("路徑格式錯誤")),
        }
    }
    Ok(result)
}

fn unescape(value: &str) -> Result<PathBuf, IncompleteReason> {
    use std::os::unix::ffi::OsStringExt;
    let bytes = value.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            if i + 3 >= bytes.len()
                || !bytes[i + 1..i + 4]
                    .iter()
                    .all(|b| (b'0'..=b'7').contains(b))
            {
                return Err(invalid("掛載路徑跳脫格式錯誤"));
            }
            let n = u16::from(bytes[i + 1] - b'0') * 64
                + u16::from(bytes[i + 2] - b'0') * 8
                + u16::from(bytes[i + 3] - b'0');
            if n == 0 || n > 255 {
                return Err(invalid("掛載路徑跳脫格式錯誤"));
            }
            out.push(n as u8);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    absolute(Path::new(&std::ffi::OsString::from_vec(out)))
}

struct Mount {
    id: u64,
    parent: u64,
    path: PathBuf,
    kind: String,
}

/// 盤點根及包含不走訪掛載點的完整邊界。
#[derive(Debug, Clone)]
pub struct FileOwnerMountFacts {
    roots: Vec<PathBuf>,
    boundaries: BTreeSet<PathBuf>,
}

impl FileOwnerMountFacts {
    /// 測試支援直接指定掛載根，不判定離線儲存。
    pub fn from_roots(roots: Vec<PathBuf>) -> Result<Self, IncompleteReason> {
        let roots: Vec<_> = roots
            .iter()
            .map(|p| absolute(p))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            boundaries: roots.iter().cloned().collect(),
            roots,
        })
    }
}

/// 從注入的 mountinfo 與可選 fstab 產生掛載根；不完整時回傳原因。
pub fn file_owner_mounts(
    mountinfo: &str,
    fstab: Option<&str>,
    deadline: Instant,
) -> Result<FileOwnerMountFacts, IncompleteReason> {
    let mut mounts = Vec::new();
    let mut paths = BTreeMap::new();
    let mut ids = BTreeSet::new();
    for line in mountinfo.lines() {
        if Instant::now() >= deadline {
            return Err(IncompleteReason::Timeout);
        }
        let (left, right) = line
            .split_once(" - ")
            .ok_or_else(|| invalid("mountinfo 格式錯誤"))?;
        let fields: Vec<_> = left.split_whitespace().collect();
        let kind = right
            .split_whitespace()
            .next()
            .ok_or_else(|| invalid("mountinfo 格式錯誤"))?;
        if fields.len() < 6 {
            return Err(invalid("mountinfo 格式錯誤"));
        }
        let id = fields[0]
            .parse()
            .map_err(|_| invalid("mount ID 格式錯誤"))?;
        let parent = fields[1]
            .parse()
            .map_err(|_| invalid("parent ID 格式錯誤"))?;
        let path = unescape(fields[4])?;
        if !ids.insert(id) {
            return Err(invalid("掛載點被遮蔽"));
        }
        if let Some(&index) = paths.get(&path) {
            let previous: &Mount = &mounts[index];
            if previous.kind != "autofs" || parent != previous.id {
                return Err(invalid("掛載點被遮蔽"));
            }
            // 每個路徑只允許一組 autofs 與觸發後的掛載。
            if mounts.iter().filter(|m: &&Mount| m.path == path).count() != 1 {
                return Err(invalid("掛載點被遮蔽"));
            }
        }
        paths.insert(path.clone(), mounts.len());
        mounts.push(Mount {
            id,
            parent,
            path,
            kind: kind.into(),
        });
    }
    if mounts.is_empty() {
        return Err(invalid("mountinfo 沒有掛載紀錄"));
    }
    // 以 parent ID 驗證巢狀掛載是否仍在可見祖先之下；被較晚祖先遮蔽則拒絕。
    let parents: BTreeMap<_, _> = mounts.iter().map(|m| (m.id, m.parent)).collect();
    for &index in paths.values() {
        let mount = &mounts[index];
        for &ancestor_index in paths.values() {
            let ancestor = &mounts[ancestor_index];
            if Instant::now() >= deadline {
                return Err(IncompleteReason::Timeout);
            }
            if ancestor.path == mount.path || !mount.path.starts_with(&ancestor.path) {
                continue;
            }
            let mut current = mount.parent;
            let mut seen = BTreeSet::new();
            while current != ancestor.id && seen.insert(current) {
                if Instant::now() >= deadline {
                    return Err(IncompleteReason::Timeout);
                }
                match parents.get(&current) {
                    Some(parent) => current = *parent,
                    None => break,
                }
            }
            if current != ancestor.id {
                return Err(invalid("祖先掛載遮蔽子掛載"));
            }
        }
        if mount.kind == "autofs"
            && !mount.path.starts_with("/proc")
            && !mount.path.starts_with("/sys")
        {
            return Err(IncompleteReason::OfflineStorage);
        }
    }
    for line in fstab.unwrap_or("").lines() {
        if Instant::now() >= deadline {
            return Err(IncompleteReason::Timeout);
        }
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.len() < 4 {
            return Err(invalid("fstab 格式錯誤"));
        }
        if fields[2] == "swap" || VIRTUAL_FILESYSTEMS.contains(&fields[2]) {
            continue;
        }
        // 設計 §3.6 第 234 行：離線儲存不能證明專屬，nofail/noauto 亦同。
        if !paths.contains_key(&unescape(fields[1])?) {
            return Err(IncompleteReason::OfflineStorage);
        }
    }
    let result = FileOwnerMountFacts {
        boundaries: paths.keys().cloned().collect(),
        roots: paths
            .values()
            .map(|&index| &mounts[index])
            .filter(|m| m.kind != "autofs" && !VIRTUAL_FILESYSTEMS.contains(&m.kind.as_str()))
            .map(|m| m.path.clone())
            .collect(),
    };
    if Instant::now() >= deadline {
        return Err(IncompleteReason::Timeout);
    }
    Ok(result)
}

/// 逐一盤點注入的掛載根；設定錯誤以 Err 回報。
pub fn collect_file_owners(
    mounts: &FileOwnerMountFacts,
    own_roots: &[PathBuf],
    uids: &BTreeSet<u32>,
    gids: &BTreeSet<u32>,
    deadline: Instant,
) -> Result<InventorySourceOutcome, IncompleteReason> {
    let roots: BTreeSet<_> = mounts.roots.iter().cloned().collect();
    let owned: Vec<_> = own_roots
        .iter()
        .map(|p| absolute(p))
        .collect::<Result<_, _>>()?;
    if owned.iter().any(|p| p == Path::new("/")) {
        return Err(invalid("擁有根不可為根目錄"));
    }
    let scan = || -> Result<Vec<ResourceRecord>, IncompleteReason> {
        let mut records = Vec::new();
        'roots: for root in &roots {
            if owned.iter().any(|own| root.starts_with(own)) {
                continue;
            }
            // 祖先從已開啟的父目錄開啟；最後元件以 metadata 檢查，不跟隨連結。
            let mut directory = open_directory(Path::new("/")).map_err(file_io_error)?;
            let mut components = root.components().skip(1).peekable();
            while let Some(component) = components.next() {
                if components.peek().is_none() {
                    break;
                }
                if Instant::now() >= deadline {
                    return Err(IncompleteReason::Timeout);
                }
                directory = match open_directory(&fd_path(&directory).join(component.as_os_str())) {
                    Ok(directory) => directory,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue 'roots,
                    Err(e) => return Err(file_io_error(e)),
                };
            }
            let (root_meta, parent, opened) = if let Some(name) = root.file_name() {
                let meta = match fs::symlink_metadata(fd_path(&directory).join(name)) {
                    Ok(meta) => meta,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue 'roots,
                    Err(e) => return Err(file_io_error(e)),
                };
                (meta, Some(Arc::new(directory)), None)
            } else {
                let meta = directory.metadata().map_err(file_io_error)?;
                (meta, None, Some(directory))
            };
            let root_device = root_meta.dev();
            let mut stack = vec![(root.clone(), parent, opened)];
            while let Some((path, parent, opened)) = stack.pop() {
                if Instant::now() >= deadline {
                    return Err(IncompleteReason::Timeout);
                }
                if owned.iter().any(|own| path.starts_with(own))
                    || (path != *root && mounts.boundaries.contains(&path))
                {
                    continue;
                }
                let access = parent.as_ref().map(|p: &Arc<fs::File>| {
                    fd_path(p).join(path.file_name().expect("子項必有名稱"))
                });
                let meta = if let Some(directory) = &opened {
                    directory.metadata().map_err(file_io_error)?
                } else {
                    match fs::symlink_metadata(access.as_ref().expect("子項必有父目錄")) {
                        Ok(m) => m,
                        Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                        Err(e) => return Err(file_io_error(e)),
                    }
                };
                if meta.dev() != root_device {
                    return Err(invalid("偵測到未列入清單的掛載"));
                }
                let kind = if meta.file_type().is_symlink() {
                    "symlink"
                } else if meta.is_dir() {
                    "directory"
                } else if meta.is_file() {
                    "file"
                } else {
                    "other"
                };
                let label = format!("{kind} {}", path.display());
                if uids.contains(&meta.uid()) {
                    records.push(ResourceRecord::new(
                        ResourceKind::Uid(meta.uid()),
                        &label,
                        false,
                    ));
                }
                if gids.contains(&meta.gid()) {
                    records.push(ResourceRecord::new(
                        ResourceKind::Gid(meta.gid()),
                        &label,
                        false,
                    ));
                }
                if meta.is_dir() {
                    let directory = match opened {
                        Some(d) => d,
                        None => match open_directory(access.as_ref().expect("子項必有路徑")) {
                            Ok(d) => d,
                            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                            Err(e) => return Err(file_io_error(e)),
                        },
                    };
                    let actual = directory.metadata().map_err(file_io_error)?;
                    if (meta.dev(), meta.ino()) != (actual.dev(), actual.ino()) {
                        return Err(invalid("走訪期間目錄已變更"));
                    }
                    let entries = fs::read_dir(fd_path(&directory)).map_err(file_io_error)?;
                    let directory = Arc::new(directory);
                    for entry in entries {
                        if Instant::now() >= deadline {
                            return Err(IncompleteReason::Timeout);
                        }
                        match entry {
                            Ok(e) => stack.push((
                                path.join(e.file_name()),
                                Some(directory.clone()),
                                None,
                            )),
                            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                            Err(e) => return Err(file_io_error(e)),
                        }
                    }
                }
            }
        }
        if Instant::now() >= deadline {
            return Err(IncompleteReason::Timeout);
        }
        Ok(records)
    };
    // 第一個遭遇的不完整原因優先，不回傳部分紀錄。
    Ok(match scan() {
        Ok(records) => InventorySourceOutcome::Complete(records),
        Err(reason) => InventorySourceOutcome::Incomplete(reason),
    })
}

fn fd_path(directory: &fs::File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd()))
}

fn open_directory(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
}

fn file_io_error(error: io::Error) -> IncompleteReason {
    if error.kind() == io::ErrorKind::PermissionDenied {
        IncompleteReason::PermissionDenied
    } else {
        invalid(&format!("檔案盤點失敗：{}", error.kind()))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::fs;
    use std::os::unix::fs::{symlink, MetadataExt};
    use std::time::{Duration, Instant};

    #[test]
    fn scans_owned_ids_without_following_links() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(root.path().join("file"), b"x").unwrap();
        fs::write(outside.path().join("target"), b"x").unwrap();
        symlink(outside.path().join("target"), root.path().join("link")).unwrap();
        let meta = fs::symlink_metadata(root.path()).unwrap();
        let result = collect_file_owners(
            &FileOwnerMountFacts::from_roots(vec![root.path().to_path_buf()]).unwrap(),
            &[],
            &BTreeSet::from([meta.uid()]),
            &BTreeSet::new(),
            Instant::now() + Duration::from_secs(10),
        )
        .unwrap();
        let InventorySourceOutcome::Complete(records) = result else {
            panic!("incomplete")
        };
        assert!(records.iter().any(|r| r.label.contains("file")));
        assert!(records.iter().any(|r| r.label.contains("link")));
        assert!(!records.iter().any(|r| r.label.contains("target")));
    }
}

#[cfg(all(test, target_os = "linux"))]
mod mount_tests {
    use super::*;
    use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
    use std::time::Duration;

    #[test]
    fn vanished_mount_roots_and_ancestors_are_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let live = tmp.path().join("a-live");
        let missing = tmp.path().join("b-missing");
        let parent = tmp.path().join("c-parent");
        fs::create_dir(&live).unwrap();
        fs::create_dir(&missing).unwrap();
        fs::create_dir(&parent).unwrap();
        fs::create_dir(parent.join("root")).unwrap();
        fs::write(live.join("marker"), b"x").unwrap();
        let mounts = FileOwnerMountFacts::from_roots(vec![
            live.clone(),
            missing.clone(),
            parent.join("root"),
        ])
        .unwrap();
        fs::remove_dir(missing).unwrap();
        fs::remove_dir(parent.join("root")).unwrap();
        fs::remove_dir(parent).unwrap();
        let meta = fs::metadata(&live).unwrap();
        let InventorySourceOutcome::Complete(records) = scan(&mounts, &[], meta.uid(), meta.gid())
        else {
            panic!("消失的掛載根不應使盤點不完整");
        };
        assert!(records.iter().any(|r| r.label.ends_with("/marker")));
    }

    fn deadline() -> Instant {
        Instant::now() + Duration::from_secs(10)
    }
    fn mount(id: u32, parent: u32, path: &Path, kind: &str) -> String {
        format!(
            "{id} {parent} 0:1 / {} rw - {kind} source rw\n",
            path.display().to_string().replace(' ', "\\040")
        )
    }
    #[test]
    fn regular_file_mount_is_reported_once() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("mounted-file");
        fs::write(&path, b"data").unwrap();
        let meta = fs::metadata(&path).unwrap();
        let mounts = file_owner_mounts(&mount(1, 0, &path, "ext4"), None, deadline()).unwrap();
        let InventorySourceOutcome::Complete(records) = scan(&mounts, &[], meta.uid(), meta.gid())
        else {
            panic!("單檔掛載盤點不完整");
        };
        assert_eq!(records.len(), 2);
        assert_eq!(
            records
                .iter()
                .filter(|r| matches!(r.kind, ResourceKind::Uid(_)))
                .count(),
            1
        );
        assert_eq!(
            records
                .iter()
                .filter(|r| matches!(r.kind, ResourceKind::Gid(_)))
                .count(),
            1
        );
        assert!(records
            .iter()
            .all(|r| !r.ours && r.label.contains("mounted-file")));
    }
    #[test]
    fn rejects_symlink_in_mount_root_ancestors() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::create_dir(outside.path().join("sub")).unwrap();
        fs::write(outside.path().join("sub/marker"), b"x").unwrap();
        symlink(outside.path(), tmp.path().join("alias")).unwrap();
        let mounts = FileOwnerMountFacts::from_roots(vec![tmp.path().join("alias/sub")]).unwrap();
        assert!(matches!(
            scan(&mounts, &[], 0, 0),
            InventorySourceOutcome::Incomplete(_)
        ));
    }
    #[test]
    fn replaced_directory_symlink_cannot_be_opened() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let child = tmp.path().join("child");
        fs::create_dir(&child).unwrap();
        let parent = open_directory(tmp.path()).unwrap();
        let access = fd_path(&parent).join("child");
        assert!(fs::symlink_metadata(&access).unwrap().is_dir());
        fs::rename(&child, tmp.path().join("old")).unwrap();
        symlink(outside.path(), &child).unwrap();
        assert!(open_directory(&access).is_err());
    }
    #[test]
    fn mount_validation_respects_deadline() {
        let mut info = mount(1, 0, Path::new("/synthetic"), "ext4");
        for id in 2..=15_001 {
            info.push_str(&mount(
                id,
                1,
                &PathBuf::from(format!("/synthetic/m{id}")),
                "ext4",
            ));
        }
        let start = Instant::now();
        assert_eq!(
            file_owner_mounts(&info, None, start + Duration::from_secs(1)).unwrap_err(),
            IncompleteReason::Timeout
        );
    }
    fn scan(
        mounts: &FileOwnerMountFacts,
        own: &[PathBuf],
        uid: u32,
        gid: u32,
    ) -> InventorySourceOutcome {
        collect_file_owners(
            mounts,
            own,
            &BTreeSet::from([uid]),
            &BTreeSet::from([gid]),
            deadline(),
        )
        .unwrap()
    }
    #[test]
    fn mount_boundaries_escapes_and_owned_roots() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("with space");
        let nested = base.join("nested");
        let virtual_root = base.join("virtual");
        let owned = base.join("owned");
        for path in [&nested, &virtual_root, &owned] {
            fs::create_dir_all(path).unwrap();
        }
        for path in [&nested, &virtual_root, &owned] {
            fs::write(path.join("marker"), b"x").unwrap();
        }
        let info = format!(
            "{}{}{}",
            mount(1, 0, &base, "ext4"),
            mount(2, 1, &nested, "tmpfs"),
            mount(3, 1, &virtual_root, "proc")
        );
        let mounts = file_owner_mounts(&info, None, deadline()).unwrap();
        let meta = fs::metadata(&base).unwrap();
        let InventorySourceOutcome::Complete(records) =
            scan(&mounts, &[owned], meta.uid(), meta.gid())
        else {
            panic!("不完整")
        };
        assert_eq!(
            records
                .iter()
                .filter(
                    |r| r.label.contains("nested/marker") && matches!(r.kind, ResourceKind::Uid(_))
                )
                .count(),
            1
        );
        assert!(!records
            .iter()
            .any(|r| r.label.contains("virtual") || r.label.contains("owned")));
        assert!(records.iter().all(|r| !r.ours));
        let none = scan(
            &mounts,
            &[],
            meta.uid().wrapping_add(1),
            meta.gid().wrapping_add(1),
        );
        assert_eq!(none, InventorySourceOutcome::Complete(vec![]));
    }
    #[test]
    fn fstab_preserves_hash_in_mountpoint() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("disk#1");
        let fstab = format!("source {} ext4 defaults 0 0\n", path.display());
        assert!(file_owner_mounts(&mount(1, 0, &path, "ext4"), Some(&fstab), deadline()).is_ok());
    }
    #[test]
    fn triggered_automounts_and_duplicate_mounts() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("mounted");
        fs::create_dir(&path).unwrap();
        let marker = path.join("marker");
        fs::write(&marker, b"x").unwrap();
        let meta = fs::metadata(&marker).unwrap();
        let auto = mount(44, 1, &path, "autofs");
        let disk = mount(141, 44, &path, "ext4");
        let info = format!("{}{}{}", mount(1, 0, tmp.path(), "ext4"), auto, disk);
        let fstab = format!("source {} ext4 defaults 0 0\n", path.display());
        let facts = file_owner_mounts(&info, Some(&fstab), deadline()).unwrap();
        let InventorySourceOutcome::Complete(records) = scan(&facts, &[], meta.uid(), meta.gid())
        else {
            panic!("觸發後的掛載應能盤點");
        };
        for kind in [ResourceKind::Uid(meta.uid()), ResourceKind::Gid(meta.gid())] {
            assert_eq!(
                records
                    .iter()
                    .filter(|r| r.label.ends_with("/marker") && r.kind == kind)
                    .count(),
                1
            );
        }
        let sub = path.join("sub");
        let with_child = format!("{}{}", info, mount(142, 141, &sub, "ext4"));
        assert!(file_owner_mounts(&with_child, None, deadline()).is_ok());
        for invalid_info in [
            format!("{}{}", auto, mount(141, 1, &path, "ext4")),
            format!(
                "{}{}",
                mount(1, 0, &path, "ext4"),
                mount(2, 1, &path, "ext4")
            ),
            format!("{}{}{}", auto, disk, mount(142, 141, &path, "ext4")),
        ] {
            assert!(matches!(
                file_owner_mounts(&invalid_info, None, deadline()),
                Err(IncompleteReason::Other(_))
            ));
        }
        assert_eq!(
            file_owner_mounts(&auto, None, deadline()).unwrap_err(),
            IncompleteReason::OfflineStorage
        );
    }

    #[test]
    fn triggered_virtual_automount_is_not_a_walk_root() {
        let path = Path::new("/proc/sys/fs/binfmt_misc");
        let info = format!(
            "{}{}{}",
            mount(1, 0, Path::new("/"), "ext4"),
            mount(44, 1, path, "autofs"),
            mount(141, 44, path, "binfmt_misc")
        );
        let facts = file_owner_mounts(&info, None, deadline()).unwrap();
        assert!(!facts.roots.contains(&path.to_path_buf()));
        assert!(facts.boundaries.contains(path));
    }

    #[test]
    fn incomplete_mounts_and_offline_fstab() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        assert!(matches!(
            file_owner_mounts("", None, deadline()),
            Err(IncompleteReason::Other(_))
        ));
        let line = mount(1, 0, root, "ext4");
        assert!(matches!(
            file_owner_mounts(&(line.clone() + &line), None, deadline()),
            Err(IncompleteReason::Other(_))
        ));
        assert_eq!(
            file_owner_mounts(
                &line,
                Some("# comment\nnone none swap sw 0 0\nsource /missing ext4 noauto,nofail 0 0\n"),
                deadline()
            )
            .unwrap_err(),
            IncompleteReason::OfflineStorage
        );
        assert!(file_owner_mounts(
            &line,
            Some("# comment\nnone none swap sw 0 0\n"),
            deadline()
        )
        .is_ok());
        assert_eq!(
            file_owner_mounts(&mount(2, 0, root, "autofs"), None, deadline()).unwrap_err(),
            IncompleteReason::OfflineStorage
        );
        let sub = root.join("sub");
        let shadowed = format!(
            "{}{}",
            mount(1, 0, root, "ext4"),
            mount(2, 99, &sub, "ext4")
        );
        assert!(matches!(
            file_owner_mounts(&shadowed, None, deadline()),
            Err(IncompleteReason::Other(_))
        ));
    }
    #[test]
    fn invalid_owned_roots_timeout_and_permissions() {
        let tmp = tempfile::tempdir().unwrap();
        let mounts = FileOwnerMountFacts::from_roots(vec![tmp.path().into()]).unwrap();
        for own in [PathBuf::from("/"), PathBuf::from("relative")] {
            assert!(collect_file_owners(
                &mounts,
                &[own],
                &BTreeSet::new(),
                &BTreeSet::new(),
                deadline()
            )
            .is_err());
        }
        assert_eq!(
            collect_file_owners(
                &mounts,
                &[],
                &BTreeSet::new(),
                &BTreeSet::new(),
                Instant::now()
            )
            .unwrap(),
            InventorySourceOutcome::Incomplete(IncompleteReason::Timeout)
        );
        let restricted = tmp.path().join("restricted");
        fs::create_dir(&restricted).unwrap();
        fs::set_permissions(&restricted, fs::Permissions::from_mode(0o0)).unwrap();
        // root 可略過目錄權限，因此只在非 root 驗證。
        if !crate::platform::unix::is_root() {
            assert_eq!(
                scan(&mounts, &[], 0, 0),
                InventorySourceOutcome::Incomplete(IncompleteReason::PermissionDenied)
            );
        }
        fs::set_permissions(restricted, fs::Permissions::from_mode(0o700)).unwrap();
    }
    #[test]
    #[ignore = "需要 Linux root 與 CI 帳號 23001／23003／23004；只在主機第 14 步與 CI root-mode 步驟執行"]
    fn root_external_files_are_unchanged() {
        let tmp = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let file = tmp.path().join("file");
        let link = tmp.path().join("link");
        let target = other.path().join("target");
        fs::write(&file, b"unchanged").unwrap();
        fs::write(&target, b"target").unwrap();
        std::os::unix::fs::chown(&file, Some(23001), Some(23004)).unwrap();
        std::os::unix::fs::chown(&target, Some(23003), Some(23003)).unwrap();
        symlink(&target, &link).unwrap();
        std::os::unix::fs::lchown(&link, Some(23001), Some(23004)).unwrap();
        let before = fs::symlink_metadata(&file).unwrap();
        let mounts =
            FileOwnerMountFacts::from_roots(vec![tmp.path().into(), other.path().into()]).unwrap();
        let InventorySourceOutcome::Complete(records) = scan(&mounts, &[], 23001, 23004) else {
            panic!("不完整")
        };
        assert!(records
            .iter()
            .any(|r| r.label.ends_with("/file") && !r.ours));
        assert!(records
            .iter()
            .any(|r| r.label.ends_with("/link") && !r.ours));
        assert!(!records.iter().any(|r| r.label.ends_with("/target")));
        let after = fs::symlink_metadata(&file).unwrap();
        assert_eq!(
            (
                before.uid(),
                before.gid(),
                before.mode(),
                before.mtime(),
                before.mtime_nsec()
            ),
            (
                after.uid(),
                after.gid(),
                after.mode(),
                after.mtime(),
                after.mtime_nsec()
            )
        );
        assert_eq!(fs::read(&file).unwrap(), b"unchanged");
        let owned = tmp.path().join("owned");
        fs::create_dir(&owned).unwrap();
        fs::rename(&file, owned.join("file")).unwrap();
        let InventorySourceOutcome::Complete(records) = scan(&mounts, &[owned], 23001, 23004)
        else {
            panic!("不完整")
        };
        assert!(!records.iter().any(|r| r.label.ends_with("/file")));
    }
}
