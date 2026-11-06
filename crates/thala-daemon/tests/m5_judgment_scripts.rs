#![cfg(unix)]

// F-JPV3（腳本半邊）：`thala-ctl sync-creds --harness jev` 的單檔交付與離線形狀檢查。
// 全部使用 tempfile 暫存目錄與合成金鑰；不讀寫真實 $HOME、不讀 host 環境檔、不連網。

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn ctl(temp: &Path, host: &Path, source: &Path, args: &[&str]) -> Output {
    fs::create_dir_all(temp.join("host/audit")).unwrap();
    Command::new("bash")
        .arg(repo_root().join("scripts/container/thala-ctl"))
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", temp)
        .env("THALA_HOST_ROOT", host)
        .env("THALA_CREDENTIAL_SOURCE", source)
        .env("THALA_CONTAINER", "thala-ci-vendor-none")
        .env("THALA_HOST_DISK_PATHS", temp)
        .env("THALA_HOST_DISK_CRITICAL_GIB", "0")
        .env("THALA_HOST_DISK_HYSTERESIS_GIB", "0")
        .output()
        .unwrap()
}

fn assert_no_key_echo(output: &Output, key: &[u8]) {
    // 拒絕訊息與成功訊息都不得回顯金鑰內容（取前 15 bytes 作為指紋）。
    if key.len() < 15 {
        return;
    }
    for stream in [&output.stdout, &output.stderr] {
        assert!(
            !stream.windows(15).any(|part| part == &key[..15]),
            "output echoed key material"
        );
    }
}

#[test]
fn m5_jpv3_sync_creds_jev_shape_check_and_hot_update() {
    let temp = tempfile::tempdir().unwrap();
    let host = temp.path().join("host");
    let source = temp.path().join("source");
    fs::create_dir_all(source.join("jev")).unwrap();
    fs::create_dir_all(source.join(".jev")).unwrap();
    let key_src = source.join("jev/key");
    let alternate_src = source.join(".jev/key");
    let key_dest = host.join("creds/jev/key");
    let dest_dir = host.join("creds/jev");

    let run = |args: &[&str]| ctl(temp.path(), &host, &source, args);
    let sync = || run(&["sync-creds", "--harness", "jev"]);

    // 合格形狀：單行（含 LF 或 CRLF 結尾）、16～512 字元、僅 [A-Za-z0-9._~+/=-]。
    // 全為合成資料。
    let valid_keys: Vec<Vec<u8>> = vec![
        b"test_jev_key_1234567890".to_vec(),
        b"test_jev-key.~+/=0123456789\n".to_vec(),
        b"test_jev-key.~+/=0123456789\r\n".to_vec(),
        format!("{}\n", "x".repeat(512)).into_bytes(),
    ];

    // 合法交付：0600、內容逐位元組相同、輸出不回顯金鑰。
    for key in &valid_keys {
        fs::write(&key_src, key).unwrap();
        let out = sync();
        assert_eq!(
            out.status.code(),
            Some(0),
            "valid jev key must be delivered: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.stdout.starts_with(b"OK"));
        assert_eq!(fs::read(&key_dest).unwrap(), *key);
        assert_eq!(
            fs::metadata(&key_dest).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_no_key_echo(&out, key);
    }

    // 隱藏目錄來源（`.jev/key`）與主來源採相同驗證與交付。
    let hot_key = valid_keys[0].clone();
    fs::remove_file(&key_src).unwrap();
    fs::write(&alternate_src, &hot_key).unwrap();
    let out = sync();
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(fs::read(&key_dest).unwrap(), hot_key);
    fs::remove_file(&alternate_src).unwrap();
    fs::write(&key_src, &hot_key).unwrap();

    // 被掛載父目錄的 inode 在交付前後必須相同（不替換父目錄）。
    let dir_ino = fs::metadata(&dest_dir).unwrap().ino();
    fs::write(&key_src, &valid_keys[1]).unwrap();
    assert_eq!(sync().status.code(), Some(0));
    assert_eq!(fs::metadata(&dest_dir).unwrap().ino(), dir_ino);

    // 壞形狀：拒絕、不覆蓋既有已交付金鑰、不留新目的檔，且不回顯輸入。
    let invalid_keys: Vec<Vec<u8>> = vec![
        Vec::new(),
        b"\n".to_vec(),
        b"   \t \n".to_vec(),
        b"test_jev_key_1234\nextra_line_here".to_vec(),
        b"test_jev_key_1234567890\n\n".to_vec(),
        b"test_jev_key_1234\rextra_line_12".to_vec(),
        b"test_jev key 1234567890".to_vec(),
        b" test_jev_key_1234567890".to_vec(),
        b"test_jev_key\x01_1234567890".to_vec(),
        b"test_jev_key\x7f_1234567890".to_vec(),
        b"test_jev_key_1234\xff".to_vec(),
        b"test_jev_key_1234\0".to_vec(),
        b"short_1234".to_vec(),
        vec![b'x'; 15],
        vec![b'x'; 513],
        b"test_jev_key\"1234567890".to_vec(),
        b"test_jev_key\\1234567890".to_vec(),
        b"test_jev_key#1234567890".to_vec(),
        b"test_jev_key;1234567890".to_vec(),
        b"test_jev_key:1234567890".to_vec(),
        b"test_jev_key$1234567890".to_vec(),
    ];
    let good = valid_keys[1].clone();
    for key in &invalid_keys {
        fs::write(&key_src, key).unwrap();
        for existing in [true, false] {
            if existing {
                fs::write(&key_dest, &good).unwrap();
                fs::set_permissions(&key_dest, fs::Permissions::from_mode(0o600)).unwrap();
            } else {
                let _ = fs::remove_file(&key_dest);
            }
            let out = sync();
            assert_eq!(
                out.status.code(),
                Some(3),
                "malformed jev key must be refused: {key:?}"
            );
            assert!(out.stdout.starts_with(b"REFUSED"));
            if existing {
                assert_eq!(fs::read(&key_dest).unwrap(), good);
            } else {
                assert!(
                    !key_dest.exists(),
                    "refused key must not create destination"
                );
            }
            assert_no_key_echo(&out, key);
        }
        assert_eq!(fs::metadata(&dest_dir).unwrap().ino(), dir_ino);
    }

    // 來源完全不存在：明確指定 jev 時拒絕，不得默默回報成功。
    fs::remove_file(&key_src).unwrap();
    let _ = fs::remove_file(&key_dest);
    let out = sync();
    assert_eq!(out.status.code(), Some(3));
    assert!(out.stdout.starts_with(b"REFUSED"));
    assert!(!key_dest.exists());

    // 撤銷：--remove jev 以 unlink 移除交付檔，之後不再存在。
    fs::write(&key_src, &good).unwrap();
    assert_eq!(sync().status.code(), Some(0));
    assert!(key_dest.exists());
    let out = run(&["sync-creds", "--remove", "jev"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.starts_with(b"OK"));
    assert!(!key_dest.exists());
    assert_eq!(fs::metadata(&dest_dir).unwrap().ino(), dir_ino);
}
