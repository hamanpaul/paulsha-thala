mod common;

use common::m3::{dispatch_record, seeded_m3};
use thala_domain::ids::Seq;
use thala_domain::resource::SubscriptionAvailability;
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_store::write::{self, DispatchOutcome};
use thala_testkit::builders::builder_model;

#[test]
fn other_model_quota_blocks_dispatch_without_writes_until_reset() {
    let (conn, facts, budget) = seeded_m3(4);
    let now = 1_700_000_000;
    let mut other = builder_model();
    other.model = "other-model".into();
    let quota = SubscriptionAvailability {
        subscription: "codex".into(),
        agent_model: other,
        weekly_remaining_pct: Some(5),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: Some(now + 100),
        five_hour_reset_unix: None,
        observed_unix: Some(now),
        valid_until_unix: None,
        weekly_observed_unix: Some(now),
        five_hour_observed_unix: None,
    };
    write::insert_snapshot(
        &conn,
        &Snapshot::new(SnapshotKind::Quota, Seq(now), SnapshotBody::Quota(quota)).unwrap(),
    )
    .unwrap();
    let counts = || {
        ["jobs", "budget_ledger", "subscription_reservations"].map(|table| {
            conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap()
        })
    };
    let before = counts();
    let record = dispatch_record(&facts, &budget, "shared-quota", 1);
    assert_eq!(
        write::dispatch_job(&conn, &record, 4, now).unwrap(),
        DispatchOutcome::CapacityFull
    );
    assert_eq!(counts(), before);
    assert_eq!(
        write::dispatch_job(&conn, &record, 4, now + 100).unwrap(),
        DispatchOutcome::Dispatched
    );
}

#[test]
fn shared_quota_dispatch_is_scoped_to_supported_harnesses() {
    for harness in ["claude", "agy", "copilot"] {
        let (conn, facts, budget) = seeded_m3(4);
        let now = 1_700_000_000;
        let quota = SubscriptionAvailability {
            subscription: harness.into(),
            agent_model: thala_domain::authorization::AgentModel {
                harness: harness.into(),
                model: "other".into(),
            },
            weekly_remaining_pct: Some(5),
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: None,
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: Some(now + 100),
            five_hour_reset_unix: None,
            observed_unix: Some(now),
            valid_until_unix: None,
            weekly_observed_unix: Some(now),
            five_hour_observed_unix: None,
        };
        write::insert_snapshot(
            &conn,
            &Snapshot::new(SnapshotKind::Quota, Seq(now), SnapshotBody::Quota(quota)).unwrap(),
        )
        .unwrap();
        let mut record = dispatch_record(&facts, &budget, "scoped-quota", 1);
        record.job.agent_model.harness = harness.into();
        let counts = || {
            ["jobs", "budget_ledger", "subscription_reservations"].map(|table| {
                conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                    row.get::<_, i64>(0)
                })
                .unwrap()
            })
        };
        let before = counts();
        let result = write::dispatch_job(&conn, &record, 4, now).unwrap();
        if harness == "claude" {
            assert_eq!(result, DispatchOutcome::CapacityFull);
            assert_eq!(counts(), before);
            assert_eq!(
                write::dispatch_job(&conn, &record, 4, now + 100).unwrap(),
                DispatchOutcome::Dispatched
            );
        } else {
            assert_eq!(result, DispatchOutcome::Dispatched, "{harness}");
        }
    }
}

