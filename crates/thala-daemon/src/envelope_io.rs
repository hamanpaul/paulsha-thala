use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::de::DeserializeOwned;
use serde::Serialize;

pub const MAX_ENVELOPE_BYTES: usize = 4 * 1024 * 1024;
// baseline 每個 tracked 檔案一筆，與 launch、terminal 等固定大小的輸入分開限制。
const MAX_BASELINE_BYTES: usize = 256 * 1024 * 1024;

/// Distinguishes the temporaries of every write this process makes, even when writers share a
/// target concurrently.
static TEMPORARY_SEQUENCE: AtomicU64 = AtomicU64::new(0);
const TEMPORARY_NAME_ATTEMPTS: usize = 16;

/// Atomically replace a JSON document after syncing its temporary file.
pub fn write_json_atomic(path: impl AsRef<Path>, value: &impl Serialize) -> io::Result<()> {
    let path = path.as_ref();
    let temporary = write_json_temporary(path, value)?;
    let result = rename_json_temporary(&temporary, path);
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Publish the daemon report for the state directory's owner (the Core UID in
/// a container). Set ownership before rename so strict CLI readers never see a
/// root-owned 0640 report, including on subsequent atomic replacements.
pub fn write_doctor_entries(
    state_dir: &Path,
    entries: &[thala_domain::projection::DoctorEntry],
) -> io::Result<()> {
    let path = state_dir.join("daemon-doctor.json");
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        // DoctorEntry 只含固定欄位、字串與數字。分段寫入同一個私有暫存檔，
        // 完成同步、設定擁有者和權限後才讓讀者看到新報告。
        fs::create_dir_all(state_dir)?;
        let temporary = write_temporary(&path, |file| {
            let mut writer = io::BufWriter::with_capacity(16 * 1024, file);
            let result = serde_json::to_writer(&mut writer, entries)
                .map_err(io::Error::from)
                .and_then(|()| writer.flush());
            // 寫入失敗時不可讓 Drop 再嘗試送出剩下的內容。
            let _ = writer.into_parts();
            result
        })?;
        let result = (|| {
            let owner = fs::metadata(state_dir)?;
            let file = OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(&temporary)?;
            crate::platform::unix::set_open_file_owner_and_mode(
                &file,
                owner.uid(),
                owner.gid(),
                0o640,
            )?;
            file.sync_all()?;
            rename_json_temporary(&temporary, &path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result
    }
    #[cfg(not(unix))]
    write_json_atomic(&path, &entries)
}

/// Writes the document to a temporary beside `path` and returns the temporary's path. The caller
/// renames it onto `path`. A failed write removes its own temporary.
pub fn write_json_temporary(path: impl AsRef<Path>, value: &impl Serialize) -> io::Result<PathBuf> {
    let path = path.as_ref();
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let bytes = serde_json::to_vec(value).map_err(invalid_data)?;
    write_temporary(path, |file| file.write_all(&bytes))
}

fn write_temporary(
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<PathBuf> {
    remove_stale_temporary_file(&legacy_temporary_path(path))?;
    let (temporary, mut file) = create_unique_temporary_file(path)?;
    let written = write(&mut file).and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = written {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    Ok(temporary)
}

/// Creates a temporary whose name no concurrent writer shares. `create_new` refuses any name that
/// is already taken, so a collision with another writer retries under the next sequence number.
fn create_unique_temporary_file(path: &Path) -> io::Result<(PathBuf, File)> {
    for _ in 0..TEMPORARY_NAME_ATTEMPTS {
        let sequence = TEMPORARY_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let temporary = temporary_path(path, std::process::id(), sequence);
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options
                .mode(0o640)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
        }
        match options.open(&temporary) {
            Ok(file) => return Ok((temporary, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no unused temporary name for the atomic write",
    ))
}

/// Whether a failed `MoveFileExW` replacement is worth retrying on Windows. ACCESS_DENIED (5)
/// is what a replacement reports while another replacement or deletion of the same target is in
/// flight; SHARING_VIOLATION (32) and LOCK_VIOLATION (33) are a reader or scanner holding a file
/// open. Other codes are not transient and fail at once.
pub fn is_transient_replace_error(code: i32) -> bool {
    matches!(code, 5 | 32 | 33)
}

pub fn rename_json_temporary(temporary: &Path, target: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        crate::platform::windows::replace_file_atomic(temporary, target)?;
        Ok(())
    }
    #[cfg(unix)]
    {
        fs::rename(temporary, target)?;
        let parent = target
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        File::open(parent)?.sync_all()
    }
    #[cfg(not(any(unix, windows)))]
    {
        fs::rename(temporary, target)?;
        let parent = target
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        File::open(parent)?.sync_all()
    }
}

fn remove_stale_temporary_file(path: &Path) -> io::Result<()> {
    match open_nofollow(path) {
        Ok(file) => {
            if !file.metadata()?.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "temporary runtime output is not a regular file",
                ));
            }
            drop(file);
            fs::remove_file(path)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Reads a runtime document that Core replaces atomically.
pub fn read_runtime_document(path: &Path) -> io::Result<Vec<u8>> {
    read_limited_nofollow(path, MAX_ENVELOPE_BYTES)
}

pub fn read_json<T: DeserializeOwned>(path: impl AsRef<Path>) -> io::Result<T> {
    let bytes = read_limited_nofollow(path.as_ref(), MAX_ENVELOPE_BYTES)?;
    serde_json::from_slice(&bytes).map_err(invalid_data)
}

pub(crate) fn read_baseline_json(
    runtime_dir: &Path,
) -> io::Result<Vec<thala_domain::job::TrackedFileBaseline>> {
    let bytes = read_limited_nofollow(&runtime_dir.join("baseline.json"), MAX_BASELINE_BYTES)?;
    serde_json::from_slice(&bytes).map_err(invalid_data)
}

pub fn read_limited_nofollow(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    with_limited_nofollow(path, limit, |reader, len| {
        let mut bytes = Vec::with_capacity(len);
        reader.read_to_end(&mut bytes)?;
        Ok(bytes)
    })
}

/// 保留 Digest::of(&bytes) 的十進位 JSON 陣列格式。分段序列化，
/// 避免將每個位元組展開成一個 serde_json::Value。
pub(crate) fn json_byte_array_digest(
    mut reader: impl Read,
) -> io::Result<thala_domain::digest::Digest> {
    use sha2::{Digest as _, Sha256};
    let mut hash = Sha256::new();
    let mut buffer = [0; 8192];
    let mut encoded = Vec::new();
    hash.update(b"[");
    loop {
        let len = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        if !encoded.is_empty() {
            hash.update(b",");
            encoded.clear();
        }
        serde_json::to_writer(&mut encoded, &buffer[..len]).map_err(invalid_data)?;
        hash.update(&encoded[1..encoded.len() - 1]);
    }
    hash.update(b"]");
    Ok(thala_domain::digest::Digest(hash.finalize().into()))
}

pub(crate) fn digest_limited_nofollow(
    path: &Path,
    limit: usize,
) -> io::Result<thala_domain::digest::Digest> {
    with_limited_nofollow(path, limit, |reader, _| {
        thala_git::worktree::raw_reader_digest(reader)
    })
}

fn with_limited_nofollow<T>(
    path: &Path,
    limit: usize,
    read: impl FnOnce(&mut io::Take<File>, usize) -> io::Result<T>,
) -> io::Result<T> {
    let file = open_nofollow(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > limit as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "runtime input is not a regular file within the size limit",
        ));
    }
    // 即使開檔後變大，也只多讀一個位元組並拒收。
    let budget = limit as u64 + 1;
    let mut reader = file.take(budget);
    let result = read(&mut reader, metadata.len() as usize)?;
    if budget - reader.limit() > limit as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "runtime input exceeds the size limit",
        ));
    }
    Ok(result)
}

