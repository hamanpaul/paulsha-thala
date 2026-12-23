//! Host bash fixtures for thala-ctl ops hook (WP5-10, F-AUD1 and F-AUD5).
//! Docker is a PATH stub; nothing calls a real Docker daemon.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

use sha2::{Digest, Sha256};
use thala_domain::intervention::{
    candidate_intervention_kinds, classify_operator_action, CommandClassRecord, InterventionKind,
    OperatorActionClassKind, OperatorActionRecord, OperatorAuditVerdict, OpsChainReceipt,
};

const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

const DOCKER_STUB: &str = r#"#!/usr/bin/env bash
printf '%s\n' "$*" >> "${DOCKER_LOG:?}"
sub="${1:-}"
shift || true
case "$sub" in
  inspect)
    if [[ "${DOCKER_INSPECT_RC:-0}" != "0" ]]; then
      exit "$DOCKER_INSPECT_RC"
    fi
    # A-02：簽收前的 host root 核對（inspect Mounts）。預設回報掛載來源等於目前 host root。
    if [[ " $* " == *"Mounts"* ]]; then
      if [[ "${DOCKER_MOUNT_RC:-0}" != "0" ]]; then
        exit "$DOCKER_MOUNT_RC"
      fi
      printf '%s\n' "${DOCKER_MOUNT_SRC-${THALA_HOST_ROOT}/config}"
      exit 0
    fi
    if [[ -n "${DOCKER_CONTAINER_RUNNING:-}" ]]; then
      printf '%s\n' "$DOCKER_CONTAINER_RUNNING"
    elif [[ -f "${DOCKER_EXEC_RC_FILE:-}.running" ]]; then
      cat "${DOCKER_EXEC_RC_FILE}.running"
    else
      printf '%s\n' "true"
    fi
    exit 0
    ;;
  ps)
    if [[ "${DOCKER_PS_RC:-0}" != "0" ]]; then
      exit "$DOCKER_PS_RC"
    fi
    if [[ "${DOCKER_CONTAINER_PRESENT:-true}" == "true" ]]; then
      printf '%s\n' "thala-runtime"
    fi
    exit 0
    ;;
  exec)
    # Capture only audit import or envelope status/resume stdin. Docker requires -i to forward it.
    if [[ -n "${DOCKER_STDIN_CAPTURE:-}" ]] && {
      [[ " $* " == *" intervene "* && " $* " == *" unclassified "* ]] \
        || [[ " $* " == *" trial "* && " $* " == *" envelope "* \
          && ( " $* " == *" status "* || " $* " == *" resume "* ) ]];
    }; then
      if [[ " $* " == *" -i "* ]]; then
        cat > "$DOCKER_STDIN_CAPTURE"
      else
        : > "$DOCKER_STDIN_CAPTURE"
      fi
    fi
    # WP5-11：測試用 docker exec 結束碼。檔案不存在則回報容器內成功（exit 100）。
    # `hold N` 每次都回 N；否則逐行消耗一個結束碼。
    # 100＝thala_ctl_exec_user 視為容器內成功、103＝簽收 head 不符（須帶拒絕文案）、1＝docker／容器失敗。
    rc=100
    rc_file="${DOCKER_EXEC_RC_FILE:-}"
    if [[ -n "$rc_file" && -f "$rc_file" ]]; then
      line="$(head -n 1 -- "$rc_file" 2>/dev/null || true)"
      case "$line" in
        hold\ *)
          rc="${line#hold }"
          ;;
        "")
          rc=100
          ;;
        *)
          tail -n +2 -- "$rc_file" > "${rc_file}.next"
          mv -f -- "${rc_file}.next" "$rc_file"
          rc="$line"
          ;;
      esac
    fi
    # 能力握手：rc 100 才印 token。DOCKER_CAPABILITY_TOKEN=omit 表示 exit 0 但沒有 token。
    cap=0
    if [[ " $* " == *" --capabilities "* ]]; then
      cap=1
    fi
    if [[ "$cap" -eq 1 && "$rc" == "100" ]]; then
      token="${DOCKER_CAPABILITY_TOKEN-ops-receipt/v1}"
      if [[ "$token" != "omit" ]]; then
        printf '%s\n' "$token"
      fi
    elif [[ "$rc" == "103" ]]; then
      printf '%s\n' 'ops receipt 簽收被拒（REFUSED）'
    fi
    if [[ "$rc" == "102" && "${DOCKER_CLI_PARSE_ERROR:-}" == "true" ]]; then
      printf '%s\n' '參數格式錯誤' >&2
    fi
    # 退出 1 模擬容器停機；104 是存活容器內的 store 失敗，兩者不可混為一談。
    if [[ -n "$rc_file" ]]; then
      if [[ "$rc" == "1" ]]; then
        printf '%s\n' false > "${rc_file}.running"
      else
        printf '%s\n' true > "${rc_file}.running"
      fi
    fi
    exit "$rc"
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
    docker_exec_rc: PathBuf,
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
        let docker_exec_rc = dir.path().join("docker-exec-rc");
        let ctl_path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container/thala-ctl");

        Self {
            _dir: dir,
            host_root,
            docker_log,
            docker_exec_rc,
            ctl_path,
            bin_dir,
        }
    }

    fn set_docker_exec_rc(&self, body: &str) {
        fs::write(&self.docker_exec_rc, body).expect("write docker exec rc");
        let _ = fs::remove_file(self.docker_exec_rc.with_extension("running"));
    }

    fn docker_log(&self) -> String {
        fs::read_to_string(&self.docker_log).unwrap_or_default()
    }

    fn pending_path(&self) -> PathBuf {
        self.host_root.join("audit").join("ops.pending")
    }

    fn run_ctl(&self, args: &[&str], stdin_data: Option<&[u8]>) -> (i32, String, String) {
        self.run_ctl_with_env(args, stdin_data, &[])
    }

    fn run_ctl_with_env(
        &self,
        args: &[&str],
        stdin_data: Option<&[u8]>,
        extra_env: &[(&str, &str)],
    ) -> (i32, String, String) {
        self.run_ctl_with_env_timeout(args, stdin_data, extra_env, None)
    }

    fn run_ctl_with_timeout(&self, args: &[&str], timeout_secs: u64) -> (i32, String, String) {
        self.run_ctl_with_env_timeout(args, None, &[], Some(timeout_secs))
    }

    /// 時限為 `timeout_secs`；`stop_file` 一出現就以 TERM 結束 ctl（輪詢在測試端，不改腳本）。
    fn run_ctl_until_file(
        &self,
        args: &[&str],
        timeout_secs: u64,
        stop_file: &std::path::Path,
    ) -> (i32, String, String) {
        self.run_ctl_inner(args, None, &[], Some(timeout_secs), Some(stop_file))
    }

    fn run_ctl_with_env_timeout(
        &self,
        args: &[&str],
        stdin_data: Option<&[u8]>,
        extra_env: &[(&str, &str)],
        timeout_secs: Option<u64>,
    ) -> (i32, String, String) {
        self.run_ctl_inner(args, stdin_data, extra_env, timeout_secs, None)
    }

    fn run_ctl_inner(
        &self,
        args: &[&str],
        stdin_data: Option<&[u8]>,
        extra_env: &[(&str, &str)],
        timeout_secs: Option<u64>,
        stop_file: Option<&std::path::Path>,
    ) -> (i32, String, String) {
        use std::io::Write;
        use std::process::Stdio;

        let mut cmd = if let Some(timeout_secs) = timeout_secs {
            let mut cmd = Command::new("timeout");
            cmd.args(["--signal=TERM", &timeout_secs.to_string(), "bash"]);
            cmd
        } else {
            Command::new("bash")
        };
        cmd.arg("-c")
            .arg(
                r#"thala_disk_free_bytes() { printf '%s\n' "100000000000"; }
export -f thala_disk_free_bytes
exec "$THALA_TEST_CTL" "$@"
"#,
            )
            .arg("thala-ctl")
            .args(args)
            .current_dir(self._dir.path())
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", self.bin_dir.display()))
            .env("HOME", self._dir.path())
            .env("THALA_TEST_CTL", &self.ctl_path)
            .env("THALA_HOST_ROOT", &self.host_root)
            .env("THALA_IMAGE", "thala-test:local")
            .env("THALA_CONTAINER", "thala-runtime")
            .env("THALA_HOST_ROOT_FSTYPE", "ext4")
            .env("THALA_HOST_DISK_PATHS", "/var/lib/docker")
            .env("THALA_HOST_DISK_CRITICAL_GIB", "100")
            .env("THALA_HOST_DISK_HYSTERESIS_GIB", "20")
            .env("THALA_TEST_FREE_BYTES", "200000000000")
            .env("DOCKER_LOG", &self.docker_log)
            .env("DOCKER_EXEC_RC_FILE", &self.docker_exec_rc);

        for (key, val) in extra_env {
            cmd.env(key, val);
        }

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
        if let Some(stop_file) = stop_file {
            let mut stdout = child.stdout.take().expect("stdout pipe");
            let mut stderr = child.stderr.take().expect("stderr pipe");
            let out_reader = std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = std::io::Read::read_to_end(&mut stdout, &mut buf);
                buf
            });
            let err_reader = std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = std::io::Read::read_to_end(&mut stderr, &mut buf);
                buf
            });
            let mut terminated = false;
            let status = loop {
                if let Some(status) = child.try_wait().expect("poll thala-ctl") {
                    break status;
                }
                if !terminated && stop_file.is_file() {
                    terminated = true;
                    let _ = Command::new("kill")
                        .args(["-TERM", &child.id().to_string()])
                        .status();
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            };
            let stdout = String::from_utf8_lossy(&out_reader.join().unwrap()).into_owned();
            let stderr = String::from_utf8_lossy(&err_reader.join().unwrap()).into_owned();
            return (status.code().unwrap_or(99), stdout, stderr);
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

/// F-OPS1：匯入與簽收驗證必須接受真 hook 的 Python JSON（含 Unicode／控制字元跳脫）。
#[test]
fn m5_ops1_real_hook_payload_hash_matches_import_and_receipt() {
    use std::collections::{BTreeMap, BTreeSet};
    use thala_daemon::cli_m5::ops::{audit_ops_file, receipt_verdicts};

    let env = TestEnv::new();
    env.set_docker_exec_rc("hold 100\n");
    let claim = "claim-中😀\u{7f}\u{85}\u{2028}\\\"\n\t\u{8}\u{c}\r";
    for claim in ["ascii-claim", claim] {
        let (code, stdout, stderr) = env.run_ctl(
            &["exec", "cancel", "--claim", claim, "--reason", "fixture"],
            None,
        );
        assert_eq!(code, 0, "{stdout}{stderr}");
    }
    let records = env.read_ops_records();
    assert_eq!(records.len(), 2);
    assert_eq!(records[1].claim.as_deref(), Some(claim));
    let receipts: Vec<_> = records
        .iter()
        .map(|row| OpsChainReceipt {
            op_id: row.op_id.clone(),
            head_hash: row.hash.clone(),
            received_unix: 1_700_000_000,
            received_seq: thala_domain::ids::Seq(1),
        })
        .collect();
    let classified = records.iter().map(|row| row.op_id.clone()).collect();
    assert_eq!(
        audit_ops_file(&env.ops_log_path(), &classified, &BTreeMap::new(), &[]),
        (OperatorAuditVerdict::Clean, BTreeSet::new())
    );
    assert!(receipt_verdicts(&records, &receipts).is_empty());
}

/// 審查 #2：真實 CLI 形狀為 `thala-ctl exec cancel <CLAIM> --reason R`（claim 是位置參數，
/// 見 cli.rs `Cancel`）。hook 必須從位置參數抽出 claim，不可只認 `--claim`，否則紀錄 claim 為 None。
#[test]
fn m5_aud2_exec_cancel_positional_claim_is_recorded() {
    let env = TestEnv::new();
    env.set_docker_exec_rc("hold 100\n");
    let (code, stdout, stderr) = env.run_ctl(
        &["exec", "cancel", "claim-pos", "--reason", "fixture"],
        None,
    );
    assert_eq!(code, 0, "{stdout}{stderr}");
    let (code, stdout, stderr) = env.run_ctl(
        &["exec", "cancel", "--reason", "fixture", "claim-after-flag"],
        None,
    );
    assert_eq!(code, 0, "{stdout}{stderr}");
    let records = env.read_ops_records();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].command, "exec cancel");
    assert_eq!(records[0].claim.as_deref(), Some("claim-pos"));
    assert_eq!(records[1].command, "exec cancel");
    assert_eq!(records[1].claim.as_deref(), Some("claim-after-flag"));
}

