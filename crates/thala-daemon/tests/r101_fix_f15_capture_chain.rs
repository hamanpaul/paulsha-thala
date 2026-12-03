//! R101-F15：同一凍結內以「串接 session＋排空證明」接受多段 host capture。
//! 只用合成證據；沒有 host／conntrack 實測。
use std::fs;
use std::path::Path;

use rusqlite::Connection;
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use thala_daemon::trial_sampler::{
    drained_gap_proven, load_host_events_chained, load_host_events_checked,
};

/// 一段 session 的合成檔案：事件、兩份空 stderr、正常結束的收據。
struct Session<'a> {
    name: &'a str,
    container: &'a str,
    window: [u64; 2],
    events_at: &'a [u64],
}

fn write_session(dir: &Path, s: &Session) {
    let events: Vec<Value> = s
        .events_at
        .iter()
        .map(|at| {
            json!({"observed_unix_ms": at, "container_addr": "172.17.0.3:1234",
                "remote_addr": "1.1.1.1:443", "proto": "tcp", "sni": null,
                "dns_qname": null, "session": s.name})
        })
        .collect();
    let mut raw = Vec::new();
    for event in &events {
        raw.extend(serde_json::to_vec(event).unwrap());
        raw.push(b'\n');
    }
    let jsonl = dir.join(format!("{}.jsonl", s.name));
    fs::write(&jsonl, &raw).unwrap();
    for source in ["conntrack", "docker0"] {
        fs::write(dir.join(format!("{}.jsonl.{source}.stderr", s.name)), b"").unwrap();
    }
    let receipt = json!({
        "version": 1, "session": s.name, "boot_id": "boot", "container_id": s.container,
        "container_ip": "172.17.0.3", "processes": [[100, "1000"]],
        "started_unix_ms": s.window[0], "checked_unix_ms": s.window[1],
        "ended_unix_ms": s.window[1], "invalid": [],
        "events_sha256": format!("{:x}", Sha256::digest(&raw)),
        "events_digest": thala_domain::digest::Digest::of(&events),
    });
    fs::write(
        dir.join(format!("{}.jsonl.integrity.json", s.name)),
        receipt.to_string(),
    )
    .unwrap();
}

fn write_link(dir: &Path, previous: &Session, next: &Session) {
    let link = json!({
        "version": 1, "reason": "upgrade-image",
        "previous_session": previous.name, "previous_ended_unix_ms": previous.window[1],
        "previous_container_id": previous.container,
        "session": next.name, "started_unix_ms": next.window[0],
        "container_id": next.container,
        "drain_basis": {"sealed": {"active_jobs": 0}, "resumed": {"active_jobs": 0}},
        "recorded_unix_ms": next.window[0],
    });
    fs::write(
        dir.join(format!("{}.jsonl.chain.json", next.name)),
        link.to_string(),
    )
    .unwrap();
}

fn database(dir: &Path) -> thala_store::connection::StoreConnectionReceipt {
    let connection = thala_store::connection::open_path(&dir.join("state.db")).unwrap();
    connection
        .execute_batch(
            "INSERT INTO specs(spec_id,version,content_json,content_digest,created_seq) VALUES ('spec', 1, '{}', 'digest', 1);
             INSERT INTO workflows(workflow_identity,kind,version,definition_json) VALUES ('wf', 'classify_children', 1, '{}');
             INSERT INTO claims(claim_id, root_claim_id, repo, target_branch, spec_id,
                 spec_version, workflow_identity, authorization_version, created_seq)
                 VALUES ('claim', 'claim', 'org/repo', 'main', 'spec', 1, 'wf', 1, 2);",
        )
        .unwrap();
    connection
}

/// Drain gate（秒）：opened／closed 各有一筆 dispatch_gate_changed 通知。
fn drain_gate(connection: &Connection, id: &str, opened: (i64, i64), closed: Option<(i64, i64)>) {
    connection
        .execute(
            "INSERT INTO dispatch_gates(gate_id, reason, origin, detail, opened_seq, closed_seq)
             VALUES (?1, 'drain', 'upgrade', 'fixture', ?2, ?3)",
            rusqlite::params![id, opened.0, closed.map(|c| c.0)],
        )
        .unwrap();
    notify(connection, opened);
    if let Some(closed) = closed {
        notify(connection, closed);
    }
}