#[test]
fn discovery_models_share_latest_quota_and_expire() {
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_domain::authorization::AgentModel;
    use thala_store::facts::load_claim_facts_with_runtime;
    let (conn, facts, _) = seeded_m3(4);
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Claude,
        cli_present: true,
        version: None,
        available_models: vec!["sonnet".into(), "opus".into()],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::Unknown,
        signals: Default::default(),
        observed_unix: 1000,
        login_failure_valid_until_unix: None,
        unavailable_reason: None,
    };
    write::persist_discovery_batch(
        &conn,
        &SnapshotBody::AgentCapability {
            available: vec![],
            discovered: vec![discovery],
        },
        None,
        1000,
    )
    .unwrap();
    let mut quota = SubscriptionAvailability {
        subscription: "claude".into(),
        agent_model: AgentModel {
            harness: "claude".into(),
            model: "sonnet".into(),
        },
        weekly_remaining_pct: Some(5),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: Some(2000),
        five_hour_reset_unix: None,
        observed_unix: Some(1000),
        valid_until_unix: None,
        weekly_observed_unix: Some(1000),
        five_hour_observed_unix: None,
    };
    write::insert_snapshot(
        &conn,
        &Snapshot::new(
            SnapshotKind::Quota,
            Seq(1000),
            SnapshotBody::Quota(quota.clone()),
        )
        .unwrap(),
    )
    .unwrap();
    let values = |now| {
        let loaded = load_claim_facts_with_runtime(&conn, &facts.claim.id, "runtime", now).unwrap();
        loaded
            .resources
            .subscriptions
            .into_iter()
            .filter(|r| r.subscription == "claude")
            .map(|r| r.weekly_remaining_pct)
            .collect::<Vec<_>>()
    };
    assert_eq!(values(1999), vec![Some(5), Some(5)]);
    assert_eq!(values(2000), vec![None, None]);
    quota.agent_model.model = "opus".into();
    quota.weekly_remaining_pct = Some(60);
    quota.weekly_reset_unix = Some(100_000);
    quota.weekly_observed_unix = Some(2001);
    quota.observed_unix = Some(2001);
    write::insert_snapshot(
        &conn,
        &Snapshot::new(SnapshotKind::Quota, Seq(2001), SnapshotBody::Quota(quota)).unwrap(),
    )
    .unwrap();
    assert_eq!(values(2001), vec![Some(60), Some(60)]);
    assert_eq!(values(2001 + 21600), vec![None, None]);
}

#[test]
fn shared_quota_changes_selection_and_launch_recheck() {
    use thala_domain::agent::{
        launch_recheck_for, DiscoveryRecord, HarnessKind, LoginState, SkillSupport,
    };
    use thala_domain::authorization::AgentModel;
    use thala_domain::job::JobIsolation;
    use thala_domain::next_step::{derive_next_step, Derivation, NextAction};
    use thala_domain::resource::AvailabilityDecision;
    use thala_testkit::builders::facts_git_for_test;
    let (conn, facts, budget) = seeded_m3(4);
    let opus = AgentModel {
        harness: "claude".into(),
        model: "opus".into(),
    };
    let codex = builder_model();
    let mut authorization = facts.authorization.clone();
    authorization.version = 2;
    authorization.allowed_agent_models = vec![opus.clone(), codex.clone()];
    write::insert_authorization_version(&conn, &facts.claim.id, 2, &authorization).unwrap();
    let discovery = |harness, models: &[&str]| DiscoveryRecord {
        harness,
        cli_present: true,
        version: None,
        available_models: models.iter().map(|s| (*s).into()).collect(),
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::Unknown,
        signals: Default::default(),
        observed_unix: 1000,
        login_failure_valid_until_unix: None,
        unavailable_reason: None,
    };
    write::persist_discovery_batch(
        &conn,
        &SnapshotBody::AgentCapability {
            available: vec![],
            discovered: vec![
                discovery(HarnessKind::Claude, &["opus", "sonnet"]),
                discovery(HarnessKind::Codex, &[&codex.model]),
            ],
        },
        None,
        1000,
    )
    .unwrap();
    let load = |now| {
        thala_store::facts::load_claim_facts_with_runtime(&conn, &facts.claim.id, "runtime", now)
            .unwrap()
    };
    let selected = |facts: &thala_domain::facts::ClaimFacts| {
        let Derivation::Continue(step) = derive_next_step(
            facts,
            &facts_git_for_test(facts),
            &thala_domain::ports::DeterministicFallback,
        ) else {
            panic!("claim closed")
        };
        step.actions()
            .iter()
            .find_map(|action| match action {
                NextAction::ReadyJob(ready) => Some(ready.agent_model.clone()),
                _ => None,
            })
            .expect("ready")
    };
    let initial = load(1000);
    assert_eq!(selected(&initial), opus);
    let mut record = dispatch_record(&facts, &budget, "shared-launch", 1);
    record.job.agent_model = opus.clone();
    assert_eq!(
        write::dispatch_job(&conn, &record, 4, 1000).unwrap(),
        DispatchOutcome::Dispatched
    );
    let eligible = |now| {
        launch_recheck_for(
            &record.job,
            &load(now),
            true,
            true,
            SkillSupport::Unknown,
            JobIsolation::UidSeparated,
            true,
            true,
            now,
        )
        .agent_model_eligible
    };
    assert!(eligible(1000));
    let quota = SubscriptionAvailability {
        subscription: "claude".into(),
        agent_model: AgentModel {
            harness: "claude".into(),
            model: "sonnet".into(),
        },
        weekly_remaining_pct: Some(5),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: Some(2000),
        five_hour_reset_unix: None,
        observed_unix: Some(1001),
        valid_until_unix: None,
        weekly_observed_unix: Some(1001),
        five_hour_observed_unix: None,
    };
    write::insert_snapshot(
        &conn,
        &Snapshot::new(SnapshotKind::Quota, Seq(1001), SnapshotBody::Quota(quota)).unwrap(),
    )
    .unwrap();
    assert!(!eligible(1001));
    let status = thala_store::facts::load_runtime_status(&conn, 1001).unwrap();
    assert!(status
        .agents
        .iter()
        .any(|a| a.agent_model == opus && a.decision == AvailabilityDecision::SkipToNext));
    let mut without_ready = load(1001);
    without_ready.jobs.clear();
    without_ready.resources.running_jobs_global = 0;
    without_ready
        .resources
        .running_jobs_per_subscription
        .clear();
    assert_eq!(selected(&without_ready), codex);
    assert!(eligible(2000));
}

