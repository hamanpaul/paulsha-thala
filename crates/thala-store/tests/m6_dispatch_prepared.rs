//! 派工拒絕原因與準備核對（b0prepseq）：拒絕一律不增列，過期的準備序號在寫入前被擋下。
mod common;

use common::m3::{dispatch_record, seeded_m3};
use rusqlite::Connection;
use thala_domain::budget::Budget;
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{NonEmptyString, Seq};
use thala_domain::persona::Persona;
use thala_domain::release::DispatchGateReason;
use thala_domain::resource::{ConcurrencyLimitRecord, SubscriptionAvailability};
use thala_domain::scheduling::{ProfileNameKind, SchedulingEventOutcome, SchedulingPolicyRecord};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_store::write::{
    self, DispatchOutcome, DispatchPreparationRecord, DispatchRefusalKind, DispatchReportRecord,
};
use thala_testkit::builders::builder_model;

const NOW: u64 = 1_700_000_000;

fn counts(conn: &Connection) -> [i64; 3] {
    ["jobs", "budget_ledger", "subscription_reservations"].map(|table| {
        conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap()
    })
}

fn prepared(
    conn: &Connection,
    facts: &ClaimFacts,
    budget: &Budget,
    name: &str,
    worktrees: u32,
    configured: Option<&ConcurrencyLimitRecord>,
    preparation: &DispatchPreparationRecord,
) -> DispatchReportRecord {
    let record = dispatch_record(facts, budget, name, 1);
    let pct = [(Persona::Builder, 1)].into_iter().collect();
    write::dispatch_job_prepared(
        conn,
        &record,
        worktrees,
        NOW,
        None,
        None,
        None,
        &pct,
        None,
        21_600,
        configured,
        &Default::default(),
        preparation,
    )
    .unwrap()
}

fn legacy(conn: &Connection, facts: &ClaimFacts, budget: &Budget, name: &str) -> DispatchOutcome {
    let record = dispatch_record(facts, budget, name, 1);
    write::dispatch_job(conn, &record, 8, NOW).unwrap()
}

const NONE: DispatchPreparationRecord = DispatchPreparationRecord {
    policy_activated_seq: None,
    authorization_latest_seq: None,
};

fn refused(report: DispatchReportRecord, kind: DispatchRefusalKind) {
    assert_eq!(report.outcome, DispatchOutcome::CapacityFull);
    assert_eq!(report.refusal, Some(kind));
}

fn policy(guard: Option<u8>, revision: &str) -> SchedulingPolicyRecord {
    let mut policy =
        SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    policy.revision = revision.into();
    policy.subscriptions.get_mut("codex").unwrap().max_used_pct = guard;
    policy
}

fn activate(
    conn: &Connection,
    policy: &SchedulingPolicyRecord,
    previous: Option<Seq>,
    at: u64,
) -> Seq {
    write::record_scheduling_policy_version(conn, policy, at).unwrap();
    match write::activate_scheduling_policy(
        conn,
        &policy.revision,
        ProfileNameKind::Fast,
        previous,
        &NonEmptyString::new("測試").unwrap(),
        at + 1,
    )
    .unwrap()
    {
        SchedulingEventOutcome::Inserted(seq) => seq,
        other => panic!("未寫入啟用事件：{other:?}"),
    }
}

fn observe(conn: &Connection, remaining: u8) {
    let quota = SubscriptionAvailability {
        subscription: "codex".into(),
        agent_model: builder_model(),
        weekly_remaining_pct: Some(remaining),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: Some(NOW + 1_000_000),
        five_hour_reset_unix: None,
        observed_unix: Some(NOW),
        valid_until_unix: None,
        weekly_observed_unix: Some(NOW),
        five_hour_observed_unix: None,
    };
    write::insert_snapshot(
        conn,
        &Snapshot::new(SnapshotKind::Quota, Seq(NOW), SnapshotBody::Quota(quota)).unwrap(),
    )
    .unwrap();
}

fn revise_authorization(conn: &Connection, facts: &ClaimFacts) {
    let mut next = facts.authorization.clone();
    next.version += 1;
    write::insert_authorization_version(conn, &facts.claim.id, next.version, &next).unwrap();
}

fn latest_authorization_seq(conn: &Connection, facts: &ClaimFacts) -> Option<Seq> {
    thala_store::facts::load_claim_facts(conn, &facts.claim.id)
        .unwrap()
        .authorization_latest_seq
}

#[test]
fn launch_gate_closed_reports_its_reason() {
    let (conn, facts, budget) = seeded_m3(3);
    write::set_dispatch_gate(&conn, DispatchGateReason::Drain, "test", "closed", true).unwrap();
    let before = counts(&conn);
    refused(
        prepared(&conn, &facts, &budget, "gate", 8, None, &NONE),
        DispatchRefusalKind::LaunchGateClosed,
    );
    assert_eq!(counts(&conn), before);
}

#[test]
fn global_full_reports_its_reason() {
    let (conn, facts, budget) = seeded_m3(1);
    assert_eq!(
        legacy(&conn, &facts, &budget, "first"),
        DispatchOutcome::Dispatched
    );
    let before = counts(&conn);
    refused(
        prepared(&conn, &facts, &budget, "second", 8, None, &NONE),
        DispatchRefusalKind::GlobalFull,
    );
    assert_eq!(counts(&conn), before);
}

