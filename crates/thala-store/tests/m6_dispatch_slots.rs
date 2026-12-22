//! 分級並行格數（b0slotfull 甲）：派工交易以啟用策略的格數縮小每訂閱上限。
mod common;

use common::m3::{dispatch_record, seeded_m3};
use thala_domain::ids::{NonEmptyString, Seq};
use thala_domain::persona::Persona;
use thala_domain::resource::{ConcurrencyLimitRecord, SubscriptionAvailability};
use thala_domain::scheduling::{
    ConcurrencyRuleRecord, ProfileNameKind, SchedulingPolicyRecord, SubscriptionPolicyRecord,
};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_store::write::{self, DispatchOutcome};
use thala_testkit::builders::builder_model;

const NOW: u64 = 1_700_000_000;

fn rules() -> Vec<ConcurrencyRuleRecord> {
    vec![
        ConcurrencyRuleRecord {
            remaining_gte_pct: Some(50),
            expires_within_secs: None,
            slots: 3,
        },
        ConcurrencyRuleRecord {
            remaining_gte_pct: Some(0),
            expires_within_secs: None,
            slots: 2,
        },
    ]
}

fn activate(conn: &rusqlite::Connection, rules: Vec<ConcurrencyRuleRecord>) {
    let mut policy =
        SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    policy.subscriptions.insert(
        "codex".into(),
        SubscriptionPolicyRecord {
            max_used_pct: None,
            concurrency_rules: rules,
        },
    );
    write::record_scheduling_policy_version(conn, &policy, 1).unwrap();
    write::activate_scheduling_policy(
        conn,
        &policy.revision,
        ProfileNameKind::Fast,
        None,
        &NonEmptyString::new("測試").unwrap(),
        2,
    )
    .unwrap();
}

fn observe(conn: &rusqlite::Connection, remaining: u8, reset: Option<u64>, at: u64) {
    let quota = SubscriptionAvailability {
        subscription: "codex".into(),
        agent_model: builder_model(),
        weekly_remaining_pct: Some(remaining),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: reset,
        five_hour_reset_unix: None,
        observed_unix: Some(at),
        valid_until_unix: None,
        weekly_observed_unix: Some(at),
        five_hour_observed_unix: None,
    };
    write::insert_snapshot(
        conn,
        &Snapshot::new(SnapshotKind::Quota, Seq(at), SnapshotBody::Quota(quota)).unwrap(),
    )
    .unwrap();
}

fn counts(conn: &rusqlite::Connection) -> [i64; 3] {
    ["jobs", "budget_ledger", "subscription_reservations"].map(|table| {
        conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap()
    })
}

fn dispatch(
    conn: &rusqlite::Connection,
    facts: &thala_domain::facts::ClaimFacts,
    budget: &thala_domain::budget::Budget,
    name: &str,
    configured: Option<&ConcurrencyLimitRecord>,
) -> DispatchOutcome {
    let record = dispatch_record(facts, budget, name, 1);
    let pct = [(Persona::Builder, 1)].into_iter().collect();
    write::dispatch_job_with_reservations_and_trace(
        conn,
        &record,
        8,
        NOW,
        None,
        None,
        None,
        &pct,
        None,
        configured,
        &Default::default(),
    )
    .unwrap()
}

fn fill(
    conn: &rusqlite::Connection,
    facts: &thala_domain::facts::ClaimFacts,
    budget: &thala_domain::budget::Budget,
    count: usize,
) {
    for index in 0..count {
        assert_eq!(
            dispatch(conn, facts, budget, &format!("slot-{index}"), None),
            DispatchOutcome::Dispatched,
            "{index}"
        );
    }
}

#[test]
fn remaining_30_pct_limits_to_two_and_60_pct_allows_three() {
    let (conn, facts, budget) = seeded_m3(5);
    activate(&conn, rules());
    observe(&conn, 30, Some(NOW + 1_000_000), NOW);
    fill(&conn, &facts, &budget, 2);
    let before = counts(&conn);
    assert_eq!(
        dispatch(&conn, &facts, &budget, "slot-third", None),
        DispatchOutcome::CapacityFull
    );
    assert_eq!(counts(&conn), before);
    observe(&conn, 60, Some(NOW + 1_000_000), NOW + 1);
    assert_eq!(
        dispatch(&conn, &facts, &budget, "slot-third", None),
        DispatchOutcome::Dispatched
    );
}

#[test]
fn policy_slots_never_exceed_configured_limit() {
    let (conn, facts, budget) = seeded_m3(5);
    activate(&conn, rules());
    observe(&conn, 60, Some(NOW + 1_000_000), NOW);
    let configured = ConcurrencyLimitRecord {
        global: 5,
        default_per_subscription: 1,
        per_subscription: Default::default(),
        per_provider: Default::default(),
    };
    assert_eq!(
        dispatch(&conn, &facts, &budget, "slot-0", Some(&configured)),
        DispatchOutcome::Dispatched
    );
    let before = counts(&conn);
    assert_eq!(
        dispatch(&conn, &facts, &budget, "slot-1", Some(&configured)),
        DispatchOutcome::CapacityFull
    );
    assert_eq!(counts(&conn), before);
}

#[test]
fn unknown_expiry_needed_by_first_rule_keeps_fixed_limit() {
    let (conn, facts, budget) = seeded_m3(3);
    activate(
        &conn,
        vec![
            ConcurrencyRuleRecord {
                remaining_gte_pct: None,
                expires_within_secs: Some(86_400),
                slots: 1,
            },
            ConcurrencyRuleRecord {
                remaining_gte_pct: Some(0),
                expires_within_secs: None,
                slots: 1,
            },
        ],
    );
    observe(&conn, 30, None, NOW);
    fill(&conn, &facts, &budget, 3);
}

#[test]
fn without_active_policy_limit_is_unchanged() {
    let (conn, facts, budget) = seeded_m3(3);
    observe(&conn, 30, Some(NOW + 1_000_000), NOW);
    fill(&conn, &facts, &budget, 3);
}

#[test]
fn shrinking_slots_keeps_existing_reservations_and_only_blocks_new_ones() {
    let (conn, facts, budget) = seeded_m3(5);
    activate(&conn, rules());
    observe(&conn, 60, Some(NOW + 1_000_000), NOW);
    fill(&conn, &facts, &budget, 3);
    observe(&conn, 30, Some(NOW + 1_000_000), NOW + 1);
    assert_eq!(counts(&conn)[2], 3);
    assert_eq!(
        dispatch(&conn, &facts, &budget, "slot-new", None),
        DispatchOutcome::CapacityFull
    );
    assert_eq!(counts(&conn)[2], 3);
}