pub fn append_log(path: impl AsRef<Path>) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o640);
    }
    options.open(path)
}

/// `<name>.<pid>.<sequence>.tmp` beside the target. The process id and the process-wide sequence
/// make the name distinct per write; `create_new` still arbitrates any collision across processes.
fn temporary_path(path: &Path, process: u32, sequence: u64) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".{process}.{sequence}.tmp"));
    PathBuf::from(name)
}

/// `<name>.tmp`, the fixed name older writers used. Nothing creates it now; the next write removes
/// a leftover from a writer that crashed before this change.
fn legacy_temporary_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".tmp");
    PathBuf::from(name)
}

#[cfg(unix)]
fn open_nofollow(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
}

#[cfg(windows)]
fn open_nofollow(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_SHARE_READ: u32 = 0x1;
    const FILE_SHARE_WRITE: u32 = 0x2;
    const FILE_SHARE_DELETE: u32 = 0x4;
    // Without FILE_SHARE_DELETE, a reader that is open when Core renames a new document onto the
    // path makes the rename fail with a sharing violation (see platform::windows::replace_file_atomic).
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    use std::os::windows::fs::MetadataExt;
    if file.metadata()?.file_attributes() & 0x400 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "runtime input is a reparse point",
        ));
    }
    Ok(file)
}