#[test]
fn other_model_quota_controls_guard_and_slots() {
    use thala_domain::ids::NonEmptyString;
    use thala_domain::persona::Persona;
    use thala_domain::scheduling::{
        ConcurrencyRuleRecord, ProfileNameKind, SchedulingPolicyRecord,
    };
    for (remaining, guard, expected) in [
        (20, Some(85), DispatchOutcome::CapacityFull),
        (21, Some(85), DispatchOutcome::Dispatched),
        (40, None, DispatchOutcome::Dispatched),
    ] {
        let (conn, facts, budget) = seeded_m3(4);
        let mut policy =
            SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
        let subscription = policy.subscriptions.get_mut("codex").unwrap();
        subscription.max_used_pct = guard;
        subscription.concurrency_rules = vec![
            ConcurrencyRuleRecord {
                remaining_gte_pct: Some(50),
                expires_within_secs: None,
                slots: 3,
            },
            ConcurrencyRuleRecord {
                remaining_gte_pct: Some(0),
                expires_within_secs: None,
                slots: 1,
            },
        ];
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
        let now = 1_700_000_000;
        let mut other = builder_model();
        other.model = "other-model".into();
        let quota = SubscriptionAvailability {
            subscription: "codex".into(),
            agent_model: other,
            weekly_remaining_pct: Some(remaining),
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: None,
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: Some(now + 1000),
            five_hour_reset_unix: None,
            observed_unix: Some(now),
            valid_until_unix: None,
            weekly_observed_unix: Some(now),
            five_hour_observed_unix: None,
        };
        write::insert_snapshot(
            &conn,
            &Snapshot::new(SnapshotKind::Quota, Seq(now), SnapshotBody::Quota(quota)).unwrap(),
        )
        .unwrap();
        let pct = [(Persona::Builder, 5)].into_iter().collect();
        let dispatch = |name| {
            write::dispatch_job_with_reservations_and_trace(
                &conn,
                &dispatch_record(&facts, &budget, name, 1),
                8,
                now,
                None,
                None,
                None,
                &pct,
                None,
                None,
                &Default::default(),
            )
            .unwrap()
        };
        assert_eq!(dispatch("shared-first"), expected);
        if remaining == 40 {
            assert_eq!(dispatch("shared-second"), DispatchOutcome::CapacityFull);
        }
    }
}

