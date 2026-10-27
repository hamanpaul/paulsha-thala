//! F-EGR1/2/3/10/11/12：經正式 CLI 判定，僅合成證據，不宣稱 host/root 實測。
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use serde_json::{json, Value};

struct Fixture {
    root: tempfile::TempDir,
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
            "deployment": "container", "egress_allowlist": {"codex": ["allowed.example"]}
        });
        fs::write(root.path().join("config.json"), config.to_string()).unwrap();
        let db = Path::new(paths.state_db.as_str());
        fs::create_dir_all(db.parent().unwrap()).unwrap();
        let connection = thala_store::connection::open_path(db).unwrap();
        connection.execute_batch(
            "INSERT INTO specs(spec_id,version,content_json,content_digest,created_seq) VALUES ('spec', 1, '{}', 'digest', 1);
             INSERT INTO workflows(workflow_identity,kind,version,definition_json) VALUES ('wf', 'classify_children', 1, '{}');
             INSERT INTO claims(claim_id, root_claim_id, repo, target_branch, spec_id,
                 spec_version, workflow_identity, authorization_version, created_seq)
                 VALUES ('claim', 'claim', 'org/repo', 'main', 'spec', 1, 'wf', 1, 2);
             INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                 agent_model, shell, stage_contract_digest, input_manifest_digest,
                 input_manifest_json, skill_list_digest, reservation_id, generation, state,
                 is_current, terminal_collected, created_seq, launched_unix)
                 VALUES ('job', 1, 'claim', 'stage', 'builder', 'codex', 'model', 'bash',
                 'stage', 'input', '{}', 'skills', 'res', 0, 'terminal', 1, 1, 3, 1);
             INSERT INTO job_result_clock VALUES ('job', 1, 9);
             INSERT INTO egress_samples(job_id, attempt, proto, socket_state,
                 observed_unix_ms, remote_addr, uid)
                 VALUES ('job', 1, 'tcp', 'ESTABLISHED', 3000, '203.0.113.9:443', 24100);"
        ).unwrap();
        let resolved = Path::new(&paths.state_dir).join("m5/egress-resolved");
        fs::create_dir_all(&resolved).unwrap();
        fs::write(
            resolved.join("job-1.json"),
            json!({
                "job":"job", "attempt":1, "harness":"codex", "hosts":["allowed.example"],
                "ips":["203.0.113.9"], "unresolved":[]
            })
            .to_string(),
        )
        .unwrap();
        Self { root }
    }

    fn config(&self) -> thala_daemon::config::DaemonConfig {
        thala_daemon::config::load_config(self.root.path().join("config.json")).unwrap()
    }

    fn state(&self, name: &str) -> std::path::PathBuf {
        Path::new(&self.config().paths.state_dir).join(name)
    }

    fn run(&self, input: &[u8]) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_thala"))
            .env_clear()
            .env("HOME", self.root.path())
            .current_dir(self.root.path())
            .arg("--config")
            .arg(self.root.path().join("config.json"))
            .args(["trial", "egress-verdict"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        child.wait_with_output().unwrap()
    }

    fn request(&self, host: Option<&str>) -> Value {
        json!({"session":"session-1", "events":[{
            "observed_unix_ms":2000, "container_addr":"172.18.0.2:40000",
            "remote_addr":"203.0.113.9:443", "proto":"tcp", "sni":host,
            "dns_qname":null, "session":"session-1"
        }]})
    }

    fn verdict(&self) -> Value {
        serde_json::from_slice(&fs::read(self.state("egress-verdicts/session-1.json")).unwrap())
            .unwrap()
    }
}

// Removing the CLI dispatch or either durable side effect must break this test.
#[test]
fn m5_egr1_cli_violation_persists_suspect_and_doctor_idempotently() {
    let f = Fixture::new();
    let input = f.request(Some("evil.example")).to_string();
    for _ in 0..2 {
        let output = f.run(input.as_bytes());
        assert_eq!(output.status.code(), Some(3), "{output:?}");
        let verdict = f.verdict();
        assert_eq!(verdict["jobs"][0]["egress_suspect"], true);
        assert_eq!(
            verdict["jobs"][0]["verdict"]["violation"]["hosts"],
            json!(["evil.example"])
        );
        let doctor: Value =
            serde_json::from_slice(&fs::read(f.state("daemon-doctor.json")).unwrap()).unwrap();
        let entries: Vec<_> = doctor
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "unexpected_egress")
            .collect();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["job"], json!({"job":"job", "attempt":1}));
        assert_eq!(entries[0]["claim"], "claim");
    }
}

#[test]
fn m5_egr2_cli_uses_launch_ips_without_resolving_again() {
    let f = Fixture::new();
    let output = f.run(f.request(None).to_string().as_bytes());
    assert!(output.status.success(), "{output:?}");
    assert_eq!(f.verdict()["jobs"][0]["verdict"], "clean");
    assert_eq!(f.verdict()["jobs"][0]["egress_suspect"], false);
}

