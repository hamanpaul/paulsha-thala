mod common;

use common::m3::{dispatch_record, seeded_m3};
use thala_domain::authorization::AgentModel;
use thala_domain::budget::{UsageRecord, UsageSourceKind, Units};
use thala_domain::ids::Seq;
use thala_domain::job::JobIsolation;
use thala_domain::release::DispatchGateReason;
use thala_domain::resource::SubscriptionAvailability;
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_store::facts::{load_claim_facts, load_claim_facts_with_runtime};
use thala_store::write::{
    begin_launch, dispatch_job, insert_snapshot, record_job_usage, set_dispatch_gate,
    supersede_ready_job, DispatchOutcome,
};
use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

#[test]
fn s17c_10_begin_launch_rechecks_gates_in_same_transaction() {
    let (connection, facts, budget) = seeded_m3(4);
    let record = dispatch_record(&facts, &budget, "gate-rechecked", 1);
    assert_eq!(
        dispatch_job(&connection, &record, 8, 10).unwrap(),
        DispatchOutcome::Dispatched
    );

    for reason in [
        DispatchGateReason::Drain,
        DispatchGateReason::DiskCritical,
        DispatchGateReason::ReleaseSwitch,
        DispatchGateReason::HostDiskLow,
        DispatchGateReason::DockerApiReachable,
    ] {
        set_dispatch_gate(&connection, reason, "test", "blocked", true).unwrap();
        assert!(!begin_launch(&connection, &record.job.r#ref, JobIsolation::UidSeparated).unwrap());
        assert_eq!(
            connection
                .query_row(
                    "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                    rusqlite::params![record.job.r#ref.job.as_ref(), record.job.r#ref.attempt],
                    |row| row.get::<_, Option<i64>>(0),
                )
                .unwrap(),
            None
        );
        set_dispatch_gate(&connection, reason, "test", "", false).unwrap();
    }

    set_dispatch_gate(
        &connection,
        DispatchGateReason::IntakeClosed,
        "test",
        "new intake only",
        true,
    )
    .unwrap();
    assert!(begin_launch(&connection, &record.job.r#ref, JobIsolation::UidSeparated).unwrap());
}

#[test]
fn s12a_subscription_slot_and_cost_reserved_in_same_transaction() {
    let (connection, facts, budget) = seeded_m3(4);
    let record = dispatch_record(&facts, &budget, "reservation-atomic", 1);
    connection
        .execute_batch(
            "CREATE TRIGGER reject_subscription_reservation
             BEFORE INSERT ON subscription_reservations
             BEGIN SELECT RAISE(ABORT, 'forced reservation failure'); END;",
        )
        .unwrap();

    assert!(dispatch_job(&connection, &record, 8, 10).is_err());
    let counts: (i64, i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM jobs WHERE job_id = 'reservation-atomic'),
                    (SELECT count(*) FROM budget_ledger),
                    (SELECT count(*) FROM subscription_reservations)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(counts, (0, 0, 0));

    connection
        .execute_batch("DROP TRIGGER reject_subscription_reservation;")
        .unwrap();
    assert_eq!(
        dispatch_job(&connection, &record, 8, 11).unwrap(),
        DispatchOutcome::Dispatched
    );
    let reservation: (String, i64, Option<i64>) = connection
        .query_row(
            "SELECT subscription, quota_pct, released_seq
             FROM subscription_reservations WHERE job_id = 'reservation-atomic' AND attempt = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(reservation, ("codex".into(), 5, None));

    supersede_ready_job(&connection, &record.job.r#ref, 12).unwrap();
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM subscription_reservations
                 WHERE job_id = 'reservation-atomic' AND released_seq IS NOT NULL",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        1
    );
}

#[test]
fn s12_job_usage_replay_idempotent_conflict_rejected() {
    let (connection, facts, budget) = seeded_m3(2);
    let record = dispatch_record(&facts, &budget, "usage-idempotent", 1);
    dispatch_job(&connection, &record, 8, 10).unwrap();
    let usage = UsageRecord {
        job: record.job.r#ref.clone(),
        agent_model: record.job.agent_model.clone(),
        source: UsageSourceKind::HarnessEvents,
        input_tokens: 120,
        output_tokens: 40,
        cache_read_tokens: 10,
        cache_write_tokens: 5,
        cost_micros: Some(25),
    };

    record_job_usage(&connection, &usage, Units(1), Units(0)).unwrap();
    record_job_usage(&connection, &usage, Units(1), Units(0)).unwrap();
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM job_usage WHERE job_id = 'usage-idempotent' AND attempt = 1",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        1
    );

    let mut conflicting = usage;
    conflicting.output_tokens += 1;
    assert!(record_job_usage(&connection, &conflicting, Units(1), Units(0)).is_err());
    assert_eq!(
        connection
            .query_row(
                "SELECT output_tokens FROM job_usage WHERE job_id = 'usage-idempotent' AND attempt = 1",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        40
    );
}

#[test]
fn s12_6_api_budget_remaining_is_profile_total_minus_all_versions() {
    let (connection, facts, budget) = seeded_m3(2);
    let record = dispatch_record(&facts, &budget, "api-budget-profile", 1);
    dispatch_job(&connection, &record, 8, 10).unwrap();
    connection
        .execute_batch(
            "INSERT INTO budgets(budget_id, scope, provider, limit_units, unit_kind)
                 VALUES ('api:pi:p:v1', 'api', 'pi:p', 500, 'kilo_tokens'),
                        ('api:pi:p:v2', 'api', 'pi:p', 1000, 'kilo_tokens'),
                        ('api:other:v1', 'api', 'other', 1000, 'kilo_tokens');
             INSERT INTO budget_ledger(entry_id, budget_id, reservation_id, kind, amount,
                                       job_id, attempt, settlement_key, seq)
                 VALUES ('v1-reserve', 'api:pi:p:v1', 'v1-api-reserve', 'reserve', 400,
                         NULL, NULL, NULL, 10),
                        ('v1-settle', 'api:pi:p:v1', 'v1-api-reserve', 'settle', 400,
                         'api-budget-profile', 1, 'profile-v1-settle', 11),
                        ('v2-reserve', 'api:pi:p:v2', 'v2-api-reserve', 'reserve', 150,
                         NULL, NULL, NULL, 12),
                        ('v2-settle', 'api:pi:p:v2', 'v2-api-reserve', 'settle', 50,
                         'api-budget-profile', 1, 'profile-v2-settle', 13);
             INSERT INTO job_api_reservations(job_id, attempt, budget_id, reservation_id, profile)
                 VALUES ('api-budget-profile', 1, 'api:pi:p:v1', 'v1-api-reserve', 'p');
             INSERT INTO job_usage(job_id, attempt, agent_harness, agent_model, source,
                                   input_tokens, output_tokens, cache_read_tokens,
                                   cache_write_tokens, settled_units, overrun_units, recorded_seq)
                 VALUES ('api-budget-profile', 1, 'pi', 'model', 'api_response', 500, 500, 0, 0,
                         400, 30, 14);",
        )
        .unwrap();

    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert_eq!(loaded.resources.api_budget_remaining, Units(420));
    assert_eq!(thala_domain::budget::pi_dispatchable_remaining(Units(420), Units(500)), Units(0));
}

#[test]
fn s17_2_store_quota_windows_expire_independently() {
    let connection = thala_store::connection::open_in_memory().unwrap();
    let facts = ClaimFactsBuilder::development_m3().build();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    let quota = SubscriptionAvailability {
        subscription: "claude".into(),
        agent_model: AgentModel {
            harness: "claude".into(),
            model: "sonnet".into(),
        },
        weekly_remaining_pct: Some(5),
        five_hour_exhausted: true,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: Some(20_000),
        five_hour_reset_unix: Some(6_000),
        observed_unix: Some(5_000),
        valid_until_unix: Some(6_000),
        weekly_observed_unix: Some(1_000),
        five_hour_observed_unix: Some(5_000),
    };
    let snapshot = Snapshot::new(
        SnapshotKind::Quota,
        Seq(100),
        SnapshotBody::Quota(quota),
    )
    .unwrap();
    insert_snapshot(&connection, &snapshot).unwrap();

    let loaded = load_claim_facts_with_runtime(
        &connection,
        &facts.claim.id,
        "runtime-quota",
        7_000,
    )
    .unwrap();
    let quota = loaded
        .resources
        .subscriptions
        .iter()
        .find(|value| value.subscription == "claude")
        .unwrap();
    assert_eq!(quota.weekly_remaining_pct, Some(5));
    assert!(!quota.five_hour_exhausted);
}
