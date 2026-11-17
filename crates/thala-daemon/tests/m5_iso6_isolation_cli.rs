//! ISO-6（審查 #4 隔離事故方案）：owner CLI `thala trial isolation resolve|list`（host 經
//! `thala-ctl exec trial isolation …` 呼叫）。CLI 以 thala-core 身分只呼叫 store 的
//! `resolve_isolation_incident`；root 清理由 daemon 執行（ISO-4），不在本檔驗收。
//! 事故以 store 既有寫入 API 建立；所有狀態都在 tempdir，不讀寫真實 `$HOME`。

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

use serde_json::{json, Value};
use thala_domain::ids::ClaimId;
use thala_domain::job::JobRef;
use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

const OP_ID: &str = "1700000000000-0";

struct Fixture {
    root: tempfile::TempDir,
    claim: ClaimId,
    job: JobRef,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = thala_daemon::config::runtime_paths_from(root.path(), root.path());
        let config = json!({
            "paths": paths, "repo_dir": root.path().join("repo"), "harness_tables": [],
            "persona_uids": {}, "core_uid": null, "same_uid_execution_enabled": false,
            "discovery_concurrency": 1, "launch_quota_max_age_secs": 60,
            "job_timeout_secs": {}, "gate_timeout_secs": 60, "straggler_grace_secs": 0,
            "kill_grace_secs": 1, "retention_secs": 60, "tick_interval_ms": 10,
            "worktree_capacity": 4, "job_git_identity": ["thala", "thala@example.invalid"],
            "powershell_bin": "pwsh", "inherited_env": {}, "toolchain_executables": {},
            "deployment": "container"
        });
        fs::write(root.path().join("config.json"), config.to_string()).unwrap();
        let db = PathBuf::from(paths.state_db.as_str());
        fs::create_dir_all(db.parent().unwrap()).unwrap();
        let connection = thala_store::connection::open_path(&db).unwrap();
        let facts = ClaimFactsBuilder::new("claim-iso6")
            .accepted_candidate("tree-iso6", "T0")
            .build();
        let persisted = write_claim_facts_fixture(&connection, &facts).unwrap();
        Self {
            root,
            claim: persisted.claim.id,
            job: persisted.jobs[0].r#ref.clone(),
        }
    }

    fn db(&self) -> PathBuf {
        let paths = thala_daemon::config::runtime_paths_from(self.root.path(), self.root.path());
        PathBuf::from(paths.state_db.as_str())
    }

    fn connection(&self) -> thala_store::connection::StoreConnectionReceipt {
        thala_store::connection::open_path(&self.db()).unwrap()
    }

    fn incident(&self, phase: &str, kind: &str) -> String {
        thala_store::write::record_isolation_incident(
            &self.connection(),
            &self.job,
            &self.claim,
            phase,
            kind,
            "peer readable",
            100,
        )
        .unwrap()
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_thala"))
            .env_clear()
            .env("HOME", self.root.path())
            .env("THALA_OP_ID", OP_ID)
            .current_dir(self.root.path())
            .arg("--config")
            .arg(self.root.path().join("config.json"))
            .arg("trial")
            .args(args)
            .output()
            .unwrap()
    }

    fn resolve(&self, incident: &str, resolution: &str, note: &str) -> Output {
        self.run(&[
            "isolation",
            "resolve",
            "--incident",
            incident,
            "--resolution",
            resolution,
            "--note",
            note,
        ])
    }

    fn count(&self, sql: &str) -> i64 {
        self.connection()
            .query_row(sql, [], |row| row.get(0))
            .unwrap()
    }

    fn next_seq(&self) -> i64 {
        self.count("SELECT next FROM sequence WHERE name = 'facts'")
    }

    fn resolution(&self, incident: &str) -> Option<(String, String)> {
        use rusqlite::OptionalExtension;
        self.connection()
            .query_row(
                "SELECT resolution, note FROM isolation_incident_resolutions WHERE incident_id = ?1",
                [incident],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .unwrap()
    }

    fn claim_open(&self) -> bool {
        self.connection()
            .query_row(
                "SELECT closure_kind IS NULL FROM claims WHERE claim_id = ?1",
                [self.claim.as_ref()],
                |row| row.get(0),
            )
            .unwrap()
    }
}

