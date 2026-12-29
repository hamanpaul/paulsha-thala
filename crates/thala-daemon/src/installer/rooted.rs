//! 以 directory descriptor 錨定的 installer I/O。D1-4b 的正式 adapter 與 fixture 引用同一份 helper。
//! Fixture I/O anchored to open directory descriptors. No user component is followed as a symlink.
//! /proc/self/fd is the trusted descriptor namespace on the Linux C9 host, not a fixture path.
#![allow(dead_code)]
use super::*;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

type InventoryComponents = Vec<(OsString, u64, u64)>;
struct InventoryPreflight {
    changed: Vec<String>,
    components: InventoryComponents,
    removals: Vec<(InventoryComponents, bool)>,
}
pub(in crate::installer) struct Root {
    directory: File,
    device: u64,
}
fn error(e: std::io::Error) -> InstallerError {
    if matches!(
        e.raw_os_error(),
        Some(libc::ELOOP | libc::ENOTDIR | libc::EXDEV)
    ) {
        InstallerError::OutsideRoot
    } else {
        InstallerError::Adapter(e.to_string())
    }
}
fn anchor(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}
fn directory(path: &Path) -> Result<File, InstallerError> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(error)
}
/// 連結本身（不跟隨）的 device 與 inode。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::installer) struct SymlinkIdentity {
    pub(in crate::installer) device: u64,
    pub(in crate::installer) inode: u64,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::installer) enum RootedEntryKind {
    File,
    Directory,
    Symlink,
    Socket,
    Other,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::installer) struct RootedEntryFacts {
    pub(in crate::installer) kind: RootedEntryKind,
    pub(in crate::installer) device: u64,
    pub(in crate::installer) inode: u64,
    pub(in crate::installer) nlink: u64,
    pub(in crate::installer) mode: u32,
    pub(in crate::installer) symlink_target: Option<OsString>,
    pub(in crate::installer) children: Option<Vec<OsString>>,
}
impl Root {
    pub(in crate::installer) fn open(path: &Path) -> Result<Self, InstallerError> {
        if !path.is_absolute() {
            return Err(InstallerError::OutsideRoot);
        }
        let mut file = directory(Path::new("/"))?;
        for component in path.components() {
            match component {
                Component::RootDir => (),
                Component::Normal(name) => file = directory(&anchor(&file).join(name))?,
                _ => return Err(InstallerError::OutsideRoot),
            }
        }
        let device = file.metadata().map_err(error)?.dev();
        Ok(Self {
            directory: file,
            device,
        })
    }
    pub(in crate::installer) fn create(path: &Path) -> Result<Self, InstallerError> {
        let parent = Self::open(path.parent().ok_or(InstallerError::OutsideRoot)?)?;
        let name = path.file_name().ok_or(InstallerError::OutsideRoot)?;
        let path = anchor(&parent.directory).join(name);
        fs::create_dir(&path).map_err(error)?;
        let directory = directory(&path)?;
        let device = directory.metadata().map_err(error)?.dev();
        Ok(Self { directory, device })
    }
    pub(in crate::installer) fn mkdir(&self, path: &str) -> Result<(), InstallerError> {
        let (parent, name) = self.parent(Path::new(path))?;
        fs::create_dir(anchor(&parent).join(name)).map_err(error)
    }
    pub(in crate::installer) fn identity(
        &self,
        path: &Path,
    ) -> Result<thala_domain::replacement_fence::InstallerTargetRecord, InstallerError> {
        let metadata = self.directory.metadata().map_err(error)?;
        Ok(thala_domain::replacement_fence::InstallerTargetRecord {
            root: path.to_str().ok_or(InstallerError::OutsideRoot)?.into(),
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }
    fn parent(&self, path: &Path) -> Result<(File, OsString), InstallerError> {
        let mut names = Vec::new();
        for component in path.components() {
            if let Component::Normal(name) = component {
                names.push(name);
            } else {
                return Err(InstallerError::OutsideRoot);
            }
        }
        let name = names.pop().ok_or(InstallerError::OutsideRoot)?.to_owned();
        let mut parent = self.directory.try_clone().map_err(error)?;
        for name in names {
            parent = directory(&anchor(&parent).join(name))?;
            self.validate(&parent.metadata().map_err(error)?)?;
        }
        Ok((parent, name))
    }
    fn validate(&self, m: &fs::Metadata) -> Result<(), InstallerError> {
        if m.dev() != self.device
            || m.file_type().is_symlink()
            || !(m.is_file() || m.is_dir())
            || (m.is_file() && m.nlink() != 1)
        {
            return Err(InstallerError::OutsideRoot);
        }
        Ok(())
    }
    fn mode_file(&self, path: &str) -> Result<(File, fs::Metadata), InstallerError> {
        let (parent, name) = self.parent(Path::new(path))?;
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
            .open(anchor(&parent).join(name))
            .map_err(error)?;
        let metadata = file.metadata().map_err(error)?;
        self.validate(&metadata)?;
        Ok((file, metadata))
    }
    pub(in crate::installer) fn mode(&self, path: &str) -> Result<(u64, u64, u32), InstallerError> {
        let (_, metadata) = self.mode_file(path)?;
        Ok((metadata.dev(), metadata.ino(), metadata.mode() & 0o7777))
    }
    pub(in crate::installer) fn set_mode(
        &self,
        path: &str,
        device: u64,
        inode: u64,
        mode: u32,
    ) -> Result<u32, InstallerError> {
        if mode > 0o7777 {
            return Err(InstallerError::OutsideRoot);
        }
        let (file, metadata) = self.mode_file(path)?;
        if metadata.dev() != device || metadata.ino() != inode {
            return Err(InstallerError::OutsideRoot);
        }
        fs::set_permissions(anchor(&file), fs::Permissions::from_mode(mode)).map_err(error)?;
        Ok(metadata.mode() & 0o7777)
    }
    fn file(&self, path: &Path, write: bool) -> Result<File, InstallerError> {
        let (parent, name) = self.parent(path)?;
        let file = OpenOptions::new()
            .read(!write)
            .write(write)
            .create(write)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(anchor(&parent).join(name))
            .map_err(error)?;
        let m = file.metadata().map_err(error)?;
        self.validate(&m)?;
        if !m.is_file() {
            return Err(InstallerError::OutsideRoot);
        }
        Ok(file)
    }
    pub(in crate::installer) fn lock(&self, path: &str) -> Result<File, InstallerError> {
        let file = self.file(Path::new(path), true)?;
        #[allow(clippy::incompatible_msrv)]
        file.lock().map_err(error)?;
        // The cooperating fixture uses this same anchored lock for fence + mutation.
        let (parent, name) = self.parent(Path::new(path))?;
        let m = fs::symlink_metadata(anchor(&parent).join(name)).map_err(error)?;
        let opened = file.metadata().map_err(error)?;
        self.validate(&m)?;
        if m.ino() != opened.ino() || m.dev() != opened.dev() {
            return Err(InstallerError::OutsideRoot);
        }
        Ok(file)
    }
    pub(in crate::installer) fn exists(&self, path: &str) -> Result<bool, InstallerError> {
        let mut current = self.directory.try_clone().map_err(error)?;
        let mut components = Path::new(path).components().peekable();
        while let Some(component) = components.next() {
            let Component::Normal(name) = component else {
                return Err(InstallerError::OutsideRoot);
            };
            let path = anchor(&current).join(name);
            let metadata = match fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
                Err(e) => return Err(error(e)),
            };
            self.validate(&metadata)?;
            if components.peek().is_some() {
                current = directory(&path)?;
            }
        }
        Ok(true)
    }
    pub(in crate::installer) fn read_json<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
    ) -> Result<T, InstallerError> {
        let mut bytes = Vec::new();
        self.file(Path::new(path), false)?
            .read_to_end(&mut bytes)
            .map_err(error)?;
        serde_json::from_slice(&bytes).map_err(|e| InstallerError::Adapter(e.to_string()))
    }
    // 跨程序的測試會在第 25 秒建立 writer.json。檔案若剛建立而尚未寫入，
    // 只在原本已核對的檔案上再讀一次。不得重開路徑或略過 JSON 驗證。
    #[cfg(feature = "test-support")]
    pub(in crate::installer) fn fixture_writer_pid(
        &self,
        on_empty: impl FnOnce(),
    ) -> Result<u32, InstallerError> {
        let mut file = self.file(Path::new("writer.json"), false)?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).map_err(error)?;
        if bytes.is_empty() {
            on_empty();
            file.read_to_end(&mut bytes).map_err(error)?;
        }
        serde_json::from_slice(&bytes).map_err(|e| InstallerError::Adapter(e.to_string()))
    }

    pub(in crate::installer) fn write(
        &self,
        path: &str,
        bytes: &[u8],
    ) -> Result<(), InstallerError> {
        let mut file = self.file(Path::new(path), true)?;
        file.set_len(0).map_err(error)?;
        file.write_all(bytes).map_err(error)?;
        file.sync_all().map_err(error)
    }
    pub(in crate::installer) fn json(
        &self,
        path: &str,
        value: &impl serde::Serialize,
    ) -> Result<(), InstallerError> {
        let (parent, name) = self.parent(Path::new(path))?;
        if let Ok(m) = fs::symlink_metadata(anchor(&parent).join(&name)) {
            self.validate(&m)?;
        }
        let temp = format!(".installer-{}.tmp", super::host::nonce());
        let temp_path = anchor(&parent).join(&temp);
        let result = (|| {
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&temp_path)
                .map_err(error)?;
            let mut out = std::io::BufWriter::new(&file);
            serde_json::to_writer_pretty(&mut out, value)
                .map_err(|e| InstallerError::Adapter(e.to_string()))?;
            out.write_all(b"\n").map_err(error)?;
            out.flush().map_err(error)?;
            file.sync_all().map_err(error)?;
            fs::rename(&temp_path, anchor(&parent).join(name)).map_err(error)?;
            parent.sync_all().map_err(error)
        })();
        if result.is_err() {
            let _ = fs::remove_file(temp_path);
        }
        result
    }
    pub(in crate::installer) fn observe(
        &self,
        path: &str,
        list_children: bool,
    ) -> Result<Option<RootedEntryFacts>, InstallerError> {
        let mut names = Vec::new();
        for component in Path::new(path).components() {
            match component {
                Component::Normal(name) => names.push(name),
                _ => return Err(InstallerError::OutsideRoot),
            }
        }
        let name = names.pop().ok_or(InstallerError::OutsideRoot)?;
        let mut parent = self.directory.try_clone().map_err(error)?;
        for name in names {
            let next = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(anchor(&parent).join(name));
            parent = match next {
                Ok(file) => file,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(error(e)),
            };
            self.validate(&parent.metadata().map_err(error)?)?;
        }
        let path = anchor(&parent).join(name);
        let m = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(error(e)),
        };
        let kind = if m.is_file() {
            RootedEntryKind::File
        } else if m.is_dir() {
            RootedEntryKind::Directory
        } else if m.file_type().is_symlink() {
            RootedEntryKind::Symlink
        } else if m.file_type().is_socket() {
            RootedEntryKind::Socket
        } else {
            RootedEntryKind::Other
        };
        let symlink_target = if kind == RootedEntryKind::Symlink {
            Some(fs::read_link(&path).map_err(error)?.into_os_string())
        } else {
            None
        };
        let children = if list_children && kind == RootedEntryKind::Directory {
            let result = (|| -> std::io::Result<Option<Vec<OsString>>> {
                let file = OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK)
                    .open(&path)?;
                let opened = file.metadata()?;
                if opened.dev() != m.dev() || opened.ino() != m.ino() {
                    return Ok(None);
                }
                let mut entries = fs::read_dir(anchor(&file))?
                    .map(|e| e.map(|e| e.file_name()))
                    .collect::<std::io::Result<Vec<_>>>()?;
                entries.sort_unstable();
                Ok(Some(entries))
            })();
            match result {
                Ok(Some(entries)) => Some(entries),
                Ok(None) => return Err(InstallerError::OutsideRoot),
                Err(e) if e.raw_os_error() == Some(libc::EACCES) => None,
                Err(e) => return Err(error(e)),
            }
        } else {
            None
        };
        Ok(Some(RootedEntryFacts {
            kind,
            device: m.dev(),
            inode: m.ino(),
            nlink: m.nlink(),
            mode: m.mode() & 0o7777,
            symlink_target,
            children,
        }))
    }
    pub(in crate::installer) fn rmdir_empty(
        &self,
        path: &str,
        device: u64,
        inode: u64,
    ) -> Result<(), InstallerError> {
        let (parent, name) = self.parent(Path::new(path))?;
        let path = anchor(&parent).join(name);
        let m = fs::symlink_metadata(&path).map_err(error)?;
        if !m.is_dir() || m.dev() != self.device || m.dev() != device || m.ino() != inode {
            return Err(InstallerError::OutsideRoot);
        }
        fs::remove_dir(path).map_err(error)?;
        parent.sync_all().map_err(error)
    }
    pub(in crate::installer) fn unlink_file(
        &self,
        path: &str,
        device: u64,
        inode: u64,
    ) -> Result<(), InstallerError> {
        let (parent, name) = self.parent(Path::new(path))?;
        let path = anchor(&parent).join(name);
        let m = fs::symlink_metadata(&path).map_err(error)?;
        if !m.is_file()
            || m.nlink() != 1
            || m.dev() != self.device
            || m.dev() != device
            || m.ino() != inode
        {
            return Err(InstallerError::OutsideRoot);
        }
        fs::remove_file(path).map_err(error)?;
        parent.sync_all().map_err(error)
    }
    pub(in crate::installer) fn unlink(&self, path: &str) -> Result<(), InstallerError> {
        if !self.exists(path)? {
            return Ok(());
        }
        let (parent, name) = self.parent(Path::new(path))?;
        fs::remove_file(anchor(&parent).join(name)).map_err(error)?;
        parent.sync_all().map_err(error)
    }
    /// 只刪除清單內合法 symlink 本身（設計 §5.8 契約 2～6）：不開啟、走訪或刪除連結指向的物件。
    /// 一般讀寫與遞迴刪除仍拒絕 symlink；本操作是唯一的例外，且只接受型別化的連結身分。
    pub(in crate::installer) fn unlink_symlink(
        &self,
        path: &str,
        identity: SymlinkIdentity,
        target: &OsStr,
    ) -> Result<(), InstallerError> {
        let (parent, name) = self.parent(Path::new(path))?;
        let link = anchor(&parent).join(&name);
        let metadata = fs::symlink_metadata(&link).map_err(error)?;
        if !metadata.file_type().is_symlink()
            || metadata.dev() != self.device
            || metadata.dev() != identity.device
            || metadata.ino() != identity.inode
        {
            return Err(InstallerError::OutsideRoot);
        }
        if fs::read_link(&link).map_err(error)?.as_os_str().as_bytes() != target.as_bytes() {
            return Err(InstallerError::OutsideRoot);
        }
        fs::remove_file(&link).map_err(error)?;
        parent.sync_all().map_err(error)
    }
    pub(in crate::installer) fn unlink_socket(
        &self,
        path: &str,
        device: u64,
        inode: u64,
    ) -> Result<(), InstallerError> {
        let (parent, name) = self.parent(Path::new(path))?;
        let path = anchor(&parent).join(name);
        let m = fs::symlink_metadata(&path).map_err(error)?;
        if !m.file_type().is_socket()
            || m.dev() != self.device
            || m.dev() != device
            || m.ino() != inode
        {
            return Err(InstallerError::OutsideRoot);
        }
        fs::remove_file(path).map_err(error)?;
        parent.sync_all().map_err(error)
    }

    pub(in crate::installer) fn remove_inventory_dir(
        &self,
        path: &str,
        device: u64,
        inode: u64,
        allowed_children: &[String],
    ) -> Result<(), InstallerError> {
        let (parent, name) = self.parent(Path::new(path))?;
        let mut state = InventoryPreflight {
            changed: Vec::new(),
            components: Vec::new(),
            removals: Vec::new(),
        };
        let result = (|| {
            let target = anchor(&parent).join(&name);
            let m = fs::symlink_metadata(&target).map_err(error)?;
            if !m.is_dir() || m.dev() != self.device || m.dev() != device || m.ino() != inode {
                return Err(InstallerError::OutsideRoot);
            }
            self.inventory_preflight(
                &parent,
                &name,
                Path::new(path),
                Some((allowed_children, device, inode)),
                &mut state,
            )?;
            for (components, is_directory) in &state.removals {
                let mut current = parent.try_clone().map_err(error)?;
                for (name, device, inode) in &components[..components.len() - 1] {
                    let next = directory(&anchor(&current).join(name))?;
                    let m = next.metadata().map_err(error)?;
                    self.validate(&m)?;
                    if m.dev() != *device || m.ino() != *inode {
                        return Err(InstallerError::OutsideRoot);
                    }
                    current = next;
                }
                let (name, device, inode) = components.last().ok_or(InstallerError::OutsideRoot)?;
                let item = anchor(&current).join(name);
                let m = fs::symlink_metadata(&item).map_err(error)?;
                self.validate(&m)?;
                if m.dev() != *device || m.ino() != *inode || m.is_dir() != *is_directory {
                    return Err(InstallerError::OutsideRoot);
                }
                if *is_directory {
                    fs::remove_dir(item).map_err(error)?;
                } else {
                    fs::remove_file(item).map_err(error)?;
                }
            }
            parent.sync_all().map_err(error)
        })();
        result.map_err(|e| {
            if state.changed.is_empty() {
                e
            } else {
                InstallerError::Adapter(format!(
                    "{e}; 已補權限的目錄：{}",
                    state.changed.join(", ")
                ))
            }
        })
    }

    fn inventory_preflight(
        &self,
        parent: &File,
        name: &OsStr,
        display: &Path,
        allowed: Option<(&[String], u64, u64)>,
        state: &mut InventoryPreflight,
    ) -> Result<(), InstallerError> {
        let path = anchor(parent).join(name);
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
            .open(&path)
            .map_err(error)?;
        let m = file.metadata().map_err(error)?;
        self.validate(&m)?;
        if let Some((_, device, inode)) = allowed {
            if !m.is_dir() || m.dev() != device || m.ino() != inode {
                return Err(InstallerError::OutsideRoot);
            }
        }
        state.components.push((name.to_owned(), m.dev(), m.ino()));
        if m.is_dir() {
            if m.mode() & 0o700 != 0o700 {
                fs::set_permissions(
                    anchor(&file),
                    fs::Permissions::from_mode((m.mode() & 0o7777) | 0o700),
                )
                .map_err(error)?;
                state.changed.push(display.to_string_lossy().into_owned());
            }
            let child = directory(&path)?;
            let opened = child.metadata().map_err(error)?;
            if opened.dev() != m.dev() || opened.ino() != m.ino() {
                return Err(InstallerError::OutsideRoot);
            }
            let entries = fs::read_dir(anchor(&child))
                .map_err(error)?
                .map(|e| e.map(|e| e.file_name()).map_err(error))
                .collect::<Result<Vec<_>, _>>()?;
            if let Some((allowed, _, _)) = allowed {
                if entries
                    .iter()
                    .any(|name| !allowed.iter().any(|item| name == OsStr::new(item)))
                {
                    return Err(InstallerError::OutsideRoot);
                }
            }
            for entry in entries {
                self.inventory_preflight(&child, &entry, &display.join(&entry), None, state)?;
            }
        }
        state.removals.push((state.components.clone(), m.is_dir()));
        state.components.pop();
        Ok(())
    }
    fn dir(&self, path: &Path) -> Result<File, InstallerError> {
        let (parent, name) = self.parent(path)?;
        let file = directory(&anchor(&parent).join(name))?;
        self.validate(&file.metadata().map_err(error)?)?;
        Ok(file)
    }
    pub(in crate::installer) fn entries(
        &self,
        path: &str,
    ) -> Result<Vec<OsString>, InstallerError> {
        let file = self.dir(Path::new(path))?;
        fs::read_dir(anchor(&file))
            .map_err(error)?
            .map(|entry| {
                let entry = entry.map_err(error)?;
                self.validate(&fs::symlink_metadata(entry.path()).map_err(error)?)?;
                Ok(entry.file_name())
            })
            .collect()
    }
    fn walk(&self, parent: &File, name: &OsStr, remove: bool) -> Result<(), InstallerError> {
        let path = anchor(parent).join(name);
        let m = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(error(e)),
        };
        self.validate(&m)?;
        if m.is_dir() {
            let child = directory(&path)?;
            self.validate(&child.metadata().map_err(error)?)?;
            for entry in fs::read_dir(anchor(&child)).map_err(error)? {
                self.walk(&child, &entry.map_err(error)?.file_name(), remove)?;
            }
            if remove {
                fs::remove_dir(&path).map_err(error)?;
            }
        } else if remove {
            fs::remove_file(&path).map_err(error)?;
        }
        Ok(())
    }
    pub(in crate::installer) fn remove_parts(&self, parts: &[&str]) -> Result<(), InstallerError> {
        for remove in [false, true] {
            for name in parts {
                self.walk(&self.directory, OsStr::new(name), remove)?;
            }
        }
        self.directory.sync_all().map_err(error)
    }
}

