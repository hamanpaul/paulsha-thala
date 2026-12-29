mod common;

use thala_domain::ids::NonEmptyString;
use thala_domain::scheduling::{ProfileNameKind, SchedulingEventOutcome, SchedulingPolicyRecord};
use thala_store::{connection::open_fixture_in_memory, facts, write};

fn snapshot(conn: &rusqlite::Connection, table: &str) -> (Vec<String>, (i64, Option<i64>)) {
    let columns = match table {
        "scheduling_policy_versions" => "revision, policy_digest, schema_version, content_json, recorded_unix, recorded_seq",
        "scheduling_events" => "kind, input_digest, reason, claim_id, job_id, attempt, successor_job_id, successor_attempt, policy_digest, profile, authorization_version, detail_json, recorded_unix, recorded_seq",
        _ => panic!("未知的調度資料表"),
    };
    let sql = format!("SELECT json_array({columns}) FROM {table} ORDER BY recorded_seq");
    let rows = conn
        .prepare(&sql)
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let witness = conn
        .query_row(
            "SELECT expected_rows, rowid_gap FROM state_witness WHERE table_name = ?1",
            [table],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    (rows, witness)
}

#[test]
fn policy_versions_and_activation_are_idempotent() {
    let conn = open_fixture_in_memory().unwrap();
    let policy =
        SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    assert!(write::record_scheduling_policy_version(&conn, &policy, 1).unwrap());
    let before = snapshot(&conn, "scheduling_policy_versions");
    assert!(!write::record_scheduling_policy_version(&conn, &policy, 2).unwrap());
    assert_eq!(before, snapshot(&conn, "scheduling_policy_versions"));
    assert_eq!(
        facts::load_scheduling_policy_version(&conn, &policy.revision)
            .unwrap()
            .unwrap()
            .policy,
        policy
    );
    let reason = NonEmptyString::new("測試").unwrap();
    let first = write::activate_scheduling_policy(
        &conn,
        &policy.revision,
        ProfileNameKind::Fast,
        None,
        &reason,
        3,
    )
    .unwrap();
    assert!(matches!(first, SchedulingEventOutcome::Inserted(_)));
    let before = snapshot(&conn, "scheduling_events");
    let duplicate = write::activate_scheduling_policy(
        &conn,
        &policy.revision,
        ProfileNameKind::Fast,
        None,
        &reason,
        4,
    )
    .unwrap();
    assert_eq!(
        duplicate,
        match first {
            SchedulingEventOutcome::Inserted(seq) => SchedulingEventOutcome::Duplicate(seq),
            _ => unreachable!(),
        }
    );
    assert_eq!(before, snapshot(&conn, "scheduling_events"));
    assert!(facts::witness_check(&conn).unwrap().is_empty());
    assert!(facts::mutation_audit_findings(&conn).unwrap().is_empty());
}

#[test]
fn version_validation_tampering_and_activation_sequence() {
    let conn = open_fixture_in_memory().unwrap();
    let a = SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    let mut invalid = a.clone();
    invalid.schema_version = 2;
    assert!(write::record_scheduling_policy_version(&conn, &invalid, 1).is_err());
    assert!(facts::load_scheduling_policy_versions(&conn)
        .unwrap()
        .is_empty());
    write::record_scheduling_policy_version(&conn, &a, 1).unwrap();
    let mut changed = a.clone();
    changed
        .subscriptions
        .values_mut()
        .next()
        .unwrap()
        .max_used_pct = Some(1);
    let before = snapshot(&conn, "scheduling_policy_versions");
    assert!(
        matches!(write::record_scheduling_policy_version(&conn, &changed, 1), Err(thala_store::connection::StoreError::InvalidData(message)) if message.starts_with("REFUSED："))
    );
    assert_eq!(before, snapshot(&conn, "scheduling_policy_versions"));
    let mut b = a.clone();
    b.revision = "另一版本".into();
    write::record_scheduling_policy_version(&conn, &b, 1).unwrap();
    let reason = NonEmptyString::new("測試切換").unwrap();
    let activate = |revision: &str, profile, expected| match write::activate_scheduling_policy(
        &conn, revision, profile, expected, &reason, 2,
    )
    .unwrap()
    {
        SchedulingEventOutcome::Inserted(seq) => seq,
        _ => panic!("應插入"),
    };
    let s1 = activate(&a.revision, ProfileNameKind::Fast, None);
    let s2 = activate(&b.revision, ProfileNameKind::Fast, Some(s1));
    let s3 = activate(&a.revision, ProfileNameKind::Fast, Some(s2));
    let active = facts::load_active_scheduling_policy(&conn)
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            active.version.policy,
            active.profile,
            active.activated_seq,
            active.previous_activated_seq
        ),
        (a.clone(), ProfileNameKind::Fast, s3, Some(s2))
    );
    assert!(write::activate_scheduling_policy(
        &conn,
        &b.revision,
        ProfileNameKind::Stable,
        Some(s1),
        &reason,
        2
    )
    .is_err());
    assert!(write::activate_scheduling_policy(
        &conn,
        "不存在",
        ProfileNameKind::Fast,
        Some(s3),
        &reason,
        2
    )
    .is_err());
    activate(&a.revision, ProfileNameKind::Stable, Some(s3));
    assert!(facts::witness_check(&conn).unwrap().is_empty());
    assert!(facts::mutation_audit_findings(&conn).unwrap().is_empty());
    conn.execute_batch("DROP TRIGGER scheduling_policy_versions_immutable")
        .unwrap();
    conn.execute(
        "UPDATE scheduling_policy_versions SET content_json = ?1 WHERE revision = ?2",
        rusqlite::params![serde_json::to_string(&changed).unwrap(), a.revision],
    )
    .unwrap();
    assert!(matches!(
        facts::load_scheduling_policy_version(&conn, &a.revision),
        Err(thala_store::connection::StoreError::InvalidData(_))
    ));
}