fn notify(connection: &Connection, (seq, unix): (i64, i64)) {
    connection
        .execute(
            "INSERT INTO notifications(claim_id, kind, cursor_seq, event_id, created_at_core)
             VALUES (NULL, 'dispatch_gate_changed', ?1, ?2, ?3)",
            rusqlite::params![seq, format!("ev-{seq}"), unix],
        )
        .unwrap();
}

/// terminal_unix＝None 代表尚在 launched（無終態時鐘）。
fn job(connection: &Connection, id: &str, launched: i64, terminal: Option<i64>) {
    connection
        .execute(
            "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                 agent_model, shell, stage_contract_digest, input_manifest_digest,
                 input_manifest_json, skill_list_digest, reservation_id, generation, state,
                 is_current, terminal_collected, created_seq, launched_unix)
             VALUES (?1, 1, 'claim', 'stage', 'builder', 'codex', 'model', 'bash',
                 'stage', 'input', '{}', 'skills', ?1, 0, ?2, 1, ?3, 3, ?4)",
            rusqlite::params![
                id,
                if terminal.is_some() {
                    "terminal"
                } else {
                    "launched"
                },
                i64::from(terminal.is_some()),
                launched
            ],
        )
        .unwrap();
    if let Some(terminal) = terminal {
        connection
            .execute(
                "INSERT INTO job_result_clock VALUES (?1, 1, ?2)",
                rusqlite::params![id, terminal],
            )
            .unwrap();
    }
}

// 兩段 session：A 在舊容器 [1000s, 2000s]，B 在新容器 [2005s, 4000s]；空檔 [2000s, 2005s]。
const A: Session = Session {
    name: "20261121000000-0001",
    container: "old-container",
    window: [1_000_000, 2_000_000],
    events_at: &[1_100_000, 1_900_000],
};
const B: Session = Session {
    name: "20261121000500-0002",
    container: "new-container",
    window: [2_005_000, 4_000_000],
    events_at: &[2_100_000, 3_900_000],
};
const WINDOW: [u64; 2] = [1_000_000, 4_000_000];

fn chained_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    write_session(dir.path(), &A);
    write_session(dir.path(), &B);
    write_link(dir.path(), &A, &B);
    dir
}

/// Drain 自 1500s 開、至 4500s 才關：整段空檔都在關閘中。
fn drained(connection: &Connection) {
    drain_gate(connection, "drain:10", (10, 1500), Some((11, 4500)));
}

#[test]
fn two_sessions_with_drain_proof_are_accepted() {
    let dir = chained_dir();
    let connection = database(dir.path());
    drained(&connection);
    job(&connection, "before", 1100, Some(1800));
    job(&connection, "after", 2100, Some(3000));
    assert!(drained_gap_proven(&connection, 2_000_000, 2_005_000));
    let events = load_host_events_chained(dir.path(), WINDOW, &connection)
        .expect("兩段 session＋排空證明＋串接紀錄必須接受");
    assert_eq!(events.len(), 4, "兩段事件全部帶入");
}

#[test]
fn drain_still_open_at_evidence_time_is_accepted() {
    let dir = chained_dir();
    let connection = database(dir.path());
    drain_gate(&connection, "drain:10", (10, 1500), None);
    assert!(load_host_events_chained(dir.path(), WINDOW, &connection).is_ok());
}

#[test]
fn job_launched_in_the_gap_is_refused() {
    let dir = chained_dir();
    let connection = database(dir.path());
    drained(&connection);
    // 空檔 [2000s, 2005s] 內 launched，且仍未終止。
    job(&connection, "straddler", 2002, None);
    assert!(!drained_gap_proven(&connection, 2_000_000, 2_005_000));
    assert!(load_host_events_chained(dir.path(), WINDOW, &connection).is_err());
}

#[test]
fn job_interval_overlapping_the_gap_is_refused() {
    let dir = chained_dir();
    let connection = database(dir.path());
    drained(&connection);
    // 空檔前啟動、空檔中才終止。
    job(&connection, "overlap", 1800, Some(2003));
    assert!(load_host_events_chained(dir.path(), WINDOW, &connection).is_err());
}

#[test]
fn job_running_across_the_whole_gap_without_terminal_clock_is_refused() {
    let dir = chained_dir();
    let connection = database(dir.path());
    drained(&connection);
    job(&connection, "forever", 1200, None);
    assert!(load_host_events_chained(dir.path(), WINDOW, &connection).is_err());
}

