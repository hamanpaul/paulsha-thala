//! R101-F15：`trial egress-verdict` 經 stdin 接受同一凍結內多段 session（串接紀錄＋DB 排空證明）。
//! 只用合成證據；沒有 host／conntrack 實測。
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};

struct Fixture {
    root: tempfile::TempDir,
}

const A: &str = "20261121000000-0001";
const B: &str = "20261121000500-0002";

impl Fixture {
    /// 兩個 job：j1 在 [1000s, 1100s]、j2 在 [3000s, 3100s]；空檔預期為 [2000s, 2005s]。
    fn new(extra: &str) -> Self {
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
        let mut sql = String::from(
            "INSERT INTO specs(spec_id,version,content_json,content_digest,created_seq) VALUES ('spec', 1, '{}', 'digest', 1);
             INSERT INTO workflows(workflow_identity,kind,version,definition_json) VALUES ('wf', 'classify_children', 1, '{}');
             INSERT INTO claims(claim_id, root_claim_id, repo, target_branch, spec_id,
                 spec_version, workflow_identity, authorization_version, created_seq)
                 VALUES ('claim', 'claim', 'org/repo', 'main', 'spec', 1, 'wf', 1, 2);
             INSERT INTO dispatch_gates(gate_id, reason, origin, detail, opened_seq)
                 VALUES ('drain:1', 'drain', 'upgrade', 'fixture', 10);
             INSERT INTO notifications(claim_id, kind, cursor_seq, event_id, created_at_core)
                 VALUES (NULL, 'dispatch_gate_changed', 10, 'ev-10', 1500);",
        );
        for (job, start, end) in [("j1", 1000, 1100), ("j2", 3000, 3100)] {
            sql.push_str(&format!(
                "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                     agent_model, shell, stage_contract_digest, input_manifest_digest,
                     input_manifest_json, skill_list_digest, reservation_id, generation, state,
                     is_current, terminal_collected, created_seq, launched_unix)
                     VALUES ('{job}', 1, 'claim', 'stage', 'builder', 'codex', 'model', 'bash',
                     'stage', 'input', '{{}}', 'skills', '{job}', 0, 'terminal', 1, 1, 3, {start});
                 INSERT INTO job_result_clock VALUES ('{job}', 1, {end});
                 INSERT INTO egress_samples(job_id, attempt, proto, socket_state,
                     observed_unix_ms, remote_addr, uid)
                     VALUES ('{job}', 1, 'tcp', 'ESTABLISHED', {}, '203.0.113.9:443', 24100);
                 INSERT INTO egress_resolutions(job_id, attempt, harness, hosts_json, ips_json,
                     unresolved_json, recorded_unix, recorded_seq)
                     VALUES ('{job}', 1, 'codex', '[\"allowed.example\"]', '[\"203.0.113.9\"]', '[]', 1, 1000);",
                (start + 50) * 1000
            ));
        }
        sql.push_str(extra);
        connection.execute_batch(&sql).unwrap();
        Self { root }
    }

    fn config(&self) -> thala_daemon::config::DaemonConfig {
        thala_daemon::config::load_config(self.root.path().join("config.json")).unwrap()
    }

    fn run(&self, input: &Value) -> Output {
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
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.to_string().as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }

    /// session 的每個 job 最新判定。
    fn verdicts(&self, session: &str) -> Vec<(String, Value)> {
        let connection =
            thala_store::connection::open_path(Path::new(&self.config().paths.state_db)).unwrap();
        let mut rows: Vec<(String, Value)> =
            thala_store::facts::load_egress_verdicts(&connection, Some(session))
                .unwrap()
                .into_iter()
                .filter_map(|r| {
                    r.job.map(|job| {
                        (
                            job.job.to_string(),
                            serde_json::to_value(&r.verdict).unwrap(),
                        )
                    })
                })
                .collect();
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        rows
    }
}

fn event(session: &str, at_ms: u64) -> Value {
    json!({"observed_unix_ms": at_ms, "container_addr": "172.18.0.2:40000",
        "remote_addr": "203.0.113.9:443", "proto": "tcp", "sni": "allowed.example",
        "dns_qname": null, "session": session})
}