#[test]
fn m5_egr3_cli_missing_evidence_records_no_host_evidence() {
    let f = Fixture::new();
    let output = f.run(br#"{"session":"session-1","events":[]}"#);
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let verdict = f.verdict();
    assert_eq!(verdict["jobs"][0]["verdict"], "no_host_evidence");
    assert_eq!(verdict["container"], json!(["no_host_evidence"]));
}

#[test]
fn m5_egr1_cli_rejects_bad_stdin_without_clean_record() {
    let f = Fixture::new();
    for input in [
        "",
        " ",
        "{",
        "{}",
        "null",
        r#"{"session":"../escape","events":[]}"#,
    ] {
        let output = f.run(input.as_bytes());
        assert!(!output.status.success(), "{input}: {output:?}");
        assert!(!f.state("egress-verdicts").exists());
        assert!(!f.state("daemon-doctor.json").exists());
    }
}

#[test]
fn m5_egr1_cli_database_read_failure_never_writes_clean() {
    let f = Fixture::new();
    let connection =
        thala_store::connection::open_path(Path::new(&f.config().paths.state_db)).unwrap();
    connection
        .execute_batch("DROP TABLE judgment_proxy_events")
        .unwrap();
    let output = f.run(f.request(Some("allowed.example")).to_string().as_bytes());
    assert_eq!(output.status.code(), Some(4), "{output:?}");
    assert!(!f.state("egress-verdicts").exists());
}

#[test]
fn m5_egr10_cli_loads_proxy_events_and_egr11_rejects_unmatched_provider() {
    use thala_domain::ids::Seq;
    use thala_domain::judgment_provider::JudgmentProxyEventRecord;
    for matched in [true, false] {
        let f = Fixture::new();
        let connection =
            thala_store::connection::open_path(Path::new(&f.config().paths.state_db)).unwrap();
        thala_store::write::record_judgment_proxy_event(
            &connection,
            &JudgmentProxyEventRecord {
                event_id: String::new(),
                peer_addr: "127.0.0.1:42000".into(),
                peer_uid: Some(23013),
                target: Some("api.typesafe.ai:443".into()),
                refusal: None,
                upstream_local_addr: Some(
                    if matched {
                        "172.18.0.2:40000"
                    } else {
                        "172.18.0.2:40001"
                    }
                    .into(),
                ),
                upstream_remote_addr: Some("203.0.113.9:443".into()),
                opened_unix_ms: 1000,
                closed_unix_ms: 4000,
                bytes_up: 1,
                bytes_down: 0,
                recorded_seq: Seq(0),
            },
        )
        .unwrap();
        let output = f.run(f.request(Some("api.typesafe.ai")).to_string().as_bytes());
        assert_eq!(
            output.status.code(),
            Some(if matched { 0 } else { 3 }),
            "{output:?}"
        );
        let report = f.verdict();
        if matched {
            assert_eq!(report["jobs"][0]["verdict"], "clean");
            assert_eq!(report["container"], json!(["clean"]));
            assert!(!f.state("daemon-doctor.json").exists());
        } else {
            assert_eq!(report["jobs"][0]["egress_suspect"], true);
            assert!(report["container"][0]["judgment_proxy_bypass"].is_object());
        }
    }
}

#[test]
fn m5_egr12_cli_detects_container_violation_outside_job_window() {
    let f = Fixture::new();
    let mut input = f.request(Some("evil.example"));
    input["events"][0]["observed_unix_ms"] = json!(10000);
    let output = f.run(input.to_string().as_bytes());
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let report = f.verdict();
    // job 時窗與 session 時窗不重疊：不評估該 job。
    assert_eq!(report["jobs"], json!([]));
    assert_eq!(report["container"][0]["violation"]["job"], Value::Null);
    assert_eq!(
        report["container"][0]["violation"]["hosts"],
        json!(["evil.example"])
    );
    let entries: Value =
        serde_json::from_slice(&fs::read(f.state("daemon-doctor.json")).unwrap()).unwrap();
    assert_eq!(entries[0]["kind"], "unexpected_egress");
    assert_eq!(entries[0]["job"], Value::Null);
}

#[test]
fn m5_egr2_cli_missing_launch_ips_cannot_fall_back_to_clean() {
    let f = Fixture::new();
    fs::remove_file(f.state("m5/egress-resolved/job-1.json")).unwrap();
    let output = f.run(f.request(None).to_string().as_bytes());
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    assert_eq!(f.verdict()["jobs"][0]["verdict"], "no_host_evidence");
    assert_eq!(f.verdict()["jobs"][0]["egress_suspect"], false);
}

// 一個 job 缺紀錄不得讓整批中止；時窗不重疊的 job 不被評估。
#[test]
fn m5_egr3_cli_per_job_missing_record_continues_and_skips_non_overlapping() {
    let f = Fixture::new();
    let connection =
        thala_store::connection::open_path(Path::new(&f.config().paths.state_db)).unwrap();
    connection
        .execute_batch(
            "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                 agent_model, shell, stage_contract_digest, input_manifest_digest,
                 input_manifest_json, skill_list_digest, reservation_id, generation, state,
                 is_current, terminal_collected, created_seq, launched_unix)
                 VALUES ('lost', 1, 'claim', 'stage', 'builder', 'codex', 'model', 'bash',
                 'stage', 'input', '{}', 'skills', 'res2', 0, 'terminal', 1, 1, 4, 1),
                 ('late', 1, 'claim', 'stage', 'builder', 'codex', 'model', 'bash',
                 'stage', 'input', '{}', 'skills', 'res3', 0, 'terminal', 1, 1, 5, 100);
             INSERT INTO job_result_clock VALUES ('lost', 1, 9), ('late', 1, 200);",
        )
        .unwrap();
    let output = f.run(f.request(None).to_string().as_bytes());
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let jobs = f.verdict()["jobs"].clone();
    let by = |name: &str| {
        jobs.as_array()
            .unwrap()
            .iter()
            .find(|j| j["job"]["job"] == name)
            .cloned()
    };
    assert_eq!(by("job").unwrap()["verdict"], "clean");
    assert_eq!(by("lost").unwrap()["verdict"], "no_host_evidence");
    assert!(by("late").is_none());
}
