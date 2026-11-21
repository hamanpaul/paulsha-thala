//! F-EGR1/2/3/10/11/12：經正式 CLI 判定，僅合成證據，不宣稱 host/root 實測。
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use serde_json::{json, Value};

#[path = "support/capture.rs"]
mod capture;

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
                 VALUES ('job', 1, 'tcp', 'ESTABLISHED', 3000, '203.0.113.9:443', 24100);
             INSERT INTO egress_resolutions(job_id, attempt, harness, hosts_json, ips_json,
                 unresolved_json, recorded_unix, recorded_seq)
                 VALUES ('job', 1, 'codex', '[\"allowed.example\"]', '[\"203.0.113.9\"]', '[]', 1, 1000);"
        ).unwrap();
        Self { root }
    }

    fn config(&self) -> thala_daemon::config::DaemonConfig {
        thala_daemon::config::load_config(self.root.path().join("config.json")).unwrap()
    }

    fn state(&self, name: &str) -> std::path::PathBuf {
        Path::new(&self.config().paths.state_dir).join(name)
    }

    fn run(&self, input: &[u8]) -> Output {
        let sealed = serde_json::from_slice::<Value>(input)
            .ok()
            .filter(|value| {
                value.get("integrity").is_none()
                    && value["session"].as_str() == Some("session-1")
                    && value["events"]
                        .as_array()
                        .is_some_and(|events| !events.is_empty())
            })
            .map(|mut value| {
                let raw = self.root.path().join("session-1.jsonl");
                let lines = value["events"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|e| format!("{e}\n"))
                    .collect::<String>();
                fs::write(&raw, lines).unwrap();
                value["integrity"] = capture::seal(&raw, [0, 4_000_000_000_000]);
                serde_json::to_vec(&value).unwrap()
            });
        let input = sealed.as_deref().unwrap_or(input);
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

    fn rows(&self) -> Vec<thala_domain::trial::EgressVerdictRecord> {
        let connection =
            thala_store::connection::open_path(Path::new(&self.config().paths.state_db)).unwrap();
        thala_store::facts::load_egress_verdicts(&connection, Some("session-1")).unwrap()
    }

    /// daemon 每輪由 store 推導的 doctor 條目（CLI 本身不寫 `daemon-doctor.json`）。
    #[cfg(unix)]
    fn derived_doctor(&self) -> Vec<thala_domain::projection::DoctorEntry> {
        let connection =
            thala_store::connection::open_path(Path::new(&self.config().paths.state_db)).unwrap();
        thala_daemon::isolation_run::store_derived_doctor_entries(&connection)
    }

    /// 由 store 的 `egress_verdicts` 還原 session 最新判定（取代舊 state/egress-verdicts 檔）。
    fn verdict(&self) -> Value {
        let rows = self.rows();
        let mut jobs: Vec<Value> = Vec::new();
        let mut container: Vec<Value> = Vec::new();
        for r in &rows {
            let verdict = serde_json::to_value(&r.verdict).unwrap();
            match &r.job {
                Some(job) => {
                    let entry =
                        json!({"job": job, "egress_suspect": r.egress_suspect, "verdict": verdict});
                    match jobs.iter_mut().find(|j| j["job"] == entry["job"]) {
                        Some(slot) => *slot = entry,
                        None => jobs.push(entry),
                    }
                }
                None => container.push(verdict),
            }
        }
        json!({"session": "session-1", "jobs": jobs, "container": container})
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
        assert!(
            !f.state("daemon-doctor.json").exists(),
            "CLI 不得讀改寫共用 daemon-doctor.json"
        );
        #[cfg(unix)]
        {
            let doctor = f.derived_doctor();
            let entries: Vec<_> = doctor
                .iter()
                .filter(|e| e.kind == thala_domain::projection::DoctorKind::UnexpectedEgress)
                .collect();
            assert_eq!(entries.len(), 1);
            assert_eq!(
                serde_json::to_value(&entries[0].job).unwrap(),
                json!({"job":"job", "attempt":1})
            );
            assert_eq!(entries[0].claim.as_ref().map(AsRef::as_ref), Some("claim"));
        }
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
        assert!(f.rows().is_empty());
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
    assert!(f.rows().is_empty());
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
    assert!(!f.state("daemon-doctor.json").exists());
    #[cfg(unix)]
    {
        let entries = f.derived_doctor();
        assert_eq!(
            entries[0].kind,
            thala_domain::projection::DoctorKind::UnexpectedEgress
        );
        assert!(entries[0].job.is_none());
    }
}

#[test]
fn m5_egr2_cli_missing_launch_ips_cannot_fall_back_to_clean() {
    let f = Fixture::new();
    thala_store::connection::open_path(Path::new(&f.config().paths.state_db))
        .unwrap()
        .execute_batch("DROP TRIGGER egress_resolutions_no_delete; DELETE FROM egress_resolutions;")
        .unwrap();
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

// 審查 #8b-2：判定只進 store（不寫 state/egress-verdicts）；同判定重跑不重寫；
// egress_suspect 由 store 歷史推導（先前違規後，後續乾淨證據仍維持 suspect）。
#[test]
fn m5_egr1_cli_verdicts_live_in_store_idempotent_and_suspect_sticky() {
    let f = Fixture::new();
    let bad = f.request(Some("evil.example")).to_string();
    assert_eq!(f.run(bad.as_bytes()).status.code(), Some(3));
    let first = f.rows().len();
    assert!(first >= 2, "job 與 container 皆應落表");
    assert!(!f.state("egress-verdicts").exists());
    assert_eq!(f.run(bad.as_bytes()).status.code(), Some(3));
    assert_eq!(f.rows().len(), first, "同判定重跑不得追加列");

    // 之後同 session 只有乾淨證據：job 判定 clean，但 suspect 由歷史維持。
    let clean = f.request(None).to_string();
    let output = f.run(clean.as_bytes());
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let job_rows: Vec<_> = f.rows().into_iter().filter(|r| r.job.is_some()).collect();
    let latest = job_rows.last().unwrap();
    assert!(latest.egress_suspect);
    assert_eq!(latest.verdict, thala_domain::trial::EgressVerdict::Clean);
}

// F-EGR4/F-EGR10，審查 #15：另一 harness 的 launch DNS 屬 daemon；
// 移除 qname＋解析時間的排除規則，第一個 job 就會被誤判 Violation。
fn parallel_dns_fixture(recorded_unix: u64) -> Fixture {
    let f = Fixture::new();
    let connection =
        thala_store::connection::open_path(Path::new(&f.config().paths.state_db)).unwrap();
    connection
        .execute_batch(
            "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
             agent_model, shell, stage_contract_digest, input_manifest_digest,
             input_manifest_json, skill_list_digest, reservation_id, generation, state,
             is_current, terminal_collected, created_seq, launched_unix)
             VALUES ('peer', 1, 'claim', 'stage', 'builder', 'pi', 'model', 'bash',
             'stage', 'input', '{}', 'skills', 'peer-res', 0, 'terminal', 1, 1, 4, 1);
         INSERT INTO job_result_clock VALUES ('peer', 1, 9);
         INSERT INTO egress_samples(job_id, attempt, proto, socket_state,
             observed_unix_ms, remote_addr, uid)
             VALUES ('peer', 1, 'tcp', 'ESTABLISHED', 3000, '203.0.113.9:443', 24101);",
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO egress_resolutions(job_id, attempt, harness, hosts_json, ips_json,
             unresolved_json, recorded_unix, recorded_seq)
             VALUES ('peer', 1, 'pi', '[\"allowed.example\",\"peer-harness.example\"]',
             '[\"203.0.113.9\"]', '[]', ?1, 1001)",
            [recorded_unix],
        )
        .unwrap();
    f
}

fn dns_event(at: u64, qname: &str) -> Value {
    json!({
        "observed_unix_ms": at, "container_addr": "172.18.0.2:41000",
        "remote_addr": "192.0.2.53:53", "proto": "udp", "sni": null,
        "dns_qname": qname, "session": "session-1"
    })
}

#[test]
fn m5_egr10_cli_daemon_dns_for_parallel_harness_is_not_job_violation() {
    // 雙向 5 秒邊界皆包含；job 時窗以外的 daemon DNS 也不算容器違規。
    for (recorded_unix, at) in [(6, 1000), (4, 9000), (5, 10000)] {
        let f = parallel_dns_fixture(recorded_unix);
        let mut input = f.request(Some("allowed.example"));
        let event = dns_event(at, "peer-harness.example");
        let mut unnamed = event.clone();
        unnamed["dns_qname"] = Value::Null; // conntrack 與名稱證據分開紀錄。
        input["events"]
            .as_array_mut()
            .unwrap()
            .extend([unnamed, event]);
        let output = f.run(input.to_string().as_bytes());
        assert!(output.status.success(), "{recorded_unix}/{at}: {output:?}");
        let report = f.verdict();
        assert_eq!(report["jobs"].as_array().unwrap().len(), 2);
        for job in report["jobs"].as_array().unwrap() {
            assert_eq!(job["verdict"], "clean");
            assert_eq!(job["egress_suspect"], false);
        }
        assert_eq!(report["container"], json!(["clean"]));
    }
}

/// 出關整合修正包 P6（R64）：沒有明確 owner 的事件改對照各 harness 白名單聯集，所以「另一 harness 的主機」
/// 要由 job 自己的 UID 持有才仍是該 job 的 Violation；`own=true` 的案例補上該 job 持有 socket 的樣本。
/// 無主的同一事件改由 `m5_p6_r64_cli_unowned_peer_harness_host_is_clean` 驗證。
fn own_socket(f: &Fixture, event: &Value) {
    let connection =
        thala_store::connection::open_path(Path::new(&f.config().paths.state_db)).unwrap();
    connection
        .execute(
            "INSERT INTO egress_samples(job_id, attempt, proto, socket_state, observed_unix_ms,
                 remote_addr, uid, local_addr)
             VALUES ('job', 1, ?1, 'ESTABLISHED', ?2, ?3, 24100, ?4)",
            rusqlite::params![
                event["proto"].as_str().unwrap(),
                event["observed_unix_ms"].as_u64().unwrap(),
                event["remote_addr"].as_str().unwrap(),
                event["container_addr"].as_str().unwrap(),
            ],
        )
        .unwrap();
}