#[cfg(all(test, feature = "test-support"))]
mod in_directory_surface {
    use super::*;

    fn root_with_workspace() -> (tempfile::TempDir, Root) {
        let dir = tempfile::tempdir().unwrap();
        // create() 會 mkdir 最終元件；tempdir 已存在，改走 open。
        let root = Root::open(dir.path()).unwrap();
        root.mkdir("workspace").unwrap();
        (dir, root)
    }

    #[test]
    fn fixture_writer_pid_rechecks_only_the_original_empty_file() {
        let (dir, root) = root_with_workspace();
        let path = dir.path().join("writer.json");
        fs::write(&path, b"").unwrap();
        assert_eq!(
            root.fixture_writer_pid(|| fs::write(&path, b"42").unwrap())
                .unwrap(),
            42
        );
        assert_eq!(
            root.fixture_writer_pid(|| panic!("完整 PID 不應再等"))
                .unwrap(),
            42
        );

        fs::write(&path, b"42x").unwrap();
        let expected = root.read_json::<u32>("writer.json").unwrap_err();
        let actual = root
            .fixture_writer_pid(|| panic!("格式錯誤不應再等"))
            .unwrap_err();
        assert_eq!(actual.to_string(), expected.to_string());

        fs::write(&path, b"").unwrap();
        assert!(root.fixture_writer_pid(|| {}).is_err());
        let other = dir.path().join("other");
        fs::write(&other, b"123").unwrap();
        assert!(root
            .fixture_writer_pid(|| fs::rename(&other, &path).unwrap())
            .is_err());
        assert_eq!(root.read_json::<u32>("writer.json").unwrap(), 123);
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink("fixture.json", &path).unwrap();
        fs::write(dir.path().join("fixture.json"), b"7").unwrap();
        assert!(root
            .fixture_writer_pid(|| panic!("不可跟隨符號連結"))
            .is_err());
    }

