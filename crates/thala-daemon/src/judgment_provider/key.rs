//! 金鑰在 daemon 記憶體中的唯一容器（規格 §4.11a、§10.5 第 5、7 點、I-JP3）。
//!
//! 金鑰物化與每次呼叫前的憑證形狀檢查。

#![cfg_attr(not(test), allow(dead_code))]

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_FILE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyState {
    Available,
    Missing,
}

/// 不 derive Clone／Serialize／Deserialize／Display。Debug 只印遮蔽字樣。
pub(crate) struct JudgmentApiKey(Vec<u8>);

impl JudgmentApiKey {
    /// 去掉單一結尾換行後，必須非空、單行，且整行符合 `[A-Za-z0-9._~+/=-]{16,512}`。
    pub(crate) fn parse(bytes: &[u8]) -> Option<Self> {
        // 與 sync-creds 一致：容許單一結尾 `\n` 或 `\r\n`；內部 CR 仍落入字元集檢查而被拒絕。
        let body = match bytes.strip_suffix(b"\n") {
            Some(rest) => rest.strip_suffix(b"\r").unwrap_or(rest),
            None => bytes,
        };
        if !(16..=512).contains(&body.len()) || !body.iter().copied().all(is_key_byte) {
            return None;
        }
        Some(Self(body.to_vec()))
    }

    /// 恰寫一行 `header = "Authorization: Bearer <key>"` 與結尾換行。
    pub(crate) fn write_curl_header(&self, out: &mut impl Write) -> io::Result<()> {
        out.write_all(b"header = \"Authorization: Bearer ")?;
        out.write_all(&self.0)?;
        out.write_all(b"\"\n")?;
        Ok(())
    }
}

impl fmt::Debug for JudgmentApiKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("JudgmentApiKey(<redacted>)")
    }
}

impl Drop for JudgmentApiKey {
    fn drop(&mut self) {
        super::hardening::zero_secret(&mut self.0);
    }
}

/// 每次重新開啟 host 唯讀來源，合格時以原子替換物化；不保存來源檔案描述元。
pub(crate) fn materialize_judgment_key(
    source_root: &Path,
    dest_root: &Path,
) -> io::Result<KeyState> {
    let source_directory = source_root.join("jev");
    let source_path = source_directory.join("key");
    if !is_real_directory(source_root)? || !is_real_directory(&source_directory)? {
        remove_materialized_key(dest_root)?;
        return Ok(KeyState::Missing);
    }
    let Some(source_bytes) = read_key_file(&source_directory, &source_path)? else {
        remove_materialized_key(dest_root)?;
        return Ok(KeyState::Missing);
    };

    let destination_dir = ensure_destination_directory(dest_root)?;
    let destination_path = destination_dir.join("key");
    if read_key_file(&destination_dir, &destination_path)?.as_deref()
        == Some(source_bytes.as_slice())
    {
        let metadata = fs::symlink_metadata(&destination_path)?;
        verify_root_owner(&destination_path, &metadata)?;
        set_file_mode(&destination_path, 0o400)?;
        return Ok(KeyState::Available);
    }

    write_materialized_key(&destination_path, &source_bytes)?;
    Ok(KeyState::Available)
}

/// 每次呼叫前重新讀取物化檔並驗證形狀；讀取錯誤一律 fail closed。
pub(crate) fn credential_ok(dest_root: &Path) -> bool {
    if !is_real_directory(dest_root).unwrap_or(false) {
        return false;
    }
    let directory = dest_root.join("jev");
    matches!(
        read_key_file(&directory, &directory.join("key")),
        Ok(Some(_))
    )
}