#[test]
fn job_ending_in_the_same_second_as_the_seal_is_not_trusted() {
    let dir = chained_dir();
    let connection = database(dir.path());
    drained(&connection);
    // terminal_unix 只有秒精度：2000s 可能是 2000.9s，晚於 A 的結束（2000.0s）。
    job(&connection, "same-second", 1800, Some(2000));
    assert!(load_host_events_chained(dir.path(), WINDOW, &connection).is_err());
}

#[test]
fn drain_that_reopens_inside_the_gap_is_refused() {
    let dir = chained_dir();
    let connection = database(dir.path());
    // 空檔內曾解除，之後再開另一道 Drain：不是「一直開著」。
    drain_gate(&connection, "drain:10", (10, 1500), Some((11, 2002)));
    drain_gate(&connection, "drain:12", (12, 2003), None);
    assert!(!drained_gap_proven(&connection, 2_000_000, 2_005_000));
    assert!(load_host_events_chained(dir.path(), WINDOW, &connection).is_err());
}

#[test]
fn drain_opened_after_the_gap_started_is_refused() {
    let dir = chained_dir();
    let connection = database(dir.path());
    drain_gate(&connection, "drain:10", (10, 2003), None);
    assert!(load_host_events_chained(dir.path(), WINDOW, &connection).is_err());
}

#[test]
fn missing_drain_gate_or_notification_is_refused() {
    let dir = chained_dir();
    let connection = database(dir.path());
    assert!(
        load_host_events_chained(dir.path(), WINDOW, &connection).is_err(),
        "沒有任何 Drain 紀錄"
    );
    // 有 gate 但開啟通知已被 compaction 刪除：時間不可證。
    connection
        .execute(
            "INSERT INTO dispatch_gates(gate_id, reason, origin, detail, opened_seq)
             VALUES ('drain:10', 'drain', 'upgrade', 'fixture', 10)",
            [],
        )
        .unwrap();
    assert!(load_host_events_chained(dir.path(), WINDOW, &connection).is_err());
}

#[test]
fn non_drain_gate_does_not_prove_dispatch_closed() {
    let dir = chained_dir();
    let connection = database(dir.path());
    connection
        .execute(
            "INSERT INTO dispatch_gates(gate_id, reason, origin, detail, opened_seq)
             VALUES ('intake_closed:10', 'intake_closed', 'operator', 'fixture', 10)",
            [],
        )
        .unwrap();
    notify(&connection, (10, 1500));
    assert!(load_host_events_chained(dir.path(), WINDOW, &connection).is_err());
}

#[test]
fn invalid_session_in_a_chain_is_refused() {
    for target in [A.name, B.name] {
        let dir = chained_dir();
        let connection = database(dir.path());
        drained(&connection);
        let path = dir.path().join(format!("{target}.jsonl.integrity.json"));
        let mut receipt: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        receipt["invalid"] = json!(["capture identity changed"]);
        fs::write(&path, receipt.to_string()).unwrap();
        assert!(
            load_host_events_chained(dir.path(), WINDOW, &connection).is_err(),
            "{target}"
        );
    }
}

#[test]
fn unsealed_last_session_is_refused() {
    let dir = chained_dir();
    let connection = database(dir.path());
    drained(&connection);
    let path = dir.path().join(format!("{}.jsonl.integrity.json", B.name));
    let mut receipt: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    receipt["ended_unix_ms"] = Value::Null;
    fs::write(&path, receipt.to_string()).unwrap();
    assert!(load_host_events_chained(dir.path(), WINDOW, &connection).is_err());
}

#[test]
fn identity_change_without_chain_record_is_refused() {
    let dir = chained_dir();
    let connection = database(dir.path());
    drained(&connection);
    fs::remove_file(dir.path().join(format!("{}.jsonl.chain.json", B.name))).unwrap();
    assert!(
        load_host_events_chained(dir.path(), WINDOW, &connection).is_err(),
        "不得透明接續：沒有串接紀錄就是 P13 G4 的原行為"
    );
}