    #[test]
    fn journal_writes_keep_pretty_json_and_never_publish_a_partial_value() {
        use crate::installer::host::atomic_json;
        let (dir, root) = root_with_workspace();
        let host_path = dir.path().join("workspace/host.json");
        let rooted_path = dir.path().join("workspace/rooted.json");
        let value = vec!["判斷\n\t\\"; 4096];
        let mut expected = serde_json::to_vec_pretty(&value).unwrap();
        expected.push(b'\n');
        atomic_json(&host_path, &value).unwrap();
        root.json("workspace/rooted.json", &value).unwrap();
        for path in [&host_path, &rooted_path] {
            assert_eq!(fs::read(path).unwrap(), expected);
        }

        // 第一個欄位已超過緩衝區，第二個欄位含無法轉為 JSON 字串的鍵。
        let invalid = (value, std::collections::BTreeMap::from([(vec![1], 2)]));
        assert!(atomic_json(&host_path, &invalid).is_err());
        assert!(root.json("workspace/rooted.json", &invalid).is_err());
        for path in [&host_path, &rooted_path] {
            assert_eq!(fs::read(path).unwrap(), expected);
        }
        assert_eq!(
            fs::read_dir(dir.path().join("workspace")).unwrap().count(),
            2
        );
    }

    // F-C9-11：目錄內的 symlink 與 hardlink 也必須被 validate 擋下，外部 sentinel 不變。
    #[test]
    fn c9_adapter_refuses_in_directory_symlink_and_hardlink() {
        for kind in ["symlink", "hardlink"] {
            let (dir, root) = root_with_workspace();
            let outside = dir.path().join("outside");
            fs::create_dir(&outside).unwrap();
            fs::write(outside.join("sentinel"), b"outside bytes").unwrap();
            let leak = dir.path().join("workspace/leak");
            if kind == "symlink" {
                std::os::unix::fs::symlink(outside.join("sentinel"), &leak).unwrap();
            } else {
                fs::hard_link(outside.join("sentinel"), &leak).unwrap();
            }
            assert!(
                matches!(root.entries("workspace"), Err(InstallerError::OutsideRoot)),
                "{kind}"
            );
            assert_eq!(
                fs::read(outside.join("sentinel")).unwrap(),
                b"outside bytes"
            );
        }
    }