fn stdout_json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("{error}: {output:?}"))
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// 裁決寫入 store；重送相同裁決輸出相同、不另寫入（序號不前進）。
#[test]
fn m5_iso6_cli_resolve_retry_records_resolution_and_replay_is_idempotent() {
    let f = Fixture::new();
    let incident = f.incident("before_agent", "leak");

    let first = f.resolve(&incident, "retry", "owner retry after review");
    assert_eq!(first.status.code(), Some(0), "{first:?}");
    let report = stdout_json(&first);
    assert_eq!(report["incident"], json!(incident));
    assert_eq!(report["resolution"], json!("retry"));
    let resolved_seq = report["resolved_seq"].as_u64().expect("resolved_seq");
    assert_eq!(
        f.resolution(&incident),
        Some(("retry".into(), "owner retry after review".into()))
    );
    assert!(f.claim_open(), "retry 不結案");
    let seq_after_first = f.next_seq();

    let replay = f.resolve(&incident, "retry", "different note on replay");
    assert_eq!(replay.status.code(), Some(0), "{replay:?}");
    assert_eq!(replay.stdout, first.stdout, "重送必須回相同結果");
    assert_eq!(stdout_json(&replay)["resolved_seq"], json!(resolved_seq));
    assert_eq!(f.next_seq(), seq_after_first, "重送不得配置新序號");
    assert_eq!(
        f.count("SELECT count(*) FROM isolation_incident_resolutions"),
        1
    );
    assert_eq!(
        f.resolution(&incident),
        Some(("retry".into(), "owner retry after review".into())),
        "重送不得改寫既有說明"
    );
}

/// 已裁決事故送相反裁決 → REFUSED（退出 3），既有裁決與 claim 不變。
#[test]
fn m5_iso6_cli_resolve_opposite_resolution_is_refused() {
    let f = Fixture::new();
    let incident = f.incident("before_agent", "leak");
    let first = f.resolve(&incident, "retry", "owner retry");
    assert_eq!(first.status.code(), Some(0), "{first:?}");

    let opposite = f.resolve(&incident, "withdraw", "owner changed mind");
    assert_eq!(opposite.status.code(), Some(3), "{opposite:?}");
    assert!(stderr(&opposite).contains("REFUSED"), "{opposite:?}");
    assert!(opposite.stdout.is_empty(), "{opposite:?}");
    assert_eq!(
        f.resolution(&incident),
        Some(("retry".into(), "owner retry".into()))
    );
    assert!(f.claim_open(), "被拒的 withdraw 不得結案");
}

/// 未知 incident → REFUSED（退出 3），不寫任何列。
#[test]
fn m5_iso6_cli_resolve_unknown_incident_is_refused() {
    let f = Fixture::new();
    f.incident("before_agent", "leak");
    let before = f.next_seq();

    let output = f.resolve("isolation-999999", "retry", "owner retry");
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    assert!(stderr(&output).contains("REFUSED"), "{output:?}");
    assert_eq!(
        f.count("SELECT count(*) FROM isolation_incident_resolutions"),
        0
    );
    assert_eq!(f.next_seq(), before);
}

