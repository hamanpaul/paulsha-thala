#[cfg(unix)]
mod ops_fixture {
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;
    use std::process::Output;

    use thala_domain::intervention::{
        candidate_intervention_kinds, CommandClassRecord, InterventionKind, OperatorActionRecord,
    };

    fn read_ops(root: &Path) -> Vec<OperatorActionRecord> {
        let path = root.join("host/audit/ops.jsonl");
        let Ok(contents) = fs::read_to_string(path) else {
            return Vec::new();
        };
        contents
            .lines()
            .map(|line| serde_json::from_str(line).expect("parse OperatorActionRecord"))
            .collect()
    }

    fn assert_sync_creds_ops(root: &Path, previous_count: usize) {
        let records = read_ops(root);
        assert_eq!(records.len(), previous_count + 1);

        let action = &records[previous_count];
        assert_eq!(action.command, "sync-creds");
        assert!(action.mutating);

        // §6.4 derives DataSupplement from command_map for sync-creds.
        let command_map = [CommandClassRecord {
            command: "sync-creds".to_owned(),
            flag_names: Vec::new(),
            kinds: BTreeSet::from([InterventionKind::DataSupplement]),
        }];
        assert_eq!(
            candidate_intervention_kinds(action, &command_map),
            BTreeSet::from([InterventionKind::DataSupplement])
        );
    }

    pub fn run_tracked(root: &Path, run: impl FnOnce() -> Output) -> Output {
        fs::create_dir_all(root.join("host/audit")).unwrap();
        let previous_count = read_ops(root).len();
        let output = run();
        assert_sync_creds_ops(root, previous_count);
        output
    }
}

#[cfg(unix)]
mod vertex_tests {

