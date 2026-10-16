//! 憑證 host 來源與 tmpfs 快取（規格 §6.2、§8.4、D-3）。WP0b：快取 API 簽名凍結，實作屬 WP5。

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{OnceLock, RwLock};

/// A discovery task copies all of its declared credentials while holding one read lease. A
/// synchronizer holds the writer lease across the replacement, so a task receives either the
/// previous complete cache or the next complete cache, never a partially rebuilt directory.
static CACHE_GENERATION_LOCK: OnceLock<RwLock<()>> = OnceLock::new();

fn cache_generation_lock() -> &'static RwLock<()> {
    CACHE_GENERATION_LOCK.get_or_init(|| RwLock::new(()))
}

/// 啟動序列第 7 步（§5.2）。tmpfs 快取不具持久性，因此每次啟動都從來源重建。
pub fn initial_sync(source_dir: &Path, cache_dir: &Path) -> io::Result<()> {
    sync_from_source(source_dir, cache_dir)
}

/// 快取檔路徑（`<cache_dir>/<name>`）。
pub fn cache_file(cache_dir: &Path, name: &str) -> PathBuf {
    cache_dir.join(name)
}

/// 讀取快取內容；不存在回 `None`。
pub fn read_cached(cache_dir: &Path, name: &str) -> io::Result<Option<Vec<u8>>> {
    let _lease = cache_generation_lock()
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let relative = relative_path(name)?;
    let path = cache_dir.join(relative);
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.file_type().is_file() => fs::read(path).map(Some),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "credential cache entry is not a regular file",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Return declared credential paths that are absent or unsafe in the host source directory.
/// Callers use the paths only to attribute a doctor entry; credential bytes are never read here.
pub fn missing_source_files(source_dir: &Path, files: &[String]) -> Vec<String> {
    files
        .iter()
        .filter(|file| {
            let Ok(relative) = relative_path(file) else {
                return true;
            };
            !fs::symlink_metadata(source_dir.join(relative))
                .is_ok_and(|metadata| metadata.file_type().is_file())
        })
        .cloned()
        .collect()
}

/// 由 host 來源目錄同步到快取（新增、變更、刪除）。來源讀取失敗時不保留舊憑證。
pub fn sync_from_source(source_dir: &Path, cache_dir: &Path) -> io::Result<()> {
    let _lease = cache_generation_lock()
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    clear_cache(cache_dir)?;
    match fs::symlink_metadata(source_dir) {
        Ok(metadata) if metadata.file_type().is_dir() => {}
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "credential source is not a directory",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    }
    create_private_dir(cache_dir)?;
    copy_tree(source_dir, source_dir, cache_dir)
}

/// Copy only a harness's declared files from the tmpfs cache into a disposable discovery HOME.
/// This stays crate-private because launch-time grants are owned by WP8.
pub(crate) fn copy_cached_files(
    cache_dir: &Path,
    destination_root: &Path,
    files: &[String],
) -> io::Result<()> {
    let _lease = cache_generation_lock()
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for file in files {
        let relative = relative_path(file)?;
        let source = cache_dir.join(&relative);
        let metadata = match fs::symlink_metadata(&source) {
            Ok(metadata) if metadata.file_type().is_file() => metadata,
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "credential cache entry is not a regular file",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        let _ = metadata;
        let destination = destination_root.join(relative);
        if let Some(parent) = destination.parent() {
            create_private_dir(parent)?;
        }
        copy_regular_file(&source, &destination)?;
    }
    Ok(())
}

fn clear_cache(cache_dir: &Path) -> io::Result<()> {
    match fs::symlink_metadata(cache_dir) {
        Ok(metadata) if metadata.file_type().is_dir() => fs::remove_dir_all(cache_dir),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "credential cache root is not a real directory",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn copy_tree(source_root: &Path, source: &Path, destination_root: &Path) -> io::Result<()> {
    let mut entries = fs::read_dir(source)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let source_path = entry.path();
        let metadata = fs::symlink_metadata(&source_path)?;
        let relative = source_path.strip_prefix(source_root).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "credential source escaped its root",
            )
        })?;
        let destination = destination_root.join(relative);
        if metadata.file_type().is_dir() {
            create_private_dir(&destination)?;
            copy_tree(source_root, &source_path, destination_root)?;
        } else if metadata.file_type().is_file() {
            if let Some(parent) = destination.parent() {
                create_private_dir(parent)?;
            }
            copy_regular_file(&source_path, &destination)?;
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "credential source contains a non-regular entry",
            ));
        }
    }
    Ok(())
}