fn read_key_file(directory: &Path, path: &Path) -> io::Result<Option<Vec<u8>>> {
    if !is_real_directory(directory)? {
        return Ok(None);
    }
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => {}
        Ok(_) => return Ok(None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Ok(None),
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        #[cfg(unix)]
        Err(error) if error.raw_os_error() == Some(libc::ELOOP) => return Ok(None),
        Err(_) => return Ok(None),
    };
    if !file.metadata()?.is_file() {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    file.take(514).read_to_end(&mut bytes)?;
    if JudgmentApiKey::parse(&bytes).is_some() {
        Ok(Some(bytes))
    } else {
        Ok(None)
    }
}

fn is_real_directory(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(metadata.file_type().is_dir()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn ensure_destination_directory(dest_root: &Path) -> io::Result<PathBuf> {
    if !is_real_directory(dest_root)? {
        match fs::create_dir_all(dest_root) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    let root_metadata = fs::symlink_metadata(dest_root)?;
    if !root_metadata.file_type().is_dir() {
        return Err(invalid_destination());
    }
    verify_root_owner(dest_root, &root_metadata)?;
    set_directory_mode(dest_root, 0o700)?;

    let directory = dest_root.join("jev");
    if !is_real_directory(&directory)? {
        match fs::create_dir(&directory) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    let metadata = fs::symlink_metadata(&directory)?;
    if !metadata.file_type().is_dir() {
        return Err(invalid_destination());
    }
    verify_root_owner(&directory, &metadata)?;
    set_directory_mode(&directory, 0o700)?;
    Ok(directory)
}

fn remove_materialized_key(dest_root: &Path) -> io::Result<()> {
    if !is_real_directory(dest_root)? {
        return Ok(());
    }
    let directory = dest_root.join("jev");
    if !is_real_directory(&directory)? {
        return Ok(());
    }
    match fs::remove_file(directory.join("key")) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn write_materialized_key(destination: &Path, bytes: &[u8]) -> io::Result<()> {
    let directory = destination.parent().ok_or_else(invalid_destination)?;
    for _ in 0..32 {
        let sequence = TEMP_FILE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let temporary = directory.join(format!(".key-{}-{sequence}.tmp", std::process::id()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
        }
        let mut file = match options.open(&temporary) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        let result = (|| {
            file.write_all(bytes)?;
            file.sync_all()?;
            set_file_handle_mode(&file, 0o400)?;
            verify_root_owner(&temporary, &file.metadata()?)?;
            drop(file);
            #[cfg(not(unix))]
            match fs::remove_file(destination) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            fs::rename(&temporary, destination)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        return result;
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate a temporary credential file",
    ))
}

fn invalid_destination() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "invalid credential destination",
    )
}

/// 是否要驗 root:root 擁有者：只看有效 UID。root daemon 物化到任何設定的快取目錄都必須驗；
/// 非 root 行程不可能建立 root 擁有的檔案（同 UID 非 root 部署只檢查 mode），故不驗。
/// 路徑不參與判斷，避免非預設快取目錄繞過檢查。
pub(crate) fn should_verify_root_owner(effective_uid: u32, _path: &Path) -> bool {
    effective_uid == 0
}

fn verify_root_owner(path: &Path, metadata: &fs::Metadata) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let euid = crate::platform::unix::current_uid_gid().0;
        if should_verify_root_owner(euid, path) && (metadata.uid() != 0 || metadata.gid() != 0) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "credential path is not root-owned",
            ));
        }
    }
    let _ = (path, metadata);
    Ok(())
}

fn set_directory_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    }
    let _ = (path, mode);
    Ok(())
}

fn set_file_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    }
    let _ = (path, mode);
    Ok(())
}

fn set_file_handle_mode(file: &File, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(mode))?;
    }
    let _ = (file, mode);
    Ok(())
}

fn is_key_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-')
}

#[cfg(test)]
mod tests {
    use super::{materialize_judgment_key, should_verify_root_owner, JudgmentApiKey, KeyState};
    use std::fs;
    #[cfg(unix)]
    use std::path::Path;

    const SENTINEL: &str = "SENTINELabcdefgh1234";

    #[test]
    fn m6_a2_root_owner_check_depends_on_euid_not_path() {
        use std::path::Path;
        for path in [
            "/run/thala/cred",
            "/var/lib/custom-cache/cred",
            "relative/dir",
        ] {
            assert!(should_verify_root_owner(0, Path::new(path)), "{path}");
            assert!(!should_verify_root_owner(1000, Path::new(path)), "{path}");
        }
    }

    #[test]
    fn m5_wp14_key_debug_is_redacted() {
        let key = JudgmentApiKey::parse(SENTINEL.as_bytes()).expect("sentinel shape");
        let rendered = format!("{:?}", key);
        assert!(!rendered.contains(SENTINEL), "Debug 印出哨兵：{rendered}");
        assert_eq!(rendered, "JudgmentApiKey(<redacted>)");
    }

