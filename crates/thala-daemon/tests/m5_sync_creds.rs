//! M5 憑證同步與形狀檢查整合測試（WP9：pi-vertex、WP11：copilot）。
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn s17c_vertex_sync_creds_requires_dedicated_service_account_shape() {
    let temp = tempfile::tempdir().unwrap();
    let host = temp.path().join("host");
    let source = temp.path().join("source");
    fs::create_dir_all(host.join("creds")).unwrap();
    fs::create_dir_all(source.join("pi")).unwrap();

    let ctl = |args: &[&str]| {
        Command::new("bash")
            .arg(repo_root().join("scripts/container/thala-ctl"))
            .args(args)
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
            .unwrap()
    };

    let creds = host.join("creds");
    let key_src = source.join("pi/vertex-key");
    let key_dest = creds.join("pi/vertex-key");

    // 1. 空檔 → REFUSED 且目的地無檔
    fs::write(&key_src, b"").unwrap();
    let out = ctl(&["sync-creds", "--harness", "pi-vertex"]);
    assert_eq!(
        out.status.code(),
        Some(3),
        "empty file must be refused with exit 3"
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.starts_with("REFUSED"),
        "expected REFUSED stdout, got: {stdout}"
    );
    assert!(!key_dest.exists(), "no file should be delivered on refusal");

    // 2. 非 JSON / 非 { 開頭內容 → REFUSED 且目的地無檔
    fs::write(&key_src, b"not-a-json-key").unwrap();
    let out = ctl(&["sync-creds", "--harness", "pi-vertex"]);
    assert_eq!(out.status.code(), Some(3));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.starts_with("REFUSED"),
        "expected REFUSED, got: {stdout}"
    );
    assert!(!key_dest.exists());

    // 3. 損壞的 JSON → REFUSED 且目的地無檔
    fs::write(&key_src, b"{\"type\": \"service_account\", broken").unwrap();
    let out = ctl(&["sync-creds", "--harness", "pi-vertex"]);
    assert_eq!(out.status.code(), Some(3));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.starts_with("REFUSED"),
        "expected REFUSED, got: {stdout}"
    );
    assert!(!key_dest.exists());

    // 4. authorized_user JSON（使用者 ADC） → REFUSED 且目的地無檔
    let adc_json = r#"{
  "type": "authorized_user",
  "client_id": "fake-client-id.apps.googleusercontent.com",
  "client_secret": "fake-client-secret",
  "refresh_token": "fake-refresh-token"
}"#;
    fs::write(&key_src, adc_json.as_bytes()).unwrap();
    let out = ctl(&["sync-creds", "--harness", "pi-vertex"]);
    assert_eq!(
        out.status.code(),
        Some(3),
        "authorized_user must be refused with exit 3"
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.starts_with("REFUSED"),
        "expected REFUSED stdout for authorized_user, got: {stdout}"
    );
    assert!(!key_dest.exists(), "authorized_user must not be delivered");

    // 5. service_account 但缺少必要欄位（例如缺少 private_key / project_id） → REFUSED 且目的地無檔
    let incomplete_sa_json = r#"{
  "type": "service_account",
  "client_email": "sa@proj.iam.gserviceaccount.com"
}"#;
    fs::write(&key_src, incomplete_sa_json.as_bytes()).unwrap();
    let out = ctl(&["sync-creds", "--harness", "pi-vertex"]);
    assert_eq!(out.status.code(), Some(3));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.starts_with("REFUSED"),
        "expected REFUSED, got: {stdout}"
    );
    assert!(!key_dest.exists());

    // 6. 合格 service_account JSON → OK 且目的地 0600，且輸出不含 private_key 內容
    let secret_fragment = "MIIEvgIBADANBgkqhkiG9w0BAQEFAASCBKgwggSkAgEAAoIBAQC";
    let fake_private_key =
        format!("-----BEGIN PRIVATE KEY-----\\n{secret_fragment}\\n-----END PRIVATE KEY-----\\n");
    let valid_sa_json = format!(
        r#"{{
  "type": "service_account",
  "project_id": "test-vertex-project-42",
  "private_key_id": "deadbeef12345678",
  "private_key": "{fake_private_key}",
  "client_email": "vertex-sa@test-vertex-project-42.iam.gserviceaccount.com",
  "client_id": "109876543210987654321",
  "auth_uri": "https://accounts.google.com/o/oauth2/auth",
  "token_uri": "https://oauth2.googleapis.com/token"
}}"#
    );
    fs::write(&key_src, valid_sa_json.as_bytes()).unwrap();

    let out = ctl(&["sync-creds", "--harness", "pi-vertex"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "valid service account must succeed: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stdout.starts_with("OK"),
        "expected OK stdout, got: {stdout}"
    );
    assert!(key_dest.is_file(), "delivered key must exist");
    assert_eq!(
        fs::metadata(&key_dest).unwrap().permissions().mode() & 0o777,
        0o600,
        "delivered file mode must be 0600"
    );
    assert_eq!(
        fs::read(&key_dest).unwrap(),
        valid_sa_json.as_bytes(),
        "delivered content must match source"
    );

    // 檢查 stdout 與 stderr 絕不含 private_key 內容
    assert!(
        !stdout.contains(secret_fragment),
        "stdout must never leak private_key content"
    );
    assert!(
        !stderr.contains(secret_fragment),
        "stderr must never leak private_key content"
    );

    // 7. --remove pi-vertex 移除交付檔案
    let out = ctl(&["sync-creds", "--remove", "pi-vertex"]);
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.starts_with("OK"), "expected OK on remove: {stdout}");
    assert!(!key_dest.exists(), "key must be removed after --remove");

    // 8. 驗證 alternate 路徑 (.pi/vertex-key) 也能支援
    fs::remove_file(&key_src).unwrap();
    let alt_key_src = source.join(".pi/vertex-key");
    fs::create_dir_all(source.join(".pi")).unwrap();
    fs::write(&alt_key_src, valid_sa_json.as_bytes()).unwrap();

    let out = ctl(&["sync-creds", "--harness", "pi-vertex"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(key_dest.is_file());
    assert_eq!(
        fs::metadata(&key_dest).unwrap().permissions().mode() & 0o777,
        0o600
    );

    // 9. 不得影響既有 pi/key 與 pi/workspace-id
    fs::write(source.join("pi/key"), b"anthropic-api-key").unwrap();
    fs::write(source.join("pi/workspace-id"), b"anthropic-ws-id").unwrap();
    let out = ctl(&["sync-creds", "--harness", "pi"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        fs::read(creds.join("pi/key")).unwrap(),
        b"anthropic-api-key"
    );
    assert_eq!(
        fs::read(creds.join("pi/workspace-id")).unwrap(),
        b"anthropic-ws-id"
    );
    // pi-vertex 仍然完好
    assert!(key_dest.is_file());

    // 移除 pi-vertex 不影響 pi/key 和 pi/workspace-id
    let out = ctl(&["sync-creds", "--remove", "pi-vertex"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(!key_dest.exists());
    assert!(creds.join("pi/key").exists());
    assert!(creds.join("pi/workspace-id").exists());
}
