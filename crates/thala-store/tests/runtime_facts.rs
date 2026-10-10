mod common;

use common::m3::{dispatch_record, seeded_m3};
use std::collections::BTreeSet;
use thala_domain::agent::{
    DiscoveryRecord, DiscoverySignalKind, HarnessKind, LoginState, SkillSupport,
};
use thala_domain::authorization::AgentModel;
use thala_domain::ids::Seq;
use thala_domain::job::{JobIsolation, RuntimeEnvelope, RuntimeInstanceSource};
use thala_domain::resource::{AvailabilityDecision, SubscriptionAvailability};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_store::facts::{
    load_claim_facts_with_runtime, load_process_tree_exits, load_runtime_status,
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
        dispatch_job(&connection, &dispatch, 10).unwrap(),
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
    assert_eq!(
        load_process_tree_exits(&connection, &facts.claim.id).unwrap(),
        BTreeSet::from([dispatch.job.r#ref.clone()])
    );
    let loaded =
        load_claim_facts_with_runtime(&connection, &facts.claim.id, "current-instance", 100)
            .unwrap();
    assert_eq!(loaded.current_runtime_instance_id, "current-instance");
    assert!(loaded.exited_process_trees.contains(&dispatch.job.r#ref));
    assert!(loaded.adopted_skill_list.is_some());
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
    dispatch_job(&connection, &dispatch, 10).unwrap();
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
}

#[test]
fn expired_login_failure_is_normalized_during_runtime_fact_loading() {
    let (connection, _facts, _budget) = seeded_m3(2);
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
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
fn isolated_snapshot_skipped_by_loader() {
    let (connection, _facts, _budget) = seeded_m3(2);
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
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
    };
    let expired_discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        cli_present: true,
        version: None,
        available_models: vec!["gpt-6-luna".into()],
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
            available: vec![model],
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
    assert!(status.agents[0].discovery.as_ref().unwrap().cli_present);
    assert_eq!(status.agents[0].observed_unix, Some(100));
}

#[test]
fn load_process_tree_exits_rejects_inconsistent_rows() {
    let (connection, facts, budget) = seeded_m3(2);
    let dispatch = dispatch_record(&facts, &budget, "inconsistent-exit", 1);
    dispatch_job(&connection, &dispatch, 10).unwrap();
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
