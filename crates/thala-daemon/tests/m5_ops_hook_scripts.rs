//! Host bash fixtures for thala-ctl ops hook (WP5-10, F-AUD1 and F-AUD5).
//! Docker is a PATH stub; nothing calls a real Docker daemon.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

use sha2::{Digest, Sha256};
use thala_domain::intervention::OperatorActionRecord;

const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

const DOCKER_STUB: &str = r#"#!/usr/bin/env bash
printf '%s\n' "$*" >> "${DOCKER_LOG:?}"
sub="${1:-}"
shift || true
case "$sub" in
  inspect)
    printf '%s\n' "true"
    exit 0
    ;;
  exec)
    exit 0
    ;;
  run)
    exit 0
    ;;
  info)
    printf '%s\n' /var/lib/docker
    exit 0
    ;;
  system)
    printf '%s\n' "TYPE TOTAL"
    exit 0
    ;;
  *)
    exit 0
    ;;
esac
"#;

struct TestEnv {
    _dir: tempfile::TempDir,
    host_root: PathBuf,
    docker_log: PathBuf,
    ctl_path: PathBuf,
    bin_dir: PathBuf,
}

impl TestEnv {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let bin_dir = dir.path().join("bin");
        fs::create_dir_all(&bin_dir).expect("create bin dir");
        let docker_stub = bin_dir.join("docker");
        fs::write(&docker_stub, DOCKER_STUB).expect("write docker stub");
        fs::set_permissions(&docker_stub, fs::Permissions::from_mode(0o755))
            .expect("chmod docker stub");

        let host_root = dir.path().join("host");
        fs::create_dir_all(&host_root).expect("create host dir");

        let docker_log = dir.path().join("docker.log");
        let ctl_path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container/thala-ctl");

        Self {
            _dir: dir,
            host_root,
            docker_log,
            ctl_path,
            bin_dir,
        }
    }

    fn run_ctl(&self, args: &[&str], stdin_data: Option<&[u8]>) -> (i32, String, String) {
        use std::io::Write;
        use std::process::Stdio;

        let mut cmd = Command::new("bash");
        cmd.arg("-c")
            .arg(
                r#"thala_disk_free_bytes() { printf '%s\n' "100000000000"; }
export -f thala_disk_free_bytes
exec "$THALA_TEST_CTL" "$@"
"#,
            )
            .arg("thala-ctl")
            .args(args)
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", self.bin_dir.display()))
            .env("THALA_TEST_CTL", &self.ctl_path)
            .env("THALA_HOST_ROOT", &self.host_root)
            .env("THALA_IMAGE", "thala-test:local")
            .env("THALA_CONTAINER", "thala-runtime")
            .env("THALA_HOST_ROOT_FSTYPE", "ext4")
            .env("THALA_HOST_DISK_PATHS", "/var/lib/docker")
            .env("THALA_HOST_DISK_CRITICAL_GIB", "100")
            .env("THALA_HOST_DISK_HYSTERESIS_GIB", "20")
            .env("DOCKER_LOG", &self.docker_log);

        if stdin_data.is_some() {
            cmd.stdin(Stdio::piped());
        } else {
            cmd.stdin(Stdio::null());
        }
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());

        let mut child = cmd.spawn().expect("spawn thala-ctl");
        if let Some(data) = stdin_data {
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(data).expect("write stdin");
            }
        }
        let output = child.wait_with_output().expect("wait thala-ctl");
        let code = output.status.code().unwrap_or(99);
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        (code, stdout, stderr)
    }

    fn ops_log_path(&self) -> PathBuf {
        self.host_root.join("audit").join("ops.jsonl")
    }

    fn read_ops_records(&self) -> Vec<OperatorActionRecord> {
        let path = self.ops_log_path();
        if !path.exists() {
            return Vec::new();
        }
        let text = fs::read_to_string(&path).expect("read ops.jsonl");
        let mut records = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let record: OperatorActionRecord =
                serde_json::from_str(line).expect("parse OperatorActionRecord");
            records.push(record);
        }
        records
    }
}