fn copy_regular_file(source: &Path, destination: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(source)?;
    if !metadata.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "credential source entry is not a regular file",
        ));
    }
    let mut input = fs::File::open(source)?;
    let mut bytes = Vec::new();
    input.read_to_end(&mut bytes)?;
    let temporary = temporary_sibling(destination)?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    output.write_all(&bytes)?;
    output.sync_all()?;
    set_private_file_mode(&temporary)?;
    fs::rename(temporary, destination)
}

fn temporary_sibling(destination: &Path) -> io::Result<PathBuf> {
    let parent = destination.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "credential destination has no parent",
        )
    })?;
    let file_name = destination.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "credential destination has no file name",
        )
    })?;
    for sequence in 0..1024_u32 {
        let candidate = parent.join(format!(
            ".{}.thala-cred-{sequence}",
            file_name.to_string_lossy()
        ));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate a temporary credential cache file",
    ))
}

fn relative_path(value: &str) -> io::Result<PathBuf> {
    let path = Path::new(value);
    if path.as_os_str().is_empty()
        || path.is_absolute()
        || path.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "credential path must be a relative path below its root",
        ));
    }
    Ok(path.to_path_buf())
}

fn create_private_dir(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    set_private_dir_mode(path)
}

#[cfg(unix)]
fn set_private_dir_mode(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn set_private_dir_mode(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn set_private_file_mode(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn set_private_file_mode(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        cache_generation_lock, copy_cached_files, missing_source_files, read_cached,
        sync_from_source,
    };
    use std::fs;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn s11_12_credential_dir_rename_replace_detected() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source");
        let cache = directory.path().join("cache");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("codex.json"), b"first").unwrap();

        sync_from_source(&source, &cache).unwrap();
        assert_eq!(
            read_cached(&cache, "codex.json").unwrap(),
            Some(b"first".to_vec())
        );

        let replacement = source.join("codex.next");
        fs::write(&replacement, b"second").unwrap();
        fs::rename(replacement, source.join("codex.json")).unwrap();

        sync_from_source(&source, &cache).unwrap();
        assert_eq!(
            read_cached(&cache, "codex.json").unwrap(),
            Some(b"second".to_vec())
        );
    }

    #[test]
    fn s11_12_periodic_discovery_reflects_credential_removal_without_launch() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source");
        let cache = directory.path().join("cache");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("claude.json"), b"present").unwrap();
        sync_from_source(&source, &cache).unwrap();
        assert_eq!(
            read_cached(&cache, "claude.json").unwrap(),
            Some(b"present".to_vec())
        );

        fs::remove_file(source.join("claude.json")).unwrap();
        sync_from_source(&source, &cache).unwrap();

        assert_eq!(read_cached(&cache, "claude.json").unwrap(), None);
    }

    #[test]
    fn s11_12_missing_single_harness_credential_is_reported_with_a_present_parent() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("claude.json"), b"present").unwrap();
        let files = vec!["codex.json".to_owned(), "claude.json".to_owned()];

        assert_eq!(missing_source_files(&source, &files), vec!["codex.json"]);
    }

    #[test]
    fn s11_12_discovery_copy_waits_for_a_complete_credential_generation() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source");
        let cache = directory.path().join("cache");
        let destination = directory.path().join("discovery-home");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("codex.json"), b"codex").unwrap();
        fs::write(source.join("claude.json"), b"claude").unwrap();
        sync_from_source(&source, &cache).unwrap();

        let lease = cache_generation_lock().write().unwrap();
        let (started_at, started) = mpsc::channel();
        let (finished_at, finished) = mpsc::channel();
        let cache_for_reader = cache.clone();
        let destination_for_reader = destination.clone();
        let reader = std::thread::spawn(move || {
            started_at.send(()).unwrap();
            let result = copy_cached_files(
                &cache_for_reader,
                &destination_for_reader,
                &["codex.json".to_owned(), "claude.json".to_owned()],
            );
            finished_at.send(result).unwrap();
        });
        started.recv().unwrap();
        assert!(finished.recv_timeout(Duration::from_millis(30)).is_err());
        drop(lease);
        finished
            .recv_timeout(Duration::from_secs(1))
            .unwrap()
            .unwrap();
        reader.join().unwrap();

        assert_eq!(fs::read(destination.join("codex.json")).unwrap(), b"codex");
        assert_eq!(
            fs::read(destination.join("claude.json")).unwrap(),
            b"claude"
        );
    }
}
