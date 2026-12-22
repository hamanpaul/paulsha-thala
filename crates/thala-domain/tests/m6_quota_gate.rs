//! M6 WP-B0 §5：選模與交易預留共用的週額度門檻（R、S、Q、G）。

use std::collections::BTreeMap;
use thala_domain::authorization::{AgentModel, ApiFallback};
use thala_domain::budget::Units;
use thala_domain::ids::{JobId, Seq};
use thala_domain::job::JobRef;
use thala_domain::resource::{
    fallback_trace_with_demand, quota_reservation_gate, subscription_reservation_check,
    AvailabilityDecision, QuotaDemandFacts, QuotaGateOutcome, QuotaRefusalKind, ResourceFacts,
    SubscriptionAvailability, SubscriptionReservationError, SubscriptionReservationRecord,
    QUOTA_UNKNOWN_NOTE,
};

fn model(name: &str) -> AgentModel {
    AgentModel {
        harness: "codex".into(),
        model: name.into(),
    }
}

fn availability(subscription: &str, name: &str, remaining: Option<u8>) -> SubscriptionAvailability {
    SubscriptionAvailability {
        subscription: subscription.into(),
        agent_model: model(name),
        weekly_remaining_pct: remaining,
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: None,
        five_hour_reset_unix: None,
        observed_unix: None,
        valid_until_unix: None,
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
    }
}

fn job(name: &str) -> JobRef {
    JobRef {
        job: JobId(name.into()),
        attempt: 1,
    }
}

fn reserved(subscription: &str, name: &str, pct: u8) -> SubscriptionReservationRecord {
    SubscriptionReservationRecord {
        subscription: subscription.into(),
        job: job(name),
        slot: true,
        quota_pct: pct,
        reserved_seq: Seq(1),
        released_seq: None,
    }
}

fn facts(
    subscriptions: Vec<SubscriptionAvailability>,
    reservations: Vec<SubscriptionReservationRecord>,
) -> ResourceFacts {
    ResourceFacts {
        subscriptions,
        api_budget_remaining: Units(0),
        running_jobs_global: 0,
        running_jobs_per_subscription: BTreeMap::new(),
        workspace_capacity: 1,
        subscription_reservations: reservations,
        concurrency_limits: None,
        running_jobs_per_provider: Default::default(),
        provider_of_model: Default::default(),
        capability_tiers: None,
        reviewer_tier_rule: Default::default(),
        reservation_quota_pct: Default::default(),
        policy_slot_caps: Default::default(),
    }
}

fn select(
    resources: &ResourceFacts,
    order: &[AgentModel],
    demand: &QuotaDemandFacts<'_>,
) -> thala_domain::resource::FallbackTrace {
    fallback_trace_with_demand(order, resources, ApiFallback::Forbidden, Units(0), demand)
}

#[test]
fn design_example_r20_s6_q5_is_refused_by_selection_and_reservation() {
    let active = vec![reserved("s1", "a", 6)];
    let observed = availability("s1", "m1", Some(20));
    let demand = QuotaDemandFacts::new(5);

    let QuotaGateOutcome::Refused(refusal) =
        quota_reservation_gate("s1", Some(20), &active, &demand)
    else {
        panic!("應拒絕");
    };
    assert_eq!(refusal.kind, QuotaRefusalKind::BelowReserveFloor);
    assert_eq!(
        (
            refusal.remaining_pct,
            refusal.reserved_pct,
            refusal.quota_pct,
            refusal.max_used_pct
        ),
        (20, 6, 5, None)
    );
    assert_eq!(
        (refusal.remaining_after_pct, refusal.used_after_pct),
        (9, 91)
    );

    let resources = facts(vec![observed.clone()], active.clone());
    let trace = select(&resources, &[model("m1")], &demand);
    assert_eq!(trace.selected, None);
    assert_eq!(trace.skipped.len(), 1);
    assert_eq!(trace.skipped[0].decision, AvailabilityDecision::SkipToNext);
    assert!(
        trace.quota_gate_notes[0].1.contains("R=20%"),
        "{:?}",
        trace.quota_gate_notes
    );

    assert_eq!(
        subscription_reservation_check("s1", &active, &observed, 3, &demand),
        Err(SubscriptionReservationError::QuotaRefused {
            subscription: "s1".into(),
            refusal,
        })
    );
}