#[test]
fn concurrent_activation_accepts_only_one_expected_sequence() {
    use std::sync::{Arc, Barrier};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let conn = thala_store::connection::open_path(&path).unwrap();
    let a = SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    let mut b = a.clone();
    b.revision = "第二版".into();
    write::record_scheduling_policy_version(&conn, &a, 1).unwrap();
    write::record_scheduling_policy_version(&conn, &b, 1).unwrap();
    let barrier = Arc::new(Barrier::new(2));
    let threads: Vec<_> = [a.revision, b.revision]
        .into_iter()
        .map(|revision| {
            let path = path.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                let conn = thala_store::connection::open_path(&path).unwrap();
                barrier.wait();
                write::activate_scheduling_policy(
                    &conn,
                    &revision,
                    ProfileNameKind::Fast,
                    None,
                    &NonEmptyString::new("並行測試").unwrap(),
                    2,
                )
            })
        })
        .collect();
    let outcomes: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(
        outcomes
            .iter()
            .filter(|v| matches!(v, Ok(SchedulingEventOutcome::Inserted(_))))
            .count(),
        1
    );
    assert_eq!(
        outcomes
            .iter()
            .filter(|v| matches!(v, Err(thala_store::connection::StoreError::InvalidData(_))))
            .count(),
        1
    );
    assert!(facts::witness_check(&conn).unwrap().is_empty());
    assert!(facts::mutation_audit_findings(&conn).unwrap().is_empty());
}