    #[test]
    fn m5_wp14_key_shape_rejects_bad_forms() {
        assert!(JudgmentApiKey::parse(b"").is_none());
        assert!(JudgmentApiKey::parse(b"\n").is_none());
        assert!(
            JudgmentApiKey::parse(b"abcdefghijklmno").is_none(),
            "15 chars"
        );
        assert!(
            JudgmentApiKey::parse(&vec![b'a'; 513]).is_none(),
            "513 chars"
        );

        assert!(
            JudgmentApiKey::parse(b"abcdefghij klmnop").is_none(),
            "space"
        );
        assert!(
            JudgmentApiKey::parse(b"abcdefghij\"klmnop").is_none(),
            "quote"
        );
        assert!(
            JudgmentApiKey::parse(b"abcdefghij\\klmnop").is_none(),
            "backslash"
        );
        assert!(
            JudgmentApiKey::parse(b"abcdefghij#klmnop").is_none(),
            "hash"
        );
        assert!(
            JudgmentApiKey::parse(b"abcdefghij;klmnop").is_none(),
            "semicolon"
        );
        assert!(
            JudgmentApiKey::parse(b"abcdefghijklmnop\nabcdefghijklmnop").is_none(),
            "two lines"
        );
        assert!(
            JudgmentApiKey::parse(b"abcdefghijklmnop\n\n").is_none(),
            "two trailing newlines"
        );
        assert!(
            JudgmentApiKey::parse(b"abcdefghijklmnop\r\n").is_some(),
            "single trailing crlf"
        );
        assert!(
            JudgmentApiKey::parse(b"abcdefghijklmnop\r\n\r\n").is_none(),
            "two trailing crlf"
        );
        assert!(
            JudgmentApiKey::parse(b"abcdefghijklmnop\n\r\n").is_none(),
            "lf then crlf"
        );
        assert!(
            JudgmentApiKey::parse(b"abcdefghijklmnop\r").is_none(),
            "bare trailing cr"
        );
        assert!(
            JudgmentApiKey::parse(b"abcdefghij\rklmnopqrs\r\n").is_none(),
            "inner cr"
        );
        assert!(JudgmentApiKey::parse(b"\r\n").is_none(), "crlf only");
        let mut non_ascii = b"abcdefghijklmnop".to_vec();
        non_ascii.push(0x80);
        assert!(JudgmentApiKey::parse(&non_ascii).is_none(), "non-ascii");

        let sixteen = b"Ab3._~+/=-xyz012";
        assert_eq!(sixteen.len(), 16);
        assert!(JudgmentApiKey::parse(sixteen).is_some(), "16 chars");
        let mut sixteen_newline = sixteen.to_vec();
        sixteen_newline.push(b'\n');
        assert!(
            JudgmentApiKey::parse(&sixteen_newline).is_some(),
            "single trailing newline"
        );

        let mut five_twelve = Vec::new();
        while five_twelve.len() < 512 {
            five_twelve.extend_from_slice(sixteen);
        }
        five_twelve.truncate(512);
        assert_eq!(five_twelve.len(), 512);
        assert!(
            five_twelve
                .iter()
                .all(|byte| is_allowed_key_byte_for_test(*byte)),
            "512-char fixture must stay inside the charset"
        );
        assert!(JudgmentApiKey::parse(&five_twelve).is_some(), "512 chars");
    }

    #[test]
    fn m5_wp14_key_curl_header_exact_line() {
        let key = JudgmentApiKey::parse(SENTINEL.as_bytes()).expect("sentinel shape");
        let mut out = Vec::new();
        key.write_curl_header(&mut out).expect("write");
        let expected = b"header = \"Authorization: Bearer SENTINELabcdefgh1234\"\n";
        assert_eq!(out, expected);
        assert_eq!(out.iter().filter(|byte| **byte == b'\n').count(), 1);
        assert!(out.ends_with(b"\n"));
    }

    #[test]
    fn m5_wp14_materialize_mode_and_hot_update() {
        let source = tempfile::tempdir().expect("source tempdir");
        let destination = tempfile::tempdir().expect("destination tempdir");
        let source_jev = source.path().join("jev");
        fs::create_dir(&source_jev).expect("source jev directory");
        let source_key = source_jev.join("key");
        let destination_key = destination.path().join("jev").join("key");

        fs::write(&source_key, SENTINEL).expect("valid source key");
        assert!(matches!(
            materialize_judgment_key(source.path(), destination.path()).expect("materialize"),
            KeyState::Available
        ));
        assert_eq!(
            fs::read(&destination_key).expect("materialized key"),
            SENTINEL.as_bytes()
        );
        #[cfg(unix)]
        {
            assert_eq!(mode(&destination_key), 0o400);
            assert_eq!(mode(destination.path().join("jev").as_path()), 0o700);
        }
        #[cfg(unix)]
        let original_inode = inode(&destination_key);

        assert!(matches!(
            materialize_judgment_key(source.path(), destination.path())
                .expect("unchanged materialize"),
            KeyState::Available
        ));
        #[cfg(unix)]
        assert_eq!(
            inode(&destination_key),
            original_inode,
            "unchanged source must not rewrite the destination"
        );

        fs::write(&source_key, b"invalid\"key-material").expect("invalid source key");
        assert!(matches!(
            materialize_judgment_key(source.path(), destination.path())
                .expect("invalid materialize"),
            KeyState::Missing
        ));
        assert!(
            !destination_key.exists(),
            "invalid source must remove the materialized key"
        );

        fs::write(&source_key, SENTINEL).expect("restored source key");
        assert!(matches!(
            materialize_judgment_key(source.path(), destination.path())
                .expect("restored materialize"),
            KeyState::Available
        ));
        assert_eq!(
            fs::read(&destination_key).expect("re-materialized key"),
            SENTINEL.as_bytes()
        );

        fs::remove_file(&source_key).expect("remove source key");
        assert!(matches!(
            materialize_judgment_key(source.path(), destination.path())
                .expect("missing materialize"),
            KeyState::Missing
        ));
        assert!(
            !destination_key.exists(),
            "missing source must remove the materialized key"
        );
    }