#[test]
fn concurrent_models_share_third_models_quota_in_transaction() {
    use std::sync::{Arc, Barrier};
    use thala_domain::ids::NonEmptyString;
    use thala_domain::persona::Persona;
    use thala_domain::scheduling::{ProfileNameKind, SchedulingPolicyRecord};
    let (conn, facts, budget) = seeded_m3(4);
    let mut policy =
        SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    policy.subscriptions.get_mut("codex").unwrap().max_used_pct = Some(95);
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
    let now = 1_700_000_000;
    let mut third = builder_model();
    third.model = "third".into();
    let quota = SubscriptionAvailability {
        subscription: "codex".into(),
        agent_model: third,
        weekly_remaining_pct: Some(15),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: Some(now + 1000),
        five_hour_reset_unix: None,
        observed_unix: Some(now),
        valid_until_unix: None,
        weekly_observed_unix: Some(now),
        five_hour_observed_unix: None,
    };
    write::insert_snapshot(
        &conn,
        &Snapshot::new(SnapshotKind::Quota, Seq(now), SnapshotBody::Quota(quota)).unwrap(),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    conn.execute("VACUUM INTO ?1", [path.to_str().unwrap()])
        .unwrap();
    let barrier = Arc::new(Barrier::new(2));
    let handles: Vec<_> = (0..2)
        .map(|index| {
            let path = path.clone();
            let barrier = barrier.clone();
            let mut record = dispatch_record(&facts, &budget, &format!("shared-race-{index}"), 1);
            record.job.agent_model.model = format!("model-{index}");
            std::thread::spawn(move || {
                let conn = thala_store::connection::open_path(&path).unwrap();
                let pct = [(Persona::Builder, 5)].into_iter().collect();
                barrier.wait();
                write::dispatch_job_with_reservations_and_trace(
                    &conn,
                    &record,
                    4,
                    now,
                    None,
                    None,
                    None,
                    &pct,
                    None,
                    None,
                    &Default::default(),
                )
                .unwrap()
            })
        })
        .collect();
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(
        results
            .iter()
            .filter(|r| **r == DispatchOutcome::Dispatched)
            .count(),
        1
    );
    assert_eq!(
        results
            .iter()
            .filter(|r| **r == DispatchOutcome::CapacityFull)
            .count(),
        1
    );
    let conn = thala_store::connection::open_path(&path).unwrap();
    for table in ["jobs", "subscription_reservations"] {
        let count: i64 = conn
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1);
    }
}

#[test]
fn agy_observations_remain_separate_when_loaded() {
    let (conn, facts, _) = seeded_m3(4);
    for (model, remaining, seq) in [("first", 5, 1000), ("second", 80, 1001)] {
        let quota = SubscriptionAvailability {
            subscription: "agy".into(),
            agent_model: thala_domain::authorization::AgentModel {
                harness: "agy".into(),
                model: model.into(),
            },
            weekly_remaining_pct: Some(remaining),
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: None,
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: Some(2000),
            five_hour_reset_unix: None,
            observed_unix: Some(seq),
            valid_until_unix: None,
            weekly_observed_unix: Some(seq),
            five_hour_observed_unix: None,
        };
        write::insert_snapshot(
            &conn,
            &Snapshot::new(SnapshotKind::Quota, Seq(seq), SnapshotBody::Quota(quota)).unwrap(),
        )
        .unwrap();
    }
    let loaded =
        thala_store::facts::load_claim_facts_with_runtime(&conn, &facts.claim.id, "runtime", 1100)
            .unwrap();
    for (model, expected) in [("first", 5), ("second", 80)] {
        let row = loaded
            .resources
            .subscriptions
            .iter()
            .find(|r| r.agent_model.harness == "agy" && r.agent_model.model == model)
            .unwrap();
        assert_eq!(row.weekly_remaining_pct, Some(expected));
    }
}