#[test]
fn release_switch_blocks_scheduling_writes() {
    use thala_domain::release::DispatchGateReason;
    let conn = open_fixture_in_memory().unwrap();
    let policy =
        SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    write::record_scheduling_policy_version(&conn, &policy, 1).unwrap();
    write::set_dispatch_gate(
        &conn,
        DispatchGateReason::ReleaseSwitch,
        "測試",
        "切換中",
        true,
    )
    .unwrap();
    assert!(matches!(
        write::record_scheduling_policy_version(&conn, &policy, 2),
        Err(thala_store::connection::StoreError::ReleaseSwitchInProgress)
    ));
    assert!(matches!(
        write::activate_scheduling_policy(
            &conn,
            &policy.revision,
            ProfileNameKind::Fast,
            None,
            &NonEmptyString::new("測試").unwrap(),
            2
        ),
        Err(thala_store::connection::StoreError::ReleaseSwitchInProgress)
    ));
    let count: i64 = conn
        .query_row("SELECT count(*) FROM scheduling_events", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn activation_rejects_same_key_with_different_optional_content() {
    let conn = open_fixture_in_memory().unwrap();
    let policy =
        SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    write::record_scheduling_policy_version(&conn, &policy, 1).unwrap();
    let reason = NonEmptyString::new("衝突").unwrap();
    write::activate_scheduling_policy(
        &conn,
        &policy.revision,
        ProfileNameKind::Fast,
        None,
        &reason,
        2,
    )
    .unwrap();
    conn.execute_batch("DROP TRIGGER scheduling_events_immutable; UPDATE scheduling_events SET authorization_version = 1").unwrap();
    let before = snapshot(&conn, "scheduling_events");
    assert!(
        matches!(write::activate_scheduling_policy(&conn, &policy.revision, ProfileNameKind::Fast, None, &reason, 3), Err(thala_store::connection::StoreError::InvalidData(message)) if message.starts_with("REFUSED："))
    );
    assert_eq!(before, snapshot(&conn, "scheduling_events"));
}

#[test]
fn snapshots_detect_changed_row_contents() {
    let conn = open_fixture_in_memory().unwrap();
    let policy =
        SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    write::record_scheduling_policy_version(&conn, &policy, 1).unwrap();
    write::activate_scheduling_policy(
        &conn,
        &policy.revision,
        ProfileNameKind::Fast,
        None,
        &NonEmptyString::new("測試").unwrap(),
        2,
    )
    .unwrap();
    for (table, trigger, column, value) in [
        (
            "scheduling_policy_versions",
            "scheduling_policy_versions_immutable",
            "content_json",
            "{}",
        ),
        (
            "scheduling_events",
            "scheduling_events_immutable",
            "detail_json",
            "{}",
        ),
    ] {
        let before = snapshot(&conn, table);
        conn.execute_batch(&format!("DROP TRIGGER {trigger}"))
            .unwrap();
        conn.execute(&format!("UPDATE {table} SET {column} = ?1"), [value])
            .unwrap();
        assert_ne!(
            before,
            snapshot(&conn, table),
            "{table} 的內容變更應反映於快照"
        );
    }
}

#[test]
fn scheduling_events_round_trip_and_rollback() {
    use thala_domain::scheduling::{SchedulingEventIntent, SchedulingEventKind};
    let mut conn = open_fixture_in_memory().unwrap();
    let event = SchedulingEventIntent {
        kind: SchedulingEventKind::SelectionAsked,
        input_digest: thala_domain::digest::Digest::of(&"輸入"),
        reason: NonEmptyString::new("原因").unwrap(),
        claim: Some("missing".into()),
        job: None,
        successor: None,
        policy_digest: None,
        profile: None,
        authorization_version: None,
        detail: serde_json::json!({}),
    };
    assert!(write::record_scheduling_event(&conn, &event, 1).is_err());
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    assert!(write::record_scheduling_event_tx(&tx, &event, 1).is_err());
    tx.rollback().unwrap();
    assert!(facts::load_scheduling_events(&conn, None, None)
        .unwrap()
        .is_empty());
}

fn event_fixture(conn: &rusqlite::Connection) {
    conn.execute_batch("INSERT INTO specs(spec_id, version, content_json, content_digest, created_seq) VALUES ('s',1,'{}','d',1);
        INSERT INTO workflows VALUES ('w','generate_select',1,'{}');
        INSERT INTO claims(claim_id,root_claim_id,repo,target_branch,spec_id,spec_version,workflow_identity,authorization_version,created_seq) VALUES ('a','a','r','b','s',1,'w',1,2),('b','b','r','b','s',1,'w',1,3);
        INSERT INTO authorization(claim_id,version,content_json,content_digest,created_seq) VALUES ('a',1,'{}','d',4);
        INSERT INTO jobs(job_id,attempt,claim_id,stage_id,persona,agent_harness,agent_model,shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,reservation_id,generation,state,is_current,terminal_collected,created_seq) VALUES ('j',1,'a','s','builder','x','x','bash','d','d','{}','d','r',0,'ready',1,0,5),('k',1,'b','s','builder','x','x','bash','d','d','{}','d','r',0,'ready',1,0,6);").unwrap();
    for (table, count) in [
        ("specs", 1),
        ("workflows", 1),
        ("claims", 2),
        ("authorization", 1),
        ("jobs", 2),
    ] {
        write::witness_bump(conn, table, count).unwrap();
    }
}

fn asked(claim: &str) -> thala_domain::scheduling::SchedulingEventIntent {
    use thala_domain::scheduling::{SchedulingEventIntent, SchedulingEventKind};
    SchedulingEventIntent {
        kind: SchedulingEventKind::SelectionAsked,
        input_digest: thala_domain::digest::Digest::of(&"x"),
        reason: NonEmptyString::new("原因").unwrap(),
        claim: Some(claim.into()),
        job: None,
        successor: None,
        policy_digest: None,
        profile: None,
        authorization_version: None,
        detail: serde_json::json!({"a":1}),
    }
}

#[test]
fn event_deduplication_filters_and_validation() {
    use thala_domain::{job::JobRef, scheduling::SchedulingEventKind};
    let conn = open_fixture_in_memory().unwrap();
    event_fixture(&conn);
    let event = asked("a");
    let seq = match write::record_scheduling_event(&conn, &event, 5).unwrap() {
        SchedulingEventOutcome::Inserted(s) => s,
        _ => panic!(),
    };
    assert_eq!(
        write::record_scheduling_event(&conn, &event, 6).unwrap(),
        SchedulingEventOutcome::Duplicate(seq)
    );
    let mut different = event.clone();
    different.detail = serde_json::json!({"a":2});
    assert!(write::record_scheduling_event(&conn, &different, 6).is_err());
    different = event.clone();
    different.reason = NonEmptyString::new("另一原因").unwrap();
    write::record_scheduling_event(&conn, &different, 6).unwrap();
    let mut other = asked("b");
    other.reason = NonEmptyString::new("第三原因").unwrap();
    write::record_scheduling_event(&conn, &other, 7).unwrap();
    let events = facts::load_scheduling_events(&conn, None, None).unwrap();
    assert_eq!(events.len(), 3);
    assert_eq!(events[0].intent, event);
    assert_eq!(
        facts::load_scheduling_events(&conn, Some(seq), Some(&"a".into()))
            .unwrap()
            .len(),
        1
    );
    let before = snapshot(&conn, "scheduling_events");
    let job = JobRef {
        job: "j".into(),
        attempt: 1,
    };
    let bad_job = JobRef {
        job: "k".into(),
        attempt: 1,
    };
    let mut bad = event.clone();
    bad.reason = NonEmptyString::new("無效").unwrap();
    for kind in [
        SchedulingEventKind::PolicyActivated,
        SchedulingEventKind::PolicyDeactivated,
        SchedulingEventKind::AuthorizationRestored,
        SchedulingEventKind::AuthorizationRestoreSkipped,
        SchedulingEventKind::Reselected,
    ] {
        bad.kind = kind;
        assert!(write::record_scheduling_event(&conn, &bad, 9).is_err());
    }
    bad.kind = SchedulingEventKind::SelectionAsked;
    bad.job = Some(bad_job.clone());
    assert!(write::record_scheduling_event(&conn, &bad, 9).is_err());
    bad.job = Some(job.clone());
    bad.kind = SchedulingEventKind::Reselected;
    bad.successor = Some(job.clone());
    assert!(write::record_scheduling_event(&conn, &bad, 9).is_err());
    bad.successor = Some(bad_job);
    assert!(write::record_scheduling_event(&conn, &bad, 9).is_err());
    bad.kind = SchedulingEventKind::SelectionWaiting;
    bad.successor = None;
    bad.authorization_version = Some(2);
    assert!(write::record_scheduling_event(&conn, &bad, 9).is_err());
    bad.authorization_version = Some(1);
    bad.detail = serde_json::json!([]);
    assert!(write::record_scheduling_event(&conn, &bad, 9).is_err());
    assert_eq!(before, snapshot(&conn, "scheduling_events"));
}

#[test]
fn event_transaction_witness_and_direct_insert() {
    let mut conn = open_fixture_in_memory().unwrap();
    event_fixture(&conn);
    let event = asked("a");
    let before = snapshot(&conn, "scheduling_events");
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    write::record_scheduling_event_tx(&tx, &event, 1).unwrap();
    tx.rollback().unwrap();
    assert_eq!(before, snapshot(&conn, "scheduling_events"));
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    write::record_scheduling_event_tx(&tx, &event, 1).unwrap();
    tx.commit().unwrap();
    let after = snapshot(&conn, "scheduling_events");
    assert_eq!(after.0.len(), 1);
    assert_eq!(after.1 .0, before.1 .0 + 1);
    assert!(facts::witness_check(&conn).unwrap().is_empty());
    assert!(facts::mutation_audit_findings(&conn).unwrap().is_empty());
    conn.execute("INSERT INTO scheduling_events(kind,input_digest,reason,claim_id,detail_json,recorded_unix,recorded_seq) VALUES ('selection_asked',?1,'direct','a','{}',1,999)", [event.input_digest.to_string()]).unwrap();
    assert!(facts::witness_check(&conn).unwrap().iter().any(|v| matches!(v, thala_domain::intervention::WitnessVerdict::Mismatch { table, kind: thala_domain::intervention::WitnessMismatchKind::RowsAdded, .. } if table == "scheduling_events")));
}

#[test]
fn scheduling_preserves_existing_selection_trace() {
    use thala_domain::{job::JobRef, resource::FallbackTrace};
    let conn = open_fixture_in_memory().unwrap();
    event_fixture(&conn);
    let job = JobRef {
        job: "j".into(),
        attempt: 1,
    };
    let trace = FallbackTrace {
        candidates: vec![],
        excluded: vec![],
        reason: None,
        skipped: vec![],
        selected: None,
        entered_api: false,
        api_budget_remaining: None,
        api_estimate: None,
        refusal: None,
        tier: None,
        quota_gate_notes: vec![],
        scheduling: None,
    };
    write::record_job_selection_trace(&conn, &job, &trace).unwrap();
    let before = facts::load_job_selection_trace(&conn, &job).unwrap();
    let count: i64 = conn
        .query_row("SELECT count(*) FROM job_selection_traces", [], |r| {
            r.get(0)
        })
        .unwrap();
    let policy =
        SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    write::record_scheduling_policy_version(&conn, &policy, 1).unwrap();
    write::activate_scheduling_policy(
        &conn,
        &policy.revision,
        ProfileNameKind::Fast,
        None,
        &NonEmptyString::new("啟用").unwrap(),
        2,
    )
    .unwrap();
    write::record_scheduling_event(&conn, &asked("a"), 3).unwrap();
    assert_eq!(
        facts::load_job_selection_trace(&conn, &job).unwrap(),
        before
    );
    assert_eq!(
        conn.query_row("SELECT count(*) FROM job_selection_traces", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        count
    );
    assert!(facts::witness_check(&conn).unwrap().is_empty());
    assert!(facts::mutation_audit_findings(&conn).unwrap().is_empty());
}

#[test]
fn event_kind_fields_are_independently_rejected() {
    use thala_domain::{job::JobRef, scheduling::SchedulingEventKind::*};
    let conn = open_fixture_in_memory().unwrap();
    event_fixture(&conn);
    conn.execute("INSERT INTO jobs(job_id,attempt,claim_id,stage_id,persona,agent_harness,agent_model,shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,reservation_id,generation,state,is_current,terminal_collected,created_seq) SELECT 'l',attempt,claim_id,stage_id,persona,agent_harness,agent_model,shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,reservation_id,generation,state,is_current,terminal_collected,7 FROM jobs WHERE job_id = 'j'", []).unwrap();
    write::witness_bump(&conn, "jobs", 1).unwrap();
    let job = JobRef {
        job: "j".into(),
        attempt: 1,
    };
    let successor = JobRef {
        job: "l".into(),
        attempt: 1,
    };
    for kind in [
        AuthorizationRestored,
        AuthorizationRestoreSkipped,
        Reselected,
        SelectionWaiting,
        SelectionAsked,
    ] {
        let mut valid = asked("a");
        valid.kind = kind;
        match kind {
            AuthorizationRestored | AuthorizationRestoreSkipped => {
                valid.authorization_version = Some(1)
            }
            Reselected => {
                valid.job = Some(job.clone());
                valid.successor = Some(successor.clone());
            }
            SelectionWaiting | SelectionAsked => {}
            PolicyActivated | PolicyDeactivated => unreachable!(),
        }
        assert!(valid.validate().is_ok(), "{kind:?}");
        assert!(matches!(
            write::record_scheduling_event(&conn, &valid, 1).unwrap(),
            SchedulingEventOutcome::Inserted(_)
        ));
        let mut cases = Vec::new();
        let mut missing_claim = valid.clone();
        missing_claim.claim = None;
        cases.push(("claim", missing_claim));
        match kind {
            AuthorizationRestored | AuthorizationRestoreSkipped => {
                let mut missing = valid.clone();
                missing.authorization_version = None;
                cases.push(("authorization_version", missing));
                let mut extra = valid.clone();
                extra.job = Some(job.clone());
                cases.push(("job", extra));
                let mut extra = valid.clone();
                extra.successor = Some(successor.clone());
                cases.push(("successor", extra));
            }
            Reselected => {
                let mut missing = valid.clone();
                missing.job = None;
                cases.push(("job", missing));
                let mut missing = valid.clone();
                missing.successor = None;
                cases.push(("successor", missing));
            }
            SelectionWaiting | SelectionAsked => {
                let mut extra = valid.clone();
                extra.successor = Some(successor.clone());
                cases.push(("successor", extra));
            }
            PolicyActivated | PolicyDeactivated => unreachable!(),
        }
        for (field, invalid) in cases {
            let before = snapshot(&conn, "scheduling_events");
            assert!(
                write::record_scheduling_event(&conn, &invalid, 2).is_err(),
                "{kind:?} {field}"
            );
            assert_eq!(
                snapshot(&conn, "scheduling_events"),
                before,
                "{kind:?} {field}"
            );
        }
    }
}

// ---- 停用策略（狀態序號）----

use thala_domain::ids::Seq;

fn fixture_policy() -> SchedulingPolicyRecord {
    SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap()
}

fn reason(text: &str) -> NonEmptyString {
    NonEmptyString::new(text).unwrap()
}

fn activate_fast(
    conn: &rusqlite::Connection,
    expected: Option<Seq>,
    at: u64,
) -> SchedulingEventOutcome {
    let policy = fixture_policy();
    write::record_scheduling_policy_version(conn, &policy, 1).unwrap();
    write::activate_scheduling_policy(
        conn,
        &policy.revision,
        ProfileNameKind::Fast,
        expected,
        &reason("啟用"),
        at,
    )
    .unwrap()
}

fn inserted(outcome: SchedulingEventOutcome) -> Seq {
    match outcome {
        SchedulingEventOutcome::Inserted(seq) => seq,
        other => panic!("預期 Inserted：{other:?}"),
    }
}

#[test]
fn deactivate_returns_to_no_policy_and_reactivation_gets_new_seq() {
    let conn = open_fixture_in_memory().unwrap();
    assert_eq!(facts::load_scheduling_state_seq(&conn).unwrap(), None);
    let first = inserted(activate_fast(&conn, None, 2));
    assert_eq!(
        facts::load_scheduling_state_seq(&conn).unwrap(),
        Some(first)
    );
    assert!(facts::load_active_scheduling_policy(&conn)
        .unwrap()
        .is_some());
    let off =
        inserted(write::deactivate_scheduling_policy(&conn, first, &reason("停用"), 3).unwrap());
    assert!(off.0 > first.0);
    assert_eq!(facts::load_scheduling_state_seq(&conn).unwrap(), Some(off));
    assert!(facts::load_active_scheduling_policy(&conn)
        .unwrap()
        .is_none());
    // 以相同策略、profile、理由再啟用：預期序號不同，不是重送。
    let again = inserted(activate_fast(&conn, Some(off), 4));
    assert!(again.0 > off.0);
    let active = facts::load_active_scheduling_policy(&conn)
        .unwrap()
        .unwrap();
    assert_eq!(active.activated_seq, again);
    assert_eq!(active.previous_activated_seq, Some(off));
    let kinds: Vec<_> = facts::load_scheduling_events(&conn, None, None)
        .unwrap()
        .into_iter()
        .map(|e| serde_json::to_value(e.intent.kind).unwrap())
        .collect();
    assert_eq!(
        kinds,
        ["policy_activated", "policy_deactivated", "policy_activated"]
    );
    assert!(facts::witness_check(&conn).unwrap().is_empty());
    assert!(facts::mutation_audit_findings(&conn).unwrap().is_empty());
}

#[test]
fn deactivate_resend_is_duplicate_and_adds_no_event() {
    let conn = open_fixture_in_memory().unwrap();
    let first = inserted(activate_fast(&conn, None, 2));
    let off =
        inserted(write::deactivate_scheduling_policy(&conn, first, &reason("停用"), 3).unwrap());
    let before = snapshot(&conn, "scheduling_events");
    assert_eq!(
        write::deactivate_scheduling_policy(&conn, first, &reason("停用"), 9).unwrap(),
        SchedulingEventOutcome::Duplicate(off)
    );
    assert_eq!(before, snapshot(&conn, "scheduling_events"));
}

#[test]
fn deactivate_refusals_write_nothing() {
    use thala_domain::release::DispatchGateReason;
    let conn = open_fixture_in_memory().unwrap();
    // 沒有任何策略。
    assert!(write::deactivate_scheduling_policy(&conn, Seq(1), &reason("停用"), 2).is_err());
    let first = inserted(activate_fast(&conn, None, 2));
    let before = snapshot(&conn, "scheduling_events");
    // 預期序號不符。
    assert!(
        write::deactivate_scheduling_policy(&conn, Seq(first.0 + 5), &reason("停用"), 3).is_err()
    );
    assert_eq!(before, snapshot(&conn, "scheduling_events"));
    // 維護中。
    write::set_dispatch_gate(
        &conn,
        DispatchGateReason::ReleaseSwitch,
        "測試",
        "切換中",
        true,
    )
    .unwrap();
    let before = snapshot(&conn, "scheduling_events");
    assert!(matches!(
        write::deactivate_scheduling_policy(&conn, first, &reason("停用"), 3),
        Err(thala_store::connection::StoreError::ReleaseSwitchInProgress)
    ));
    assert_eq!(before, snapshot(&conn, "scheduling_events"));
    // 已停用後再停用（沒有啟用策略）。
    let conn = open_fixture_in_memory().unwrap();
    let first = inserted(activate_fast(&conn, None, 2));
    let off =
        inserted(write::deactivate_scheduling_policy(&conn, first, &reason("停用"), 3).unwrap());
    let before = snapshot(&conn, "scheduling_events");
    assert!(write::deactivate_scheduling_policy(&conn, off, &reason("再停用"), 4).is_err());
    assert_eq!(before, snapshot(&conn, "scheduling_events"));
}

#[test]
fn activation_with_pre_deactivation_seq_is_refused() {
    let conn = open_fixture_in_memory().unwrap();
    let first = inserted(activate_fast(&conn, None, 2));
    inserted(write::deactivate_scheduling_policy(&conn, first, &reason("停用"), 3).unwrap());
    let before = snapshot(&conn, "scheduling_events");
    let policy = fixture_policy();
    assert!(write::activate_scheduling_policy(
        &conn,
        &policy.revision,
        ProfileNameKind::Fast,
        Some(first),
        &reason("換策略"),
        4
    )
    .is_err());
    assert_eq!(before, snapshot(&conn, "scheduling_events"));
}

#[test]
fn general_event_writer_refuses_deactivation_kind() {
    let conn = open_fixture_in_memory().unwrap();
    let first = inserted(activate_fast(&conn, None, 2));
    let mut intent = facts::load_scheduling_events(&conn, None, None)
        .unwrap()
        .remove(0)
        .intent;
    intent.kind = thala_domain::scheduling::SchedulingEventKind::PolicyDeactivated;
    intent.input_digest = thala_domain::scheduling::scheduling_deactivation_input_digest(first);
    let before = snapshot(&conn, "scheduling_events");
    assert!(write::record_scheduling_event(&conn, &intent, 3).is_err());
    assert_eq!(before, snapshot(&conn, "scheduling_events"));
}

mod dispatch_after_deactivation {
    use super::*;
    use crate::common::m3::{dispatch_record, seeded_m3};
    use thala_domain::job::JobIsolation;
    use thala_domain::persona::Persona;
    use thala_store::write::{DispatchOutcome, DispatchPreparationRecord, DispatchRefusalKind};

    fn dispatch(
        conn: &rusqlite::Connection,
        facts: &thala_domain::facts::ClaimFacts,
        budget: &thala_domain::budget::Budget,
        name: &str,
        seq: Option<Seq>,
    ) -> write::DispatchReportRecord {
        let record = dispatch_record(facts, budget, name, 1);
        let pct = [(Persona::Builder, 1)].into_iter().collect();
        write::dispatch_job_prepared(
            conn,
            &record,
            8,
            1_700_000_000,
            None,
            None,
            None,
            &pct,
            None,
            21_600,
            None,
            &Default::default(),
            &DispatchPreparationRecord {
                policy_activated_seq: seq,
                authorization_latest_seq: None,
            },
        )
        .unwrap()
    }

    #[test]
    fn preparation_from_activation_is_stale_after_deactivation_then_none_dispatches() {
        let (conn, facts, budget) = seeded_m3(5);
        let active = inserted(activate_fast(&conn, None, 2));
        inserted(write::deactivate_scheduling_policy(&conn, active, &reason("停用"), 3).unwrap());
        let stale = dispatch(&conn, &facts, &budget, "job", Some(active));
        assert_eq!(stale.outcome, DispatchOutcome::CapacityFull);
        assert_eq!(stale.refusal, Some(DispatchRefusalKind::PreparationStale));
        let fresh = dispatch(&conn, &facts, &budget, "job", None);
        assert_eq!(fresh.outcome, DispatchOutcome::Dispatched);
    }

    #[test]
    fn begin_launch_is_not_refused_by_earlier_policy_switch_after_deactivation() {
        let (conn, facts, budget) = seeded_m3(5);
        let old = dispatch_record(&facts, &budget, "old", 1);
        assert_eq!(
            dispatch(&conn, &facts, &budget, "old", None).outcome,
            DispatchOutcome::Dispatched
        );
        let active = inserted(activate_fast(&conn, None, 2));
        assert!(!write::begin_launch(&conn, &old.job.r#ref, JobIsolation::UidSeparated).unwrap());
        inserted(write::deactivate_scheduling_policy(&conn, active, &reason("停用"), 3).unwrap());
        assert!(write::begin_launch(&conn, &old.job.r#ref, JobIsolation::UidSeparated).unwrap());
    }
}

#[test]
fn snapshot_active_and_state_seq_stay_consistent_under_concurrent_switch() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let writer = thala_store::connection::open_path(&path).unwrap();
    let first = inserted(activate_fast(&writer, None, 2));
    let reader = thala_store::connection::open_read_only(&path).unwrap();
    let (active, state) = facts::load_scheduling_snapshot_with(&reader, || {
        // 讀完狀態序號後，另一連線停用策略。
        write::deactivate_scheduling_policy(&writer, first, &reason("停用"), 3).unwrap();
    })
    .unwrap();
    assert_eq!(state, Some(first));
    assert_eq!(active.unwrap().activated_seq, first);
    let (active, state) = facts::load_scheduling_snapshot(&reader).unwrap();
    assert!(active.is_none());
    assert!(state.unwrap().0 > first.0);
}