/// 驗證單一記錄的 hash 是否符合定義：sha256(prev_hash + "\n" + 不含 hash 欄的 JSON 行文字)
fn verify_hash(record: &OperatorActionRecord, raw_line: &str) {
    let mut val: serde_json::Value = serde_json::from_str(raw_line).expect("parse line to Value");
    let obj = val.as_object_mut().expect("must be JSON object");
    let hash_in_json = obj.remove("hash").expect("must contain hash");
    assert_eq!(hash_in_json.as_str().unwrap(), record.hash);

    let json_without_hash = serde_json::to_string(&obj).expect("serialize without hash");
    let input = format!("{}\n{}", record.prev_hash, json_without_hash);
    let expected_hash = format!("{:x}", Sha256::digest(input.as_bytes()));
    assert_eq!(
        record.hash, expected_hash,
        "hash does not match definition: sha256(prev_hash + \"\\n\" + json_without_hash)"
    );
}

struct MutatingCase<'a> {
    args: &'a [&'a str],
    expected_claim: Option<&'a str>,
    expected_declared_purpose: Option<&'a str>,
    calls_docker_exec: bool,
}

#[test]
fn m5_aud1_ops_log_appended_for_mutating_commands_stub() {
    let env = TestEnv::new();

    // 1. 變更型子命令各一 -> 應各追加一行至 ops.jsonl
    let mutating_cases = [
        MutatingCase {
            args: &["up"],
            expected_claim: None,
            expected_declared_purpose: None,
            calls_docker_exec: false,
        },
        MutatingCase {
            args: &["exec", "submit", "--claim", "claim-1"],
            expected_claim: Some("claim-1"),
            expected_declared_purpose: None,
            calls_docker_exec: true,
        },
        MutatingCase {
            args: &[
                "exec",
                "decide",
                "--claim",
                "claim-1",
                "--question",
                "0",
                "--answer",
                "/tmp/ans.json",
            ],
            expected_claim: Some("claim-1"),
            expected_declared_purpose: None,
            calls_docker_exec: true,
        },
        MutatingCase {
            args: &["exec", "cancel", "--claim", "claim-1"],
            expected_claim: Some("claim-1"),
            expected_declared_purpose: None,
            calls_docker_exec: true,
        },
        MutatingCase {
            args: &["exec", "report", "--finalize"],
            expected_claim: None,
            expected_declared_purpose: None,
            calls_docker_exec: true,
        },
        MutatingCase {
            args: &[
                "advance-target",
                "--branch",
                "m5-inject",
                "--commit",
                "1111111111111111111111111111111111111111",
            ],
            expected_claim: None,
            expected_declared_purpose: Some("c7_injection"),
            calls_docker_exec: false,
        },
        // exec-root 變更型命令在 ops hook 階段即記錄 declared_purpose
        MutatingCase {
            args: &["exec-root", "m5", "gc-readback"],
            expected_claim: None,
            expected_declared_purpose: Some("gc_readback"),
            calls_docker_exec: false,
        },
        MutatingCase {
            args: &["exec-root", "m5", "uid-probe"],
            expected_claim: None,
            expected_declared_purpose: Some("uid_probe"),
            calls_docker_exec: false,
        },
        // 白名單內的 exec-root 實際呼叫 docker exec 帶入 THALA_OP_ID
        MutatingCase {
            args: &["exec-root", "admin", "init-layout", "--repair"],
            expected_claim: None,
            expected_declared_purpose: None,
            calls_docker_exec: true,
        },
    ];

    for (i, case) in mutating_cases.iter().enumerate() {
        env.run_ctl(case.args, None);
        let records = env.read_ops_records();
        assert_eq!(
            records.len(),
            i + 1,
            "Expected {} records after running {:?}",
            i + 1,
            case.args
        );

        let rec = &records[i];
        assert!(rec.mutating, "Mutating command must have mutating=true");
        assert_eq!(
            rec.claim.as_deref(),
            case.expected_claim,
            "Claim mismatch for {:?}",
            case.args
        );
        assert_eq!(
            rec.declared_purpose.as_deref(),
            case.expected_declared_purpose,
            "Declared purpose mismatch for {:?}",
            case.args
        );

        // 檢查 hash 鏈
        if i == 0 {
            assert_eq!(
                rec.prev_hash, GENESIS_HASH,
                "First record must have GENESIS_HASH as prev_hash"
            );
        } else {
            assert_eq!(
                rec.prev_hash,
                records[i - 1].hash,
                "Record {} prev_hash must match record {} hash",
                i,
                i - 1
            );
        }

        // 讀出原始該行檢查 hash 計算
        let raw_text = fs::read_to_string(env.ops_log_path()).expect("read ops.jsonl");
        let raw_lines: Vec<&str> = raw_text.lines().collect();
        verify_hash(rec, raw_lines[i]);

        // 若是 exec 類命令，docker.log 中應帶有 -e THALA_OP_ID=<rec.op_id>
        if case.calls_docker_exec {
            let docker_log = fs::read_to_string(&env.docker_log).unwrap_or_default();
            let expected_env = format!("-e THALA_OP_ID={}", rec.op_id);
            assert!(
                docker_log.contains(&expected_env),
                "Docker log must contain {} when running {:?}",
                expected_env,
                case.args
            );
        }
    }

    // 2. 唯讀子命令 -> 0 行追加
    let ro_env = TestEnv::new();
    let readonly_cases: &[&[&str]] = &[
        &["help"],
        &["health"],
        &["logs"],
        &["doctor"],
        &["exec", "status"],
        &["exec", "inspect", "--claim", "claim-1", "job@1"],
        &["exec", "events"],
        &["exec", "report"],
        &["exec", "trial", "lane", "status"],
        &["exec", "trial", "preflight"],
        &["m5", "watch"],
        &["m5", "preflight"],
        &["m5", "egress-capture", "status"],
    ];

    for ro_args in readonly_cases {
        ro_env.run_ctl(ro_args, None);
        let records = ro_env.read_ops_records();
        assert_eq!(
            records.len(),
            0,
            "Read-only command {:?} must not append to ops.jsonl",
            ro_args
        );
    }
}