struct MutatingCase<'a> {
    args: &'a [&'a str],
    expected_claim: Option<&'a str>,
    expected_declared_purpose: Option<&'a str>,
    calls_docker_exec: bool,
}

#[test]
fn m5_aud1_ops_log_appended_for_mutating_commands() {
    m5_aud1_ops_log_appended_for_mutating_commands_stub();
}

#[test]
fn m5_aud1_ops_log_appended_for_mutating_commands_stub() {
    let env = TestEnv::new();

    // 1. 變更型子命令各一 -> 應各追加一行至 ops.jsonl
    let report_out = env._dir.path().join("report");
    let report_out = report_out.to_str().unwrap();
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
            args: &["exec", "report", "--finalize", "--out", report_out],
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
        // 變更型 trial 命令帶同名檔案或理由文字（反例：--file status、--reason preflight；審查 finding #3）
        MutatingCase {
            args: &["exec", "trial", "freeze", "install", "--file", "status"],
            expected_claim: None,
            expected_declared_purpose: None,
            calls_docker_exec: true,
        },
        MutatingCase {
            args: &["exec", "trial", "suspend", "--reason", "preflight"],
            expected_claim: None,
            expected_declared_purpose: None,
            calls_docker_exec: true,
        },
        MutatingCase {
            args: &["exec", "trial", "freeze", "supersede", "--reason", "status"],
            expected_claim: None,
            expected_declared_purpose: None,
            calls_docker_exec: true,
        },
        MutatingCase {
            args: &[
                "exec",
                "trial",
                "lane",
                "open",
                "--kind",
                "coverage",
                "--reason",
                "status",
                "--signoff",
                "preflight",
            ],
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
        &["exec", "--config", "PRIVATE_RO_CONFIG_VALUE", "status"],
        &["exec", "inspect", "--claim", "claim-1", "job@1"],
        &["exec", "events"],
        &["exec", "report"],
        &["exec", "trial", "lane", "status"],
        &[
            "exec",
            "trial",
            "--config",
            "PRIVATE_RO_CONFIG_VALUE",
            "lane",
            "status",
        ],
        &["exec", "trial", "preflight"],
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
fn m5_aud5_watch_is_bounded_readonly_and_keeps_output_in_tempdir() {
    let env = TestEnv::new();
    let evidence = env._dir.path().join("docs/m5-exit/watch.jsonl");
    // 時限 20 秒；證據檔出現後立即以 TERM 結束，時限內沒出現則照舊失敗。
    let (code, stdout, stderr) = env.run_ctl_until_file(&["m5", "watch"], 20, &evidence);
    assert!(
        code == 0 || code == 124 || code == 130 || code == 143,
        "watch exit {code} stdout={stdout} stderr={stderr}"
    );
    assert_eq!(
        env.read_ops_records().len(),
        0,
        "read-only m5 watch must not append to ops.jsonl"
    );
    assert!(
        evidence.is_file(),
        "m5 watch evidence must stay in the fixture tempdir"
    );
    let crate_evidence = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("docs/m5-exit");
    assert!(
        !crate_evidence.exists(),
        "m5 watch must not create docs/m5-exit under the test crate"
    );
}

#[test]
fn m5_aud5_ops_log_records_no_flag_values_or_stdin() {
    m5_aud5_ops_log_records_no_flag_values_or_stdin_stub();
}

#[test]
fn m5_aud5_ops_log_records_no_flag_values_or_stdin_stub() {
    let env = TestEnv::new();

    let secret_config = "PRIVATE_CONFIG_VALUE_secret_cfg_789";
    let secret_val = "secret_value_123_xyz";
    let secret_pwd = "super_secret_pwd_456_abc";
    let secret_token = "bearer_token_xyz_987";
    let secret_stdin = "stdin_super_secret_data_42";

    // 反例（審查 finding #2）：全域 --config 位於子命令 submit 之前，旗標值不得進入 command 或 ops.jsonl
    let args = &[
        "exec",
        "--config",
        secret_config,
        "submit",
        "--smoke",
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
        !raw_content.contains(secret_config),
        "ops.jsonl must not contain pre-subcommand --config flag value: {raw_content}"
    );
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

    // 檢查欄位正確性（command 必須正確辨識為 exec submit，而非 exec <config_value>）
    let records = env.read_ops_records();
    assert_eq!(records.len(), 1);
    let rec = &records[0];
    assert_eq!(rec.command, "exec submit");
    assert_eq!(rec.claim.as_deref(), Some("claim-safe"));
    assert!(rec.flag_names.contains(&"--config".to_owned()));
    assert!(rec.flag_names.contains(&"--smoke".to_owned()));
    assert!(rec.flag_names.contains(&"--claim".to_owned()));
    assert!(rec.flag_names.contains(&"--secret-token".to_owned()));
    assert!(rec.flag_names.contains(&"--password".to_owned()));
    assert!(rec.flag_names.contains(&"--auth-token".to_owned()));

    // 子命令層級之間夾帶 --config 亦不得外洩設定值或破壞多層子命令分類
    let secret_nested_cfg = "PRIVATE_NESTED_CONFIG_VALUE_999";
    let nested_args = &[
        "exec",
        "trial",
        "--config",
        secret_nested_cfg,
        "lane",
        "open",
        "--kind",
        "coverage",
        "--reason",
        secret_val,
        "--signoff",
        secret_token,
    ];
    env.run_ctl(nested_args, None);
    let raw_after = fs::read_to_string(env.ops_log_path()).unwrap_or_default();
    assert!(
        !raw_after.contains(secret_nested_cfg),
        "ops.jsonl must not contain nested --config flag value: {raw_after}"
    );
    let records = env.read_ops_records();
    assert_eq!(records.len(), 2);
    assert_eq!(records[1].command, "exec trial lane open");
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

fn receipt_needle(op_id: &str, hash: &str) -> String {
    format!("ops receipt --op {op_id} --head {hash}")
}

fn read_pending(path: &std::path::Path) -> Vec<(String, String)> {
    if !path.exists() {
        return Vec::new();
    }
    let text = fs::read_to_string(path).expect("read ops.pending");
    let mut rows = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let op_id = parts.next().unwrap_or("");
        let hash = parts.next().unwrap_or("");
        assert!(
            parts.next().is_none(),
            "ops.pending line {} must be exactly op_id and hash, got {line}",
            index + 1
        );
        assert!(
            !op_id.is_empty() && hash.len() == 64,
            "ops.pending line {} must carry op_id and a sha256 hash, got {line}",
            index + 1
        );
        rows.push((op_id.to_string(), hash.to_string()));
    }
    rows
}

fn assert_pending_mode_0600(path: &std::path::Path) {
    let mode = fs::metadata(path)
        .expect("ops.pending metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "ops.pending must be mode 0600");
}

fn assert_pending_matches(path: &std::path::Path, records: &[OperatorActionRecord]) {
    let pending = read_pending(path);
    let expected: Vec<(String, String)> = records
        .iter()
        .map(|record| (record.op_id.clone(), record.hash.clone()))
        .collect();
    assert_eq!(pending, expected, "ops.pending must follow ops.jsonl order");
}

/// F-OPS1 審查 #1：存活容器的簽收失敗必須擋下原變更，不能當成停機延後。
#[test]
fn m5_ops1_live_receipt_failure_stops_mutation_and_preserves_pending_stub() {
    for rc in ["101", "102", "104", "105", "1"] {
        let env = TestEnv::new();
        env.set_docker_exec_rc(&format!("100\n{rc}\n100\n"));
        let (code, stdout, stderr) = env.run_ctl_with_env(
            &[
                "exec",
                "cancel",
                "--claim",
                "fixture-claim",
                "--reason",
                "fixture",
            ],
            None,
            &[("DOCKER_CONTAINER_RUNNING", "true")],
        );
        assert_eq!(code, 4, "簽收失敗 {rc} 必須 FAILED：{stdout}{stderr}");
        assert!(format!("{stdout}{stderr}").contains("FAILED"));
        assert!(
            !env.docker_log().contains("thala cancel"),
            "簽收失敗後不得執行原變更：{}",
            env.docker_log()
        );
        let records = env.read_ops_records();
        assert_eq!(records.len(), 1);
        assert_pending_matches(&env.pending_path(), &records);
        assert_pending_mode_0600(&env.pending_path());
    }
}

/// F-OPS1 審查 #1：補簽遇 store 失敗也要中止；已簽者移除，失敗與後續列依序保留。
#[test]
fn m5_ops1_live_replay_failure_stops_mutation_and_preserves_order_stub() {
    let env = TestEnv::new();
    env.set_docker_exec_rc("hold 1\n");
    for _ in 0..3 {
        env.run_ctl(&["advance-target"], None);
    }
    let records = env.read_ops_records();
    assert_eq!(records.len(), 3);
    assert_pending_matches(&env.pending_path(), &records);

    let before = env.docker_log().len();
    env.set_docker_exec_rc("100\n100\n100\n104\n100\n");
    let (code, stdout, stderr) = env.run_ctl_with_env(
        &[
            "exec",
            "cancel",
            "--claim",
            "fixture-claim",
            "--reason",
            "fixture",
        ],
        None,
        &[("DOCKER_CONTAINER_RUNNING", "true")],
    );
    assert_eq!(code, 4, "補簽失敗必須 FAILED：{stdout}{stderr}");
    let log = env.docker_log();
    let replay = &log[before..];
    assert!(!replay.contains("thala cancel"), "{replay}");
    assert!(!replay.contains(&receipt_needle(&records[2].op_id, &records[2].hash)));
    assert_pending_matches(&env.pending_path(), &records[1..]);
    assert_pending_mode_0600(&env.pending_path());
    assert_eq!(env.read_ops_records(), records);
}

/// F-OPS1 審查 #1：能力握手成功後，簽收程序回 4 一律中止。inspect／ps 不再能把失敗改成延後。
#[test]
fn m5_ops1_receipt_defers_only_for_confirmed_absent_container_stub() {
    for rc in ["104", "1"] {
        let env = TestEnv::new();
        env.set_docker_exec_rc(&format!("100\n{rc}\n"));
        let (code, stdout, stderr) = env.run_ctl_with_env(
            &["advance-target"],
            None,
            &[
                ("DOCKER_INSPECT_RC", "0"),
                ("DOCKER_CONTAINER_RUNNING", "false"),
                ("DOCKER_PS_RC", "0"),
                ("DOCKER_CONTAINER_PRESENT", "false"),
            ],
        );
        assert_eq!(code, 4, "簽收 {rc} 必須 FAILED：{stdout}{stderr}");
        let combined = format!("{stdout}{stderr}");
        assert!(combined.contains("FAILED"), "{combined}");
        assert!(!combined.contains("未知子命令"), "{combined}");
        let log = env.docker_log();
        // inspect 只允許簽收前的 host root 核對（Mounts）；不得用來判定容器狀態而改成延後。
        assert!(
            !log.lines()
                .any(|line| line.starts_with("inspect") && !line.contains("Mounts")),
            "{log}"
        );
        assert!(
            !log.lines()
                .any(|line| line.split_whitespace().next() == Some("ps")),
            "{log}"
        );
        assert!(log.contains("ops receipt --capabilities"), "{log}");
        assert!(log.contains("ops receipt --op"), "{log}");
        let records = env.read_ops_records();
        assert_eq!(records.len(), 1);
        assert_pending_matches(&env.pending_path(), &records);
        assert_pending_mode_0600(&env.pending_path());
    }
}

/// F-OPS1 r35：舊 release 的 parser 不支援簽收與其 --help，可延後但升級後必須補簽。
#[test]
fn m5_ops1_legacy_cli_without_receipt_defers_then_replays_after_upgrade_stub() {
    let env = TestEnv::new();
    let legacy = [
        ("DOCKER_CONTAINER_RUNNING", "true"),
        ("DOCKER_CLI_PARSE_ERROR", "true"),
    ];
    let cancel = [
        "exec",
        "cancel",
        "--claim",
        "fixture-claim",
        "--reason",
        "fixture",
    ];

    // 102 是 wrapper 的容器內 exit 2。握手不是確切 token，所以延後，原命令用下一個成功碼。
    env.set_docker_exec_rc("102\n100\n");
    let (code, stdout, stderr) = env.run_ctl_with_env(&cancel, None, &legacy);
    assert_eq!(code, 0, "舊 release 應延後簽收：{stdout}{stderr}");
    assert!(env.docker_log().contains("thala cancel"));
    let records = env.read_ops_records();
    assert_eq!(records.len(), 1);
    assert_pending_matches(&env.pending_path(), &records);
    assert_pending_mode_0600(&env.pending_path());

    // 補簽時仍是舊 release：保留 pending，唯讀命令也應繼續。
    env.set_docker_exec_rc("102\n100\n");
    let (code, stdout, stderr) = env.run_ctl_with_env(&["exec", "status"], None, &legacy);
    assert_eq!(code, 0, "舊 release 補簽應延後：{stdout}{stderr}");
    assert_pending_matches(&env.pending_path(), &records);
    assert_eq!(env.read_ops_records(), records);

    // 新 release：先補簽舊列，再簽收新操作，最後才執行原命令。
    let before = env.docker_log().len();
    env.set_docker_exec_rc("100\n100\n100\n");
    let (code, stdout, stderr) = env.run_ctl(&cancel, None);
    assert_eq!(code, 0, "升級後應補簽成功：{stdout}{stderr}");
    assert!(!env.pending_path().exists());
    let log = env.docker_log();
    let replay = &log[before..];
    let old_receipt = receipt_needle(&records[0].op_id, &records[0].hash);
    assert!(replay.find(&old_receipt).unwrap() < replay.find("thala cancel").unwrap());
    assert_eq!(env.read_ops_records().len(), 2);
}

/// F-OPS1 r36：r35 的 --help 啟發式已移除。解析錯誤不是能力 token，必須延後且原命令成功。
#[test]
fn m5_ops1_parse_error_without_confirmed_missing_receipt_stops_mutation_stub() {
    assert_probe_without_token_defers(
        "102\n100\n",
        &[
            ("DOCKER_CONTAINER_RUNNING", "true"),
            ("DOCKER_CLI_PARSE_ERROR", "true"),
        ],
    );
}

/// F-OPS1 r36：探測沒有回 exit 0 與確切 token 時延後，原命令成功，待簽保留。
#[test]
fn m5_ops1_probe_without_capability_token_defers_and_command_succeeds_stub() {
    assert_probe_without_token_defers("100\n100\n", &[("DOCKER_CAPABILITY_TOKEN", "legacy")]);
    assert_probe_without_token_defers("100\n100\n", &[("DOCKER_CAPABILITY_TOKEN", "omit")]);
    assert_probe_without_token_defers("1\n100\n", &[]);
    assert_probe_without_token_defers("102\n100\n", &[("DOCKER_CLI_PARSE_ERROR", "true")]);
}

fn assert_probe_without_token_defers(rc: &str, extra: &[(&str, &str)]) {
    let env = TestEnv::new();
    env.set_docker_exec_rc(rc);
    let (code, stdout, stderr) = env.run_ctl_with_env(
        &[
            "exec",
            "cancel",
            "--claim",
            "fixture-claim",
            "--reason",
            "fixture",
        ],
        None,
        extra,
    );
    assert_eq!(
        code, 0,
        "{rc} {extra:?} 應延後並完成原命令：{stdout}{stderr}"
    );
    let log = env.docker_log();
    assert!(log.contains("thala cancel"), "{rc} {log}");
    assert!(log.contains("ops receipt --capabilities"), "{rc} {log}");
    assert!(
        !log.contains("ops receipt --op"),
        "{rc} 沒有 token 不得簽收：{log}"
    );
    let records = env.read_ops_records();
    assert_eq!(records.len(), 1);
    assert_pending_matches(&env.pending_path(), &records);
    assert_pending_mode_0600(&env.pending_path());
}

/// F-OPS1 r36：探測回 token 後，簽收 store 失敗必須中止原命令並保留待簽。
#[test]
fn m5_ops1_capable_receipt_store_failure_stops_mutation_stub() {
    let env = TestEnv::new();
    env.set_docker_exec_rc("100\n104\n100\n");
    let (code, stdout, stderr) = env.run_ctl(
        &[
            "exec",
            "cancel",
            "--claim",
            "fixture-claim",
            "--reason",
            "fixture",
        ],
        None,
    );
    assert_eq!(code, 4, "{stdout}{stderr}");
    let combined = format!("{stdout}{stderr}");
    assert!(
        combined.contains("FAILED") && combined.contains("已保留待簽"),
        "{combined}"
    );
    let log = env.docker_log();
    let probe = log.find("ops receipt --capabilities").expect("probe");
    let receipt = log.find("ops receipt --op").expect("receipt");
    assert!(probe < receipt, "{log}");
    assert!(!log.contains("thala cancel"), "{log}");
    let records = env.read_ops_records();
    assert_eq!(records.len(), 1);
    assert_pending_matches(&env.pending_path(), &records);
    assert_pending_mode_0600(&env.pending_path());
}

/// F-OPS1 hook 半邊（§6.4 第 6 點）：每行追加後以內部 docker exec 呼叫
/// `thala ops receipt`；容器不在時把 (op_id, hash) 依序寫進 ops.pending，
/// 下一個 exec 前依序補簽。簽收被拒要印 FAILED 並停下，不得跳過後面的待簽。
#[test]
fn m5_ops1_pending_receipts_replayed_in_order_stub() {
    // 容器在：追加後立即簽收，不寫待簽清單。
    let live = TestEnv::new();
    live.set_docker_exec_rc("hold 100\n");
    let (code, stdout, stderr) = live.run_ctl(
        &[
            "advance-target",
            "--branch",
            "m5-inject",
            "--commit",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ],
        None,
    );
    let combined = format!("{stdout}{stderr}");
    assert!(
        combined.contains("FAILED") && combined.contains("缺少 --repo"),
        "容器在時仍應由 advance-target 參數檢查拒絕：{combined}"
    );
    assert_eq!(code, 2, "advance-target 參數檢查失敗應為 2：{combined}");
    let live_records = live.read_ops_records();
    assert_eq!(live_records.len(), 1, "簽收本身不得再寫一筆 ops 紀錄");
    let live_log = live.docker_log();
    let live_needle = receipt_needle(&live_records[0].op_id, &live_records[0].hash);
    assert_eq!(
        live_log.matches(live_needle.as_str()).count(),
        1,
        "容器在時必須直接 docker exec 簽收一次：{live_log}"
    );
    assert!(
        read_pending(&live.pending_path()).is_empty(),
        "簽收成功不得留下 ops.pending"
    );

    // 簽收被拒：先握手成功，再被拒。保留待簽、印 FAILED，且不繼續執行原命令。
    let refused = TestEnv::new();
    refused.set_docker_exec_rc("100\n103\n");
    let (code, stdout, stderr) = refused.run_ctl(
        &[
            "advance-target",
            "--branch",
            "m5-inject",
            "--commit",
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        ],
        None,
    );
    let combined = format!("{stdout}{stderr}");
    assert_eq!(
        code, 4,
        "簽收被拒必須以 FAILED 退出，實際 {code}：{combined}"
    );
    assert!(
        combined.contains("FAILED") && combined.contains("簽收被拒"),
        "簽收被拒必須印 FAILED 且不得吞掉：{combined}"
    );
    assert!(
        !combined.contains("未知子命令"),
        "簽收被拒後不得繼續執行原命令：{combined}"
    );
    let refused_records = refused.read_ops_records();
    assert_eq!(refused_records.len(), 1);
    assert_pending_matches(&refused.pending_path(), &refused_records);
    assert_pending_mode_0600(&refused.pending_path());

    // 容器停機：三行依序進入待簽，命令本身不被簽收失敗中止。
    let queued = TestEnv::new();
    queued.set_docker_exec_rc("hold 1\n");
    for nth in 0..3 {
        let (code, stdout, stderr) = queued.run_ctl(
            &[
                "advance-target",
                "--branch",
                "m5-inject",
                "--commit",
                "cccccccccccccccccccccccccccccccccccccccc",
            ],
            None,
        );
        let combined = format!("{stdout}{stderr}");
        assert!(
            combined.contains("FAILED") && combined.contains("缺少 --repo"),
            "第 {nth} 次容器不在時仍應由 advance-target 參數檢查拒絕：code={code} {combined}"
        );
    }
    let queued_records = queued.read_ops_records();
    assert_eq!(queued_records.len(), 3, "停機期間必須留下三行 ops.jsonl");
    assert_pending_matches(&queued.pending_path(), &queued_records);
    assert_pending_mode_0600(&queued.pending_path());
    let queued_log = queued.docker_log();
    assert_eq!(
        queued_log.matches("ops receipt --capabilities").count(),
        3,
        "停機時每次只做能力握手：{queued_log}"
    );
    for record in &queued_records {
        let needle = receipt_needle(&record.op_id, &record.hash);
        assert_eq!(
            queued_log.matches(needle.as_str()).count(),
            0,
            "沒有 token 不得簽收 {needle}：{queued_log}"
        );
    }

    // 下一個 exec 前依序補簽三筆，成功者自待簽清除，且補簽先於該 exec 的 docker exec。
    let before_replay = queued.docker_log();
    queued.set_docker_exec_rc("hold 100\n");
    let (code, stdout, stderr) = queued.run_ctl(&["exec", "status"], None);
    let combined = format!("{stdout}{stderr}");
    assert_eq!(code, 0, "待簽補簽成功後 exec 應完成：{combined}");
    assert!(
        read_pending(&queued.pending_path()).is_empty(),
        "三筆補簽成功後 ops.pending 必須清空"
    );
    let replay_log = &queued.docker_log()[before_replay.len()..];
    let mut previous = 0usize;
    for record in &queued_records {
        let needle = receipt_needle(&record.op_id, &record.hash);
        let at = replay_log
            .find(needle.as_str())
            .unwrap_or_else(|| panic!("補簽缺少 {needle}：{replay_log}"));
        assert!(
            at >= previous,
            "補簽必須依 ops.jsonl 順序：{needle} at {at}, previous {previous}"
        );
        previous = at + needle.len();
        assert_eq!(
            replay_log.matches(needle.as_str()).count(),
            1,
            "每個待簽只補簽一次：{needle}"
        );
    }
    let status_at = replay_log
        .find("thala status")
        .unwrap_or_else(|| panic!("補簽後必須才執行 exec status：{replay_log}"));
    assert!(
        status_at >= previous,
        "三筆補簽必須發生在 exec status 的 docker exec 之前"
    );
    assert_eq!(
        queued.read_ops_records().len(),
        3,
        "唯讀 exec status 不得追加 ops 紀錄，簽收也不得自記一筆"
    );

    // 補簽中途失敗：不得跳過後面的紀錄；拒絕要 FAILED 且不執行原命令。
    let halted = TestEnv::new();
    halted.set_docker_exec_rc("hold 1\n");
    for _ in 0..3 {
        halted.run_ctl(
            &[
                "advance-target",
                "--branch",
                "m5-inject",
                "--commit",
                "dddddddddddddddddddddddddddddddddddddddd",
            ],
            None,
        );
    }
    let halted_records = halted.read_ops_records();
    assert_eq!(halted_records.len(), 3);
    let before_halt = halted.docker_log();
    halted.set_docker_exec_rc("100\n100\n100\n103\n100\n");
    let (code, stdout, stderr) = halted.run_ctl(&["exec", "status"], None);
    let combined = format!("{stdout}{stderr}");
    assert_eq!(code, 4, "中途簽收被拒必須 FAILED：{combined}");
    assert!(
        combined.contains("FAILED") && combined.contains("簽收被拒"),
        "中途拒絕必須印 FAILED：{combined}"
    );
    assert!(
        !replay_contains_status(&halted.docker_log()[before_halt.len()..]),
        "拒絕後不得繼續執行 exec：{}",
        &halted.docker_log()[before_halt.len()..]
    );
    let halt_log = &halted.docker_log()[before_halt.len()..];
    assert_eq!(
        halt_log
            .matches(receipt_needle(&halted_records[0].op_id, &halted_records[0].hash).as_str())
            .count(),
        1,
        "第一筆必須已補簽"
    );
    assert_eq!(
        halt_log
            .matches(receipt_needle(&halted_records[1].op_id, &halted_records[1].hash).as_str())
            .count(),
        1,
        "第二筆必須已嘗試且被拒"
    );
    assert_eq!(
        halt_log
            .matches(receipt_needle(&halted_records[2].op_id, &halted_records[2].hash).as_str())
            .count(),
        0,
        "中途失敗不得先簽後面的紀錄"
    );
    assert_pending_matches(&halted.pending_path(), &halted_records[1..]);
    assert_pending_mode_0600(&halted.pending_path());
    let leftover = fs::read_to_string(&halted.docker_exec_rc).unwrap_or_default();
    assert_eq!(
        leftover.trim(),
        "100",
        "未輪到的簽收不得消耗下一個 docker exec 結束碼，實際 {leftover:?}"
    );

    // 補簽中途容器又失敗：同樣不得跳號；這不是拒絕，原 exec 仍要繼續。
    let dropped = TestEnv::new();
    dropped.set_docker_exec_rc("hold 1\n");
    for _ in 0..3 {
        dropped.run_ctl(
            &[
                "advance-target",
                "--branch",
                "m5-inject",
                "--commit",
                "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
            ],
            None,
        );
    }
    let dropped_records = dropped.read_ops_records();
    assert_eq!(dropped_records.len(), 3);
    let before_drop = dropped.docker_log();
    dropped.set_docker_exec_rc("100\n100\n1\n100\n");
    let (code, stdout, stderr) = dropped.run_ctl(&["exec", "status"], None);
    let combined = format!("{stdout}{stderr}");
    assert_eq!(
        code, 0,
        "握手失敗只保留待簽，不得把 exec 變成簽收拒絕：{combined}"
    );
    let drop_log = &dropped.docker_log()[before_drop.len()..];
    assert_eq!(
        drop_log
            .matches(receipt_needle(&dropped_records[0].op_id, &dropped_records[0].hash).as_str())
            .count(),
        1
    );
    assert_eq!(
        drop_log
            .matches(receipt_needle(&dropped_records[1].op_id, &dropped_records[1].hash).as_str())
            .count(),
        0,
        "第二筆握手失敗後不得簽收：{drop_log}"
    );
    assert_eq!(
        drop_log
            .matches(receipt_needle(&dropped_records[2].op_id, &dropped_records[2].hash).as_str())
            .count(),
        0,
        "容器中途失敗不得先簽後面的紀錄：{drop_log}"
    );
    assert!(
        drop_log.contains("thala status"),
        "握手失敗後，原 exec 仍要執行：{drop_log}"
    );
    let status_at = drop_log.find("thala status").expect("status");
    let probe_at = drop_log
        .rfind("ops receipt --capabilities")
        .expect("failed probe");
    assert!(probe_at < status_at, "失敗的握手仍須發生在原 exec 之前");
    assert_pending_matches(&dropped.pending_path(), &dropped_records[1..]);
    assert_pending_mode_0600(&dropped.pending_path());
}

fn replay_contains_status(log: &str) -> bool {
    log.contains("thala status")
}

/// F-OPS1 finding #4：並行補簽時若有新命令追加 pending，舊快照重寫或刪除不得連帶移除新列。
/// 流程：
/// 1. 先產生一筆待簽紀錄 OP_A（容器不在，寫入 ops.pending）。
/// 2. 程序 A 呼叫 `exec status`，執行 `replay_pending` 讀出 OP_A，並在 docker exec 補簽 OP_A 時停住等待程序 B。
/// 3. 程序 B 呼叫變更型命令 `advance-target`，追加 OP_B 至 ops.jsonl；其 docker exec 失敗並嘗試追加至 ops.pending。
/// 4. 因有穩定排他鎖保護，程序 B 必須等待程序 A 補簽完 OP_A 並替換／刪除檔案後，才能追加 OP_B。
/// 5. 程序 A 完成後，ops.pending 必須仍保留 OP_B，不得遺失。
/// 6. 下一次 `exec status` 順利將 OP_B 補簽並清空 ops.pending。
#[test]
fn m5_ops1_concurrent_replay_and_append_pending_stub() {
    let env = std::sync::Arc::new(TestEnv::new());

    // 1. 產生待簽紀錄 OP_A
    env.set_docker_exec_rc("hold 1\n");
    let (code, stdout, stderr) = env.run_ctl(
        &[
            "advance-target",
            "--branch",
            "m5-inject",
            "--commit",
            "1111111111111111111111111111111111111111",
        ],
        None,
    );
    let combined = format!("{stdout}{stderr}");
    assert!(
        combined.contains("FAILED") && combined.contains("缺少 --repo"),
        "初始化 OP_A 應先寫入 ops 記錄並由 advance-target 參數檢查拒絕：code={code} {combined}"
    );
    let initial_records = env.read_ops_records();
    assert_eq!(initial_records.len(), 1, "應有一筆 OP_A 紀錄");
    let op_a = initial_records[0].op_id.clone();
    assert_pending_matches(&env.pending_path(), &initial_records);

    // 2. 設置交錯順序閘門與 custom docker stub
    let gate_a = env.host_root.join("gate_a");
    let gate_b = env.host_root.join("gate_b");
    let custom_docker = format!(
        r#"#!/usr/bin/env bash
printf '%s\n' "$*" >> "${{DOCKER_LOG:?}}"
sub="${{1:-}}"
shift || true
case "$sub" in
  inspect)
    if [[ "$*" == *Mounts* ]]; then
      printf '%s\n' "${{THALA_HOST_ROOT}}/config"
      exit 0
    fi
    if [[ -f "{gate_b}" ]]; then
      printf '%s\n' "false"
    else
      printf '%s\n' "true"
    fi
    exit 0
    ;;
  exec)
    cmd="$*"
    if [[ "$cmd" == *"ops receipt"* && "$cmd" == *"--capabilities"* ]]; then
      printf '%s\n' 'ops-receipt/v1'
      exit 100
    fi
    if [[ "$cmd" == *"ops receipt"* ]]; then
      if [[ "$cmd" == *"{op_a}"* ]]; then
        touch "{gate_a}"
        for _ in {{1..300}}; do
          if [[ -f "{gate_b}" ]]; then break; fi
          sleep 0.01
        done
        sleep 0.05
        exit 100
      else
        touch "{gate_b}"
        exit 1
      fi
    fi
    exit 100
    ;;
  *)
    exit 0
    ;;
esac
"#,
        gate_a = gate_a.display(),
        gate_b = gate_b.display(),
    );
    fs::write(env.bin_dir.join("docker"), &custom_docker).expect("write custom docker stub");
    fs::set_permissions(
        env.bin_dir.join("docker"),
        fs::Permissions::from_mode(0o755),
    )
    .expect("chmod custom docker stub");

    // 3. 啟動程序 A：執行 exec status，觸發 replay_pending 補簽 OP_A
    let env_a = std::sync::Arc::clone(&env);
    let handle_a = std::thread::spawn(move || env_a.run_ctl(&["exec", "status"], None));

    // 4. 等待程序 A 進入 docker exec 補簽中（持有 pending 穩定鎖）
    let start = std::time::Instant::now();
    while !gate_a.exists() {
        if start.elapsed() > std::time::Duration::from_secs(10) {
            panic!("等待程序 A 進入補簽超時");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    // 5. 啟動程序 B：執行變更型命令，簽收失敗並追加 OP_B 至 ops.pending
    let env_b = std::sync::Arc::clone(&env);
    let handle_b = std::thread::spawn(move || {
        env_b.run_ctl(
            &[
                "advance-target",
                "--branch",
                "m5-inject",
                "--commit",
                "2222222222222222222222222222222222222222",
            ],
            None,
        )
    });

    // 6. 等待兩程序結束
    let (code_a, stdout_a, stderr_a) = handle_a.join().expect("join thread a");
    let (code_b, stdout_b, stderr_b) = handle_b.join().expect("join thread b");
    assert_eq!(code_a, 0, "程序 A 補簽與 exec 應成功：{stdout_a}{stderr_a}");
    let combined_b = format!("{stdout_b}{stderr_b}");
    assert_eq!(code_b, 4, "程序 B 握手成功後簽收失敗必須中止：{combined_b}");
    assert!(
        combined_b.contains("FAILED") && !combined_b.contains("未知子命令"),
        "程序 B 應保留待簽並中止原命令：{combined_b}"
    );

    // 7. 驗證 OP_B 未被程序 A 移除，成功保留於 ops.pending
    let all_records = env.read_ops_records();
    assert_eq!(all_records.len(), 2, "必須有 OP_A 與 OP_B 兩筆紀錄");
    let op_b = &all_records[1];
    let pending = read_pending(&env.pending_path());
    assert_eq!(
        pending,
        vec![(op_b.op_id.clone(), op_b.hash.clone())],
        "程序 B 追加的 OP_B 不得被程序 A 的刪除／替換遺失，實際 pending: {pending:?}"
    );
    assert_pending_mode_0600(&env.pending_path());

    // 8. 恢復標準 docker stub，再次執行 exec status 補簽 OP_B
    fs::write(env.bin_dir.join("docker"), DOCKER_STUB).expect("restore docker stub");
    fs::set_permissions(
        env.bin_dir.join("docker"),
        fs::Permissions::from_mode(0o755),
    )
    .expect("chmod docker stub");
    env.set_docker_exec_rc("hold 100\n");
    let (code_replay, stdout_replay, stderr_replay) = env.run_ctl(&["exec", "status"], None);
    assert_eq!(
        code_replay, 0,
        "補簽 OP_B 應成功：{stdout_replay}{stderr_replay}"
    );
    assert!(
        read_pending(&env.pending_path()).is_empty(),
        "OP_B 補簽成功後 ops.pending 必須清空"
    );
}

/// 測試兩個並行的 exec 同時呼叫 replay_pending 不得互撞、重複補簽或死鎖。
#[test]
fn m5_ops1_concurrent_dual_replay_pending_stub() {
    let env = std::sync::Arc::new(TestEnv::new());

    // 產生兩筆待簽紀錄
    env.set_docker_exec_rc("hold 1\n");
    for seq in [
        "3333333333333333333333333333333333333333",
        "4444444444444444444444444444444444444444",
    ] {
        env.run_ctl(
            &["advance-target", "--branch", "m5-inject", "--commit", seq],
            None,
        );
    }
    let initial_records = env.read_ops_records();
    assert_eq!(initial_records.len(), 2);
    assert_pending_matches(&env.pending_path(), &initial_records);

    // 容器恢復正常
    env.set_docker_exec_rc("hold 100\n");

    // 兩個執行緒同時呼叫 exec status
    let env_1 = std::sync::Arc::clone(&env);
    let h1 = std::thread::spawn(move || env_1.run_ctl(&["exec", "status"], None));
    let env_2 = std::sync::Arc::clone(&env);
    let h2 = std::thread::spawn(move || env_2.run_ctl(&["exec", "status"], None));

    let (c1, o1, e1) = h1.join().expect("h1");
    let (c2, o2, e2) = h2.join().expect("h2");
    assert_eq!(c1, 0, "h1 成功：{o1}{e1}");
    assert_eq!(c2, 0, "h2 成功：{o2}{e2}");

    assert!(
        read_pending(&env.pending_path()).is_empty(),
        "並行補簽後 ops.pending 必須清空"
    );
}

#[test]
fn m5_aud1_trial_mutating_commands_not_misclassified_as_readonly() {
    let env = TestEnv::new();

    // 1. 唯讀 trial 子命令：必須不產生 ops 紀錄
    let readonly_trial_cases: &[&[&str]] = &[
        &["exec", "trial", "preflight"],
        &["exec", "trial", "preflight", "--format", "json"],
        &["exec", "trial", "status"],
        &["exec", "trial", "lane", "status"],
        &["exec", "trial", "lane", "status", "--format", "json"],
        &["exec", "trial", "freeze", "status"],
        &["exec", "trial", "envelope", "status"],
        &["exec", "trial", "throttle", "status"],
    ];
    for args in readonly_trial_cases {
        env.run_ctl(args, None);
        let records = env.read_ops_records();
        assert_eq!(
            records.len(),
            0,
            "唯讀 trial 命令 {:?} 不得寫入 ops.jsonl",
            args
        );
    }

    // 2. 變更型 trial 子命令，旗標值剛好為 status 或 preflight（反例：同名檔案及理由文字）
    // 必須正確視為變更型並追加 ops 紀錄
    let mutating_trial_cases: &[&[&str]] = &[
        &["exec", "trial", "freeze", "install", "--file", "status"],
        &["exec", "trial", "suspend", "--reason", "preflight"],
        &["exec", "trial", "freeze", "supersede", "--reason", "status"],
        &["exec", "trial", "resume", "--note", "preflight"],
        &[
            "exec",
            "trial",
            "lane",
            "open",
            "--kind",
            "coverage",
            "--reason",
            "status",
            "--signoff",
            "preflight",
        ],
        &["exec", "trial", "lane", "close", "--lane", "status"],
        &[
            "exec",
            "trial",
            "issue",
            "skip",
            "--issue",
            "1",
            "--reason-kind",
            "duplicate",
            "--evidence",
            "status",
            "--signoff",
            "preflight",
            "--reason",
            "status",
        ],
    ];

    for (i, args) in mutating_trial_cases.iter().enumerate() {
        env.run_ctl(args, None);
        let records = env.read_ops_records();
        assert_eq!(
            records.len(),
            i + 1,
            "變更型 trial 命令 {:?} 必須追加 ops 紀錄，不得因參數值等於 status/preflight 誤判唯讀",
            args
        );
        let last = &records[i];
        assert!(
            last.mutating,
            "變更型 trial 命令 {:?} 紀錄之 mutating 欄必須為 true",
            args
        );
    }
}

/// F-AUD1：巢狀 envelope 動作的 ops 命令名須保留完整 CLI 路徑，旗標只記名稱。
#[test]
fn m5_aud1_trial_envelope_nested_action_command_name() {
    let env = TestEnv::new();
    env.set_docker_exec_rc("hold 100\n");

    let (code, stdout, stderr) = env.run_ctl(
        &[
            "exec",
            "trial",
            "envelope",
            "suspend",
            "--control-group-stdin",
        ],
        None,
    );

    assert_eq!(code, 0, "{stdout}{stderr}");
    let records = env.read_ops_records();
    assert_eq!(records.len(), 1, "變更型 envelope 動作須追加 ops 紀錄");
    assert_eq!(records[0].command, "exec trial envelope suspend");
    assert_eq!(records[0].flag_names, vec!["--control-group-stdin"]);
}

/// T0-05：僅明確要求 stdin 的 envelope resume 轉送 caller control-group 樣本。
#[test]
fn m5_t0_05_envelope_resume_forwards_caller_stdin() {
    let env = TestEnv::new();
    env.set_docker_exec_rc("hold 100\n");
    let capture = env._dir.path().join("resume-stdin");
    let sample = b"source=fixture\nclaude_available=true\n";

    let (code, stdout, stderr) = env.run_ctl_with_env(
        &[
            "exec",
            "trial",
            "envelope",
            "resume",
            "--control-group-stdin",
        ],
        Some(sample),
        &[("DOCKER_STDIN_CAPTURE", capture.to_str().unwrap())],
    );

    assert_eq!(code, 0, "{stdout}{stderr}");
    assert_eq!(fs::read(&capture).unwrap(), sample);
    let docker_log = env.docker_log();
    assert!(
        docker_log.contains(" -i --user ") && docker_log.contains("trial envelope resume"),
        "resume must invoke docker exec with -i: {docker_log}"
    );
    assert_eq!(
        env.read_ops_records()[0].flag_names,
        vec!["--control-group-stdin"],
        "the existing ops hook must record the resume flag"
    );
}

/// T0-05：envelope status 的對照臂 stdin 也須原樣經 docker exec -i 轉送。
#[test]
fn m5_t0_05_envelope_status_forwards_caller_stdin() {
    let env = TestEnv::new();
    env.set_docker_exec_rc("hold 100\n");
    let capture = env._dir.path().join("status-stdin");
    let sample = br#"[{"source":"fixture","harness":"claude","available":true}]"#;

    let (code, stdout, stderr) = env.run_ctl_with_env(
        &[
            "exec",
            "trial",
            "envelope",
            "status",
            "--control-group-stdin",
        ],
        Some(sample),
        &[("DOCKER_STDIN_CAPTURE", capture.to_str().unwrap())],
    );

    assert_eq!(code, 0, "{stdout}{stderr}");
    assert_eq!(fs::read(&capture).unwrap(), sample);
    let docker_log = env.docker_log();
    assert!(
        docker_log.contains(" -i --user ") && docker_log.contains("trial envelope status"),
        "status must invoke docker exec with -i: {docker_log}"
    );
}

fn frozen_command_map() -> Vec<CommandClassRecord> {
    let document = include_str!("../../../docs/m5-measurement-freeze.md");
    let json = document
        .split_once("```json\n")
        .and_then(|(_, rest)| rest.split_once("\n```"))
        .map(|(json, _)| json)
        .expect("凍結文件必須交付 command_map JSON");
    serde_json::from_str(json).expect("command_map 必須符合 CommandClassRecord 契約")
}

/// F-AUD8：§6.4(4) 的真實 argv 經 host hook 後，必須能用交付的映射分類。
/// Docker 是 stub；本測試驗證 hook → OperatorActionRecord → domain 分類，不驗收其他包的 handler。
#[test]
fn m5_aud8_real_hook_argv_matches_frozen_command_map() {
    use std::collections::BTreeSet;
    use InterventionKind::*;

    let env = TestEnv::new();
    env.set_docker_exec_rc("hold 100\n");
    let input = env._dir.path().join("input.json");
    let input = input.to_str().unwrap();
    let out = env._dir.path().join("report");
    let out = out.to_str().unwrap();
    let map = frozen_command_map();
    let cases: &[(&[&str], &str, &[InterventionKind])] = &[
        (
            &["exec", "submit", "--file", input],
            "exec submit",
            &[Submission],
        ),
        (
            &[
                "exec",
                "decide",
                "--claim",
                "claim-1",
                "--question",
                "0",
                "--answer",
                input,
            ],
            "exec decide",
            &[
                FinalApproval,
                SpecQuestionAnswer,
                UnqualifiedReapproval,
                MalfunctionDecision,
            ],
        ),
        (
            &["exec", "cancel", "claim-1", "--reason", "retry"],
            "exec cancel",
            &[ManualRetry, Takeover],
        ),
        (
            &["exec", "refresh", "--agents"],
            "exec refresh",
            &[ManualAgentSwitch],
        ),
        (
            &["sync-creds", "--harness", "agy"],
            "sync-creds",
            &[DataSupplement],
        ),
        (
            &["exec", "release", "install", "--from", input],
            "exec release install",
            &[ManualGitFix, BypassOverride],
        ),
        (
            &[
                "exec",
                "release",
                "promote",
                "build-0123456789abcdef",
                "--approve-sha256",
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            ],
            "exec release promote",
            &[ManualGitFix, BypassOverride],
        ),
        (&["exec", "reconcile"], "exec reconcile", &[ForcedReconcile]),
        (&["up", "--fresh"], "up", &[ManualRetry]),
        (&["down", "--crash"], "down", &[ManualRetry]),
        (&["restart", "--crash"], "restart", &[ManualRetry]),
        (
            &[
                "exec",
                "trial",
                "envelope",
                "suspend",
                "--reason",
                "maintenance",
            ],
            "exec trial envelope suspend",
            &[ManualRetry],
        ),
        (
            &[
                "exec",
                "trial",
                "envelope",
                "resume",
                "--note",
                "ready",
                "--signoff",
                "owner",
            ],
            "exec trial envelope resume",
            &[ManualRetry],
        ),
        (
            &[
                "exec",
                "intervene",
                "record",
                "--claim",
                "claim-1",
                "--kind",
                "manual_retry",
                "--detail",
                "retry",
            ],
            "exec intervene record",
            &[],
        ),
        (
            &[
                "exec",
                "intervene",
                "unclassified",
                "--classify",
                "op-1",
                "--as",
                "manual_retry",
                "--reason",
                "retry",
            ],
            "exec intervene unclassified",
            &[],
        ),
        (
            &[
                "exec",
                "intervene",
                "follow-up",
                "--intervention",
                "int-1",
                "--issue",
                "1",
            ],
            "exec intervene follow-up",
            &[],
        ),
        (
            &[
                "exec",
                "intervene",
                "confirm-witness",
                "--intervention",
                "int-1",
                "--note",
                "confirmed",
            ],
            "exec intervene confirm-witness",
            &[],
        ),
        (
            &[
                "exec",
                "intervene",
                "retract",
                "--intervention",
                "int-1",
                "--signoff",
                "owner",
                "--reason",
                "false alarm",
            ],
            "exec intervene retract",
            &[],
        ),
        (
            &[
                "exec",
                "trial",
                "lane",
                "open",
                "--kind",
                "coverage",
                "--reason",
                "coverage",
                "--signoff",
                "owner",
            ],
            "exec trial lane open",
            &[],
        ),
        (
            &[
                "exec",
                "trial",
                "issue",
                "skip",
                "--issue",
                "1",
                "--reason-kind",
                "duplicate",
                "--evidence",
                input,
                "--signoff",
                "owner",
                "--reason",
                "duplicate",
            ],
            "exec trial issue",
            &[],
        ),
        (
            &[
                "exec",
                "trial",
                "issue",
                "add-rc-defect",
                "--issue",
                "2",
                "--reason",
                "defect",
            ],
            "exec trial issue",
            &[],
        ),
        (
            &["exec", "trial", "freeze", "install", "--file", input],
            "exec trial freeze",
            &[],
        ),
        (
            &[
                "exec",
                "trial",
                "freeze",
                "supersede",
                "--reason",
                "replace",
            ],
            "exec trial freeze",
            &[],
        ),
        (
            &["exec", "report", "--finalize", "--out", out],
            "exec report",
            &[],
        ),
        (&["m5", "pair-run", "--issue", "1"], "m5 pair-run", &[]),
        (
            &["m5", "egress-capture", "start"],
            "m5 egress-capture start",
            &[],
        ),
        (
            &["m5", "egress-capture", "stop"],
            "m5 egress-capture stop",
            &[],
        ),
    ];

    for (index, (argv, command, kinds)) in cases.iter().enumerate() {
        let (code, stdout, stderr) = env.run_ctl(argv, None);
        if argv[0] == "exec" {
            assert_eq!(code, 0, "{argv:?}: {stdout}{stderr}");
        }
        let records = env.read_ops_records();
        assert_eq!(records.len(), index + 1, "{argv:?}: {stdout}{stderr}");
        let action = &records[index];
        assert_eq!(action.command, *command, "{argv:?}");
        assert!(action.mutating, "{argv:?}");
        assert_eq!(action.declared_purpose, None, "{argv:?}");
        let expected_flags: BTreeSet<_> = argv
            .iter()
            .copied()
            .filter(|arg| arg.starts_with("--"))
            .collect();
        assert_eq!(
            action
                .flag_names
                .iter()
                .map(String::as_str)
                .collect::<BTreeSet<_>>(),
            expected_flags,
            "{argv:?}"
        );
        let mapped = map
            .iter()
            .find(|entry| entry.command == *command)
            .unwrap_or_else(|| panic!("{command} 必須列入凍結映射"));
        assert_eq!(mapped.kinds, kinds.iter().copied().collect(), "{argv:?}");
        let expected = if kinds.is_empty() || *command == "exec submit" {
            OperatorActionClassKind::NotCounted
        } else {
            OperatorActionClassKind::Unclassified
        };
        assert_eq!(
            classify_operator_action(action, &map, None),
            expected,
            "{argv:?}"
        );
        if *command != "exec decide" {
            assert_eq!(
                candidate_intervention_kinds(action, &map),
                kinds.iter().copied().collect(),
                "{argv:?}"
            );
        }
        if *command == "exec report" {
            assert!(action.flag_names.iter().any(|flag| flag == "--finalize"));
            assert!(action.flag_names.iter().any(|flag| flag == "--out"));
            assert_eq!(
                expected,
                OperatorActionClassKind::NotCounted,
                "定稿命令不得阻擋自身"
            );
            let mut without_finalize = action.clone();
            without_finalize
                .flag_names
                .retain(|flag| flag != "--finalize");
            assert_eq!(
                classify_operator_action(&without_finalize, &map, None),
                OperatorActionClassKind::Unclassified,
                "映射必須以 --finalize 判別，不能自動排除其他變更型 report"
            );
        }
    }
}

/// F-AUD1：host 原檔維持私有，容器只經 stdin 收到本次匯入資料。
#[test]
fn m5_aud1_host_streams_ops_without_audit_mount() {
    let env = TestEnv::new();
    env.set_docker_exec_rc("hold 100\n");

    // 產生掛載參數本身不得建立或暴露 host audit 目錄。
    let mount_script = format!(
        r#"source "{ctl_dir}/common.sh"
THALA_HOST_ROOT="{host_root}"
thala_ctl_mount_args
printf '%s\n' "${{THALA_CTL_MOUNT_ARGS[*]}}"
"#,
        ctl_dir = env.ctl_path.parent().unwrap().join("thala-ctl.d").display(),
        host_root = env.host_root.display()
    );
    let output = Command::new("bash")
        .arg("-c")
        .arg(&mount_script)
        .output()
        .expect("run mount args check");
    assert!(output.status.success(), "mount script failed: {:?}", output);
    let mount_stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !mount_stdout.contains("/audit"),
        "host audit must not be mounted: {mount_stdout}"
    );
    assert!(!env.host_root.join("audit").exists());

    let capture = env._dir.path().join("ops-stdin");
    for args in [
        vec!["exec", "intervene", "unclassified"],
        vec![
            "exec",
            "--config",
            "/fixture/config",
            "intervene",
            "unclassified",
        ],
        vec![
            "exec",
            "intervene",
            "--config=/fixture/config",
            "unclassified",
        ],
    ] {
        let (code, stdout, stderr) = env.run_ctl_with_env(
            &args,
            Some(b"caller stdin must not replace the host audit\n"),
            &[
                ("DOCKER_STDIN_CAPTURE", capture.to_str().unwrap()),
                ("THALA_OPS_LOG", "/untrusted/override.jsonl"),
            ],
        );
        assert_eq!(code, 0, "{stdout}{stderr}");
        assert_eq!(
            fs::read(&capture).unwrap(),
            fs::read(env.ops_log_path()).unwrap(),
            "stdin must contain the exact host chain, including this command's hook row"
        );
        assert_eq!(
            fs::metadata(env.ops_log_path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(env.host_root.join("audit"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
    let docker_log = env.docker_log();
    assert!(docker_log.contains("-e THALA_OP_ID="), "{docker_log}");
    assert!(
        !docker_log.contains("/untrusted/override.jsonl"),
        "{docker_log}"
    );
    assert!(!docker_log.contains("/audit/ops.jsonl"), "{docker_log}");
}

/// `thala ops receipt --capabilities` 不讀設定、不開 store，stdout 恰為一行 token。
#[test]
fn m5_ops1_receipt_capabilities_skips_config_and_store() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = dir.path().join("must-not-open.db");
    let missing = dir.path().join("missing.json");
    let invalid = dir.path().join("invalid.json");
    fs::write(&invalid, b"{").expect("invalid config");
    let valid = dir.path().join("daemon.json");
    fs::write(&valid, minimal_config(&store)).expect("valid config");

    for config in [
        None,
        Some(missing.as_path()),
        Some(invalid.as_path()),
        Some(valid.as_path()),
    ] {
        let output = run_capabilities(config, false);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{config:?} stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"ops-receipt/v1\n");
        assert!(
            output.stderr.is_empty(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!store.exists(), "capabilities must not create the store");
    }

    let output = run_capabilities(Some(valid.as_path()), true);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stdout, b"ops-receipt/v1\n");
    assert!(
        !store.exists(),
        "capabilities must ignore --op/--head and the store"
    );
}

fn run_capabilities(
    config: Option<&std::path::Path>,
    with_receipt_args: bool,
) -> std::process::Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_thala"));
    command
        .arg("ops")
        .arg("receipt")
        .arg("--capabilities")
        .env_remove("THALA_CONFIG")
        .current_dir(std::env::temp_dir());
    if with_receipt_args {
        command
            .arg("--op")
            .arg("1-0")
            .arg("--head")
            .arg("ab".repeat(32));
    }
    if let Some(path) = config {
        command.env("THALA_CONFIG", path);
    }
    command
        .output()
        .expect("run thala ops receipt --capabilities")
}

fn minimal_config(state_db: &std::path::Path) -> String {
    format!(
        r#"{{
  "paths": {{
    "state_dir": "state",
    "state_db": "{db}",
    "runtime_root": "runtime",
    "worktree_root": "worktrees",
    "isolation_root": "isolation",
    "job_home_root": "homes",
    "skill_mount_root": "skill-mounts",
    "skills_root": "skills",
    "skill_cache_root": "skill-cache",
    "credential_source_home": "credentials",
    "monitor_endpoint": "monitor"
  }},
  "repo_dir": "repo",
  "harness_tables": [],
  "persona_uids": {{}},
  "core_uid": [23004, 23004],
  "same_uid_execution_enabled": false,
  "discovery_concurrency": 1,
  "launch_quota_max_age_secs": 3600,
  "job_timeout_secs": {{}},
  "gate_timeout_secs": 1,
  "straggler_grace_secs": 1,
  "kill_grace_secs": 1,
  "retention_secs": 1,
  "tick_interval_ms": 10,
  "worktree_capacity": 1,
  "job_git_identity": ["Test", "test@example.invalid"],
  "powershell_bin": "pwsh",
  "inherited_env": {{}},
  "toolchain_executables": {{}},
  "deployment": "local"
}}"#,
        db = state_db.display()
    )
}

/// §5.2、J14（實作期修訂，WP4 review7 #4）：`exec trial freeze install --file /etc/thala/…` 那一列帶凍結目錄
/// （`/etc/thala/` 固定對應 `$THALA_HOST_ROOT/config/`）最新 preflight 證據的 sha256——最新＝檔名
/// `preflight-YYYYMMDDTHHMMSSZ.json` 字典序最大者，與容器內 install 同一選法。supersede、其他命令、
/// 無法對應的 `--file` 與沒有證據的目錄都不帶該欄；旗標值不入列；帶欄的列與舊列同鏈，domain 匯入驗證通過。
#[test]
fn m5_ops_hook_freeze_install_records_preflight_digest() {
    use std::collections::{BTreeMap, BTreeSet};
    use thala_daemon::cli_m5::ops::audit_ops_file;

    let env = TestEnv::new();
    env.set_docker_exec_rc("hold 100\n");
    let exit_dir = env.host_root.join("config").join("m5-exit");
    fs::create_dir_all(&exit_dir).expect("create config m5-exit");
    fs::write(exit_dir.join("freeze.json"), b"{}\n").expect("write freeze.json");
    let older = b"{\"checks\":[],\"ready\":false}\n".as_slice();
    let latest = b"{\"checks\":[],\"ready\":true}\n".as_slice();
    fs::write(exit_dir.join("preflight-20261029T000000Z.json"), older).expect("write older");
    fs::write(exit_dir.join("preflight-20261029T010203Z.json"), latest).expect("write latest");
    // 名稱不合 preflight-<ts>.json 的檔即使字典序更大也不算證據。
    fs::write(exit_dir.join("preflight-zzzz.json"), b"ignored\n").expect("write odd name");
    let empty_dir = env.host_root.join("config").join("no-evidence");
    fs::create_dir_all(&empty_dir).expect("create empty bundle dir");
    let expected = format!("{:x}", Sha256::digest(latest));

    let cases: &[(&[&str], Option<&str>)] = &[
        (
            &["exec", "submit", "--file", "/etc/thala/m5-exit/claim.json"],
            None,
        ),
        (
            &[
                "exec",
                "trial",
                "freeze",
                "install",
                "--file",
                "/etc/thala/m5-exit/freeze.json",
            ],
            Some(expected.as_str()),
        ),
        (
            &[
                "exec",
                "trial",
                "freeze",
                "install",
                "--file=/etc/thala/m5-exit/freeze.json",
            ],
            Some(expected.as_str()),
        ),
        (
            &[
                "exec",
                "trial",
                "freeze",
                "supersede",
                "--reason",
                "/etc/thala/m5-exit/freeze.json",
            ],
            None,
        ),
        (
            &[
                "exec",
                "trial",
                "freeze",
                "install",
                "--file",
                "/etc/thala/no-evidence/freeze.json",
            ],
            None,
        ),
        (
            &[
                "exec",
                "trial",
                "freeze",
                "install",
                "--file",
                "/tmp/m5-exit/freeze.json",
            ],
            None,
        ),
        (
            &[
                "exec",
                "trial",
                "freeze",
                "install",
                "--file",
                "/etc/thala/../config/m5-exit/freeze.json",
            ],
            None,
        ),
    ];
    for (args, _) in cases {
        let (code, stdout, stderr) = env.run_ctl(args, None);
        assert_eq!(code, 0, "{args:?}: {stdout}{stderr}");
    }

    let raw = fs::read_to_string(env.ops_log_path()).expect("read ops.jsonl");
    let lines: Vec<&str> = raw.lines().filter(|line| !line.trim().is_empty()).collect();
    assert_eq!(lines.len(), cases.len(), "{raw}");
    assert!(
        !raw.contains("/etc/thala") && !raw.contains("/tmp/m5-exit"),
        "旗標值不得入列：{raw}"
    );
    for ((args, digest), line) in cases.iter().zip(&lines) {
        let row: serde_json::Value = serde_json::from_str(line).expect("ops 列為 JSON");
        assert_eq!(
            row.get("preflight_digest")
                .and_then(serde_json::Value::as_str),
            *digest,
            "{args:?}: {line}"
        );
        let record: OperatorActionRecord =
            serde_json::from_str(line).expect("parse OperatorActionRecord");
        verify_hash(&record, line);
    }
    let records = env.read_ops_records();
    assert_eq!(records[1].command, "exec trial freeze");
    assert_eq!(records[3].command, "exec trial freeze");
    let classified: BTreeSet<_> = records.iter().map(|row| row.op_id.clone()).collect();
    assert_eq!(
        audit_ops_file(&env.ops_log_path(), &classified, &BTreeMap::new(), &[]),
        (OperatorAuditVerdict::Clean, BTreeSet::new()),
        "帶 preflight_digest 的列須通過 domain 匯入的鏈驗證"
    );
}

/// A-02：容器掛載的 host root 與目前 THALA_HOST_ROOT 不同（例如另一個 host root 跑 `thala-ctl build`、
/// 彩排或測試）時，不得簽收；改記待簽並讓原命令繼續。
#[test]
fn a02_receipt_deferred_when_container_mounts_another_host_root_stub() {
    for extra in [
        ("DOCKER_MOUNT_SRC", "/somewhere/else/config"),
        ("DOCKER_MOUNT_SRC", ""),
        ("DOCKER_MOUNT_RC", "1"),
    ] {
        let env = TestEnv::new();
        env.set_docker_exec_rc("hold 100\n");
        let (code, stdout, stderr) = env.run_ctl_with_env(
            &["exec", "cancel", "--claim", "c-a02", "--reason", "fixture"],
            None,
            &[extra],
        );
        assert_eq!(code, 0, "{extra:?} {stdout}{stderr}");
        let log = env.docker_log();
        assert!(log.contains("Mounts"), "{extra:?} {log}");
        assert!(
            !log.contains("ops receipt --op"),
            "host root 不符時不得簽收：{extra:?} {log}"
        );
        let records = env.read_ops_records();
        assert_eq!(records.len(), 1);
        assert_pending_matches(&env.pending_path(), &records);
        assert_pending_mode_0600(&env.pending_path());
    }
}

/// A-02：掛載來源等於目前 host root 的 config 時照常簽收，不留待簽。
#[test]
fn a02_receipt_sent_when_container_mounts_current_host_root_stub() {
    let env = TestEnv::new();
    env.set_docker_exec_rc("hold 100\n");
    let (code, stdout, stderr) = env.run_ctl(
        &["exec", "cancel", "--claim", "c-a02", "--reason", "fixture"],
        None,
    );
    assert_eq!(code, 0, "{stdout}{stderr}");
    let log = env.docker_log();
    assert!(log.contains("Mounts"), "{log}");
    assert!(log.contains("ops receipt --op"), "{log}");
    assert!(!env.pending_path().exists());
}
