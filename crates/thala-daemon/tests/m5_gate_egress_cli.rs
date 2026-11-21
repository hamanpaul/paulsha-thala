#![cfg(feature = "test-support")]
//! WP8 rv5 #3：真的 local gate launch（daemon＋Core）→ 正式 `thala trial egress-verdict` CLI。
//! launch 為無 harness 的 gate job 寫空白名單解析紀錄；同時段 harness 與 gate 都乾淨 → 退出碼 0，
//! gate 時窗內有歸因到它的 host 外連 → Violation（退出碼 3）。

#[path = "support/capture.rs"]
mod capture;
mod common;

use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

fn run_gate_to_completion(
    fixture: &mut common::wp10_core::ReadyLocalGateFixture,
) -> (String, u64, u64) {
    let scenario = fixture
        .runtime
        .write_scenario(&json!({"paid_call": false}))
        .unwrap();
    let fake_env = fixture
        .runtime
        .fake_harness_env("codex", &scenario)
        .unwrap();
    common::launch::add_fake_harness_environment(&mut fixture.config, fake_env);
    let mut daemon = common::daemon::spawn_daemon(&fixture.runtime, &fixture.config).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let collected: bool = fixture
            .connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
                |row| row.get(0),
            )
            .unwrap();
        if collected {
            break;
        }
        assert!(Instant::now() < deadline, "gate launch／harvest 逾時");
        if let Some(status) = daemon.try_wait().unwrap() {
            panic!("daemon 提前結束：{status}");
        }
        thread::sleep(Duration::from_millis(10));
    }
    daemon.kill().unwrap();
    daemon.wait().unwrap();
    let (launched, terminal): (u64, u64) = fixture
        .connection
        .query_row(
            "SELECT j.launched_unix, c.terminal_unix FROM jobs j
             JOIN job_result_clock c USING(job_id, attempt) WHERE j.job_id = ?1 AND j.attempt = ?2",
            rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    (fixture.job.claim.as_ref().to_owned(), launched, terminal)
}

fn event(ms: u64, container: &str, remote: &str, sni: &str) -> Value {
    json!({"observed_unix_ms": ms, "container_addr": container, "remote_addr": remote,
           "proto": "tcp", "sni": sni, "dns_qname": null, "session": "s"})
}

fn verdict_cli(
    fixture: &common::wp10_core::ReadyLocalGateFixture,
    events: Vec<Value>,
) -> (Option<i32>, Value) {
    use std::io::Write;
    use std::process::Stdio;
    common::initialize_test_store(&fixture.config).unwrap();
    let config_path = common::cli::write_config(&fixture.runtime, &fixture.config).unwrap();
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_thala"))
        .arg("--config")
        .arg(config_path)
        .args(["trial", "egress-verdict"])
        .env_clear()
        .env("HOME", &fixture.config.paths.credential_source_home)
        .current_dir(fixture.runtime.root.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let raw = fixture.runtime.root.path().join("s.jsonl");
    std::fs::write(
        &raw,
        events.iter().map(|e| format!("{e}\n")).collect::<String>(),
    )
    .unwrap();
    let integrity = capture::seal(&raw, [0, 4_000_000_000_000]);
    let body = json!({"session": "s", "events": events, "integrity": integrity}).to_string();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(body.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    let rows = thala_store::facts::load_egress_verdicts(&fixture.connection, Some("s")).unwrap();
    let gate = rows
        .iter()
        .rev()
        .find(|r| r.job.as_ref() == Some(&fixture.job.r#ref))
        .map(|r| serde_json::to_value(&r.verdict).unwrap())
        .unwrap_or(Value::Null);
    (output.status.code(), gate)
}

#[test]
fn m5_egr2_real_gate_launch_then_cli_clean_and_violation() {
    let mut fixture = common::wp10_core::ready_local_gate_fixture("rv5-gate-egress");
    let (claim, launched, _terminal) = run_gate_to_completion(&mut fixture);

    // launch 必須為 gate 寫空白名單解析紀錄（hosts／ips 皆空），不得略過。
    let rows =
        thala_store::facts::load_egress_resolutions(&fixture.connection, Some(&fixture.job.r#ref))
            .unwrap();
    assert_eq!(rows.len(), 1, "gate launch 須寫一筆解析紀錄：{rows:?}");
    assert!(rows[0].hosts.is_empty() && rows[0].ips.is_empty());

    // 同時段的 harness job：白名單含 allowed.example → 203.0.113.9。
    fixture
        .connection
        .execute_batch(&format!(
            "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                 agent_model, shell, stage_contract_digest, input_manifest_digest,
                 input_manifest_json, skill_list_digest, reservation_id, generation, state,
                 is_current, terminal_collected, created_seq, launched_unix)
                 VALUES ('harness-job', 1, '{claim}', 'stage', 'builder', 'codex', 'model', 'bash',
                 'stage', 'input', '{{}}', 'skills', 'res-h', 0, 'terminal', 1, 1, 90000, {launched});
             INSERT INTO job_result_clock VALUES ('harness-job', 1, {launched});
             INSERT INTO egress_resolutions(job_id, attempt, harness, hosts_json, ips_json,
                 unresolved_json, recorded_unix, recorded_seq)
                 VALUES ('harness-job', 1, 'codex', '[\"allowed.example\"]', '[\"203.0.113.9\"]', '[]', 1, 90001);
             INSERT INTO egress_samples(job_id, attempt, proto, socket_state, observed_unix_ms,
                 remote_addr, uid, local_addr)
                 VALUES ('harness-job', 1, 'tcp', 'ESTABLISHED', {ms}, '203.0.113.9:443', 24100, '172.18.0.2:40000');",
            ms = launched * 1000
        ))
        .unwrap();
    let ms = launched * 1000;

    // 兩者同時段都乾淨：gate 不得因缺證據被判 NoHostEvidence，CLI 退出碼 0。
    let clean = event(ms, "172.18.0.2:40000", "203.0.113.9:443", "allowed.example");
    let (code, gate) = verdict_cli(&fixture, vec![clean.clone()]);
    assert_eq!(gate, json!("clean"), "gate 時窗內無歸因外連須為 Clean");
    assert_eq!(code, Some(0));

    // gate 時窗內有歸因到 gate 的外連 → Violation。
    fixture
        .connection
        .execute(
            "INSERT INTO egress_samples(job_id, attempt, proto, socket_state, observed_unix_ms,
                 remote_addr, uid, local_addr)
             VALUES (?1, ?2, 'tcp', 'ESTABLISHED', ?3, '198.51.100.5:443', 24101, '172.18.0.2:40001')",
            rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt, ms],
        )
        .unwrap();
    let leak = event(ms, "172.18.0.2:40001", "198.51.100.5:443", "evil.example");
    let (code, gate) = verdict_cli(&fixture, vec![clean, leak]);
    assert_eq!(code, Some(3));
    assert_eq!(
        gate["violation"]["remote_addrs"],
        json!(["198.51.100.5:443"]),
        "{gate}"
    );
}