#[test]
fn subscription_slots_full_reports_its_reason() {
    let (conn, facts, budget) = seeded_m3(5);
    let configured = ConcurrencyLimitRecord {
        global: 5,
        default_per_subscription: 1,
        per_subscription: Default::default(),
        per_provider: Default::default(),
    };
    let first = prepared(&conn, &facts, &budget, "first", 8, Some(&configured), &NONE);
    assert_eq!(first.outcome, DispatchOutcome::Dispatched);
    assert_eq!(first.refusal, None);
    let before = counts(&conn);
    refused(
        prepared(
            &conn,
            &facts,
            &budget,
            "second",
            8,
            Some(&configured),
            &NONE,
        ),
        DispatchRefusalKind::SubscriptionSlotsFull,
    );
    assert_eq!(counts(&conn), before);
}

#[test]
fn worktree_full_reports_its_reason() {
    let (conn, facts, budget) = seeded_m3(5);
    assert_eq!(
        prepared(&conn, &facts, &budget, "first", 1, None, &NONE).outcome,
        DispatchOutcome::Dispatched
    );
    let before = counts(&conn);
    refused(
        prepared(&conn, &facts, &budget, "second", 1, None, &NONE),
        DispatchRefusalKind::WorktreeFull,
    );
    assert_eq!(counts(&conn), before);
}

#[test]
fn quota_refusal_reports_its_reason() {
    let (conn, facts, budget) = seeded_m3(5);
    let active = activate(&conn, &policy(Some(50), "guard"), None, 1);
    observe(&conn, 20);
    let before = counts(&conn);
    let preparation = DispatchPreparationRecord {
        policy_activated_seq: Some(active),
        authorization_latest_seq: None,
    };
    refused(
        prepared(&conn, &facts, &budget, "quota", 8, None, &preparation),
        DispatchRefusalKind::QuotaRefused,
    );
    assert_eq!(counts(&conn), before);
}

#[test]
fn policy_switched_after_preparation_is_stale_then_resend_dispatches() {
    let (conn, facts, budget) = seeded_m3(5);
    let first = activate(&conn, &policy(Some(90), "first"), None, 1);
    let second = activate(&conn, &policy(Some(80), "second"), Some(first), 3);
    let before = counts(&conn);
    let stale = DispatchPreparationRecord {
        policy_activated_seq: Some(first),
        authorization_latest_seq: None,
    };
    refused(
        prepared(&conn, &facts, &budget, "job", 8, None, &stale),
        DispatchRefusalKind::PreparationStale,
    );
    assert_eq!(counts(&conn), before);
    let fresh = DispatchPreparationRecord {
        policy_activated_seq: Some(second),
        authorization_latest_seq: None,
    };
    let report = prepared(&conn, &facts, &budget, "job", 8, None, &fresh);
    assert_eq!(report.outcome, DispatchOutcome::Dispatched);
    assert_eq!(report.refusal, None);
}

#[test]
fn authorization_revised_after_preparation_is_stale_with_active_policy() {
    let (conn, facts, budget) = seeded_m3(5);
    let active = activate(&conn, &policy(None, "active"), None, 1);
    let stale = DispatchPreparationRecord {
        policy_activated_seq: Some(active),
        authorization_latest_seq: latest_authorization_seq(&conn, &facts),
    };
    revise_authorization(&conn, &facts);
    let before = counts(&conn);
    refused(
        prepared(&conn, &facts, &budget, "job", 8, None, &stale),
        DispatchRefusalKind::PreparationStale,
    );
    assert_eq!(counts(&conn), before);
    let fresh = DispatchPreparationRecord {
        policy_activated_seq: Some(active),
        authorization_latest_seq: latest_authorization_seq(&conn, &facts),
    };
    assert!(fresh.authorization_latest_seq.is_some());
    assert_eq!(
        prepared(&conn, &facts, &budget, "job", 8, None, &fresh).outcome,
        DispatchOutcome::Dispatched
    );
}

#[test]
fn policy_activated_after_preparation_without_policy_is_stale() {
    let (conn, facts, budget) = seeded_m3(5);
    activate(&conn, &policy(None, "late"), None, 1);
    let before = counts(&conn);
    refused(
        prepared(&conn, &facts, &budget, "job", 8, None, &NONE),
        DispatchRefusalKind::PreparationStale,
    );
    assert_eq!(counts(&conn), before);
}

#[test]
fn without_any_policy_authorization_revision_matches_legacy_function() {
    let (conn, facts, budget) = seeded_m3(5);
    revise_authorization(&conn, &facts);
    let report = prepared(&conn, &facts, &budget, "job", 8, None, &NONE);
    assert_eq!(report.outcome, DispatchOutcome::Dispatched);
    assert_eq!(report.refusal, None);
    assert_eq!(
        legacy(&conn, &facts, &budget, "other"),
        DispatchOutcome::Dispatched
    );
}

#[test]
fn already_dispatched_wins_over_stale_preparation() {
    let (conn, facts, budget) = seeded_m3(5);
    let active = activate(&conn, &policy(None, "a"), None, 1);
    let fresh = DispatchPreparationRecord {
        policy_activated_seq: Some(active),
        authorization_latest_seq: None,
    };
    assert_eq!(
        prepared(&conn, &facts, &budget, "job", 8, None, &fresh).outcome,
        DispatchOutcome::Dispatched
    );
    let stale = DispatchPreparationRecord {
        policy_activated_seq: Some(Seq(active.0 + 100)),
        authorization_latest_seq: None,
    };
    let again = prepared(&conn, &facts, &budget, "job", 8, None, &stale);
    assert_eq!(again.outcome, DispatchOutcome::AlreadyDispatched);
    assert_eq!(again.refusal, None);
}