    #[cfg(unix)]
    #[test]
    fn m5_wp14_materialize_refuses_non_regular_source() {
        let source = tempfile::tempdir().expect("source tempdir");
        let destination = tempfile::tempdir().expect("destination tempdir");
        let source_jev = source.path().join("jev");
        fs::create_dir(&source_jev).expect("source jev directory");
        fs::create_dir(source_jev.join("key")).expect("key path as directory");

        assert!(matches!(
            materialize_judgment_key(source.path(), destination.path())
                .expect("non-regular source"),
            KeyState::Missing
        ));
        assert!(!destination.path().join("jev/key").exists());
    }

    #[cfg(unix)]
    #[test]
    fn m5_wp14_materialize_refuses_symlink() {
        use std::os::unix::fs::symlink;

        let source = tempfile::tempdir().expect("source tempdir");
        let destination = tempfile::tempdir().expect("destination tempdir");
        let source_jev = source.path().join("jev");
        fs::create_dir(&source_jev).expect("source jev directory");
        let outside_key = source.path().join("outside");
        fs::write(&outside_key, SENTINEL).expect("outside key");
        symlink(&outside_key, source_jev.join("key")).expect("source key symlink");

        assert!(matches!(
            materialize_judgment_key(source.path(), destination.path())
                .expect("symlink materialize"),
            KeyState::Missing
        ));
        assert!(!destination.path().join("jev/key").exists());
    }

    #[test]
    fn m5_wp14_credential_ok_reopens_and_validates_materialized_key() {
        let destination = tempfile::tempdir().expect("destination tempdir");
        let credentials = destination.path().join("jev");
        fs::create_dir(&credentials).expect("credential directory");
        let key = credentials.join("key");
        fs::write(&key, SENTINEL).expect("valid key");
        assert!(super::credential_ok(destination.path()));

        fs::write(&key, b"invalid\"key-material").expect("invalid key");
        assert!(!super::credential_ok(destination.path()));
        fs::write(&key, SENTINEL).expect("restored key");
        assert!(super::credential_ok(destination.path()));
    }

    /// F-JPV3 銜接：sync-creds 每種合法輸出（LF、CRLF、無結尾換行）都必須能被 daemon 物化。
    #[cfg(unix)]
    #[test]
    fn m5_jpv3_sync_creds_outputs_materialize_in_daemon() {
        use std::process::Command;

        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let cases: Vec<Vec<u8>> = vec![
            b"test_jev_key_1234567890".to_vec(),
            b"test_jev-key.~+/=0123456789\n".to_vec(),
            b"test_jev-key.~+/=0123456789\r\n".to_vec(),
            format!("{}\n", "x".repeat(512)).into_bytes(),
            format!("{}\r\n", "x".repeat(512)).into_bytes(),
        ];
        for key in cases {
            let temp = tempfile::tempdir().expect("tempdir");
            let host = temp.path().join("host");
            let source = temp.path().join("source");
            fs::create_dir_all(source.join("jev")).unwrap();
            fs::create_dir_all(temp.path().join("host/audit")).unwrap();
            fs::write(source.join("jev/key"), &key).unwrap();
            let out = Command::new("bash")
                .arg(root.join("scripts/container/thala-ctl"))
                .args(["sync-creds", "--harness", "jev"])
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", temp.path())
                .env("THALA_HOST_ROOT", &host)
                .env("THALA_CREDENTIAL_SOURCE", &source)
                .env("THALA_CONTAINER", "thala-ci-vendor-none")
                .env("THALA_HOST_DISK_PATHS", temp.path())
                .env("THALA_HOST_DISK_CRITICAL_GIB", "0")
                .env("THALA_HOST_DISK_HYSTERESIS_GIB", "0")
                .output()
                .expect("run thala-ctl");
            assert_eq!(out.status.code(), Some(0), "sync-creds 應接受 {key:?}");
            let delivered = host.join("creds");
            let destination = tempfile::tempdir().expect("destination");
            assert!(
                matches!(
                    materialize_judgment_key(&delivered, destination.path()).expect("materialize"),
                    KeyState::Available
                ),
                "daemon 必須接受 sync-creds 交付的 {key:?}"
            );
            assert!(super::credential_ok(destination.path()));
        }
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).expect("metadata").permissions().mode() & 0o777
    }

    #[cfg(unix)]
    fn inode(path: &Path) -> u64 {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(path).expect("metadata").ino()
    }

    fn is_allowed_key_byte_for_test(byte: u8) -> bool {
        byte.is_ascii_alphanumeric()
            || matches!(byte, b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-')
    }
}