#[cfg(not(any(unix, windows)))]
fn open_nofollow(path: &Path) -> io::Result<File> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "runtime input is a symlink",
        ));
    }
    File::open(path)
}

fn invalid_data(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m7_large_baseline_still_has_a_size_limit() {
        let dir = tempfile::tempdir().unwrap();
        File::create(dir.path().join("baseline.json"))
            .unwrap()
            .set_len(MAX_BASELINE_BYTES as u64 + 1)
            .unwrap();
        let error = read_baseline_json(dir.path()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("size limit"));
    }

    #[cfg(unix)]
    #[test]
    fn m7_large_baseline_refuses_a_symlink_to_valid_json() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("other.json");
        fs::write(&target, b"[]").unwrap();
        std::os::unix::fs::symlink(target, dir.path().join("baseline.json")).unwrap();
        assert!(read_baseline_json(dir.path()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn doctor_report_replaces_complete_json_with_owner_permissions() {
        use std::os::unix::fs::MetadataExt;
        use thala_domain::projection::{DoctorEntry, DoctorKind};
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let path = state.join("daemon-doctor.json");
        let entries = [DoctorEntry {
            kind: DoctorKind::UnexpectedEgress,
            claim: None,
            job: None,
            detail: "告警\n\"".repeat(20000),
        }];
        for list in [&entries[..], &entries[..0]] {
            write_doctor_entries(&state, list).unwrap();
            assert_eq!(fs::read(&path).unwrap(), serde_json::to_vec(list).unwrap());
            let meta = fs::metadata(&path).unwrap();
            let owner = fs::metadata(&state).unwrap();
            assert_eq!(
                (meta.uid(), meta.gid(), meta.mode() & 0o7777),
                (owner.uid(), owner.gid(), 0o640)
            );
            assert_eq!(fs::read_dir(&state).unwrap().count(), 1);
        }
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(write_doctor_entries(&state, &entries).is_err());
        assert!(path.is_dir());
        assert_eq!(fs::read_dir(&state).unwrap().count(), 1);
    }

    #[test]
    fn byte_array_digest_matches_canonical_json_across_short_reads() {
        use thala_domain::digest::Digest;
        for len in [0, 1, 255, 8191, 8192, 8193, 65537] {
            let data = (0..len).map(|i| i as u8).collect::<Vec<_>>();
            let split = len.min(19);
            let reader = data[..split].chain(&data[split..]);
            assert_eq!(json_byte_array_digest(reader).unwrap(), Digest::of(&data));
        }
    }

    #[test]
    fn streamed_digest_matches_raw_bytes_and_enforces_file_limits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("artifact");
        for len in [0, 1, 8192, 65537] {
            let data = (0..len).map(|i| i as u8).collect::<Vec<_>>();
            fs::write(&path, &data).unwrap();
            assert_eq!(
                digest_limited_nofollow(&path, len).unwrap(),
                thala_git::worktree::raw_bytes_digest(&data)
            );
            if len > 0 {
                let error = digest_limited_nofollow(&path, len - 1).unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            }
        }
        assert!(digest_limited_nofollow(dir.path(), 65537).is_err());
        #[cfg(unix)]
        {
            let link = dir.path().join("link");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            assert!(digest_limited_nofollow(&link, 65537).is_err());
        }
    }

    #[test]
    fn growth_after_open_cannot_bypass_digest_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("artifact");
        fs::write(&path, b"one").unwrap();
        let error = with_limited_nofollow(&path, 3, |reader, _| {
            OpenOptions::new()
                .append(true)
                .open(&path)?
                .write_all(b"more")?;
            thala_git::worktree::raw_reader_digest(reader)
        })
        .unwrap_err();
        assert_eq!(error.to_string(), "runtime input exceeds the size limit");
    }
}