/// 缺參數、未知裁決值、空說明、不安全 incident id → 用法錯誤（退出 2），不開 store 寫入。
#[test]
fn m5_iso6_cli_resolve_missing_or_invalid_arguments_are_usage_errors() {
    let f = Fixture::new();
    let incident = f.incident("before_agent", "leak");
    let before = f.next_seq();
    let cases: Vec<Vec<&str>> = vec![
        vec!["isolation"],
        vec!["isolation", "resolve"],
        vec![
            "isolation",
            "resolve",
            "--resolution",
            "retry",
            "--note",
            "n",
        ],
        vec![
            "isolation",
            "resolve",
            "--incident",
            &incident,
            "--note",
            "n",
        ],
        vec![
            "isolation",
            "resolve",
            "--incident",
            &incident,
            "--resolution",
            "retry",
        ],
        vec![
            "isolation",
            "resolve",
            "--incident",
            &incident,
            "--resolution",
            "cancel",
            "--note",
            "n",
        ],
        vec![
            "isolation",
            "resolve",
            "--incident",
            &incident,
            "--resolution",
            "retry",
            "--note",
            "",
        ],
        vec![
            "isolation",
            "resolve",
            "--incident",
            &incident,
            "--resolution",
            "retry",
            "--note",
            "   ",
        ],
        vec![
            "isolation",
            "resolve",
            "--incident",
            "../isolation-1",
            "--resolution",
            "retry",
            "--note",
            "n",
        ],
        vec![
            "isolation",
            "resolve",
            "--incident",
            &incident,
            "--resolution",
            "retry",
            "--note",
            "n",
            "extra",
        ],
        vec!["isolation", "list", "--incident", &incident],
        vec!["isolation", "unknown"],
    ];
    for args in &cases {
        let output = f.run(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
    }
    assert_eq!(
        f.count("SELECT count(*) FROM isolation_incident_resolutions"),
        0
    );
    assert_eq!(f.next_seq(), before, "用法錯誤不得寫入");
}

/// withdraw 以撤回語意結案；同交易的 decision 帶 hook 傳入的 THALA_OP_ID，
/// host ops 紀錄因此能經 op_id 追到這次裁決的 incident。
#[test]
fn m5_iso6_cli_resolve_withdraw_closes_claim_and_carries_op_id() {
    let f = Fixture::new();
    let incident = f.incident("agent_exited", "diverged");

    let output = f.resolve(&incident, "withdraw", "owner withdraw");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(stdout_json(&output)["resolution"], json!("withdraw"));
    assert_eq!(
        f.resolution(&incident),
        Some(("withdraw".into(), "owner withdraw".into()))
    );
    assert!(!f.claim_open(), "withdraw 必須結案");
    let (op_id, content): (Option<String>, String) = f
        .connection()
        .query_row(
            "SELECT c.op_id, d.content_json FROM decisions d
             JOIN decision_clock c USING(decision_id)
             WHERE d.claim_id = ?1 AND d.kind = 'reject'",
            [f.claim.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(op_id.as_deref(), Some(OP_ID));
    assert!(content.contains(&incident), "{content}");
}

/// list 唯讀：列出全部事故、裁決與清理狀態，不寫入。
#[test]
fn m5_iso6_cli_list_reports_incidents_resolutions_and_cleanup() {
    let f = Fixture::new();
    let empty = f.run(&["isolation", "list"]);
    assert_eq!(empty.status.code(), Some(0), "{empty:?}");
    assert_eq!(stdout_json(&empty), json!({"incidents": []}));

    let cleaned = f.incident("before_agent", "leak");
    let pending = f.incident("agent_exited", "diverged");
    let resolved = f.resolve(&cleaned, "retry", "owner retry");
    assert_eq!(resolved.status.code(), Some(0), "{resolved:?}");
    let resolved_seq = stdout_json(&resolved)["resolved_seq"].clone();
    let cleaned_seq =
        thala_store::write::record_isolation_cleanup(&f.connection(), &cleaned, "home removed", 40)
            .unwrap();
    let before = f.next_seq();
    let rows_before = f.count("SELECT count(*) FROM mutation_audit");

    let output = f.run(&["isolation", "list"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let report = stdout_json(&output);
    let incidents = report["incidents"].as_array().expect("incidents");
    assert_eq!(incidents.len(), 2, "{report}");
    let job = json!({"job": f.job.job.as_ref(), "attempt": f.job.attempt});
    assert_eq!(incidents[0]["incident"], json!(cleaned));
    assert_eq!(incidents[0]["job"], job);
    assert_eq!(incidents[0]["claim"], json!(f.claim.as_ref()));
    assert_eq!(incidents[0]["phase"], json!("before_agent"));
    assert_eq!(incidents[0]["kind"], json!("leak"));
    assert_eq!(incidents[0]["reason"], json!("peer readable"));
    assert_eq!(incidents[0]["detected_unix"], json!(100));
    assert_eq!(
        incidents[0]["resolution"],
        json!({"resolution": "retry", "note": "owner retry",
               "resolved_unix": incidents[0]["resolution"]["resolved_unix"],
               "resolved_seq": resolved_seq})
    );
    assert!(incidents[0]["resolution"]["resolved_unix"]
        .as_u64()
        .is_some());
    assert_eq!(
        incidents[0]["cleanup"],
        json!({"cleaned_unix": 40, "cleaned_seq": cleaned_seq.0, "detail": "home removed"})
    );
    assert_eq!(incidents[1]["incident"], json!(pending));
    assert_eq!(incidents[1]["phase"], json!("agent_exited"));
    assert_eq!(incidents[1]["kind"], json!("diverged"));
    assert_eq!(incidents[1]["resolution"], Value::Null);
    assert_eq!(incidents[1]["cleanup"], Value::Null);
    assert!(
        incidents[0]["detected_seq"].as_u64() < incidents[1]["detected_seq"].as_u64(),
        "{report}"
    );
    assert_eq!(f.next_seq(), before, "list 不得寫入");
    assert_eq!(f.count("SELECT count(*) FROM mutation_audit"), rows_before);
}

/// WP8 的 egress-verdict 與 isolation 已接入 WP4 trial 參數樹；其他 WP4 命令到達正式 handler。
#[test]
fn m5_iso6_cli_trial_dispatch_reaches_wp4_and_wp8_handlers() {
    let f = Fixture::new();
    let help = f.run(&["isolation", "--help"]);
    assert_eq!(help.status.code(), Some(0), "{help:?}");
    let text = String::from_utf8_lossy(&help.stdout);
    assert!(text.contains("resolve") && text.contains("list"), "{text}");

    let egress = f.run(&["egress-verdict", "--help"]);
    assert_eq!(egress.status.code(), Some(0), "{egress:?}");
    assert!(
        String::from_utf8_lossy(&egress.stdout).contains("egress-verdict"),
        "{egress:?}"
    );

    let preflight = f.run(&["preflight"]);
    assert_eq!(preflight.status.code(), Some(3), "{preflight:?}");
    assert!(
        String::from_utf8_lossy(&preflight.stdout).contains("FAIL rc_build_id"),
        "WP4 preflight handler should return its structured readiness result: {preflight:?}"
    );
}

#[cfg(unix)]
mod ops_hook {
    //! host ops hook：resolve／list 的命令名保留末層動作，旗標只記名稱，不記 `--note` 內容。
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::process::Command;

    use thala_domain::intervention::OperatorActionRecord;

    // 每次呼叫記一行（%q 轉義 `sh -c` 腳本內的換行）。
    const DOCKER_STUB: &str = r#"#!/usr/bin/env bash
{ printf '%q ' "$@"; printf '\n'; } >> "${DOCKER_LOG:?}"
case "${1:-}" in
  inspect)
    if [[ " $* " == *"Mounts"* ]]; then printf '%s\n' "${THALA_HOST_ROOT}/config"; else printf '%s\n' true; fi
    ;;
  ps) printf '%s\n' thala-runtime ;;
  exec)
    if [[ " $* " == *" --capabilities "* ]]; then
      printf '%s\n' ops-receipt/v1
    fi
    exit 100
    ;;
esac
exit 0
"#;

    struct Host {
        dir: tempfile::TempDir,
    }

    impl Host {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let bin = dir.path().join("bin");
            fs::create_dir_all(&bin).unwrap();
            let docker = bin.join("docker");
            fs::write(&docker, DOCKER_STUB).unwrap();
            fs::set_permissions(&docker, fs::Permissions::from_mode(0o755)).unwrap();
            fs::create_dir_all(dir.path().join("host")).unwrap();
            Self { dir }
        }

        fn ops_path(&self) -> PathBuf {
            self.dir.path().join("host/audit/ops.jsonl")
        }

        fn docker_log(&self) -> String {
            fs::read_to_string(self.dir.path().join("docker.log")).unwrap_or_default()
        }

        fn run(&self, args: &[&str]) -> std::process::Output {
            let ctl =
                PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container/thala-ctl");
            Command::new("bash")
                .arg("-c")
                .arg(
                    r#"thala_disk_free_bytes() { printf '%s\n' "100000000000"; }
export -f thala_disk_free_bytes
exec "$THALA_TEST_CTL" "$@"
"#,
                )
                .arg("thala-ctl")
                .args(args)
                .env_clear()
                .env(
                    "PATH",
                    format!("{}:/usr/bin:/bin", self.dir.path().join("bin").display()),
                )
                .env("THALA_TEST_CTL", ctl)
                .env("THALA_HOST_ROOT", self.dir.path().join("host"))
                .env("THALA_IMAGE", "thala-test:local")
                .env("THALA_CONTAINER", "thala-runtime")
                .env("THALA_HOST_ROOT_FSTYPE", "ext4")
                .env("THALA_HOST_DISK_PATHS", "/var/lib/docker")
                .env("THALA_HOST_DISK_CRITICAL_GIB", "100")
                .env("THALA_HOST_DISK_HYSTERESIS_GIB", "20")
                .env("DOCKER_LOG", self.dir.path().join("docker.log"))
                .output()
                .unwrap()
        }

        fn records(&self) -> (String, Vec<OperatorActionRecord>) {
            let text = fs::read_to_string(self.ops_path()).unwrap_or_default();
            let records = text
                .lines()
                .filter(|line| !line.trim().is_empty())
                .map(|line| serde_json::from_str(line).expect("OperatorActionRecord"))
                .collect();
            (text, records)
        }
    }

    const NOTE: &str = "owner-note-iso6-should-not-be-logged";

    #[test]
    fn m5_iso6_ops_hook_records_resolve_subcommand_without_note_content() {
        let host = Host::new();
        let separate = [
            "exec",
            "trial",
            "isolation",
            "resolve",
            "--incident",
            "isolation-7",
            "--resolution",
            "withdraw",
            "--note",
            NOTE,
        ];
        let note_flag = format!("--note={NOTE}");
        let joined = [
            "exec",
            "trial",
            "isolation",
            "resolve",
            "--incident=isolation-8",
            "--resolution=retry",
            note_flag.as_str(),
        ];
        for args in [&separate[..], &joined[..]] {
            let output = host.run(args);
            assert_eq!(output.status.code(), Some(0), "{args:?}: {output:?}");
        }

        let (text, records) = host.records();
        assert_eq!(records.len(), 2, "{text}");
        for record in &records {
            assert_eq!(record.command, "exec trial isolation resolve", "{text}");
            assert_eq!(
                record.flag_names,
                ["--incident", "--resolution", "--note"],
                "{text}"
            );
            assert!(record.mutating);
            assert_eq!(record.claim, None);
            assert_eq!(record.declared_purpose, None);
        }
        assert!(!text.contains(NOTE), "ops.jsonl 不得記 --note 內容：{text}");
        assert!(!text.contains("owner-note"), "{text}");

        // 追溯：容器內 resolve 帶著該行的 op_id 執行（store 以 THALA_OP_ID 連回裁決）。
        let log = host.docker_log();
        for (record, incident) in records.iter().zip(["isolation-7", "isolation-8"]) {
            let line = log
                .lines()
                .find(|line| {
                    line.contains("trial isolation resolve")
                        && line.contains(&format!("THALA_OP_ID={}", record.op_id))
                })
                .unwrap_or_else(|| panic!("缺少帶 op_id 的 resolve：{log}"));
            assert!(line.contains(incident), "{line}");
        }
    }

    #[test]
    fn m5_iso6_ops_hook_records_list_and_drops_unknown_isolation_tokens() {
        let host = Host::new();
        for args in [
            &["exec", "trial", "isolation", "list"][..],
            &["exec", "trial", "isolation", NOTE][..],
            &["exec", "trial", "isolation"][..],
        ] {
            host.run(args);
        }
        let (text, records) = host.records();
        let commands: Vec<&str> = records.iter().map(|r| r.command.as_str()).collect();
        assert_eq!(
            commands,
            [
                "exec trial isolation list",
                "exec trial isolation",
                "exec trial isolation"
            ],
            "{text}"
        );
        assert!(!text.contains(NOTE), "未知位置參數不得進命令名：{text}");
    }
}
