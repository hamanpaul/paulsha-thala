use super::{IncompleteReason, InventorySourceOutcome, ResourceKind, ResourceRecord};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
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
pub struct FileOwnerMounts {
    roots: Vec<PathBuf>,
    boundaries: BTreeSet<PathBuf>,
}

impl FileOwnerMounts {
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
) -> Result<FileOwnerMounts, IncompleteReason> {
    let mut mounts = Vec::new();
    let mut paths = BTreeSet::new();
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
        if !ids.insert(id) || !paths.insert(path.clone()) {
            return Err(invalid("掛載點被遮蔽"));
        }
        mounts.push(Mount {
            id,
            parent,
            path,
            kind: kind.into(),
        });
    }
    // 以 parent ID 驗證巢狀掛載是否仍在可見祖先之下；被較晚祖先遮蔽則拒絕。
    let parents: BTreeMap<_, _> = mounts.iter().map(|m| (m.id, m.parent)).collect();
    for mount in &mounts {
        for ancestor in mounts
            .iter()
            .filter(|a| a.path != mount.path && mount.path.starts_with(&a.path))
        {
            let mut current = mount.parent;
            let mut seen = BTreeSet::new();
            while current != ancestor.id && seen.insert(current) {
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
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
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
        if !paths.contains(&unescape(fields[1])?) {
            return Err(IncompleteReason::OfflineStorage);
        }
    }
    Ok(FileOwnerMounts {
        boundaries: paths,
        roots: mounts
            .into_iter()
            .filter(|m| m.kind != "autofs" && !VIRTUAL_FILESYSTEMS.contains(&m.kind.as_str()))
            .map(|m| m.path)
            .collect(),
    })
}

/// 逐一盤點注入的掛載根；設定錯誤以 Err 回報。
pub fn collect_file_owners(
    mounts: &FileOwnerMounts,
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
        for root in &roots {
            let mut stack = vec![root.clone()];
            while let Some(path) = stack.pop() {
                if Instant::now() >= deadline {
                    return Err(IncompleteReason::Timeout);
                }
                if owned.iter().any(|own| path.starts_with(own))
                    || (path != *root && mounts.boundaries.contains(&path))
                {
                    continue;
                }
                let meta = match fs::symlink_metadata(&path) {
                    Ok(m) => m,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(file_io_error(e)),
                };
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
                    let entries = match fs::read_dir(&path) {
                        Ok(e) => e,
                        Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                        Err(e) => return Err(file_io_error(e)),
                    };
                    for entry in entries {
                        if Instant::now() >= deadline {
                            return Err(IncompleteReason::Timeout);
                        }
                        match entry {
                            Ok(e) => stack.push(e.path()),
                            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                            Err(e) => return Err(file_io_error(e)),
                        }
                    }
                }
            }
        }
        Ok(records)
    };
    // 第一個遭遇的不完整原因優先，不回傳部分紀錄。
    Ok(match scan() {
        Ok(records) => InventorySourceOutcome::Complete(records),
        Err(reason) => InventorySourceOutcome::Incomplete(reason),
    })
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
            &FileOwnerMounts::from_roots(vec![root.path().to_path_buf()]).unwrap(),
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