#[test]
fn shortfall_is_not_hidden_by_saturating_subtraction() {
    let active = vec![reserved("s1", "a", 6)];
    let QuotaGateOutcome::Refused(refusal) =
        quota_reservation_gate("s1", Some(3), &active, &QuotaDemandFacts::new(5))
    else {
        panic!("應拒絕");
    };
    assert_eq!(
        (refusal.remaining_after_pct, refusal.used_after_pct),
        (-8, 108)
    );
    assert!(refusal.to_string().contains("R=3%"), "{refusal}");
}

#[test]
fn boundary_exactly_ten_percent_remaining_is_allowed() {
    let active = vec![reserved("s1", "a", 5)];
    assert_eq!(
        quota_reservation_gate("s1", Some(20), &active, &QuotaDemandFacts::new(5)),
        QuotaGateOutcome::Allowed
    );
}

#[test]
fn reservations_aggregate_by_subscription_once_each_without_own_q() {
    let active = vec![
        reserved("s1", "a", 4),
        reserved("s1", "b", 3),
        reserved("other", "c", 50),
        {
            let mut released = reserved("s1", "d", 40);
            released.released_seq = Some(Seq(9));
            released
        },
    ];
    // 同訂閱兩個不同模型共用同一筆彙總：S = 4 + 3 = 7，不含本次 Q，也不重複計。
    let resources = facts(
        vec![
            availability("s1", "m1", Some(30)),
            availability("s1", "m2", Some(30)),
        ],
        active.clone(),
    );
    let demand = QuotaDemandFacts::new(5);
    for name in ["m1", "m2"] {
        let trace = select(&resources, &[model(name)], &demand);
        assert_eq!(trace.selected, Some(model(name)));
    }
    let QuotaGateOutcome::Refused(refusal) =
        quota_reservation_gate("s1", Some(21), &active, &QuotaDemandFacts::new(5))
    else {
        panic!("21-7-5=9 應拒絕");
    };
    assert_eq!(refusal.reserved_pct, 7);
    assert_eq!(refusal.remaining_after_pct, 9);
    // 檢查既有預留（Q=0）時不加入自己的 Q。
    assert_eq!(
        quota_reservation_gate("s1", Some(17), &active, &QuotaDemandFacts::new(0)),
        QuotaGateOutcome::Allowed
    );
}

#[test]
fn release_projection_drops_the_old_job_before_adding_the_new_demand() {
    let active = vec![reserved("s1", "old", 8), reserved("s1", "other", 2)];
    let without_release = QuotaDemandFacts::new(5);
    assert!(matches!(
        quota_reservation_gate("s1", Some(24), &active, &without_release),
        QuotaGateOutcome::Refused(_)
    ));
    let old = job("old");
    let with_release = QuotaDemandFacts {
        release: Some(&old),
        ..QuotaDemandFacts::new(5)
    };
    assert_eq!(
        quota_reservation_gate("s1", Some(24), &active, &with_release),
        QuotaGateOutcome::Allowed
    );
}

#[test]
fn guard_line_refuses_when_used_after_equals_g() {
    // R=50、S=0、Q=5：預留後用量 55。
    let guard = |g| QuotaDemandFacts {
        max_used_pct: Some(g),
        ..QuotaDemandFacts::new(5)
    };
    let QuotaGateOutcome::Refused(refusal) =
        quota_reservation_gate("s1", Some(50), &[], &guard(55))
    else {
        panic!("用量等於 G 應拒絕");
    };
    assert_eq!(refusal.kind, QuotaRefusalKind::GuardLineReached);
    assert_eq!(refusal.max_used_pct, Some(55));
    assert_eq!(
        quota_reservation_gate("s1", Some(50), &[], &guard(56)),
        QuotaGateOutcome::Allowed
    );
    let resources = facts(vec![availability("s1", "m1", Some(50))], Vec::new());
    assert_eq!(
        select(&resources, &[model("m1")], &guard(55)).selected,
        None
    );
    assert_eq!(
        select(&resources, &[model("m1")], &guard(56)).selected,
        Some(model("m1"))
    );
}