#[test]
fn chain_record_must_match_both_receipts() {
    for (field, value) in [
        ("previous_session", json!("other")),
        ("previous_ended_unix_ms", json!(1_999_000)),
        ("previous_container_id", json!("forged")),
        ("session", json!("other")),
        ("started_unix_ms", json!(2_006_000)),
        ("container_id", json!("forged")),
        ("version", json!(2)),
    ] {
        let dir = chained_dir();
        let connection = database(dir.path());
        drained(&connection);
        let path = dir.path().join(format!("{}.jsonl.chain.json", B.name));
        let mut link: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        link[field] = value;
        fs::write(&path, link.to_string()).unwrap();
        assert!(
            load_host_events_chained(dir.path(), WINDOW, &connection).is_err(),
            "{field}"
        );
    }
}

#[test]
fn pending_chain_marker_blocks_evidence() {
    let dir = chained_dir();
    let connection = database(dir.path());
    drained(&connection);
    fs::write(dir.path().join(".chain-pending.json"), "{}").unwrap();
    assert!(
        load_host_events_chained(dir.path(), WINDOW, &connection).is_err(),
        "封存後尚未接續的升級不得定稿"
    );
}

#[test]
fn window_must_still_be_covered_through_the_chain() {
    let dir = chained_dir();
    let connection = database(dir.path());
    drained(&connection);
    assert!(load_host_events_chained(dir.path(), [999_000, 4_000_000], &connection).is_err());
    assert!(load_host_events_chained(dir.path(), [1_000_000, 4_001_000], &connection).is_err());
}

#[test]
fn single_session_behaviour_is_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    write_session(dir.path(), &A);
    let connection = database(dir.path());
    let window = [1_000_000, 2_000_000];
    assert_eq!(
        load_host_events_chained(dir.path(), window, &connection)
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        load_host_events_checked(dir.path(), window).unwrap().len(),
        2
    );
    assert!(load_host_events_chained(dir.path(), [1_000_000, 2_001_000], &connection).is_err());
}

#[test]
fn legacy_loader_still_refuses_multiple_identities() {
    let dir = chained_dir();
    assert!(
        load_host_events_checked(dir.path(), WINDOW).is_err(),
        "沒有 DB 證明的舊入口維持拒絕"
    );
}

#[test]
fn dangling_chain_record_on_first_session_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    write_session(dir.path(), &A);
    write_link(dir.path(), &B, &A);
    let connection = database(dir.path());
    assert!(load_host_events_chained(dir.path(), [1_000_000, 2_000_000], &connection).is_err());
}

/// 新 session 在空檔尾端之後的第 .8 秒才開始：空檔 [2000s, 2005.8s]。
const B_LATE: Session = Session {
    name: "20261121000500-0002",
    container: "new-container",
    window: [2_005_800, 4_000_000],
    events_at: &[2_100_000, 3_900_000],
};

fn late_chained_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    write_session(dir.path(), &A);
    write_session(dir.path(), &B_LATE);
    write_link(dir.path(), &A, &B_LATE);
    dir
}

#[test]
fn drain_released_in_the_same_second_as_the_gap_end_is_refused() {
    // 通知只記到秒：2005 可能是 2005.100，早於空檔尾端 2005.8，不能當作整段涵蓋。
    let dir = late_chained_dir();
    let connection = database(dir.path());
    drain_gate(&connection, "drain:10", (10, 1500), Some((11, 2005)));
    assert!(!drained_gap_proven(&connection, 2_000_000, 2_005_800));
    assert!(load_host_events_chained(dir.path(), WINDOW, &connection).is_err());
}

#[test]
fn drain_released_and_reopened_within_one_second_is_refused() {
    let dir = late_chained_dir();
    let connection = database(dir.path());
    // 舊 gate 在 2005 秒解除、新 gate 同秒再開；沒有 job，但兩道 gate 都不能單獨涵蓋整段空檔。
    drain_gate(&connection, "drain:10", (10, 1500), Some((11, 2005)));
    drain_gate(&connection, "drain:12", (12, 2005), None);
    assert!(!drained_gap_proven(&connection, 2_000_000, 2_005_800));
    assert!(load_host_events_chained(dir.path(), WINDOW, &connection).is_err());
}

#[test]
fn drain_released_after_the_gap_end_second_is_accepted() {
    let dir = late_chained_dir();
    let connection = database(dir.path());
    drain_gate(&connection, "drain:10", (10, 1500), Some((11, 2006)));
    assert!(drained_gap_proven(&connection, 2_000_000, 2_005_800));
    assert!(load_host_events_chained(dir.path(), WINDOW, &connection).is_ok());
}