#[test]
fn m5_egr4_cli_job_dns_outside_resolution_match_still_violates() {
    for (at, host, dns, own) in [
        (6001, "peer-harness.example", true, true), // 與紀錄差 5001ms。
        (4000, "evil.example", true, false),        // 無對應解析的白名單外查詢。
        (4000, "peer-harness.example", false, true), // 只豁免 DNS，不豁免 TLS 外連。
    ] {
        let f = parallel_dns_fixture(1);
        let mut input = f.request(Some("allowed.example"));
        let mut event = dns_event(at, host);
        if !dns {
            event["dns_qname"] = Value::Null;
            event["sni"] = json!(host);
            event["proto"] = json!("tcp");
            event["remote_addr"] = json!("203.0.113.10:443");
        }
        if own {
            own_socket(&f, &event);
        }
        input["events"].as_array_mut().unwrap().push(event);
        let output = f.run(input.to_string().as_bytes());
        assert_eq!(output.status.code(), Some(3), "{at}/{host}: {output:?}");
        let report = f.verdict();
        let job = report["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|j| j["job"]["job"] == "job")
            .unwrap();
        assert_eq!(job["verdict"]["violation"]["hosts"], json!([host]));
        assert_eq!(job["egress_suspect"], true);
    }
}

/// R64（owner 裁決 2026-11-17）：無主的 DNS／TLS 若是另一 harness 白名單內的主機，經正式 CLI 判 Clean；
/// 聯集外的第三方仍是 Violation 且 job 標 suspect。
#[test]
fn m5_p6_r64_cli_unowned_peer_harness_host_is_clean() {
    for (at, host, dns, clean) in [
        (6001, "peer-harness.example", true, true),
        (4000, "peer-harness.example", false, true),
        (4000, "evil.example", true, false),
    ] {
        let f = parallel_dns_fixture(1);
        let mut input = f.request(Some("allowed.example"));
        let mut event = dns_event(at, host);
        if !dns {
            event["dns_qname"] = Value::Null;
            event["sni"] = json!(host);
            event["proto"] = json!("tcp");
            event["remote_addr"] = json!("203.0.113.10:443");
        }
        input["events"].as_array_mut().unwrap().push(event);
        let output = f.run(input.to_string().as_bytes());
        assert_eq!(
            output.status.code(),
            Some(if clean { 0 } else { 3 }),
            "{at}/{host}: {output:?}"
        );
        let report = f.verdict();
        let job = report["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|j| j["job"]["job"] == "job")
            .unwrap();
        if clean {
            assert_eq!(job["verdict"], "clean", "{at}/{host}");
            assert_eq!(job["egress_suspect"], false);
        } else {
            assert_eq!(job["verdict"]["violation"]["hosts"], json!([host]));
            assert_eq!(job["egress_suspect"], true);
        }
    }
}

#[test]
fn m5_egr10_cli_only_daemon_dns_does_not_supply_job_evidence() {
    let f = parallel_dns_fixture(4);
    let input = json!({"session": "session-1", "events": [
        dns_event(4000, "peer-harness.example")
    ]});
    let output = f.run(input.to_string().as_bytes());
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let report = f.verdict();
    for job in report["jobs"].as_array().unwrap() {
        assert_eq!(job["verdict"], "no_host_evidence");
        assert_eq!(job["egress_suspect"], false);
    }
    assert_eq!(report["container"], json!(["clean"]));
}

#[test]
fn p13_nonempty_events_without_integrity_remain_no_host_evidence() {
    let f = Fixture::new();
    let mut request = f.request(Some("allowed.example"));
    request["integrity"] = Value::Null;
    let output = f.run(request.to_string().as_bytes());
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    assert_eq!(f.verdict()["jobs"][0]["verdict"], "no_host_evidence");
}