    use super::ops_fixture::run_tracked;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    /// F-VTX10 / m5-owner-31、40：拒絕所有非 JSON 會阻斷 express key；
    /// 放寬成任意非空字串則會交付損壞的 key。兩者都必須被本 fixture 抓到。
    #[test]
    fn s17c_vertex_sync_creds_accepts_express_api_key_shape_without_disclosure() {
        let temp = tempfile::tempdir().unwrap();
        let host = temp.path().join("host");
        let source = temp.path().join("source");
        fs::create_dir_all(source.join("pi")).unwrap();
        fs::create_dir_all(source.join(".pi")).unwrap();
        let key_src = source.join("pi/vertex-key");
        let alternate_src = source.join(".pi/vertex-key");
        let key_dest = host.join("creds/pi/vertex-key");
        let ctl = || {
            run_tracked(temp.path(), || {
                Command::new("bash")
                    .arg(repo_root().join("scripts/container/thala-ctl"))
                    .args(["sync-creds", "--harness", "pi-vertex"])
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
            })
        };

        // 合法 key 的上下界、字元集，以及一般文字檔的 LF / CRLF 結尾。
        // 全為離線合成資料；不使用真憑證、不連網、不執行 pi。
        let valid_keys = [
            "test_vertex_1234".to_owned(),
            "test_vertex-key.~+/=0123456789\n".to_owned(),
            format!("{}\r\n", "x".repeat(512)),
        ];
        for key in &valid_keys {
            fs::write(&key_src, key).unwrap();
            if key_dest.exists() {
                fs::set_permissions(&key_dest, fs::Permissions::from_mode(0o644)).unwrap();
            }
            let out = ctl();
            assert_eq!(
                out.status.code(),
                Some(0),
                "express key must be delivered: {}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(out.stdout.starts_with(b"OK"));
            assert_eq!(fs::read(&key_dest).unwrap(), key.as_bytes());
            assert_eq!(
                fs::metadata(&key_dest).unwrap().permissions().mode() & 0o777,
                0o600
            );
            for output in [&out.stdout, &out.stderr] {
                assert!(!String::from_utf8_lossy(output).contains(key.trim_end()));
            }
        }

        // 隱藏目錄來源與主來源採相同驗證，交付內容不被改寫。
        fs::remove_file(&key_src).unwrap();
        fs::write(&alternate_src, &valid_keys[1]).unwrap();
        let out = ctl();
        assert_eq!(out.status.code(), Some(0));
        assert_eq!(fs::read(&key_dest).unwrap(), valid_keys[1].as_bytes());
        assert_eq!(
            fs::metadata(&key_dest).unwrap().permissions().mode() & 0o777,
            0o600
        );
        for output in [&out.stdout, &out.stderr] {
            assert!(!String::from_utf8_lossy(output).contains(valid_keys[1].trim_end()));
        }
        fs::remove_file(&alternate_src).unwrap();

        let invalid_keys = [
            Vec::new(),
            b" \t\r\n".to_vec(),
            vec![b'x'; 15],
            vec![b'x'; 513],
            b"test_vertex_key_1234\nextra".to_vec(),
            b"test_vertex_key_1234\rextra".to_vec(),
            b"test_vertex_key_1234\0".to_vec(),
            b" test_vertex_key_1234".to_vec(),
            b"test_vertex_key_1234 ".to_vec(),
            b"test_vertex_key_1234:invalid".to_vec(),
            b"test_vertex_key_1234\xff".to_vec(),
            b"test_vertex_key_1234\n\n".to_vec(),
        ];
        for key in &invalid_keys {
            fs::write(&key_src, key).unwrap();
            // 拒絕不得覆蓋已交付憑證，也不得留下新目的檔。
            for existing in [true, false] {
                if !existing {
                    fs::remove_file(&key_dest).unwrap();
                }
                let out = ctl();
                assert_eq!(out.status.code(), Some(3));
                assert!(out.stdout.starts_with(b"REFUSED"));
                if existing {
                    assert_eq!(fs::read(&key_dest).unwrap(), valid_keys[1].as_bytes());
                } else {
                    assert!(!key_dest.exists());
                }
                // 不只合法 key，拒絕訊息也不得回顯輸入。
                if key.len() >= 15 {
                    for output in [&out.stdout, &out.stderr] {
                        assert!(!output.windows(15).any(|part| part == &key[..15]));
                    }
                }
            }
            fs::write(&key_dest, &valid_keys[1]).unwrap();
        }
    }

    #[test]
    fn s17c_vertex_sync_creds_requires_dedicated_service_account_shape() {
        let temp = tempfile::tempdir().unwrap();
        let host = temp.path().join("host");
        let source = temp.path().join("source");
        fs::create_dir_all(host.join("creds")).unwrap();
        fs::create_dir_all(source.join("pi")).unwrap();

        let ctl = |args: &[&str]| {
            run_tracked(temp.path(), || {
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
            })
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
        let fake_private_key = format!(
            "{}\\n{secret_fragment}\\n{}\\n",
            concat!("-----BEGIN ", "PRIVATE KEY-----"),
            concat!("-----END ", "PRIVATE KEY-----"),
        );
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
}

#[cfg(unix)]
mod copilot_tests {

    use super::ops_fixture::run_tracked;
    use std::fs;
    use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
    use std::path::Path;
    use std::process::{Command, Output};

    fn write(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) {
        let path = path.as_ref();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn run(root: &Path, args: &[&str]) -> Output {
        let bin = root.join("bin");
        if !bin.exists() {
            fs::create_dir(&bin).unwrap();
            // Only local filesystem tools are available; no network client or real AI CLI.
            for tool in [
                "awk", "bash", "basename", "cat", "chmod", "cp", "df", "dirname", "flock", "mkdir",
                "mktemp", "mv", "python3", "rm", "sed", "unlink",
            ] {
                symlink(Path::new("/usr/bin").join(tool), bin.join(tool)).unwrap();
            }
            let forbidden = bin.join("forbidden");
            write(
            &forbidden,
            b"#!/bin/bash\nprintf 'unexpected external command\\n' >> \"$EXTERNAL_CALLS\"\nexit 99\n",
        );
            fs::set_permissions(&forbidden, fs::Permissions::from_mode(0o700)).unwrap();
            for tool in ["gh", "copilot", "curl", "wget", "node", "nc", "ssh"] {
                symlink(&forbidden, bin.join(tool)).unwrap();
            }
            // The disk guard only probes the local container's presence.
            write(bin.join("docker"), b"#!/bin/bash\nexit 1\n");
            fs::set_permissions(bin.join("docker"), fs::Permissions::from_mode(0o700)).unwrap();
        }
        let output = run_tracked(root, || {
            Command::new("/bin/bash")
                .arg(
                    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container/thala-ctl"),
                )
                .args(args)
                .env_clear()
                .env("PATH", &bin)
                .env("HOME", root.join("home"))
                .env("XDG_CONFIG_HOME", root.join("home/.config"))
                .env("GH_CONFIG_DIR", root.join("home/.config/gh"))
                .env("TMPDIR", root)
                .env("EXTERNAL_CALLS", root.join("external-calls"))
                .env("THALA_HOST_ROOT", root.join("host"))
                .env("THALA_CREDENTIAL_SOURCE", root.join("source"))
                .env("THALA_CONTAINER", "thala-fixture-none")
                .env("THALA_HOST_DISK_PATHS", root)
                .env("THALA_HOST_DISK_CRITICAL_GIB", "0")
                .env("THALA_HOST_DISK_HYSTERESIS_GIB", "0")
                .output()
                .unwrap()
        });
        assert!(!root.join("external-calls").exists());
        // Neither sync-creds nor a login client may write credential logs.
        assert!(!root.join("host/logs").exists());
        assert!(!root.join("home/.copilot/logs").exists());
        output
    }

    fn verdict(output: &Output, code: i32, prefix: &[u8]) {
        // Do not include output or token bytes in assertion failures.
        assert_eq!(output.status.code(), Some(code));
        assert!(output.stdout.starts_with(prefix));
        assert!(output.stderr.is_empty());
    }

    fn no_secret(output: &Output, secret: &[u8]) {
        let token = secret.strip_suffix(b"\n").unwrap_or(secret);
        if token.iter().any(|byte| !byte.is_ascii_whitespace()) {
            for stream in [&output.stdout, &output.stderr] {
                assert!(!stream.windows(token.len()).any(|bytes| bytes == token));
            }
        }
    }

    // Historical fixture name retained; m5-owner-34 supersedes its PAT-prefix requirement.
    // Catches empty files and accidental shape checks on the owner's existing login.
    #[test]
    fn s17c_copilot_sync_creds_rejects_non_fine_grained_token_shape() {
        for token in [
            concat!("github_", "pat_", "fixture_01234567890123456789", "\n").as_bytes(),
            concat!("ghp", "_fixture_classic_0123456789", "").as_bytes(),
            concat!("gho", "_fixture_oauth_0123456789", "\n").as_bytes(),
            concat!("ghu", "_fixture_user_0123456789", "").as_bytes(),
            concat!("ghs", "_fixture_app_0123456789", "").as_bytes(),
            concat!("ghr", "_fixture_refresh_0123456789", "").as_bytes(),
            b"opaque.fixture-token+/=~_\r\n",
            b"fixture token with spaces",
            b"{\n  \"token\": \"fixture_login\",\n  \"scope\": \"owner_login\"\n}\n",
        ] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            write(root.join("source/copilot/token"), token);
            let output = run(root, &["sync-creds", "--harness", "copilot"]);
            no_secret(&output, token);
            verdict(&output, 0, b"OK ");
            let delivered = root.join("host/creds/copilot/token");
            assert!(fs::read(&delivered).unwrap() == token);
            assert_eq!(
                delivered.metadata().unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                delivered
                    .parent()
                    .unwrap()
                    .metadata()
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }
        {
            let token = b"";
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            write(root.join("source/copilot/token"), token);
            let output = run(root, &["sync-creds", "--harness", "copilot"]);
            no_secret(&output, token);
            verdict(&output, 3, b"REFUSED ");
            assert!(!root.join("host/creds/copilot/token").exists());
            // Validation must precede staging a credential in its destination directory.
            assert!(!root.join("host/creds/copilot").exists());
        }
    }

    // Catches default-list omissions, alternate-path mistakes, and directory replacement.
    #[test]
    fn copilot_sync_creds_whitelist_hot_update_and_remove() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let first = b"fixture_primary_token";
        let second = b"fixture_alternate_token\n";
        write(root.join("source/copilot/token"), first);
        write(root.join("source/.copilot/token"), second);
        for path in [
            "source/copilot/config.json",
            "source/copilot/hosts.yml",
            "source/.copilot/other-token",
            "source/.config/gh/hosts.yml",
            "home/.config/gh/hosts.yml",
            "home/.copilot/token",
        ] {
            write(root.join(path), b"fixture_unrelated_secret");
        }
        let output = run(root, &["sync-creds"]);
        no_secret(&output, first);
        no_secret(&output, second);
        no_secret(&output, b"fixture_unrelated_secret");
        verdict(&output, 0, b"OK ");
        let dir = root.join("host/creds/copilot");
        let inode = dir.metadata().unwrap().ino();
        assert!(fs::read(dir.join("token")).unwrap() == first);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        assert_eq!(fs::read_dir(root.join("host/creds")).unwrap().count(), 1);

        fs::remove_file(root.join("source/copilot/token")).unwrap();
        let output = run(root, &["sync-creds", "--harness", "copilot"]);
        no_secret(&output, second);
        verdict(&output, 0, b"OK ");
        assert!(fs::read(dir.join("token")).unwrap() == second);
        assert_eq!(dir.metadata().unwrap().ino(), inode);

        write(root.join("source/.copilot/token"), b"");
        let output = run(root, &["sync-creds", "--harness", "copilot"]);
        verdict(&output, 3, b"REFUSED ");
        assert!(fs::read(dir.join("token")).unwrap() == second);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);

        write(root.join("host/creds/pi/key"), b"keep_pi_credential");
        let output = run(root, &["sync-creds", "--remove", "copilot"]);
        verdict(&output, 0, b"OK ");
        assert!(!dir.join("token").exists());
        assert_eq!(dir.metadata().unwrap().ino(), inode);
        assert!(root.join("host/creds/pi/key").exists());
        verdict(
            &run(root, &["sync-creds", "--remove", "copilot"]),
            0,
            b"OK ",
        );
    }

    // Catches HOME/gh export fallbacks and symlinks that escape the source whitelist.
    #[test]
    fn copilot_sync_creds_missing_or_linked_source_is_refused_without_gh_export() {
        for relative in [None, Some("copilot/token"), Some(".copilot/token")] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let elsewhere = root.join("home/.config/gh/hosts.yml");
            write(&elsewhere, b"fixture_gh_login_secret");
            write(
                root.join("home/.copilot/token"),
                b"fixture_home_login_secret",
            );
            write(
                root.join("source/copilot/other-token"),
                b"fixture_wrong_name",
            );
            if let Some(relative) = relative {
                let link = root.join("source").join(relative);
                fs::create_dir_all(link.parent().unwrap()).unwrap();
                symlink(&elsewhere, link).unwrap();
            }
            let output = run(root, &["sync-creds", "--harness", "copilot"]);
            no_secret(&output, b"fixture_gh_login_secret");
            no_secret(&output, b"fixture_home_login_secret");
            verdict(&output, 3, b"REFUSED ");
            assert!(!root.join("host/creds/copilot/token").exists());
        }
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        write(
            root.join("home/.copilot/token"),
            b"fixture_directory_escape",
        );
        fs::create_dir(root.join("source")).unwrap();
        symlink(root.join("home/.copilot"), root.join("source/copilot")).unwrap();
        let output = run(root, &["sync-creds", "--harness", "copilot"]);
        verdict(&output, 3, b"REFUSED ");
        assert!(!root.join("host/creds/copilot/token").exists());
    }
}