fn receipt(session: &str, container: &str, window: [u64; 2], events: &[Value]) -> Value {
    let raw: Vec<u8> = events
        .iter()
        .flat_map(|e| format!("{e}\n").into_bytes())
        .collect();
    json!({"version":1,"session":session,"boot_id":"boot","container_id":container,
        "container_ip":"172.18.0.2","processes":[[1,"fixture-start"]],
        "started_unix_ms":window[0],"checked_unix_ms":window[1],"ended_unix_ms":window[1],
        "invalid":[],"events_sha256":format!("{:x}",Sha256::digest(&raw)),
        "events_digest":thala_domain::digest::Digest::of(&events)})
}

fn link() -> Value {
    json!({"version":1,"reason":"upgrade-image","previous_session":A,
        "previous_ended_unix_ms":2_000_000,"previous_container_id":"old-container",
        "session":B,"started_unix_ms":2_005_000,"container_id":"new-container",
        "drain_basis":{},"recorded_unix_ms":2_005_000})
}

fn request() -> Value {
    let a_events = vec![event(A, 1_050_000)];
    let b_events = vec![event(B, 3_050_000)];
    json!({
        "session": B,
        "events": b_events,
        "integrity": receipt(B, "new-container", [2_005_000, 4_000_000], &b_events),
        "link": link(),
        "previous": [{
            "session": A,
            "events": a_events,
            "integrity": receipt(A, "old-container", [900_000, 2_000_000], &a_events),
        }],
    })
}

fn clean(rows: &[(String, Value)]) -> bool {
    rows.len() == 2 && rows.iter().all(|(_, verdict)| verdict == "clean")
}

#[test]
fn chained_sessions_with_drain_proof_judge_jobs_in_both_sessions() {
    let f = Fixture::new("");
    let output = f.run(&request());
    assert!(output.status.success(), "{output:?}");
    assert!(clean(&f.verdicts(B)), "{:?}", f.verdicts(B));
}

#[test]
fn job_in_the_gap_collapses_to_no_host_evidence() {
    // 與 j1／j2 無關的第三個 job 在空檔內 launched。
    let f = Fixture::new(
        "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
             agent_model, shell, stage_contract_digest, input_manifest_digest,
             input_manifest_json, skill_list_digest, reservation_id, generation, state,
             is_current, terminal_collected, created_seq, launched_unix)
         VALUES ('gap', 1, 'claim', 'stage', 'builder', 'codex', 'model', 'bash',
             'stage', 'input', '{}', 'skills', 'gap', 0, 'launched', 1, 0, 3, 2002);",
    );
    let output = f.run(&request());
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let rows = f.verdicts(B);
    assert!(
        rows.iter()
            .filter(|(job, _)| job != "gap")
            .all(|(_, verdict)| verdict == "no_host_evidence"),
        "{rows:?}"
    );
}

#[test]
fn missing_or_late_drain_collapses_to_no_host_evidence() {
    // Drain 在空檔中途才開。
    let f = Fixture::new("UPDATE notifications SET created_at_core = 2003 WHERE cursor_seq = 10;");
    let output = f.run(&request());
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    assert!(f
        .verdicts(B)
        .iter()
        .all(|(_, verdict)| verdict == "no_host_evidence"));
}

#[test]
fn invalid_previous_session_or_missing_link_collapses_to_no_host_evidence() {
    for tamper in ["invalid", "no-link", "forged-digest"] {
        let f = Fixture::new("");
        let mut input = request();
        match tamper {
            "invalid" => {
                input["previous"][0]["integrity"]["invalid"] = json!(["capture identity changed"])
            }
            "no-link" => {
                input.as_object_mut().unwrap().remove("link");
            }
            _ => input["previous"][0]["events"][0]["sni"] = json!("evil.example"),
        }
        let output = f.run(&input);
        assert_eq!(output.status.code(), Some(3), "{tamper}: {output:?}");
        assert!(
            f.verdicts(B)
                .iter()
                .all(|(_, verdict)| verdict == "no_host_evidence"),
            "{tamper}: {:?}",
            f.verdicts(B)
        );
    }
}

#[test]
fn single_session_request_is_unchanged() {
    let f = Fixture::new("");
    let events = vec![event(B, 3_050_000)];
    let input = json!({"session": B, "events": events,
        "integrity": receipt(B, "new-container", [900_000, 4_000_000], &events)});
    let output = f.run(&input);
    assert!(output.status.success(), "{output:?}");
    // 舊語意：只判與該 session 事件時窗重疊的 job（j1 在 session 事件範圍之外，不列）。
    let rows = f.verdicts(B);
    assert_eq!(rows, vec![("j2".to_owned(), json!("clean"))]);
}