#[test]
fn unknown_quota_skips_every_numeric_comparison_and_is_marked() {
    let demand = QuotaDemandFacts {
        max_used_pct: Some(1),
        ..QuotaDemandFacts::new(100)
    };
    let active = vec![reserved("s1", "a", 90)];
    assert_eq!(
        quota_reservation_gate("s1", None, &active, &demand),
        QuotaGateOutcome::QuotaUnknown
    );
    let observed = availability("s1", "m1", None);
    assert_eq!(
        subscription_reservation_check("s1", &active, &observed, 3, &demand),
        Ok(())
    );
    let resources = facts(vec![observed], active);
    let trace = select(&resources, &[model("m1")], &demand);
    assert_eq!(trace.selected, Some(model("m1")));
    assert_eq!(
        trace.quota_gate_notes,
        vec![(model("m1"), QUOTA_UNKNOWN_NOTE.to_owned())]
    );
    assert!(QUOTA_UNKNOWN_NOTE.contains("quota_unknown"));
    assert!(QUOTA_UNKNOWN_NOTE.contains("本次未評估數值守門線"));
}

#[test]
fn smaller_slot_limit_only_rejects_the_new_reservation() {
    let active = vec![reserved("s1", "a", 1), reserved("s1", "b", 1)];
    let before = active.clone();
    let observed = availability("s1", "m1", Some(80));
    let demand = QuotaDemandFacts::new(1);
    assert_eq!(
        subscription_reservation_check("s1", &active, &observed, 3, &demand),
        Ok(())
    );
    assert_eq!(
        subscription_reservation_check("s1", &active, &observed, 2, &demand),
        Err(SubscriptionReservationError::SlotsFull {
            subscription: "s1".into(),
            limit: 2,
        })
    );
    // 既有預留沒有被釋放或改動，額度門檻對它們的計算也不變。
    assert_eq!(active, before);
    assert!(active.iter().all(|r| r.released_seq.is_none()));
    assert_eq!(
        quota_reservation_gate("s1", Some(80), &active, &QuotaDemandFacts::new(0)),
        QuotaGateOutcome::Allowed
    );
}

#[test]
fn same_inputs_give_same_result() {
    let active = vec![reserved("s1", "a", 6)];
    let demand = QuotaDemandFacts::new(5);
    let first = quota_reservation_gate("s1", Some(20), &active, &demand);
    for _ in 0..3 {
        assert_eq!(
            quota_reservation_gate("s1", Some(20), &active, &demand),
            first
        );
    }
}

#[test]
fn configured_reservation_quota_is_the_single_source_for_selection() {
    use thala_domain::persona::Persona;
    let observed = availability("s1", "m1", Some(30));
    let mut resources = facts(vec![observed.clone()], Vec::new());
    // 無設定：退回預設（builder Q=5），R=30 剩 25，選中。
    let default_q = resources.reservation_quota_pct_for(Persona::Builder);
    assert_eq!(default_q, 5);
    let trace = select(
        &resources,
        &[model("m1")],
        &QuotaDemandFacts::new(default_q),
    );
    assert_eq!(trace.selected, Some(model("m1")));

    // 設定 builder Q=25：選模取設定值，剩 5 < 10 被排除；交易預留用同一個 Q 同樣拒絕。
    resources.reservation_quota_pct.insert(Persona::Builder, 25);
    let q = resources.reservation_quota_pct_for(Persona::Builder);
    assert_eq!(q, 25);
    let demand = QuotaDemandFacts::new(q);
    let trace = select(&resources, &[model("m1")], &demand);
    assert_eq!(trace.selected, None);
    assert!(matches!(
        subscription_reservation_check("s1", &[], &observed, 3, &demand),
        Err(SubscriptionReservationError::QuotaRefused { .. })
    ));
}