    use std::os::unix::fs::symlink;

    fn link_identity(path: &Path) -> SymlinkIdentity {
        let m = fs::symlink_metadata(path).unwrap();
        SymlinkIdentity {
            device: m.dev(),
            inode: m.ino(),
        }
    }

    // §5.8：只刪連結本身，外部檔案與目錄內容不變；含斷鏈。
    #[test]
    fn c9_allowlisted_symlink_unlinked_only() {
        let (dir, root) = root_with_workspace();
        let outside = dir.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("sentinel"), b"outside bytes").unwrap();
        let cases = [
            ("to_file", outside.join("sentinel")),
            ("to_dir", outside.clone()),
            ("dangling", outside.join("missing")),
        ];
        for (name, target) in cases {
            let link = dir.path().join("workspace").join(name);
            symlink(&target, &link).unwrap();
            let id = link_identity(&link);
            root.unlink_symlink(&format!("workspace/{name}"), id, target.as_os_str())
                .unwrap();
            assert!(fs::symlink_metadata(&link).is_err(), "{name}");
            assert_eq!(
                fs::read(outside.join("sentinel")).unwrap(),
                b"outside bytes"
            );
            assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
        }
    }

    // §5.8 契約 6：身分、種類、目標或父元件改變時拒絕，檔案系統不變。
    #[test]
    fn c9_symlink_identity_or_parent_changed_refused() {
        let (dir, root) = root_with_workspace();
        let ws = dir.path().join("workspace");
        let outside = dir.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("sentinel"), b"x").unwrap();
        let target = outside.join("sentinel");
        let refused = |r: Result<(), InstallerError>| {
            assert!(matches!(r, Err(InstallerError::OutsideRoot)));
        };

        let link = ws.join("link");
        symlink(&target, &link).unwrap();
        let id = link_identity(&link);
        // 身分改變
        refused(root.unlink_symlink(
            "workspace/link",
            SymlinkIdentity {
                inode: id.inode + 1,
                ..id
            },
            target.as_os_str(),
        ));
        refused(root.unlink_symlink(
            "workspace/link",
            SymlinkIdentity {
                device: id.device + 1,
                ..id
            },
            target.as_os_str(),
        ));
        // 目標字串改變（含僅差尾端斜線）
        refused(root.unlink_symlink("workspace/link", id, OsStr::new("/elsewhere")));
        let mut longer = target.clone().into_os_string();
        longer.push("/");
        refused(root.unlink_symlink("workspace/link", id, &longer));
        assert_eq!(fs::read_link(&link).unwrap(), target);

        // 最末元件變成一般檔或目錄
        for kind in ["file", "dir"] {
            let path = ws.join(kind);
            if kind == "file" {
                fs::write(&path, b"data").unwrap();
            } else {
                fs::create_dir(&path).unwrap();
            }
            refused(root.unlink_symlink(&format!("workspace/{kind}"), id, target.as_os_str()));
            assert!(path.exists());
        }

        // 任一父元件是 symlink
        symlink(&ws, dir.path().join("alias")).unwrap();
        refused(root.unlink_symlink("alias/link", id, target.as_os_str()));
        assert_eq!(fs::read_link(&link).unwrap(), target);
        assert_eq!(fs::read(&target).unwrap(), b"x");
    }
    #[test]
    fn mode_round_trip_and_rejections() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, root) = root_with_workspace();
        let ws = dir.path().join("workspace");
        fs::write(ws.join("file"), b"data").unwrap();
        fs::create_dir(ws.join("dir")).unwrap();
        for name in ["file", "dir"] {
            let path = format!("workspace/{name}");
            let metadata = fs::symlink_metadata(ws.join(name)).unwrap();
            let (device, inode, mode) = root.mode(&path).unwrap();
            assert_eq!(
                (device, inode, mode),
                (metadata.dev(), metadata.ino(), metadata.mode() & 0o7777)
            );
            assert_eq!(root.set_mode(&path, device, inode, 0).unwrap(), mode);
            assert_eq!(root.set_mode(&path, device, inode, 0).unwrap(), 0);
            assert_eq!(root.mode(&path).unwrap(), (device, inode, 0));
            assert_eq!(root.set_mode(&path, device, inode, mode).unwrap(), 0);
        }
        let (dev, ino, _) = root.mode("workspace/file").unwrap();
        fs::rename(ws.join("file"), ws.join("old")).unwrap();
        fs::write(ws.join("file"), b"new").unwrap();
        let before = fs::metadata(ws.join("file")).unwrap().permissions().mode();
        assert!(root.set_mode("workspace/file", dev, ino, 0).is_err());
        assert!(root.set_mode("workspace/file", dev, ino, 0o10000).is_err());
        assert_eq!(
            fs::metadata(ws.join("file")).unwrap().permissions().mode(),
            before
        );
        assert_eq!(fs::read(ws.join("file")).unwrap(), b"new");
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("target"), b"outside").unwrap();
        for (name, target) in [
            ("inside", ws.join("file")),
            ("outside", outside.path().join("target")),
        ] {
            let before = fs::metadata(&target).unwrap().permissions().mode();
            symlink(&target, ws.join(name)).unwrap();
            assert!(root.mode(&format!("workspace/{name}")).is_err());
            assert!(root
                .set_mode(&format!("workspace/{name}"), dev, ino, 0)
                .is_err());
            assert_eq!(fs::metadata(&target).unwrap().permissions().mode(), before);
            assert_eq!(fs::read_link(ws.join(name)).unwrap(), target);
        }
        symlink(&ws, dir.path().join("alias")).unwrap();
        assert!(root.mode("alias/file").is_err());
        assert!(root.set_mode("alias/file", dev, ino, 0).is_err());
        let fifo = ws.join("fifo");
        assert!(std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success());
        assert!(root.mode("workspace/fifo").is_err());
        assert!(root.set_mode("workspace/fifo", dev, ino, 0).is_err());
    }
    #[test]
    fn inventory_many_files_under_fd_limit() {
        let status = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("ulimit -n 128; exec /proc/$PPID/exe --ignored --exact installer::rooted::in_directory_surface::inventory_fd_limit_child")
            .status()
            .unwrap();
        assert!(status.success());
    }
    #[test]
    #[ignore = "由 inventory_many_files_under_fd_limit 在限制描述符數量的子程序執行"]
    fn inventory_fd_limit_child() {
        let (temp, root) = root_with_workspace();
        let tree = temp.path().join("workspace/tree");
        fs::create_dir(&tree).unwrap();
        let names: Vec<String> = (0..200).map(|i| format!("file-{i}")).collect();
        for name in &names {
            fs::write(tree.join(name), b"data").unwrap();
        }
        let m = fs::metadata(&tree).unwrap();
        root.remove_inventory_dir("workspace/tree", m.dev(), m.ino(), &names)
            .unwrap();
        assert!(!tree.exists());
    }
    #[test]
    fn inventory_many_directories_under_fd_limit() {
        let status = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("ulimit -n 128; exec /proc/$PPID/exe --ignored --exact installer::rooted::in_directory_surface::inventory_directories_fd_limit_child")
            .status()
            .unwrap();
        assert!(status.success());
    }
    #[test]
    #[ignore = "由 inventory_many_directories_under_fd_limit 執行"]
    fn inventory_directories_fd_limit_child() {
        let (temp, root) = root_with_workspace();
        let tree = temp.path().join("workspace/tree");
        fs::create_dir(&tree).unwrap();
        let names: Vec<String> = (0..200).map(|i| format!("dir-{i}")).collect();
        for name in &names {
            fs::create_dir(tree.join(name)).unwrap();
            fs::write(tree.join(name).join("file"), b"data").unwrap();
        }
        let m = fs::metadata(&tree).unwrap();
        root.remove_inventory_dir("workspace/tree", m.dev(), m.ino(), &names)
            .unwrap();
        assert!(!tree.exists());
    }
    #[test]
    fn inventory_socket_and_directory_contract() {
        use std::os::unix::net::UnixListener;
        let (temp, root) = root_with_workspace();
        let ws = temp.path().join("workspace");
        let socket = ws.join("socket");
        let _listener = UnixListener::bind(&socket).unwrap();
        let m = fs::symlink_metadata(&socket).unwrap();
        assert!(root
            .unlink_socket("workspace/socket", m.dev(), m.ino() + 1)
            .is_err());
        root.unlink_socket("workspace/socket", m.dev(), m.ino())
            .unwrap();
        let tree = ws.join("tree");
        fs::create_dir(&tree).unwrap();
        fs::create_dir(tree.join("locked")).unwrap();
        fs::write(tree.join("locked/file"), b"x").unwrap();
        fs::set_permissions(tree.join("locked"), fs::Permissions::from_mode(0o0)).unwrap();
        let m = fs::metadata(&tree).unwrap();
        assert!(root
            .remove_inventory_dir("workspace/tree", m.dev(), m.ino(), &[])
            .is_err());
        root.remove_inventory_dir(
            "workspace/tree",
            m.dev(),
            m.ino(),
            &["locked".into(), "missing".into()],
        )
        .unwrap();
        assert!(!tree.exists());
    }
    #[test]
    fn inventory_refuses_unsafe_children_without_deletion() {
        use std::os::unix::net::UnixListener;
        for kind in ["symlink", "hardlink", "socket"] {
            let (temp, root) = root_with_workspace();
            let ws = temp.path().join("workspace");
            let tree = ws.join("tree");
            fs::create_dir(&tree).unwrap();
            fs::create_dir(tree.join("locked")).unwrap();
            fs::write(tree.join("locked/keep"), b"keep").unwrap();
            let bad = tree.join("locked/bad");
            let _listener = match kind {
                "symlink" => {
                    symlink("keep", &bad).unwrap();
                    None
                }
                "hardlink" => {
                    fs::hard_link(tree.join("locked/keep"), &bad).unwrap();
                    None
                }
                _ => Some(UnixListener::bind(&bad).unwrap()),
            };
            fs::set_permissions(tree.join("locked"), fs::Permissions::from_mode(0o500)).unwrap();
            let m = fs::metadata(&tree).unwrap();
            let err = root
                .remove_inventory_dir("workspace/tree", m.dev(), m.ino(), &["locked".into()])
                .unwrap_err()
                .to_string();
            assert!(err.contains("workspace/tree/locked"), "{err}");
            assert!(tree.join("locked/keep").exists());
            assert!(fs::symlink_metadata(&bad).is_ok());
        }
    }

    #[test]
    fn inventory_identity_and_socket_rejections() {
        use std::os::unix::net::UnixListener;
        let (temp, root) = root_with_workspace();
        let ws = temp.path().join("workspace");
        let socket = ws.join("socket");
        let _listener = UnixListener::bind(&socket).unwrap();
        let m = fs::symlink_metadata(&socket).unwrap();
        assert!(matches!(
            root.unlink_socket("workspace/socket", m.dev() + 1, m.ino()),
            Err(InstallerError::OutsideRoot)
        ));
        fs::write(ws.join("file"), b"x").unwrap();
        assert!(matches!(
            root.unlink_socket("workspace/file", m.dev(), m.ino()),
            Err(InstallerError::OutsideRoot)
        ));
        symlink(&socket, ws.join("link")).unwrap();
        assert!(matches!(
            root.unlink_socket("workspace/link", m.dev(), m.ino()),
            Err(InstallerError::OutsideRoot)
        ));
        fs::create_dir(ws.join("tree")).unwrap();
        let d = fs::metadata(ws.join("tree")).unwrap();
        for (dev, ino) in [(d.dev() + 1, d.ino()), (d.dev(), d.ino() + 1)] {
            assert!(matches!(
                root.remove_inventory_dir("workspace/tree", dev, ino, &[]),
                Err(InstallerError::OutsideRoot)
            ));
        }
        symlink(&ws, temp.path().join("alias")).unwrap();
        assert!(root
            .remove_inventory_dir("alias/tree", d.dev(), d.ino(), &[])
            .is_err());
        assert!(root
            .unlink_socket("alias/socket", m.dev(), m.ino())
            .is_err());
        assert!(socket.exists());
        assert!(ws.join("tree").exists());
        assert!(ws.join("file").exists());
    }
    #[test]
    fn inventory_permissions_and_allowlist_preserve_other_objects() {
        let (temp, root) = root_with_workspace();
        let ws = temp.path().join("workspace");
        let tree = ws.join("tree");
        let sibling_dir = ws.join("sibling");
        let sibling_file = ws.join("sibling-file");
        fs::create_dir(&tree).unwrap();
        fs::create_dir(tree.join("read-search")).unwrap();
        fs::create_dir(tree.join("no-access")).unwrap();
        fs::write(tree.join("read-search/readonly"), b"readonly").unwrap();
        fs::set_permissions(
            tree.join("read-search/readonly"),
            fs::Permissions::from_mode(0o400),
        )
        .unwrap();
        fs::set_permissions(tree.join("read-search"), fs::Permissions::from_mode(0o500)).unwrap();
        fs::set_permissions(tree.join("no-access"), fs::Permissions::from_mode(0o0)).unwrap();
        fs::create_dir(&sibling_dir).unwrap();
        fs::write(sibling_dir.join("contents"), b"directory contents").unwrap();
        fs::write(&sibling_file, b"sibling contents").unwrap();
        fs::set_permissions(&sibling_dir, fs::Permissions::from_mode(0o750)).unwrap();
        fs::set_permissions(&sibling_file, fs::Permissions::from_mode(0o640)).unwrap();
        let modes = [
            &temp.path(),
            &ws.as_path(),
            &sibling_dir.as_path(),
            &sibling_file.as_path(),
        ]
        .map(|p| fs::metadata(p).unwrap().mode() & 0o7777);
        let identity = fs::metadata(&tree).unwrap();
        assert!(root
            .remove_inventory_dir(
                "workspace/tree",
                identity.dev(),
                identity.ino(),
                &["read-search".into()]
            )
            .is_err());
        assert_eq!(
            fs::read(tree.join("read-search/readonly")).unwrap(),
            b"readonly"
        );
        assert_eq!(
            fs::metadata(tree.join("read-search")).unwrap().mode() & 0o7777,
            0o500
        );
        assert_eq!(
            fs::metadata(tree.join("no-access")).unwrap().mode() & 0o7777,
            0
        );
        assert_eq!(
            fs::metadata(tree.join("read-search/readonly"))
                .unwrap()
                .mode()
                & 0o7777,
            0o400
        );
        assert_eq!(fs::read_dir(&tree).unwrap().count(), 2);
        assert_eq!(
            [
                &temp.path(),
                &ws.as_path(),
                &sibling_dir.as_path(),
                &sibling_file.as_path()
            ]
            .map(|p| fs::metadata(p).unwrap().mode() & 0o7777),
            modes
        );
        assert_eq!(fs::read(&sibling_file).unwrap(), b"sibling contents");
        assert_eq!(
            fs::read(sibling_dir.join("contents")).unwrap(),
            b"directory contents"
        );
        root.remove_inventory_dir(
            "workspace/tree",
            identity.dev(),
            identity.ino(),
            &[
                "read-search".into(),
                "no-access".into(),
                "already-removed".into(),
            ],
        )
        .unwrap();
        assert!(!tree.exists());
        assert_eq!(
            [
                &temp.path(),
                &ws.as_path(),
                &sibling_dir.as_path(),
                &sibling_file.as_path()
            ]
            .map(|p| fs::metadata(p).unwrap().mode() & 0o7777),
            modes
        );
        assert_eq!(fs::read(&sibling_file).unwrap(), b"sibling contents");
        assert_eq!(
            fs::read(sibling_dir.join("contents")).unwrap(),
            b"directory contents"
        );
    }
    #[test]
    fn empty_directory_symlink_is_observed_and_not_removed() {
        let (temp, root) = root_with_workspace();
        let ws = temp.path().join("workspace");
        fs::create_dir(ws.join("target")).unwrap();
        symlink("target", ws.join("directory-link")).unwrap();
        let identity = fs::symlink_metadata(ws.join("directory-link")).unwrap();
        let facts = root
            .observe("workspace/directory-link", true)
            .unwrap()
            .unwrap();
        assert_eq!(facts.kind, RootedEntryKind::Symlink);
        assert_eq!(facts.symlink_target, Some(OsString::from("target")));
        assert_eq!(facts.children, None);
        assert!(matches!(
            root.rmdir_empty("workspace/directory-link", identity.dev(), identity.ino()),
            Err(InstallerError::OutsideRoot)
        ));
        assert_eq!(
            fs::read_link(ws.join("directory-link")).unwrap(),
            Path::new("target")
        );
        assert!(fs::symlink_metadata(ws.join("directory-link"))
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(fs::metadata(ws.join("target")).unwrap().is_dir());
        assert_eq!(fs::read_dir(ws.join("target")).unwrap().count(), 0);
    }
    #[test]
    fn observation_and_checked_removals() {
        use std::os::unix::net::UnixListener;
        let (temp, root) = root_with_workspace();
        let ws = temp.path().join("workspace");
        fs::write(ws.join("file"), b"data").unwrap();
        fs::set_permissions(ws.join("file"), fs::Permissions::from_mode(0o640)).unwrap();
        fs::hard_link(ws.join("file"), ws.join("hard")).unwrap();
        symlink("missing-target", ws.join("link")).unwrap();
        let _socket = UnixListener::bind(ws.join("socket")).unwrap();
        let f = root.observe("workspace/file", false).unwrap().unwrap();
        assert_eq!((f.kind, f.nlink, f.mode), (RootedEntryKind::File, 2, 0o640));
        let link = root.observe("workspace/link", true).unwrap().unwrap();
        assert_eq!(link.kind, RootedEntryKind::Symlink);
        assert_eq!(link.symlink_target, Some(OsString::from("missing-target")));
        assert_eq!(
            root.observe("workspace/socket", false)
                .unwrap()
                .unwrap()
                .kind,
            RootedEntryKind::Socket
        );
        let d = root.observe("workspace", true).unwrap().unwrap();
        assert_eq!(d.kind, RootedEntryKind::Directory);
        assert_eq!(
            d.children.unwrap(),
            ["file", "hard", "link", "socket"].map(OsString::from)
        );
        assert!(root.observe("workspace/missing", true).unwrap().is_none());
        assert!(root.observe("missing/child", true).unwrap().is_none());
        symlink(&ws, temp.path().join("alias")).unwrap();
        assert!(matches!(
            root.observe("alias/file", false),
            Err(InstallerError::OutsideRoot)
        ));
        fs::create_dir(ws.join("locked")).unwrap();
        fs::set_permissions(ws.join("locked"), fs::Permissions::from_mode(0o0)).unwrap();
        let locked = root.observe("workspace/locked", true).unwrap().unwrap();
        assert_eq!(locked.mode, 0);
        if fs::read_dir(ws.join("locked")).is_err() {
            assert_eq!(locked.children, None);
        }
        fs::set_permissions(ws.join("locked"), fs::Permissions::from_mode(0o700)).unwrap();
        fs::create_dir(ws.join("empty")).unwrap();
        fs::create_dir(ws.join("nonempty")).unwrap();
        fs::write(ws.join("nonempty/item"), b"x").unwrap();
        let d = fs::symlink_metadata(ws.join("empty")).unwrap();
        for (dev, ino) in [(d.dev() + 1, d.ino()), (d.dev(), d.ino() + 1)] {
            assert!(matches!(
                root.rmdir_empty("workspace/empty", dev, ino),
                Err(InstallerError::OutsideRoot)
            ));
        }
        for name in ["link", "file"] {
            let m = fs::symlink_metadata(ws.join(name)).unwrap();
            assert!(matches!(
                root.rmdir_empty(&format!("workspace/{name}"), m.dev(), m.ino()),
                Err(InstallerError::OutsideRoot)
            ));
        }
        let m = fs::metadata(ws.join("nonempty")).unwrap();
        assert!(root
            .rmdir_empty("workspace/nonempty", m.dev(), m.ino())
            .is_err());
        assert!(root.rmdir_empty("alias/empty", d.dev(), d.ino()).is_err());
        assert!(ws.join("nonempty/item").exists());
        fs::write(ws.join("single"), b"x").unwrap();
        let f = fs::metadata(ws.join("single")).unwrap();
        for (dev, ino) in [(f.dev() + 1, f.ino()), (f.dev(), f.ino() + 1)] {
            assert!(matches!(
                root.unlink_file("workspace/single", dev, ino),
                Err(InstallerError::OutsideRoot)
            ));
        }
        for name in ["hard", "link", "empty", "socket"] {
            let m = fs::symlink_metadata(ws.join(name)).unwrap();
            assert!(matches!(
                root.unlink_file(&format!("workspace/{name}"), m.dev(), m.ino()),
                Err(InstallerError::OutsideRoot)
            ));
            assert!(fs::symlink_metadata(ws.join(name)).is_ok());
        }
        assert!(root.unlink_file("alias/single", f.dev(), f.ino()).is_err());
        assert_eq!(fs::read(ws.join("single")).unwrap(), b"x");
        root.unlink_file("workspace/single", f.dev(), f.ino())
            .unwrap();
        root.rmdir_empty("workspace/empty", d.dev(), d.ino())
            .unwrap();
        assert!(!ws.join("single").exists());
        assert!(!ws.join("empty").exists());
    }
}
