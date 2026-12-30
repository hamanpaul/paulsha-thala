mod common;

use common::m3::{dispatch_record, seeded_m3};
use std::collections::{BTreeMap, BTreeSet};
use thala_domain::agent::{
    DiscoveryRecord, DiscoverySignalKind, HarnessKind, LoginState, SkillSupport,
};
use thala_domain::authorization::AgentModel;
use thala_domain::ids::{ClaimId, JobId, ReservationId, Seq};
use thala_domain::job::{JobIsolation, RuntimeEnvelope, RuntimeInstanceSource};
use thala_domain::resource::{AvailabilityDecision, SubscriptionAvailability};
use thala_domain::skill::{SkillListEntry, SkillListSnapshot, SkillValidation};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_store::facts::{
    load_claim_facts_with_runtime, load_launchable_jobs, load_open_claims, load_process_tree_exits,
    load_runtime_instance, load_runtime_status, load_uncollected_launched_jobs,
};
use thala_store::write::{
    begin_launch, dispatch_job, insert_snapshot_if_changed, isolate_snapshot, launch_job,
    record_process_tree_exit, record_runtime_instance, DispatchOutcome,
};

#[test]
fn load_claim_facts_with_runtime_sets_instance_pending_and_exits() {
    let (connection, facts, budget) = seeded_m3(2);
    let dispatch = dispatch_record(&facts, &budget, "runtime-facts", 1);
    assert_eq!(
        dispatch_job(&connection, &dispatch, 8, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
    assert!(begin_launch(&connection, &dispatch.job.r#ref, JobIsolation::UidSeparated).unwrap());
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "runtime-facts-instance".into(),
        pid: 501,
        process_start_time: 502,
        process_group_id: 503,
        nonce: "nonce-runtime-facts".into(),
    };
    launch_job(&connection, &dispatch.job.r#ref, &envelope, 12).unwrap();
    record_process_tree_exit(
        &connection,
        &dispatch.job.r#ref,
        &envelope.runtime_instance_id,
        "tree_exited",
    )
    .unwrap();

    let mut changed_instance = dispatch_record(&facts, &budget, "runtime-facts-changed", 1);
    let review_stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id.as_ref() == "review")
        .unwrap();
    changed_instance.job.stage = review_stage.id.clone();
    changed_instance.job.stage_contract_digest = review_stage.contract_digest();
    assert_eq!(
        dispatch_job(&connection, &changed_instance, 8, 13).unwrap(),
        DispatchOutcome::Dispatched
    );
    assert!(begin_launch(
        &connection,
        &changed_instance.job.r#ref,
        JobIsolation::UidSeparated
    )
    .unwrap());
    let changed_envelope = RuntimeEnvelope {
        runtime_instance_id: "runtime-facts-changed-instance".into(),
        pid: 504,
        process_start_time: 505,
        process_group_id: 506,
        nonce: "nonce-runtime-facts-changed".into(),
    };
    launch_job(
        &connection,
        &changed_instance.job.r#ref,
        &changed_envelope,
        14,
    )
    .unwrap();
    record_process_tree_exit(
        &connection,
        &changed_instance.job.r#ref,
        &changed_envelope.runtime_instance_id,
        "runtime_instance_changed",
    )
    .unwrap();
    assert_eq!(
        load_process_tree_exits(&connection, &facts.claim.id).unwrap(),
        BTreeMap::from([
            (dispatch.job.r#ref.clone(), "tree_exited".to_owned()),
            (
                changed_instance.job.r#ref.clone(),
                "runtime_instance_changed".to_owned()
            ),
        ])
    );
    let loaded =
        load_claim_facts_with_runtime(&connection, &facts.claim.id, "current-instance", 100)
            .unwrap();
    assert_eq!(loaded.current_runtime_instance_id, "current-instance");
    assert!(loaded.exited_process_trees.contains(&dispatch.job.r#ref));
    assert!(loaded
        .exited_process_trees
        .contains(&changed_instance.job.r#ref));
    let adopted = loaded.adopted_skill_list.as_ref().unwrap();
    let skill_digest = facts.plan.as_ref().unwrap().skill_list_digest;
    assert_eq!(adopted.list_digest(), skill_digest);
    let skill_snapshot_id: String = connection
        .query_row(
            "SELECT snapshot_id FROM snapshots
             WHERE kind = 'skill_list' AND body_digest = ?1",
            [skill_digest.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    let expected_snapshot = thala_store::facts::load_snapshot(
        &connection,
        &thala_domain::ids::SnapshotId::from(skill_snapshot_id),
    )
    .unwrap();
    let thala_domain::snapshot::SnapshotBody::SkillList(expected_list) = expected_snapshot.body
    else {
        panic!("plan digest must resolve to a skill_list snapshot");
    };
    assert_eq!(adopted, &expected_list);
}

#[test]
fn load_runtime_facts_excludes_own_current_ready_job_from_running_usage() {
    let (connection, facts, budget) = seeded_m3(2);
    let record = dispatch_record(&facts, &budget, "own-pending-ready", 1);
    assert_eq!(
        dispatch_job(&connection, &record, 8, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
    let loaded =
        load_claim_facts_with_runtime(&connection, &facts.claim.id, "runtime", 11).unwrap();
    assert_eq!(loaded.resources.running_jobs_global, 0);
    assert_eq!(
        loaded.resources.running_jobs_per_subscription.get("codex"),
        Some(&0)
    );
    assert!(
        loaded.launch_pending_jobs.is_empty(),
        "Ready jobs without begin_launch are not launch-pending"
    );
}

#[test]
fn direct_job_loaders_follow_state_and_claim_closure() {
    let (connection, facts, budget) = seeded_m3(2);
    assert!(load_runtime_instance(&connection).unwrap().is_none());
    assert_eq!(
        load_open_claims(&connection).unwrap(),
        vec![facts.claim.clone()]
    );
    let instance = record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "direct-loader-runtime",
        9,
    )
    .unwrap();
    assert_eq!(
        load_runtime_instance(&connection).unwrap(),
        Some(instance.clone())
    );
    let dispatch = dispatch_record(&facts, &budget, "direct-loader-job", 1);
    assert_eq!(
        dispatch_job(&connection, &dispatch, 8, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
    assert_eq!(
        load_launchable_jobs(&connection).unwrap(),
        vec![dispatch.job.clone()]
    );
    assert!(begin_launch(&connection, &dispatch.job.r#ref, JobIsolation::UidSeparated).unwrap());
    assert!(
        load_claim_facts_with_runtime(&connection, &facts.claim.id, "pending-runtime", 10)
            .unwrap()
            .launch_pending_jobs
            .contains(&dispatch.job.r#ref)
    );
    connection
        .execute(
            "UPDATE jobs SET is_current = 0 WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![dispatch.job.r#ref.job.as_ref(), dispatch.job.r#ref.attempt],
        )
        .unwrap();
    assert!(load_launchable_jobs(&connection).unwrap().is_empty());
    assert!(
        load_claim_facts_with_runtime(&connection, &facts.claim.id, "pending-runtime", 10)
            .unwrap()
            .launch_pending_jobs
            .contains(&dispatch.job.r#ref),
        "non-current Ready jobs remain launch-pending until cleared"
    );
    connection
        .execute(
            "UPDATE jobs SET is_current = 1 WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![dispatch.job.r#ref.job.as_ref(), dispatch.job.r#ref.attempt],
        )
        .unwrap();
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "direct-loader-runtime".into(),
        pid: 701,
        process_start_time: 702,
        process_group_id: 703,
        nonce: "direct-loader-nonce".into(),
    };
    launch_job(&connection, &dispatch.job.r#ref, &envelope, 11).unwrap();
    let launch_pending_seq: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![dispatch.job.r#ref.job.as_ref(), dispatch.job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        launch_pending_seq.is_some(),
        "launch keeps the registration fact"
    );
    assert!(
        !load_claim_facts_with_runtime(&connection, &facts.claim.id, "pending-runtime", 11,)
            .unwrap()
            .launch_pending_jobs
            .contains(&dispatch.job.r#ref)
    );
    record_process_tree_exit(
        &connection,
        &dispatch.job.r#ref,
        &envelope.runtime_instance_id,
        "tree_exited",
    )
    .unwrap();
    assert_eq!(load_runtime_instance(&connection).unwrap(), Some(instance));
    assert!(load_launchable_jobs(&connection).unwrap().is_empty());
    assert_eq!(
        load_uncollected_launched_jobs(&connection).unwrap(),
        vec![thala_domain::job::Job {
            state: thala_domain::job::JobState::Launched(envelope.clone()),
            last_runtime_envelope: Some(envelope),
            ..dispatch.job.clone()
        }]
    );
    thala_store::write::cancel_claim(&connection, &facts.claim.id, "closed", 20, 60).unwrap();
    assert!(load_open_claims(&connection).unwrap().is_empty());
    assert_eq!(
        load_uncollected_launched_jobs(&connection).unwrap().len(),
        1
    );
}

#[test]
fn load_launchable_jobs_preserves_global_dispatch_order_across_claims() {
    let (connection, facts, budget) = seeded_m3(3);
    let first = dispatch_record(&facts, &budget, "claim-z-first", 1);
    assert_eq!(
        dispatch_job(&connection, &first, 8, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
    let second_claim = ClaimId::from("claim-a");
    connection
        .execute(
            "INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, issue_ref, repo,
                               target_branch, spec_id, spec_version, workflow_identity,
                               authorization_version, created_seq, closure_kind, closure_json,
                               closure_seq)
             SELECT ?1, ?1, NULL, issue_ref, repo, target_branch, spec_id, spec_version,
                    workflow_identity, authorization_version, created_seq + 1,
                    NULL, NULL, NULL
             FROM claims WHERE claim_id = ?2",
            rusqlite::params![second_claim.as_ref(), facts.claim.id.as_ref()],
        )
        .unwrap();
    let mut second = first.job.clone();
    second.r#ref.job = JobId::from("claim-a-second");
    second.claim = second_claim;
    second.reservation = ReservationId::from("reservation-claim-a-second");
    thala_store::write::insert_job(&connection, &second).unwrap();
    assert_eq!(
        load_launchable_jobs(&connection)
            .unwrap()
            .iter()
            .map(|job| job.r#ref.job.as_ref())
            .collect::<Vec<_>>(),
        vec!["claim-z-first", "claim-a-second"]
    );
}

#[test]
fn launchable_jobs_still_validate_unselected_history_in_column_order() {
    use thala_store::connection::StoreError;

    let (connection, facts, budget) = seeded_m3(3);
    let current = dispatch_record(&facts, &budget, "current", 1).job;
    thala_store::write::insert_job(&connection, &current).unwrap();
    // 暫存表模擬舊列損壞，不改動主表的不可變規則。
    connection
        .execute_batch(
            "CREATE TEMP TABLE jobs AS SELECT * FROM main.jobs;
         UPDATE temp.jobs SET job_id='old', is_current=0, input_manifest_json='{', nonce=x'ff';
         INSERT INTO temp.jobs SELECT * FROM main.jobs;",
        )
        .unwrap();
    assert!(matches!(
        load_launchable_jobs(&connection),
        Err(StoreError::Sqlite(rusqlite::Error::InvalidColumnType(18, name, _))) if name == "nonce"
    ));
    connection
        .execute("UPDATE temp.jobs SET nonce=NULL", [])
        .unwrap();
    assert!(matches!(
        load_launchable_jobs(&connection),
        Err(StoreError::Json(_))
    ));
    connection
        .execute_batch(
            "UPDATE temp.jobs SET input_manifest_json=(SELECT input_manifest_json FROM main.jobs);
         INSERT INTO temp.jobs SELECT * FROM main.jobs;",
        )
        .unwrap();
    assert_eq!(
        load_launchable_jobs(&connection).unwrap(),
        vec![current.clone(), current]
    );
}

#[test]
fn ledger_kinds_and_optional_columns_keep_json_and_sqlite_decoding() {
    use thala_domain::budget::LedgerKind::*;
    use thala_store::connection::StoreError;
    use thala_store::facts::load_ledger;

    let (connection, facts, budget) = seeded_m3(3);
    let record = dispatch_record(&facts, &budget, "ledger", 1);
    assert_eq!(
        dispatch_job(&connection, &record, 8, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
    connection
        .execute_batch(
            "CREATE TEMP TABLE budget_ledger AS SELECT * FROM main.budget_ledger LIMIT 1;
         UPDATE temp.budget_ledger SET job_id='job-測試', attempt=3, settlement_key='鍵';",
        )
        .unwrap();
    let read = || load_ledger(&connection, &facts.claim.id);
    for kind in [
        Estimate,
        Reserve,
        Bind,
        Usage,
        Settle,
        Release,
        Hold,
        HoldSettle,
        HoldRelease,
    ] {
        let encoded = serde_json::to_string(&kind).unwrap();
        connection
            .execute(
                "UPDATE temp.budget_ledger SET kind=?1",
                [encoded.trim_matches('"')],
            )
            .unwrap();
        let entry = read().unwrap().pop().unwrap();
        assert_eq!(entry.kind, kind);
        let job = entry.job.unwrap();
        assert_eq!((job.job.as_ref(), job.attempt), ("job-測試", 3));
        assert_eq!(entry.settlement_key.unwrap().as_str(), "鍵");
    }
    for (column, index) in [("settlement_key", 7), ("job_id", 5)] {
        connection
            .execute(
                &format!("UPDATE temp.budget_ledger SET {column}=x'ff', kind='bad', seq='bad'"),
                [],
            )
            .unwrap();
        assert!(
            matches!(read(), Err(StoreError::Sqlite(rusqlite::Error::InvalidColumnType(i,name,_))) if i==index && name==column)
        );
    }
}

#[test]
fn ledger_loading_keeps_column_errors_ahead_of_invalid_kind() {
    use thala_store::connection::StoreError;
    use thala_store::facts::load_ledger;

    let (connection, facts, budget) = seeded_m3(3);
    let record = dispatch_record(&facts, &budget, "ledger", 1);
    assert_eq!(
        dispatch_job(&connection, &record, 8, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
    let read = || load_ledger(&connection, &facts.claim.id);
    let entries = read().unwrap();
    connection
        .execute_batch(
            r"CREATE TEMP TABLE budget_ledger AS SELECT * FROM main.budget_ledger;
          UPDATE temp.budget_ledger SET kind='\u0065stimate' WHERE kind='estimate';",
        )
        .unwrap();
    assert_eq!(read().unwrap(), entries);
    connection
        .execute(
            "UPDATE temp.budget_ledger SET kind='invalid', seq='bad'",
            [],
        )
        .unwrap();
    assert!(matches!(
        read(),
        Err(StoreError::Sqlite(rusqlite::Error::InvalidColumnType(8, name, _))) if name == "seq"
    ));
}

#[test]
fn result_acceptances_keep_raw_text_and_report_late_column_errors() {
    use thala_store::connection::StoreError;
    use thala_store::facts::{load_job_result_acceptances, visit_job_result_acceptances};

    let (connection, facts, budget) = seeded_m3(3);
    let record = dispatch_record(&facts, &budget, "acceptance", 1);
    assert_eq!(
        dispatch_job(&connection, &record, 8, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
    connection
        .execute_batch(
            r#"CREATE TEMP TABLE job_results AS
               SELECT job_id, attempt, 11 AS result_seq, 'applied' AS acceptance,
                      '{"build_id":broken' AS mismatch_json FROM main.jobs;
               INSERT INTO temp.job_results
               SELECT job_id, attempt, 12, 'invalid', x'ff' FROM main.jobs;"#,
        )
        .unwrap();
    let mut seen = Vec::new();
    let result = visit_job_result_acceptances(
        &connection,
        &facts.claim.id,
        &mut |_, seq, applied, mismatch| seen.push((seq, applied, mismatch.map(str::to_owned))),
    );
    assert_eq!(
        seen,
        vec![(Seq(11), true, Some(r#"{"build_id":broken"#.to_owned()))]
    );
    for err in [
        result.unwrap_err(),
        load_job_result_acceptances(&connection, &facts.claim.id).unwrap_err(),
    ] {
        assert!(matches!(
            err,
            StoreError::Sqlite(rusqlite::Error::InvalidColumnType(4, name, _)) if name == "mismatch_json"
        ));
    }
}

#[test]
fn record_runtime_instance_is_idempotent() {
    let (connection, _facts, _budget) = seeded_m3(2);
    let first = record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "runtime-epoch",
        1_000,
    )
    .unwrap();
    let second = record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "runtime-epoch",
        1_001,
    )
    .unwrap();
    assert_eq!(first, second);
    let rows: (i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM runtime_instances),
                    (SELECT count(*) FROM notifications WHERE kind = 'runtime_instance_changed')",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(rows, (1, 1));
}

#[test]
fn record_runtime_instance_refuses_while_previous_instance_jobs_unconfirmed() {
    let (connection, facts, budget) = seeded_m3(2);
    let dispatch = dispatch_record(&facts, &budget, "unconfirmed-runtime", 1);
    dispatch_job(&connection, &dispatch, 8, 10).unwrap();
    assert!(begin_launch(&connection, &dispatch.job.r#ref, JobIsolation::UidSeparated).unwrap());
    launch_job(
        &connection,
        &dispatch.job.r#ref,
        &RuntimeEnvelope {
            runtime_instance_id: "old-instance".into(),
            pid: 601,
            process_start_time: 602,
            process_group_id: 603,
            nonce: "nonce-old-instance".into(),
        },
        12,
    )
    .unwrap();
    let error = record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "new-instance",
        13,
    )
    .unwrap_err();
    assert!(error
        .to_string()
        .contains("前一 runtime instance 仍有未確認退出的 job"));

    record_process_tree_exit(
        &connection,
        &dispatch.job.r#ref,
        "old-instance",
        "tree_exited",
    )
    .unwrap();
    let current = record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "new-instance",
        14,
    )
    .unwrap();
    assert_ne!(current.runtime_instance_id, "old-instance");
    assert_eq!(
        load_runtime_instance(&connection).unwrap(),
        Some(current),
        "exit evidence permits replacing the previous runtime instance"
    );
}

#[test]
fn load_claim_facts_with_runtime_rejects_empty_instance() {
    let (connection, facts, _) = seeded_m3(2);
    let error = load_claim_facts_with_runtime(&connection, &facts.claim.id, "", 10).unwrap_err();
    assert!(error
        .to_string()
        .contains("current runtime instance 不可為空"));
}

#[test]
fn expired_login_failure_is_normalized_during_runtime_fact_loading() {
    let (connection, _facts, _budget) = seeded_m3(2);
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fixture".into()),
        available_models: vec!["gpt-6-luna".into()],
        login: LoginState::LoggedOut,
        quota_readable: false,
        skill_support: SkillSupport::Unknown,
        signals: BTreeSet::from([DiscoverySignalKind::LoginStatus]),
        observed_unix: 10,
        login_failure_valid_until_unix: Some(20),
    };
    let snapshot = Snapshot::new(
        SnapshotKind::AgentCapability,
        Seq(500),
        SnapshotBody::AgentCapability {
            available: vec![AgentModel {
                harness: "codex".into(),
                model: "gpt-6-luna".into(),
            }],
            discovered: vec![discovery],
        },
    )
    .unwrap();
    thala_store::write::insert_snapshot(&connection, &snapshot).unwrap();

    let status = load_runtime_status(&connection, 20).unwrap();
    assert_eq!(status.agents.len(), 1);
    assert_eq!(
        status.agents[0].decision,
        thala_domain::resource::AvailabilityDecision::AvailableQuotaUnknown
    );
    assert_eq!(status.agents[0].label, "登入未知");
    assert_eq!(
        status.agents[0].discovery.as_ref().unwrap().login,
        LoginState::Unknown
    );
    assert_eq!(status.agents[0].agent_model.model, "gpt-6-luna");
    assert_eq!(status.agents[0].observed_unix, Some(10));
    assert!(!status.agents[0].verified);
}

#[test]
fn insert_snapshot_if_changed_dedups_by_body_digest() {
    let (connection, _facts, _budget) = seeded_m3(2);
    let body = SnapshotBody::AgentCapability {
        available: vec![AgentModel {
            harness: "codex".into(),
            model: "gpt-6-luna".into(),
        }],
        discovered: Vec::new(),
    };
    assert!(insert_snapshot_if_changed(
        &connection,
        SnapshotKind::AgentCapability,
        body.clone(),
        1_000,
    )
    .unwrap());
    assert!(
        !insert_snapshot_if_changed(&connection, SnapshotKind::AgentCapability, body, 1_001,)
            .unwrap()
    );
    let counts: (i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM snapshots WHERE kind = 'agent_capability'),
                    (SELECT count(*) FROM notifications WHERE kind = 'snapshot_changed')",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(counts, (1, 1));
}

#[test]
fn skill_list_rescan_refreshes_freshness_without_new_snapshot_or_hint() {
    let (connection, _facts, _budget) = seeded_m3(2);
    let make_list = |scanned_seq| SkillListSnapshot {
        entries: vec![SkillListEntry {
            name: "scan-freshness-test".into(),
            description: "fixture entry".into(),
            digest: thala_domain::digest::Digest::of("scan-freshness-test"),
            validation: SkillValidation::Valid,
        }],
        scanned_seq: Seq(scanned_seq),
        source: None,
    };
    let digest = make_list(0).list_digest().to_string();
    assert!(insert_snapshot_if_changed(
        &connection,
        SnapshotKind::SkillList,
        SnapshotBody::SkillList(make_list(1)),
        100,
    )
    .unwrap());
    let first_counts: (i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM snapshots WHERE kind = 'skill_list' AND body_digest = ?1),
                    (SELECT count(*) FROM notifications WHERE kind = 'snapshot_changed')",
            [&digest],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert!(!insert_snapshot_if_changed(
        &connection,
        SnapshotKind::SkillList,
        SnapshotBody::SkillList(make_list(2)),
        200,
    )
    .unwrap());
    let second_counts: (i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM snapshots WHERE kind = 'skill_list' AND body_digest = ?1),
                    (SELECT count(*) FROM notifications WHERE kind = 'snapshot_changed')",
            [&digest],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(first_counts, (1, 1));
    assert_eq!(second_counts, first_counts);
    let scanned: i64 = connection
        .query_row(
            "SELECT observed_unix FROM scan_freshness WHERE kind = 'skill_list'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(scanned, 200);
    assert_eq!(
        load_runtime_status(&connection, 200)
            .unwrap()
            .skills
            .unwrap()
            .scanned_unix,
        Some(200)
    );
}

#[test]
fn expired_login_failure_is_normalized_while_loading_runtime_facts() {
    let (connection, _facts, _budget) = seeded_m3(2);
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: true,
        version: None,
        available_models: vec!["gpt-6-luna".into()],
        login: LoginState::LoggedOut,
        quota_readable: false,
        skill_support: SkillSupport::Unknown,
        signals: BTreeSet::from([DiscoverySignalKind::LoginStatus]),
        observed_unix: 100,
        login_failure_valid_until_unix: Some(200),
    };
    let snapshot = Snapshot::new(
        SnapshotKind::AgentCapability,
        Seq(900),
        SnapshotBody::AgentCapability {
            available: vec![AgentModel {
                harness: "codex".into(),
                model: "gpt-6-luna".into(),
            }],
            discovered: vec![discovery],
        },
    )
    .unwrap();
    thala_store::write::insert_snapshot(&connection, &snapshot).unwrap();
    let status = load_runtime_status(&connection, 201).unwrap();
    assert_eq!(
        status.agents[0].discovery.as_ref().unwrap().login,
        LoginState::Unknown
    );
}

#[test]
fn isolated_snapshot_skipped_by_loader() {
    let (connection, _facts, _budget) = seeded_m3(2);
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: true,
        version: None,
        available_models: vec!["gpt-6-luna".into()],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::Unknown,
        signals: BTreeSet::new(),
        observed_unix: 12,
        login_failure_valid_until_unix: None,
    };
    let snapshot = Snapshot::new(
        SnapshotKind::AgentCapability,
        Seq(700),
        SnapshotBody::AgentCapability {
            available: vec![AgentModel {
                harness: "codex".into(),
                model: "gpt-6-luna".into(),
            }],
            discovered: vec![discovery],
        },
    )
    .unwrap();
    let id = snapshot.id.clone();
    thala_store::write::insert_snapshot(&connection, &snapshot).unwrap();
    isolate_snapshot(&connection, &id, "malformed observation repaired").unwrap();
    let status = load_runtime_status(&connection, 13).unwrap();
    assert!(status.agents.is_empty());
}

#[test]
fn newer_discovery_login_state_overrides_old_quota_credentials() {
    let (connection, _facts, _budget) = seeded_m3(2);
    let model = AgentModel {
        harness: "codex".into(),
        model: "gpt-6-luna".into(),
    };
    let old_quota = SubscriptionAvailability {
        subscription: "codex".into(),
        agent_model: model.clone(),
        weekly_remaining_pct: None,
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: Some(120),
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: None,
        five_hour_reset_unix: None,
        observed_unix: Some(100),
        valid_until_unix: Some(500),
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
    };
    let expired_discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: false,
        version: None,
        available_models: Vec::new(),
        login: LoginState::LoggedOut,
        quota_readable: false,
        skill_support: SkillSupport::Unknown,
        signals: BTreeSet::new(),
        observed_unix: 120,
        login_failure_valid_until_unix: Some(300),
    };
    let quota_snapshot = Snapshot::new(
        SnapshotKind::Quota,
        Seq(800),
        SnapshotBody::Quota(old_quota),
    )
    .unwrap();
    let agent_snapshot = Snapshot::new(
        SnapshotKind::AgentCapability,
        Seq(801),
        SnapshotBody::AgentCapability {
            available: vec![model.clone()],
            discovered: vec![expired_discovery],
        },
    )
    .unwrap();
    thala_store::write::insert_snapshot(&connection, &quota_snapshot).unwrap();
    thala_store::write::insert_snapshot(&connection, &agent_snapshot).unwrap();

    let status = load_runtime_status(&connection, 200).unwrap();
    assert_eq!(status.agents.len(), 1);
    assert_eq!(
        status.agents[0].decision,
        AvailabilityDecision::UnavailableDoctor
    );
    assert!(!status.agents[0].discovery.as_ref().unwrap().cli_present);
    let loaded =
        load_claim_facts_with_runtime(&connection, &_facts.claim.id, "runtime", 200).unwrap();
    let merged = loaded
        .resources
        .subscriptions
        .iter()
        .find(|value| value.agent_model == model)
        .unwrap();
    assert!(!merged.cli_present);
    assert!(!merged.credential_ok);
    assert_eq!(status.agents[0].observed_unix, Some(100));
}

#[test]
fn f_a13_expired_login_quota_moves_from_waiting_to_unknown_after_reload() {
    let (connection, facts, _) = seeded_m3(2);
    let quota = SubscriptionAvailability {
        subscription: "codex".into(),
        agent_model: AgentModel {
            harness: "codex".into(),
            model: "gpt-6-luna".into(),
        },
        weekly_remaining_pct: None,
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: Some(30),
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: None,
        five_hour_reset_unix: None,
        observed_unix: Some(100),
        valid_until_unix: Some(200),
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
    };
    insert_snapshot_if_changed(
        &connection,
        SnapshotKind::Quota,
        SnapshotBody::Quota(quota),
        100,
    )
    .unwrap();
    let waiting =
        load_claim_facts_with_runtime(&connection, &facts.claim.id, "runtime", 150).unwrap();
    let availability = &waiting.resources.subscriptions[0];
    assert_eq!(
        thala_domain::resource::decide_availability(availability),
        AvailabilityDecision::WaitingOnly {
            retry_after_secs: Some(30)
        }
    );
    let expired =
        load_claim_facts_with_runtime(&connection, &facts.claim.id, "runtime", 201).unwrap();
    let availability = &expired.resources.subscriptions[0];
    assert_eq!(availability.rate_limited_retry_after_secs, None);
    assert_eq!(
        thala_domain::resource::decide_availability(availability),
        AvailabilityDecision::AvailableQuotaUnknown
    );
}

#[test]
fn quota_snapshot_identity_includes_agent_model() {
    let (connection, _facts, _) = seeded_m3(2);
    let quota = |model: &str, observed| {
        SnapshotBody::Quota(SubscriptionAvailability {
            subscription: "codex".into(),
            agent_model: AgentModel {
                harness: "codex".into(),
                model: model.into(),
            },
            weekly_remaining_pct: Some(50),
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: None,
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: None,
            five_hour_reset_unix: None,
            observed_unix: Some(observed),
            valid_until_unix: Some(500),
            weekly_observed_unix: None,
            five_hour_observed_unix: None,
        })
    };
    let a = quota("gpt-6-luna", 100);
    let b = quota("gpt-6-astra", 101);
    assert!(insert_snapshot_if_changed(&connection, SnapshotKind::Quota, a.clone(), 100).unwrap());
    assert!(insert_snapshot_if_changed(&connection, SnapshotKind::Quota, b, 101).unwrap());

    let capability = SnapshotBody::AgentCapability {
        available: vec![AgentModel {
            harness: "isolated-harness".into(),
            model: "isolated-model".into(),
        }],
        discovered: Vec::new(),
    };
    let capability_digest = thala_domain::digest::Digest::of(&capability).to_string();
    assert!(insert_snapshot_if_changed(
        &connection,
        SnapshotKind::AgentCapability,
        capability.clone(),
        102,
    )
    .unwrap());
    let capability_id: String = connection
        .query_row(
            "SELECT snapshot_id FROM snapshots WHERE kind = 'agent_capability'
             ORDER BY observed_seq DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    isolate_snapshot(
        &connection,
        &thala_domain::ids::SnapshotId::from(capability_id),
        "isolated capability dedup fixture",
    )
    .unwrap();

    let skills = SnapshotBody::SkillList(SkillListSnapshot {
        entries: vec![SkillListEntry {
            name: "isolated-skill".into(),
            description: "fixture".into(),
            digest: thala_domain::digest::Digest::of("isolated-skill"),
            validation: SkillValidation::Valid,
        }],
        scanned_seq: Seq(1),
        source: None,
    });
    let skills_digest = match &skills {
        SnapshotBody::SkillList(list) => list.list_digest().to_string(),
        _ => unreachable!(),
    };
    assert!(
        insert_snapshot_if_changed(&connection, SnapshotKind::SkillList, skills.clone(), 103)
            .unwrap()
    );
    let skill_id: String = connection
        .query_row(
            "SELECT snapshot_id FROM snapshots WHERE kind = 'skill_list'
             ORDER BY observed_seq DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    isolate_snapshot(
        &connection,
        &thala_domain::ids::SnapshotId::from(skill_id),
        "isolated skill-list dedup fixture",
    )
    .unwrap();
    assert!(insert_snapshot_if_changed(
        &connection,
        SnapshotKind::AgentCapability,
        capability,
        104,
    )
    .unwrap());
    assert!(
        insert_snapshot_if_changed(&connection, SnapshotKind::SkillList, skills, 105,).unwrap()
    );
    assert!(!insert_snapshot_if_changed(&connection, SnapshotKind::Quota, a, 104).unwrap());

    let counts: (i64, i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM snapshots WHERE kind = 'quota'),
                    (SELECT count(*) FROM snapshots WHERE kind = 'agent_capability' AND body_digest = ?1),
                    (SELECT count(*) FROM snapshots WHERE kind = 'skill_list' AND body_digest = ?2)",
            rusqlite::params![capability_digest, skills_digest],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(counts, (2, 2, 2));
}

#[test]
fn quota_snapshot_dedup_keeps_different_subscriptions_for_the_same_model() {
    let (connection, facts, _) = seeded_m3(2);
    let quota = |subscription: &str, observed| {
        SnapshotBody::Quota(SubscriptionAvailability {
            subscription: subscription.into(),
            agent_model: AgentModel {
                harness: "codex".into(),
                model: "gpt-6-luna".into(),
            },
            weekly_remaining_pct: Some(50),
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: None,
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: None,
            five_hour_reset_unix: None,
            observed_unix: Some(observed),
            valid_until_unix: Some(500),
            weekly_observed_unix: None,
            five_hour_observed_unix: None,
        })
    };
    let primary = quota("codex-primary", 100);
    assert!(
        insert_snapshot_if_changed(&connection, SnapshotKind::Quota, primary.clone(), 100,)
            .unwrap()
    );
    assert!(!insert_snapshot_if_changed(&connection, SnapshotKind::Quota, primary, 101,).unwrap());
    assert!(insert_snapshot_if_changed(
        &connection,
        SnapshotKind::Quota,
        quota("codex-secondary", 102),
        102,
    )
    .unwrap());

    let loaded = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
    let matching = loaded
        .resources
        .subscriptions
        .iter()
        .filter(|value| value.agent_model.model == "gpt-6-luna")
        .map(|value| value.subscription.as_str())
        .collect::<BTreeSet<_>>();
    assert!(matching.contains("codex-primary"));
    assert!(matching.contains("codex-secondary"));
}

#[test]
fn isolated_quota_snapshot_does_not_block_same_value_rescan_or_advance_skill_freshness() {
    let (connection, _facts, _) = seeded_m3(2);
    let quota = SubscriptionAvailability {
        subscription: "codex".into(),
        agent_model: AgentModel {
            harness: "wp4-isolated".into(),
            model: "wp4-isolated-model".into(),
        },
        weekly_remaining_pct: Some(50),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: None,
        five_hour_reset_unix: None,
        observed_unix: Some(100),
        valid_until_unix: Some(500),
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
    };
    let body = SnapshotBody::Quota(quota);
    assert!(
        insert_snapshot_if_changed(&connection, SnapshotKind::Quota, body.clone(), 100,).unwrap()
    );
    let snapshot_id: String = connection
        .query_row(
            "SELECT snapshot_id FROM snapshots WHERE kind = 'quota' ORDER BY observed_seq DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    isolate_snapshot(
        &connection,
        &thala_domain::ids::SnapshotId::from(snapshot_id),
        "malformed quota fixture",
    )
    .unwrap();
    assert!(!load_runtime_status(&connection, 101)
        .unwrap()
        .agents
        .iter()
        .any(|agent| agent.agent_model.model == "wp4-isolated-model"));
    assert!(insert_snapshot_if_changed(&connection, SnapshotKind::Quota, body, 101).unwrap());
    let rows: (i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM snapshots WHERE kind = 'quota'),
                    (SELECT count(*) FROM scan_freshness)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(rows, (2, 0));
}

#[test]
fn s17_2_valid_rate_limit_survives_unreadable_quota_through_persisted_snapshot() {
    let (connection, facts, _) = seeded_m3(2);
    let model = AgentModel {
        harness: "codex".into(),
        model: "gpt-6-luna".into(),
    };
    let previous = SubscriptionAvailability {
        subscription: "codex".into(),
        agent_model: model.clone(),
        weekly_remaining_pct: None,
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: Some(300),
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: None,
        five_hour_reset_unix: None,
        observed_unix: Some(100),
        valid_until_unix: Some(400),
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
    };
    insert_snapshot_if_changed(
        &connection,
        SnapshotKind::Quota,
        SnapshotBody::Quota(previous),
        100,
    )
    .unwrap();
    let unreadable_discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fixture".into()),
        available_models: vec![model.model.clone()],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::Unknown,
        signals: BTreeSet::from([DiscoverySignalKind::FreeQuota]),
        observed_unix: 110,
        login_failure_valid_until_unix: None,
    };
    insert_snapshot_if_changed(
        &connection,
        SnapshotKind::AgentCapability,
        SnapshotBody::AgentCapability {
            available: vec![model.clone()],
            discovered: vec![unreadable_discovery],
        },
        110,
    )
    .unwrap();

    let loaded =
        load_claim_facts_with_runtime(&connection, &facts.claim.id, "runtime", 200).unwrap();
    let quota = loaded
        .resources
        .subscriptions
        .iter()
        .find(|quota| quota.agent_model == model)
        .unwrap();
    assert_eq!(quota.rate_limited_retry_after_secs, Some(300));
    assert_eq!(quota.valid_until_unix, Some(400));
    assert_eq!(
        thala_domain::agent::effective_availability(quota, 200),
        *quota
    );
    assert_eq!(
        thala_domain::agent::effective_availability(quota, 401).rate_limited_retry_after_secs,
        None
    );
}

#[test]
fn load_process_tree_exits_rejects_inconsistent_rows() {
    let (connection, facts, budget) = seeded_m3(2);
    let dispatch = dispatch_record(&facts, &budget, "inconsistent-exit", 1);
    dispatch_job(&connection, &dispatch, 8, 10).unwrap();
    assert!(begin_launch(&connection, &dispatch.job.r#ref, JobIsolation::UidSeparated).unwrap());
    launch_job(
        &connection,
        &dispatch.job.r#ref,
        &RuntimeEnvelope {
            runtime_instance_id: "right-instance".into(),
            pid: 701,
            process_start_time: 702,
            process_group_id: 703,
            nonce: "nonce-right-instance".into(),
        },
        12,
    )
    .unwrap();
    connection
        .execute("DROP TRIGGER process_tree_exits_requires_launched", [])
        .unwrap();
    connection
        .execute(
            "INSERT INTO process_tree_exits(job_id, attempt, runtime_instance_id, origin, reason, observed_seq)
             VALUES ('inconsistent-exit', 1, 'foreign-instance', 'daemon', 'tree_exited', 900)",
            [],
        )
        .unwrap();
    let error = load_process_tree_exits(&connection, &facts.claim.id).unwrap_err();
    assert!(error
        .to_string()
        .contains("process tree exit 與已 launch job 不一致"));
}

#[test]
fn process_tree_exit_loader_rejects_invalid_origin_reason_and_job_state() {
    for malformed in ["origin", "reason", "state"] {
        let (connection, facts, budget) = seeded_m3(2);
        let dispatch = dispatch_record(&facts, &budget, &format!("invalid-exit-{malformed}"), 1);
        dispatch_job(&connection, &dispatch, 8, 10).unwrap();
        assert!(
            begin_launch(&connection, &dispatch.job.r#ref, JobIsolation::UidSeparated).unwrap()
        );
        launch_job(
            &connection,
            &dispatch.job.r#ref,
            &RuntimeEnvelope {
                runtime_instance_id: "invalid-exit-runtime".into(),
                pid: 711,
                process_start_time: 712,
                process_group_id: 713,
                nonce: "invalid-exit-nonce".into(),
            },
            12,
        )
        .unwrap();
        let (origin, reason) = match malformed {
            "origin" => {
                connection
                    .pragma_update(None, "ignore_check_constraints", "ON")
                    .unwrap();
                ("manual_recovery", "tree_exited")
            }
            "reason" => {
                connection
                    .pragma_update(None, "ignore_check_constraints", "ON")
                    .unwrap();
                ("daemon", "unknown_reason")
            }
            _ => ("daemon", "tree_exited"),
        };
        connection
            .execute(
                "INSERT INTO process_tree_exits(job_id, attempt, runtime_instance_id, origin, reason, observed_seq)
                 VALUES (?1, ?2, 'invalid-exit-runtime', ?3, ?4, 900)",
                rusqlite::params![
                    dispatch.job.r#ref.job.as_ref(),
                    dispatch.job.r#ref.attempt,
                    origin,
                    reason
                ],
            )
            .unwrap();
        if malformed == "state" {
            connection
                .execute_batch("DROP TRIGGER jobs_state_forward_only;")
                .unwrap();
            connection
                .execute(
                    "UPDATE jobs SET state = 'ready' WHERE job_id = ?1 AND attempt = ?2",
                    rusqlite::params![dispatch.job.r#ref.job.as_ref(), dispatch.job.r#ref.attempt],
                )
                .unwrap();
        }
        assert!(matches!(
            load_process_tree_exits(&connection, &facts.claim.id),
            Err(thala_store::connection::StoreError::InvalidData(_))
        ));
    }
}

#[test]
fn older_corrupt_observation_is_reported_until_isolated() {
    let (db, facts, _) = seeded_m3(2);
    let body = SnapshotBody::AgentCapability {
        available: Vec::new(),
        discovered: Vec::new(),
    };
    let older = Snapshot::new(SnapshotKind::AgentCapability, Seq(700), body.clone()).unwrap();
    db.execute(
        "INSERT INTO snapshots(snapshot_id, kind, observed_seq, freshness_class, body_json, body_digest)
         VALUES (?1, 'agent_capability', 700, 'resource_race', ?2, 'invalid')",
        [older.id.as_ref(), &serde_json::to_string(&body).unwrap()],
    ).unwrap();
    let latest = Snapshot::new(SnapshotKind::AgentCapability, Seq(701), body).unwrap();
    thala_store::write::insert_snapshot(&db, &latest).unwrap();

    let load = || load_claim_facts_with_runtime(&db, &facts.claim.id, "runtime", 800);
    let observations = || thala_store::facts::load_runtime_agent_observations(&db);
    for error in [load().unwrap_err(), observations().unwrap_err()] {
        let message = error.to_string();
        assert!(message.contains(older.id.as_ref()), "{message}");
        assert!(message.contains("snapshot body digest 不一致"), "{message}");
    }
    isolate_snapshot(&db, &older.id, "fixture").unwrap();
    assert_eq!(load().unwrap().snapshots[&latest.kind], latest);
    observations().unwrap();
}

#[test]
fn unreadable_snapshot_id_still_takes_precedence_over_an_earlier_invalid_body() {
    use rusqlite::{types::Type, Error};
    use thala_store::connection::{open_fixture_in_memory, StoreError};

    let db = open_fixture_in_memory().unwrap();
    db.execute_batch(
        "INSERT INTO snapshots(snapshot_id,kind,observed_seq,freshness_class,body_json,body_digest)
         VALUES ('old','agent_capability',1,'resource_race','{}','bad'),
                (NULL,'agent_capability',2,'resource_race','{}','bad')",
    )
    .unwrap();
    assert!(matches!(
        thala_store::facts::load_runtime_agent_observations(&db),
        Err(StoreError::Sqlite(Error::InvalidColumnType(0, name, Type::Null))) if name == "snapshot_id"
    ));
}

#[test]
fn runtime_quota_validation_keeps_the_original_error_order() {
    use thala_store::connection::StoreError;

    let (db, facts, _) = seeded_m3(2);
    let load = || load_claim_facts_with_runtime(&db, &facts.claim.id, "runtime", 800);
    let body = SnapshotBody::AgentCapability {
        available: Vec::new(),
        discovered: Vec::new(),
    };
    // 舊版先反向解碼 quota 的 JSON，再依序完整驗證 discovery 和 quota。
    db.execute_batch(
        "INSERT INTO snapshots(snapshot_id, kind, observed_seq, freshness_class, body_json, body_digest)
         VALUES ('quota-invalid','quota',700,'resource_race','{','invalid'),
                ('cap-invalid','agent_capability',701,'resource_race','{}','invalid')",
    ).unwrap();
    db.execute(
        "INSERT INTO snapshots(snapshot_id,kind,observed_seq,freshness_class,body_json,body_digest)
         VALUES ('quota-id','quota',699,'resource_race',?1,'invalid')",
        [serde_json::to_string(&quota_body(699)).unwrap()],
    )
    .unwrap();
    let good = Snapshot::new(SnapshotKind::AgentCapability, Seq(702), body).unwrap();
    thala_store::write::insert_snapshot(&db, &good).unwrap();
    let quota = Snapshot::new(SnapshotKind::Quota, Seq(703), quota_body(703)).unwrap();
    thala_store::write::insert_snapshot(&db, &quota).unwrap();
    assert!(matches!(load(), Err(StoreError::Json(_))));
    isolate_snapshot(&db, &"quota-invalid".into(), "fixture").unwrap();
    assert!(load().unwrap_err().to_string().contains("cap-invalid"));
    isolate_snapshot(&db, &"cap-invalid".into(), "fixture").unwrap();
    assert!(load().unwrap_err().to_string().contains("quota-id"));
    isolate_snapshot(&db, &"quota-id".into(), "fixture").unwrap();
    assert_eq!(load().unwrap().resources.subscriptions.len(), 1);
}

fn quota_body(at: u64) -> SnapshotBody {
    SnapshotBody::Quota(SubscriptionAvailability {
        subscription: "codex".into(),
        agent_model: thala_testkit::builders::builder_model(),
        weekly_remaining_pct: Some((at % 100) as u8),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: None,
        five_hour_reset_unix: None,
        observed_unix: Some(at),
        valid_until_unix: Some(at + 500),
        weekly_observed_unix: Some(at),
        five_hour_observed_unix: None,
    })
}

fn runtime_schema_range() -> thala_domain::release::SchemaRangeRecord {
    let max = thala_store::migrate::MIGRATIONS.last().unwrap().0;
    thala_domain::release::SchemaRangeRecord {
        readable_min: 6,
        readable_max: max,
        writable_min: 6,
        writable_max: max,
        migrates_to: None,
    }
}

#[test]
fn verified_quota_batches_recheck_ties_and_later_invalid_ids() {
    use thala_store::connection::{open_path, open_read_only, StoreError};
    use thala_store::facts::load_runtime_agent_observations;
    use thala_store::write::insert_snapshot;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.db");
    let seed = thala_store::connection::open_fixture_in_memory().unwrap();
    let quota = |seq, at| Snapshot::new(SnapshotKind::Quota, Seq(seq), quota_body(at)).unwrap();
    // 已送出好幾批後才出現重複序號。索引內同序號的走訪順序與 ID 排序相反。
    for at in 1..=800 {
        insert_snapshot(&seed, &quota(at, at)).unwrap();
    }
    let mut tied = [quota(801, 900), quota(801, 901)];
    tied.sort_by(|a, b| a.id.cmp(&b.id));
    for row in &tied {
        insert_snapshot(&seed, row).unwrap();
    }
    seed.execute("VACUUM INTO ?1", [path.to_str().unwrap()])
        .unwrap();
    let writer = open_path(&path).unwrap();
    let reader = open_read_only(&path).unwrap();
    let load = || load_runtime_agent_observations(&reader);
    let SnapshotBody::Quota(last) = &tied[1].body else {
        unreachable!()
    };
    for _ in 0..2 {
        assert_eq!(load().unwrap().1, std::slice::from_ref(last));
    }
    // 原排序先讀到字典序較小的壞資料。後面若再有無法解碼的 ID，仍優先回報。
    writer
        .execute_batch(
            "INSERT INTO snapshots VALUES ('a','quota',802,'resource_race','bad','bad'),
                                      ('z','quota',802,'resource_race','bad','bad');",
        )
        .unwrap();
    assert!(load().unwrap_err().to_string().contains("snapshot a "));
    writer
        .execute_batch(
            "INSERT INTO snapshots VALUES (x'FF','quota',803,'resource_race','bad','bad');",
        )
        .unwrap();
    assert!(matches!(load(), Err(StoreError::Sqlite(_))));
}

#[test]
fn verified_scan_preserves_live_cursor_and_caller_cache_size() {
    use thala_store::connection::{open_fixture_in_memory, open_path, open_read_only};
    use thala_store::facts::load_runtime_agent_observations;
    use thala_store::write::insert_snapshot;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scans.db");
    let seed = open_fixture_in_memory().unwrap();
    let quota = |at| Snapshot::new(SnapshotKind::Quota, Seq(at), quota_body(at)).unwrap();
    for at in 1..=1537 {
        insert_snapshot(&seed, &quota(at)).unwrap();
    }
    seed.execute("VACUUM INTO ?1", [path.to_str().unwrap()])
        .unwrap();
    let writer = open_path(&path).unwrap();
    let reader = open_read_only(&path).unwrap();
    reader.pragma_update(None, "cache_size", -317).unwrap();
    let observed = || load_runtime_agent_observations(&reader).unwrap().1[0].observed_unix;
    {
        let mut cursor = reader
            .prepare("SELECT observed_seq FROM snapshots WHERE kind='quota' ORDER BY observed_seq")
            .unwrap();
        let mut rows = cursor.query_map([], |row| row.get::<_, u64>(0)).unwrap();
        assert_eq!(rows.next().unwrap().unwrap(), 1);
        insert_snapshot(&writer, &quota(1538)).unwrap();
        assert_eq!(observed(), Some(1537));
        assert!(rows.map(Result::unwrap).eq(2..=1537));
    }
    assert_eq!(observed(), Some(1538));
    let limit: i64 = reader
        .pragma_query_value(None, "cache_size", |r| r.get(0))
        .unwrap();
    assert_eq!(limit, -317);
}

#[test]
fn verified_runtime_reads_follow_the_transaction_and_recheck_corruption() {
    use thala_store::connection::{open_checked, open_path};
    use thala_store::facts::load_runtime_agent_observations;
    use thala_store::write::insert_snapshot;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let (seed, facts, _) = seeded_m3(2);
    seed.execute("VACUUM INTO ?1", [path.to_str().unwrap()])
        .unwrap();
    let writer = open_path(&path).unwrap();
    let range = runtime_schema_range();
    let reader = open_checked(&path, &range, false).unwrap();
    let quota = |at| Snapshot::new(SnapshotKind::Quota, Seq(at), quota_body(at)).unwrap();
    let observed =
        |c: &rusqlite::Connection| load_runtime_agent_observations(c).unwrap().1[0].observed_unix;
    let load = || load_claim_facts_with_runtime(&reader, &facts.claim.id, "runtime", 810);
    let check = |at| {
        let resources = load().unwrap().resources;
        assert_eq!(resources.subscriptions.len(), 1);
        assert_eq!(resources.subscriptions[0].observed_unix, Some(at));
    };

    insert_snapshot(&writer, &quota(700)).unwrap();
    check(700);
    check(700);
    let latest = quota(800);
    {
        let tx = reader.unchecked_transaction().unwrap();
        assert_eq!(observed(&tx), Some(700));
        insert_snapshot(&writer, &latest).unwrap();
        assert_eq!(observed(&writer), Some(800));
        assert_eq!(observed(&tx), Some(700));
        tx.rollback().unwrap();
    }
    check(800);
    check(800);
    isolate_snapshot(&writer, &latest.id, "fixture").unwrap();
    check(700);

    // 即使尚有較新的有效資料，也必須回報這筆更早且毀損的觀測。
    let bad = quota(600);
    writer.execute(
        "INSERT INTO snapshots(snapshot_id,kind,observed_seq,freshness_class,body_json,body_digest)
         VALUES (?1,'quota',600,'resource_race',?2,'bad')",
        [bad.id.as_ref(), &serde_json::to_string(&bad.body).unwrap()],
    ).unwrap();
    for _ in 0..2 {
        let error = load().unwrap_err().to_string();
        assert!(
            error.contains(bad.id.as_ref()) && error.contains("snapshot body digest 不一致"),
            "{error}"
        );
    }
    isolate_snapshot(&writer, &bad.id, "fixture").unwrap();
    check(700);
}

fn break_snapshot_overflow(seed: &rusqlite::Connection, path: &std::path::Path) {
    seed.execute("VACUUM INTO ?1", [path.to_str().unwrap()])
        .unwrap();
    let page: usize = seed
        .pragma_query_value(None, "page_size", |row| row.get(0))
        .unwrap();
    let mut bytes = std::fs::read(path).unwrap();
    // 溢位頁的前 4 個位元組是下一頁的頁碼，其餘都是內容。
    let overflow = bytes
        .chunks(page)
        .enumerate()
        .filter(|(_, chunk)| chunk[4..].iter().all(|byte| *byte == b'b'))
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    assert!(overflow.len() > 2);
    bytes[overflow[1] * page..][..4].fill(0);
    std::fs::write(path, bytes).unwrap();
}

#[test]
fn m7_quota_overflow_page_names_the_snapshot_until_isolated() {
    check_quota_overflow(703);
}

#[test]
fn m7_quota_overflow_in_latest_snapshot_can_be_isolated() {
    check_quota_overflow(700);
}

fn check_quota_overflow(latest: u64) {
    use thala_store::connection::{open_path, StoreError};
    use thala_store::write::insert_snapshot;

    let SnapshotBody::Quota(mut quota) = quota_body(701) else {
        unreachable!()
    };
    quota.subscription = "b".repeat(50_000);
    let bad = Snapshot::new(SnapshotKind::Quota, Seq(701), SnapshotBody::Quota(quota)).unwrap();
    let healthy = |at| Snapshot::new(SnapshotKind::Quota, Seq(at), quota_body(at)).unwrap();
    let (seed, facts, _) = seeded_m3(2);
    insert_snapshot(&seed, &healthy(700)).unwrap();
    insert_snapshot(&seed, &bad).unwrap();
    for at in 702..=latest {
        insert_snapshot(&seed, &healthy(at)).unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    break_snapshot_overflow(&seed, &path);
    let db = open_path(&path).unwrap();
    let load = || load_claim_facts_with_runtime(&db, &facts.claim.id, "runtime", 800);
    let error = load().unwrap_err();
    let prefix = format!("snapshot {} 無法載入：", bad.id.as_ref());
    assert!(
        matches!(&error, StoreError::InvalidData(message) if message.starts_with(&prefix)),
        "最新有效序號 {latest}，{error}"
    );
    isolate_snapshot(&db, &bad.id, "fixture").unwrap();
    let loaded = load().unwrap();
    assert_eq!(loaded.snapshots[&SnapshotKind::Quota], healthy(latest));
    assert_eq!(
        loaded.resources.subscriptions[0].observed_unix,
        Some(latest)
    );
}

#[test]
fn unreadable_overflow_page_names_the_snapshot_until_isolated() {
    use thala_store::connection::{open_path, StoreError};
    use thala_store::write::insert_snapshot;

    // 內容跨多個溢位頁。切斷中間那筆的頁鏈後，SQLite 換列時就會失敗，沒有欄位可讀。
    let capability = |at: u64, fill: &str| {
        let discovered = DiscoveryRecord {
            harness: HarnessKind::Codex,
            unavailable_reason: None,
            cli_present: true,
            version: Some(fill.repeat(50_000)),
            available_models: Vec::new(),
            login: LoginState::Unknown,
            quota_readable: false,
            skill_support: SkillSupport::Unknown,
            signals: BTreeSet::new(),
            observed_unix: at,
            login_failure_valid_until_unix: None,
        };
        let body = SnapshotBody::AgentCapability {
            available: Vec::new(),
            discovered: vec![discovered],
        };
        Snapshot::new(SnapshotKind::AgentCapability, Seq(at), body).unwrap()
    };
    let rows = [
        capability(700, "a"),
        capability(701, "b"),
        capability(702, "c"),
        capability(703, "d"),
    ];
    // 取最新一筆時會連同前一筆讀出，以比較序號。毀損的那筆放在更早的位置。
    // 前一筆內容錯誤時，後面的壞頁不能蓋掉它。兩筆須依序回報並隔離。
    for first_bad in [1, 0] {
        let (seed, facts, _) = seeded_m3(2);
        if first_bad == 0 {
            seed.execute(
                "INSERT INTO snapshots(snapshot_id,kind,observed_seq,freshness_class,body_json,body_digest)
                 VALUES (?1,'agent_capability',700,'resource_race',?2,'invalid')",
                [rows[0].id.as_ref(), &serde_json::to_string(&rows[0].body).unwrap()],
            )
            .unwrap();
        } else {
            insert_snapshot(&seed, &rows[0]).unwrap();
        }
        for row in &rows[1..] {
            insert_snapshot(&seed, row).unwrap();
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        break_snapshot_overflow(&seed, &path);

        let db = open_path(&path).unwrap();
        let load = || load_claim_facts_with_runtime(&db, &facts.claim.id, "runtime", 800);
        let observations = || thala_store::facts::load_runtime_agent_observations(&db);
        for row in &rows[first_bad..2] {
            for error in [load().unwrap_err(), observations().unwrap_err()] {
                let prefix = format!("snapshot {} 無法載入：", row.id.as_ref());
                assert!(
                    matches!(&error, StoreError::InvalidData(message) if message.starts_with(&prefix)),
                    "{error}"
                );
            }
            isolate_snapshot(&db, &row.id, "fixture").unwrap();
        }
        assert_eq!(load().unwrap().snapshots[&rows[3].kind], rows[3]);
        assert_eq!(
            observations().unwrap().0[0].version,
            Some("d".repeat(50_000))
        );
    }
}

#[test]
fn verified_readers_keep_each_transaction_and_authorizer_separate() {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    use thala_store::connection::{open_path, open_read_only};
    use thala_store::facts::load_runtime_agent_observations;
    use thala_store::write::insert_snapshot;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let writer = open_path(&path).unwrap();
    let add = |at| {
        let quota = Snapshot::new(SnapshotKind::Quota, Seq(at), quota_body(at)).unwrap();
        insert_snapshot(&writer, &quota).unwrap();
    };
    let observed =
        |c: &rusqlite::Connection| load_runtime_agent_observations(c).unwrap().1[0].observed_unix;

    add(700);
    let first = open_read_only(&path).unwrap();
    let tx = first.unchecked_transaction().unwrap();
    assert_eq!(observed(&tx), Some(700));
    let second = open_read_only(&path).unwrap();
    let third = open_read_only(&path).unwrap();
    let fourth = open_read_only(&path).unwrap();
    for _ in 0..2 {
        for reader in [&second, &third, &fourth] {
            assert_eq!(observed(reader), Some(700));
        }
    }
    add(800);
    assert_eq!(observed(&tx), Some(700));
    assert_eq!(observed(&second), Some(800));
    second.authorizer(Some(|ctx: AuthContext<'_>| match ctx.action {
        AuthAction::Read {
            table_name: "snapshots",
            ..
        } => Authorization::Deny,
        _ => Authorization::Allow,
    }));
    assert!(load_runtime_agent_observations(&second).is_err());
    assert_eq!(observed(&third), Some(800));
    drop(third);
    // 重用已釋放的位置，再開啟超過登記數量的連線。舊交易仍可讀先前的 snapshot。
    let fifth = open_read_only(&path).unwrap();
    let sixth = open_read_only(&path).unwrap();
    assert_eq!(observed(&tx), Some(700));
    assert!(load_runtime_agent_observations(&second).is_err());
    second.authorizer(None::<fn(AuthContext<'_>) -> Authorization>);
    tx.rollback().unwrap();
    for reader in [&first, &second, &fourth, &fifth, &sixth] {
        assert_eq!(observed(reader), Some(800));
    }
}

#[test]
fn verified_discovery_keeps_raw_and_time_dependent_results_separate() {
    use thala_store::connection::{open_path, open_read_only};
    use thala_store::facts::load_runtime_agent_observations;
    use thala_store::write::insert_snapshot;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let writer = open_path(&path).unwrap();
    let reader = open_read_only(&path).unwrap();
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fixture".into()),
        available_models: vec!["gpt-6-luna".into()],
        login: LoginState::LoggedOut,
        quota_readable: false,
        skill_support: SkillSupport::Unknown,
        signals: BTreeSet::from([DiscoverySignalKind::LoginStatus]),
        observed_unix: 10,
        login_failure_valid_until_unix: Some(20),
    };
    let mut next = discovery.clone();
    let row = Snapshot::new(
        SnapshotKind::AgentCapability,
        Seq(10),
        SnapshotBody::AgentCapability {
            available: vec![],
            discovered: vec![discovery],
        },
    )
    .unwrap();
    insert_snapshot(&writer, &row).unwrap();
    for now in [0, 19, 19, 20, 21, u64::MAX, 20, 19] {
        let tx = reader.unchecked_transaction().unwrap();
        let status = load_runtime_status(&tx, now).unwrap();
        assert_eq!(status, load_runtime_status(&writer, now).unwrap());
        let login = status.agents[0].discovery.as_ref().unwrap().login;
        assert_eq!(
            login,
            if now < 20 {
                LoginState::LoggedOut
            } else {
                LoginState::Unknown
            }
        );
        tx.commit().unwrap();
    }
    let tx = reader.unchecked_transaction().unwrap();
    let raw = load_runtime_agent_observations(&tx).unwrap();
    assert_eq!(raw.0[0].login, LoginState::LoggedOut);
    tx.commit().unwrap();
    isolate_snapshot(&writer, &row.id, "fixture").unwrap();
    let tx = reader.unchecked_transaction().unwrap();
    assert!(load_runtime_agent_observations(&tx).unwrap().0.is_empty());
    tx.commit().unwrap();

    // 期限不必依觀測順序遞增。較新的失敗到期之後，仍可能沿用之前的失敗。
    for (seq, until) in [
        (11, Some(u64::MAX)),
        (12, Some(40)),
        (13, Some(30)),
        (14, Some(0)),
        (15, None),
    ] {
        next.observed_unix = seq;
        next.login_failure_valid_until_unix = until;
        if until.is_none() {
            next.login = LoginState::Unknown;
        }
        let observation = Snapshot::new(
            SnapshotKind::AgentCapability,
            Seq(seq),
            SnapshotBody::AgentCapability {
                available: vec![],
                discovered: vec![next.clone()],
            },
        )
        .unwrap();
        insert_snapshot(&writer, &observation).unwrap();
    }
    for now in [
        20,
        29,
        30,
        31,
        39,
        40,
        41,
        u64::MAX - 1,
        u64::MAX,
        0,
        39,
        29,
        30,
    ] {
        let status = load_runtime_status(&reader, now).unwrap();
        assert_eq!(
            status,
            load_runtime_status(&writer, now).unwrap(),
            "now={now}"
        );
        assert_eq!(
            load_runtime_agent_observations(&reader).unwrap().0,
            [next.clone()]
        );
        assert!(reader.is_autocommit());
    }
}

#[test]
fn verified_runtime_reads_do_not_cross_connections_or_shadowed_tables() {
    use thala_store::connection::{open_fixture_in_memory, open_path, open_read_only};
    use thala_store::facts::load_runtime_agent_observations;
    use thala_store::write::insert_snapshot;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let writer = open_path(&path).unwrap();
    let first = Snapshot::new(SnapshotKind::Quota, Seq(7), quota_body(7)).unwrap();
    insert_snapshot(&writer, &first).unwrap();
    let count = |c: &rusqlite::Connection| {
        let tx = c.unchecked_transaction().unwrap();
        load_runtime_agent_observations(&tx).unwrap().1.len()
    };
    let mut reader = open_read_only(&path).unwrap();
    assert_eq!(count(&reader), 1);
    assert_eq!(count(&reader), 1);
    let mut empty = open_fixture_in_memory().unwrap();
    assert_eq!(count(&empty), 0);
    std::mem::swap(&mut *reader, &mut empty);
    assert_eq!(count(&reader), 0);
    assert_eq!(count(&empty), 1);

    let reader = open_read_only(&path).unwrap();
    assert_eq!(count(&reader), 1);
    reader
        .execute_batch(
            "PRAGMA query_only=OFF;
        CREATE TEMP TABLE snapshots AS SELECT * FROM main.snapshots WHERE 0;
        PRAGMA query_only=ON;",
        )
        .unwrap();
    assert_eq!(count(&reader), 0);
    assert_eq!(count(&writer), 1);
    let next = open_read_only(&path).unwrap();
    assert_eq!(count(&next), 1);
    assert_eq!(count(&reader), 0);
    std::thread::spawn(move || assert_eq!(count(&next), 1))
        .join()
        .unwrap();
}

#[test]
fn runtime_status_preserves_per_model_verification_and_first_match_errors() {
    let db = thala_store::connection::open_fixture_in_memory().unwrap();
    db.execute_batch(
        "CREATE TEMP TABLE jobs AS SELECT * FROM main.jobs WHERE 0;
         CREATE UNIQUE INDEX temp.job_attempt ON jobs(job_id, attempt);
         CREATE TEMP TABLE job_results AS SELECT * FROM main.job_results WHERE 0;",
    )
    .unwrap();
    for at in 1..=12 {
        let SnapshotBody::Quota(mut quota) = quota_body(at) else {
            unreachable!()
        };
        quota.subscription = format!("team-{at:02}");
        quota.agent_model.harness = "codex".into();
        quota.agent_model.model = format!("model-{}", at % 4);
        let row = Snapshot::new(SnapshotKind::Quota, Seq(at), SnapshotBody::Quota(quota)).unwrap();
        thala_store::write::insert_snapshot(&db, &row).unwrap();
    }
    let compare = || {
        // 單次查詢沿用逐一判定，在同一份 snapshot 內才合併多個模型。
        let read = |connection: &rusqlite::Connection| {
            load_runtime_status(connection, 100)
                .map(|view| view.agents)
                .map_err(|e| e.to_string())
        };
        let expected = read(&db);
        let tx = db.unchecked_transaction().unwrap();
        assert_eq!(read(&tx), expected);
        expected
    };
    assert!(compare().unwrap().iter().all(|agent| !agent.verified));
    db.execute_batch(
        "INSERT INTO jobs(job_id, attempt, agent_harness, agent_model)
         VALUES ('j',1,'codex','model-1'), ('j',2,'codex','model-2'),
                ('k',1,'codex','model-0'), ('k',2,'codex','model-3');
         INSERT INTO job_results(job_id, attempt, binding_json, acceptance)
         VALUES ('j',1,'{\"resolved_agent_model\":{\"harness\":\"codex\",\"model\":\"model-1\"}}','applied'),
                ('j',2,'{\"resolved_agent_model\":{\"harness\":\"codex\",\"model\":\"model-1\"}}','applied'),
                ('k',1,'{\"resolved_agent_model\":{\"harness\":\"claude\",\"model\":\"model-0\"}}','applied'),
                ('k',2,'{\"resolved_agent_model\":{\"harness\":\"codex\",\"model\":\"model-3\"}}','history_only'),
                ('k',2,'!','history_only');",
    )
    .unwrap();
    let agents = compare().unwrap();
    assert_eq!(agents.len(), 12);
    for agent in agents {
        assert_eq!(agent.verified, agent.agent_model.model == "model-1");
    }
    db.execute_batch(
        "INSERT INTO job_results(job_id, attempt, binding_json, acceptance)
         SELECT job_id, attempt, json_object('resolved_agent_model',
             json_object('harness', agent_harness, 'model', agent_model)), 'applied' FROM jobs;
         INSERT INTO job_results(job_id, attempt, binding_json, acceptance)
         VALUES ('j',1,'!','applied');",
    )
    .unwrap();
    // 各模型都已找到符合的結果時，最後一筆損壞記錄不影響判定。
    assert!(compare().unwrap().iter().all(|agent| agent.verified));
    db.execute("UPDATE job_results SET binding_json='!' WHERE rowid=1", [])
        .unwrap();
    assert!(compare().is_err());
}

#[test]
fn quota_batches_keep_each_subscription_when_the_worker_count_grows() {
    let db = thala_store::connection::open_fixture_in_memory().unwrap();
    let mut expected = Vec::new();
    for at in 1..=1025 {
        let SnapshotBody::Quota(mut quota) = quota_body(at) else {
            unreachable!()
        };
        quota.subscription = format!("team-{at:04}");
        expected.push(quota.clone());
        let row = Snapshot::new(SnapshotKind::Quota, Seq(at), SnapshotBody::Quota(quota)).unwrap();
        thala_store::write::insert_snapshot(&db, &row).unwrap();
        // 逐列讀取、第一批、七批和再次使用執行緒的邊界，都要保留完整內容及順序。
        if matches!(at, 256 | 257 | 352 | 353 | 928 | 929 | 1025) {
            let (_, quotas) = thala_store::facts::load_runtime_agent_observations(&db).unwrap();
            assert_eq!(quotas, expected, "讀取 {at} 筆");
        }
    }
}

#[test]
fn quota_batches_keep_the_last_record_for_each_subscription_and_model() {
    let db = thala_store::connection::open_fixture_in_memory().unwrap();
    let mut expected = BTreeMap::new();
    for at in 1..=1100 {
        let SnapshotBody::Quota(mut quota) = quota_body(at) else {
            unreachable!()
        };
        // 同一訂閱連續更新和間隔更新，模型或工具名稱不同都要分開保留。
        quota.subscription = format!("team-{}", at / 31 % 2);
        quota.agent_model.harness = format!("tool-{}", at / 67 % 2);
        quota.agent_model.model = format!("model-{}", at / 19 % 3);
        expected.insert(
            (quota.subscription.clone(), quota.agent_model.clone()),
            quota.clone(),
        );
        let row = Snapshot::new(SnapshotKind::Quota, Seq(at), SnapshotBody::Quota(quota)).unwrap();
        thala_store::write::insert_snapshot(&db, &row).unwrap();
    }
    let (_, quotas) = thala_store::facts::load_runtime_agent_observations(&db).unwrap();
    assert_eq!(quotas, expected.into_values().collect::<Vec<_>>());
}

#[test]
fn quota_batches_keep_sqlite_text_errors_before_decoding_json() {
    use thala_store::connection::{open_fixture_in_memory, StoreError};
    use thala_store::facts::load_runtime_agent_observations;

    let db = open_fixture_in_memory().unwrap();
    for at in 1..=512 {
        let row = Snapshot::new(SnapshotKind::Quota, Seq(at), quota_body(at)).unwrap();
        thala_store::write::insert_snapshot(&db, &row).unwrap();
    }
    // SQLite 的 TEXT 不一定是合法 UTF-8。序號相異，讓批次路徑也讀到這兩個欄位。
    db.execute_batch(
        "INSERT INTO snapshots(snapshot_id,kind,observed_seq,freshness_class,body_json,body_digest)
         VALUES ('bad-body','quota',513,'resource_race',CAST(X'7BFF' AS TEXT),CAST(X'FF' AS TEXT)),
                ('bad-digest','quota',514,'resource_race','{',CAST(X'FF' AS TEXT))",
    )
    .unwrap();
    for (id, index) in [("bad-body", 2), ("bad-digest", 3)] {
        let error = db
            .query_row(
                "SELECT snapshot_id,observed_seq,body_json,body_digest FROM snapshots WHERE snapshot_id=?1",
                [id],
                |row| row.get::<_, String>(index),
            )
            .unwrap_err();
        let expected = StoreError::InvalidData(format!(
            "snapshot {id} 無法載入：{}",
            StoreError::from(error)
        ));
        assert_eq!(
            load_runtime_agent_observations(&db)
                .unwrap_err()
                .to_string(),
            expected.to_string()
        );
        isolate_snapshot(&db, &id.into(), "fixture").unwrap();
    }
    load_runtime_agent_observations(&db).unwrap();
}

#[test]
fn quota_batches_keep_the_first_failure_and_resume_after_isolation() {
    use rusqlite::{types::Type, Error};
    use thala_store::connection::{open_fixture_in_memory, StoreError};
    use thala_store::facts::load_runtime_agent_observations;

    let db = open_fixture_in_memory().unwrap();
    for at in 1..=1600 {
        let mut body = quota_body(at);
        if at == 1200 {
            // 超過單批大小的列也要在正確位置完成驗證。
            if let SnapshotBody::Quota(quota) = &mut body {
                quota.subscription = "額".repeat(50_000);
            }
        }
        let row = Snapshot::new(SnapshotKind::Quota, Seq(at), body).unwrap();
        match at {
            751 => {
                db.execute(
                    "INSERT INTO snapshots(snapshot_id,kind,observed_seq,freshness_class,body_json,body_digest)
                     VALUES (?1,'quota',751,'resource_race',?2,'bad')",
                    [row.id.as_ref(), &serde_json::to_string(&row.body).unwrap()],
                ).unwrap();
            }
            1130 => db.execute_batch(
                "INSERT INTO snapshots(snapshot_id,kind,observed_seq,freshness_class,body_json,body_digest)
                 VALUES ('wrong-type','quota',1130,'resource_race',X'01','bad')",
            ).unwrap(),
            _ => thala_store::write::insert_snapshot(&db, &row).unwrap(),
        }
    }
    let load = || load_runtime_agent_observations(&db);
    let first = Snapshot::new(SnapshotKind::Quota, Seq(751), quota_body(751)).unwrap();
    let error = load().unwrap_err().to_string();
    assert!(
        error.contains(first.id.as_ref()) && error.contains("snapshot body digest 不一致"),
        "{error}"
    );
    isolate_snapshot(&db, &first.id, "fixture").unwrap();
    let error = load().unwrap_err().to_string();
    assert!(
        error.contains("wrong-type") && error.contains("body_json"),
        "{error}"
    );
    isolate_snapshot(&db, &"wrong-type".into(), "fixture").unwrap();
    let (_, quotas) = load().unwrap();
    assert_eq!(quotas.len(), 2);
    assert_eq!(quotas[0].observed_unix, Some(1600));
    assert_eq!(quotas[1].observed_unix, Some(1200));

    db.execute_batch(
        "INSERT INTO snapshots(snapshot_id,kind,observed_seq,freshness_class,body_json,body_digest)
         VALUES ('early','quota',765,'resource_race','{}','bad'),
                (NULL,'quota',1700,'resource_race','{}','bad')",
    )
    .unwrap();
    assert!(matches!(
        load(),
        Err(StoreError::Sqlite(Error::InvalidColumnType(0, name, Type::Null))) if name == "snapshot_id"
    ));
}

#[test]
fn discovery_batches_preserve_snapshot_id_ties_and_login_deadlines() {
    let db = thala_store::connection::open_fixture_in_memory().unwrap();
    let mut last = None;
    for at in 1..=1250 {
        let fresh = DiscoveryRecord {
            harness: HarnessKind::Codex,
            unavailable_reason: None,
            cli_present: true,
            version: None,
            available_models: vec!["gpt-6-luna".into()],
            login: if at == 680 {
                LoginState::LoggedOut
            } else {
                LoginState::Unknown
            },
            quota_readable: false,
            skill_support: SkillSupport::Unknown,
            signals: BTreeSet::new(),
            observed_unix: at,
            login_failure_valid_until_unix: (at == 680).then_some(1500),
        };
        let body = SnapshotBody::AgentCapability {
            available: vec![],
            discovered: vec![fresh],
        };
        // 最後數百筆具有相同序號，必須依 snapshot id 而非插入或執行緒完成順序合併。
        let row = Snapshot::new(SnapshotKind::AgentCapability, Seq(at.min(800)), body).unwrap();
        thala_store::write::insert_snapshot(&db, &row).unwrap();
        if at >= 800 {
            last = last.max(Some((row.id, at)));
        }
    }
    let (raw, _) = thala_store::facts::load_runtime_agent_observations(&db).unwrap();
    assert_eq!(raw[0].observed_unix, last.unwrap().1);
    assert_eq!(raw[0].login, LoginState::Unknown);
    for (now, login) in [(1499, LoginState::LoggedOut), (1500, LoginState::Unknown)] {
        let status = load_runtime_status(&db, now).unwrap();
        let record = status.agents[0].discovery.as_ref().unwrap();
        assert_eq!(record.observed_unix, raw[0].observed_unix);
        assert_eq!(record.login, login);
    }
}

#[test]
fn proxy_evidence_validates_even_the_last_refused_event() {
    use thala_store::connection::{open_fixture_in_memory, StoreError};
    use thala_store::facts::{load_judgment_proxy_events, load_judgment_proxy_evidence};

    let db = open_fixture_in_memory().unwrap();
    // 最後一筆不會用於放行，但其 UID 超出 u32，仍須像讀取完整紀錄一樣報錯。
    db.execute_batch(
        "INSERT INTO judgment_proxy_events(event_id, peer_addr, peer_uid, target, refusal,
                opened_unix_ms, closed_unix_ms, recorded_seq) VALUES
            ('a', '127.0.0.1:40000', 23013, 'example.org:443', NULL, 1, 2, 1),
            ('b', '127.0.0.1:40001', 4294967296, NULL, 'peer_uid_not_allowed', 2, 3, 2)",
    )
    .unwrap();
    let expected = load_judgment_proxy_events(&db).unwrap_err();
    assert!(matches!(expected, StoreError::Sqlite(_)));
    let actual = load_judgment_proxy_evidence(&db).err().unwrap();
    assert_eq!(actual.to_string(), expected.to_string());
}

#[test]
fn verified_discoveries_keep_raw_per_harness_across_a_large_observation() {
    use thala_store::connection::{open_path, open_read_only};
    use thala_store::facts::load_runtime_agent_observations;
    use thala_store::write::insert_snapshot;

    for size in [8, 65_537] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let writer = open_path(&path).unwrap();
        let reader = open_read_only(&path).unwrap();
        for seq in 1..=6 {
            let harness = if seq % 2 == 0 {
                HarnessKind::Claude
            } else {
                HarnessKind::Codex
            };
            let discovery = DiscoveryRecord {
                harness,
                unavailable_reason: None,
                cli_present: true,
                version: Some(if seq == 4 {
                    "v".repeat(size)
                } else {
                    seq.to_string()
                }),
                available_models: vec![],
                login: match seq {
                    1 => LoginState::LoggedOut,
                    2 => LoginState::LoggedIn,
                    _ => LoginState::Unknown,
                },
                quota_readable: false,
                skill_support: SkillSupport::Unknown,
                signals: if seq == 2 {
                    BTreeSet::from([DiscoverySignalKind::RealJobResult])
                } else {
                    BTreeSet::new()
                },
                observed_unix: seq,
                login_failure_valid_until_unix: (seq == 1).then_some(10),
            };
            let row = Snapshot::new(
                SnapshotKind::AgentCapability,
                Seq(seq),
                SnapshotBody::AgentCapability {
                    available: vec![],
                    discovered: vec![discovery],
                },
            )
            .unwrap();
            insert_snapshot(&writer, &row).unwrap();
        }
        for now in [9, 10, 9] {
            let status = load_runtime_status(&reader, now).unwrap();
            assert_eq!(status, load_runtime_status(&writer, now).unwrap());
            let (raw, _) = load_runtime_agent_observations(&reader).unwrap();
            assert_eq!(raw, load_runtime_agent_observations(&writer).unwrap().0);
            assert_eq!(raw.len(), 2);
            assert!(raw
                .iter()
                .all(|r| r.login == LoginState::Unknown && r.signals.is_empty()));
        }
    }
}

#[test]
fn verified_runtime_reads_on_writable_connections_follow_commits_and_rollbacks() {
    use thala_store::connection::{open_checked, open_path};
    use thala_store::facts::load_runtime_agent_observations;
    use thala_store::write::insert_snapshot;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("writer.db");
    let other = open_path(&path).unwrap();
    let range = runtime_schema_range();
    let db = open_checked(&path, &range, true).unwrap();
    let quota = |at| Snapshot::new(SnapshotKind::Quota, Seq(at), quota_body(at)).unwrap();
    let observed = || {
        load_runtime_agent_observations(&db)
            .unwrap()
            .1
            .first()
            .and_then(|q| q.observed_unix)
    };
    insert_snapshot(&db, &quota(100)).unwrap();
    assert_eq!(observed(), Some(100));
    assert_eq!(observed(), Some(100));
    insert_snapshot(&db, &quota(200)).unwrap();
    assert_eq!(observed(), Some(200));

    let tx = db.unchecked_transaction().unwrap();
    assert_eq!(observed(), Some(200));
    insert_snapshot(&other, &quota(300)).unwrap();
    assert_eq!(observed(), Some(200));
    tx.commit().unwrap();
    assert_eq!(observed(), Some(300));

    db.execute_batch(
        "BEGIN IMMEDIATE; CREATE TEMP TABLE snapshots AS SELECT * FROM main.snapshots WHERE 0;",
    )
    .unwrap();
    assert_eq!(observed(), None);
    db.execute_batch("ROLLBACK").unwrap();
    assert_eq!(observed(), Some(300));

    let damaged = quota(50);
    let corrupt = || {
        db.execute(
            "INSERT INTO snapshots(snapshot_id,kind,observed_seq,freshness_class,body_json,body_digest)
             VALUES (?1,'quota',50,'resource_race',?2,'bad')",
            [damaged.id.as_ref(), &serde_json::to_string(&damaged.body).unwrap()],
        ).unwrap()
    };
    let rejected = || {
        assert!(load_runtime_agent_observations(&db)
            .unwrap_err()
            .to_string()
            .contains(damaged.id.as_ref()))
    };
    db.execute_batch("BEGIN IMMEDIATE; SAVEPOINT change")
        .unwrap();
    corrupt();
    rejected();
    db.execute_batch("ROLLBACK TO change; RELEASE change")
        .unwrap();
    assert_eq!(observed(), Some(300));
    db.execute_batch("ROLLBACK").unwrap();
    assert_eq!(observed(), Some(300));
    corrupt();
    rejected();
    isolate_snapshot(&db, &damaged.id, "fixture").unwrap();
    assert_eq!(observed(), Some(300));

    // 呼叫端取代 commit hook 後，後續讀取仍要觀察到每次提交。
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let called = calls.clone();
    db.commit_hook(Some(move || {
        called.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        false
    }));
    insert_snapshot(&db, &quota(400)).unwrap();
    assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 1);
    assert_eq!(observed(), Some(400));
    db.commit_hook(None::<fn() -> bool>);
    insert_snapshot(&db, &quota(500)).unwrap();
    assert_eq!(observed(), Some(500));
}

#[test]
fn runtime_snapshot_isolation_changes_while_reusing_the_same_statement() {
    use thala_store::connection::open_fixture_in_memory;
    use thala_store::facts::load_runtime_agent_observations;
    let db = open_fixture_in_memory().unwrap();
    let snapshot = Snapshot::new(SnapshotKind::Quota, Seq(7), quota_body(7)).unwrap();
    thala_store::write::insert_snapshot(&db, &snapshot).unwrap();
    db.execute_batch("CREATE TEMP TABLE isolated_snapshots(snapshot_id TEXT)")
        .unwrap();
    let count = || load_runtime_agent_observations(&db).unwrap().1.len();
    assert_eq!(count(), 1);
    db.execute_batch("INSERT INTO isolated_snapshots VALUES(NULL), ('other')")
        .unwrap();
    assert_eq!(count(), 1);
    db.execute_batch("INSERT INTO isolated_snapshots SELECT snapshot_id FROM snapshots")
        .unwrap();
    assert_eq!(count(), 0);
    db.execute_batch("DELETE FROM isolated_snapshots").unwrap();
    assert_eq!(count(), 1);
}

#[test]
fn verified_runtime_reads_respect_changes_to_the_read_authorizer() {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    use thala_store::connection::{open_checked, open_path};
    use thala_store::facts::load_runtime_agent_observations;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("authorized.db");
    let writer = open_path(&path).unwrap();
    let first = Snapshot::new(SnapshotKind::Quota, Seq(7), quota_body(7)).unwrap();
    thala_store::write::insert_snapshot(&writer, &first).unwrap();
    let range = runtime_schema_range();
    for writable in [true, false] {
        let db = open_checked(&path, &range, writable).unwrap();
        assert_eq!(load_runtime_agent_observations(&db).unwrap().1.len(), 1);
        for table in ["snapshots", "isolated_snapshots"] {
            for flush in [false, true] {
                let deny = move |ctx: AuthContext<'_>| match ctx.action {
                    AuthAction::Read { table_name, .. } if table_name == table => {
                        Authorization::Deny
                    }
                    _ => Authorization::Allow,
                };
                db.authorizer(Some(deny));
                if flush {
                    db.flush_prepared_statement_cache();
                }
                assert!(
                    load_runtime_agent_observations(&db).is_err(),
                    "writable={writable} table={table} flush={flush}"
                );
                db.authorizer(None::<fn(AuthContext<'_>) -> Authorization>);
                assert_eq!(load_runtime_agent_observations(&db).unwrap().1.len(), 1);
            }
        }
    }
}

#[test]
fn cancellation_claims_keep_validation_of_unselected_jobs_and_duplicate_rows() {
    use thala_store::facts::load_uncollected_launched_claims;

    let (connection, facts, budget) = seeded_m3(3);
    let current = dispatch_record(&facts, &budget, "running", 1).job;
    thala_store::write::insert_job(&connection, &current).unwrap();
    assert!(load_uncollected_launched_claims(&connection)
        .unwrap()
        .is_empty());
    // 用暫存表涵蓋同一個 job 出現兩次，以及未選到的歷史列損壞。
    connection
        .execute_batch(
            "CREATE TEMP TABLE jobs AS SELECT * FROM main.jobs;
         UPDATE temp.jobs SET state='launched', runtime_instance_id='runner', pid=101,
              process_start_time=201, process_group_id=101, nonce='n';
         INSERT INTO temp.jobs SELECT * FROM temp.jobs;
         INSERT INTO temp.jobs SELECT * FROM main.jobs;
         UPDATE temp.jobs SET job_id='old', is_current=0 WHERE state='ready';",
        )
        .unwrap();
    let jobs = load_uncollected_launched_jobs(&connection).unwrap();
    assert_eq!(jobs.len(), 2);
    assert_eq!(
        load_uncollected_launched_claims(&connection).unwrap(),
        BTreeSet::from([facts.claim.id])
    );
    for sql in [
        "UPDATE temp.jobs SET input_manifest_json='{', nonce=x'ff' WHERE job_id='old'",
        "UPDATE temp.jobs SET nonce=NULL WHERE job_id='old'",
        "UPDATE temp.jobs SET is_current=x'ff' WHERE state='launched'",
    ] {
        connection.execute(sql, []).unwrap();
        let expected = load_uncollected_launched_jobs(&connection).unwrap_err();
        let actual = load_uncollected_launched_claims(&connection).unwrap_err();
        assert_eq!(format!("{actual:?}"), format!("{expected:?}"), "{sql}");
    }
}

#[test]
fn snapshot_load_checks_exact_id_before_body_digest() {
    use thala_store::connection::{open_fixture_in_memory, StoreError};
    use thala_store::facts::load_snapshot;

    let conn = open_fixture_in_memory().unwrap();
    let value = Snapshot::new(SnapshotKind::Quota, Seq(700), quota_body(700)).unwrap();
    let id = value.id.as_ref();
    let digest = value.body.body_digest().to_string();
    let body = serde_json::to_string(&value.body).unwrap();
    let insert = |key: &str, hash: &str| {
        conn.execute(
            "INSERT INTO snapshots(snapshot_id, kind, observed_seq, freshness_class, body_json, body_digest)
             VALUES (?1, 'quota', 700, 'resource_race', ?2, ?3)",
            [key, &body, hash],
        )
        .unwrap();
    };
    for key in [id.to_uppercase(), id[..63].to_owned(), format!("{id}0")] {
        assert_ne!(id, key);
        insert(&key, "invalid");
        assert!(matches!(
            load_snapshot(&conn, &key.into()),
            Err(StoreError::InvalidData(msg)) if msg == "snapshot id 不符合 body"
        ));
    }
    assert_ne!(digest, digest.to_uppercase());
    insert(id, &digest.to_uppercase());
    assert!(matches!(
        load_snapshot(&conn, &value.id),
        Err(StoreError::InvalidData(msg)) if msg == "snapshot body digest 不一致"
    ));
    let good = Snapshot::new(SnapshotKind::Quota, Seq(701), quota_body(701)).unwrap();
    thala_store::write::insert_snapshot(&conn, &good).unwrap();
    assert_eq!(load_snapshot(&conn, &good.id).unwrap(), good);
}