#[test]
fn m5_aud5_ops_log_records_no_flag_values_or_stdin_stub() {
    let env = TestEnv::new();

    let secret_val = "secret_value_123_xyz";
    let secret_pwd = "super_secret_pwd_456_abc";
    let secret_token = "bearer_token_xyz_987";
    let secret_stdin = "stdin_super_secret_data_42";

    let args = &[
        "exec",
        "submit",
        "--claim",
        "claim-safe",
        "--secret-token",
        secret_val,
        "--password",
        secret_pwd,
        "--auth-token",
        secret_token,
    ];

    env.run_ctl(args, Some(format!("{}\n", secret_stdin).as_bytes()));

    let raw_content = fs::read_to_string(env.ops_log_path()).unwrap_or_default();

    // 絕不記旗標值、不記 stdin
    assert!(
        !raw_content.contains(secret_val),
        "ops.jsonl must not contain secret flag value"
    );
    assert!(
        !raw_content.contains(secret_pwd),
        "ops.jsonl must not contain secret flag value"
    );
    assert!(
        !raw_content.contains(secret_token),
        "ops.jsonl must not contain secret flag value"
    );
    assert!(
        !raw_content.contains(secret_stdin),
        "ops.jsonl must not contain stdin content"
    );

    // 檢查欄位正確性
    let records = env.read_ops_records();
    assert_eq!(records.len(), 1);
    let rec = &records[0];
    assert_eq!(rec.claim.as_deref(), Some("claim-safe"));
    assert!(rec.flag_names.contains(&"--claim".to_owned()));
    assert!(rec.flag_names.contains(&"--secret-token".to_owned()));
    assert!(rec.flag_names.contains(&"--password".to_owned()));
    assert!(rec.flag_names.contains(&"--auth-token".to_owned()));
}

#[test]
fn m5_aud1_ops_log_write_failure_fails_closed() {
    let env = TestEnv::new();
    let audit_dir = env.host_root.join("audit");
    fs::create_dir_all(&audit_dir).expect("create audit dir");
    // 將 audit 目錄設為唯讀 0555，禁止寫入 ops.jsonl
    fs::set_permissions(&audit_dir, fs::Permissions::from_mode(0o555)).expect("chmod audit dir");

    let (code, stdout, _stderr) = env.run_ctl(&["up"], None);
    assert_ne!(
        code, 0,
        "Mutating command must fail when ops log cannot be written"
    );
    assert!(
        stdout.contains("FAILED"),
        "Stdout should contain FAILED when ops hook fails: {}",
        stdout
    );
}
