use proptest::prelude::*;
use std::collections::BTreeMap;
use thala_domain::agent::ApiProfileRecord;
use thala_domain::agent::{ApiEndpointKind, HarnessKind, LoginState};
use thala_domain::authorization::{AgentModel, ApiFallback};
use thala_domain::budget::{
    api_budget_id, api_budget_provider, api_profile_remaining, pi_dispatchable_remaining,
    settlement_for, usage_units, BudgetUnitKind, SettlementOutcome, Units, UsageRecord,
    UsageSourceKind,
};
use thala_domain::digest::Digest;
use thala_domain::forge::{
    forge_budget_after, forge_refresh_verdict, ExternalApiBudgetFacts, ForgeRefreshVerdict,
    ForgeResponseKind,
};
use thala_domain::git_operation::MergeReconciliation;
use thala_domain::ids::Seq;
use thala_domain::ids::{BudgetId, JobId};
use thala_domain::ids::{BuildId, CommitId};
use thala_domain::job::{
    uid_pool_for, uid_release_condition, JobRef, UidLeaseFacts, UidPoolKind, UidReleaseCondition,
};
use thala_domain::merge_queue::{queue_event_after_merge, MergeQueueEvent, MergeQueueView};
use thala_domain::persona::Persona;
use thala_domain::projection::{
    disk_condition, DiskWatermarkCondition, VolumeKind, VolumeUsageRecord,
};
use thala_domain::release::{
    git_effects_allowed, launch_allowed, release_compat, schema_open_verdict, submit_allowed,
    volume_set_verdict, BuildFlavorKind, DispatchGateReason, DispatchGateRecord, PromotionEvent,
    PromotionOutcome, PromotionStateKind, ReleaseCompatVerdict, ReleaseId, ReleaseIncompatReason,
    ReleaseManifestRecord, ReleasePromotionRecord, RuntimeContractFacts, SchemaOpenVerdict,
    SchemaRangeRecord, VolumeSetKey, VolumeSetRecord, VolumeSetStateKind, VolumeSetVerdict,
};
use thala_domain::replacement_fence::{
    installer_next, InstallerRunId, InstallerRunRecord, InstallerStepEvent, InstallerStepKind,
    InstallerStepOutcome, LegacyScanRecord, ReplacementFence,
};
use thala_domain::resource::{
    effective_weekly_remaining, fallback_trace, merge_quota_windows, subscription_reservation_ok,
    AvailabilityDecision, QuotaSourceKind, QuotaWindowKind, QuotaWindowRecord, ResourceFacts,
    SubscriptionAvailability, SubscriptionReservationError, SubscriptionReservationRecord,
};
use thala_domain::skill::{SkillListSnapshot, SkillSourceRecord};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};

#[test]
fn harness_kind_pi_serializes_with_the_m4_tag() {
    assert_eq!(serde_json::to_string(&HarnessKind::Pi).unwrap(), "\"pi\"");
    assert_eq!(
        serde_json::from_str::<HarnessKind>("\"pi\"").unwrap(),
        HarnessKind::Pi
    );
}

#[test]
fn s9_6_skill_source_record_does_not_change_existing_snapshot_id() {
    let legacy_json = serde_json::json!({"entries": [], "scanned_seq": 5});
    let legacy: SkillListSnapshot = serde_json::from_value(legacy_json.clone()).unwrap();
    assert_eq!(legacy.source, None);
    let old_snapshot = Snapshot::new(
        SnapshotKind::SkillList,
        legacy.scanned_seq,
        SnapshotBody::SkillList(legacy.clone()),
    )
    .unwrap();
    let decoded: SkillListSnapshot = serde_json::from_value(legacy_json).unwrap();
    let decoded_snapshot = Snapshot::new(
        SnapshotKind::SkillList,
        decoded.scanned_seq,
        SnapshotBody::SkillList(decoded.clone()),
    )
    .unwrap();
    assert_eq!(old_snapshot.id, decoded_snapshot.id);

    let mut with_source = decoded;
    with_source.source = Some(SkillSourceRecord {
        generation: "gen-5".into(),
        complete_marker: Some(Digest([5; 32])),
    });
    assert_eq!(legacy.list_digest(), with_source.list_digest());
}

fn profile() -> ApiProfileRecord {
    ApiProfileRecord {
        profile: "primary".into(),
        endpoint: ApiEndpointKind::LiteLlm,
        base_url: "https://api.example.invalid".into(),
        models: vec!["model-a".into()],
        key_file: "pi/key".into(),
        unit_kind: BudgetUnitKind::KiloTokens,
        reserve_units_per_job: Units(100),
        budget_version: 1,
        provider_env: Default::default(),
    }
}

fn usage(source: UsageSourceKind, input: u64, output: u64) -> UsageRecord {
    UsageRecord {
        job: JobRef {
            job: JobId("job-1".into()),
            attempt: 1,
        },
        agent_model: thala_domain::authorization::AgentModel {
            harness: "pi".into(),
            model: "model-a".into(),
        },
        source,
        input_tokens: input,
        output_tokens: output,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        cost_micros: None,
    }
}

fn usage_with_cache(input: u64, output: u64, cache_write: u64, cache_read: u64) -> UsageRecord {
    UsageRecord {
        cache_write_tokens: cache_write,
        cache_read_tokens: cache_read,
        ..usage(UsageSourceKind::ApiResponse, input, output)
    }
}

#[test]
fn api_profile_login_state_uses_profile_validity_and_key_presence() {
    let profile = profile();
    assert_eq!(
        thala_domain::agent::api_profile_login_state(&profile, true),
        LoginState::LoggedIn
    );
    assert_eq!(
        thala_domain::agent::api_profile_login_state(&profile, false),
        LoginState::LoggedOut
    );
    let mut invalid = profile;
    invalid.unit_kind = BudgetUnitKind::JobUnits;
    assert_eq!(
        thala_domain::agent::api_profile_login_state(&invalid, true),
        LoginState::Unknown
    );
}

#[test]
fn api_profile_login_state_rejects_each_incomplete_profile_condition() {
    let mut cases = Vec::new();

    let mut invalid = profile();
    invalid.profile.clear();
    cases.push(("profile name", invalid));

    let mut invalid = profile();
    invalid.base_url.clear();
    cases.push(("base URL", invalid));

    let mut invalid = profile();
    invalid.key_file.clear();
    cases.push(("key path", invalid));

    let mut invalid = profile();
    invalid.models.clear();
    cases.push(("model list", invalid));

    let mut invalid = profile();
    invalid.unit_kind = BudgetUnitKind::JobUnits;
    cases.push(("budget unit", invalid));

    let mut invalid = profile();
    invalid.reserve_units_per_job = Units(0);
    cases.push(("reservation", invalid));

    let mut invalid = profile();
    invalid.budget_version = 0;
    cases.push(("budget version", invalid));

    for (condition, invalid) in cases {
        assert_eq!(
            thala_domain::agent::api_profile_login_state(&invalid, true),
            LoginState::Unknown,
            "invalid {condition} must not be reported as logged in"
        );
    }
}

#[test]
fn queue_event_after_merge_emits_head_merged_only_for_successful_head_reconciliation() {
    let claim = thala_domain::ids::ClaimId::from("claim-a");
    let ready_seq = Seq(17);
    let head = MergeQueueView {
        position: Some(0),
        is_head: true,
        ahead: Vec::new(),
        current_tip: CommitId::from("tip"),
    };
    let expected = Some(MergeQueueEvent::HeadMerged {
        claim: claim.clone(),
        ready_seq,
    });

    for reconciliation in [
        MergeReconciliation::Done {
            merge_commit: CommitId::from("merged"),
        },
        MergeReconciliation::ReceiptMissingRecovered {
            merge_commit: CommitId::from("recovered"),
        },
    ] {
        assert_eq!(
            queue_event_after_merge(&head, &claim, ready_seq, &reconciliation),
            expected
        );
    }

    for reconciliation in [
        MergeReconciliation::Pending,
        MergeReconciliation::NotInHistory,
        MergeReconciliation::TreeMismatch {
            expected: thala_domain::ids::TreeId::from("expected"),
            actual: thala_domain::ids::TreeId::from("actual"),
        },
    ] {
        assert_eq!(
            queue_event_after_merge(&head, &claim, ready_seq, &reconciliation),
            None
        );
    }

    let non_head = MergeQueueView {
        position: Some(1),
        is_head: false,
        ahead: vec![thala_domain::ids::ClaimId::from("claim-before")],
        current_tip: CommitId::from("tip"),
    };
    assert_eq!(
        queue_event_after_merge(
            &non_head,
            &claim,
            ready_seq,
            &MergeReconciliation::Done {
                merge_commit: CommitId::from("merged"),
            }
        ),
        None
    );
}

proptest! {
    #[test]
    fn queue_event_after_merge_preserves_ready_seq_for_any_successful_head(
        ready_seq in any::<u64>(),
        recovered in any::<bool>(),
    ) {
        let claim = thala_domain::ids::ClaimId::from("claim-a");
        let view = MergeQueueView {
            position: Some(0),
            is_head: true,
            ahead: Vec::new(),
            current_tip: CommitId::from("tip"),
        };
        let reconciliation = if recovered {
            MergeReconciliation::ReceiptMissingRecovered {
                merge_commit: CommitId::from("recovered"),
            }
        } else {
            MergeReconciliation::Done {
                merge_commit: CommitId::from("merged"),
            }
        };
        prop_assert_eq!(
            queue_event_after_merge(&view, &claim, Seq(ready_seq), &reconciliation),
            Some(MergeQueueEvent::HeadMerged { claim, ready_seq: Seq(ready_seq) })
        );
    }
}

#[test]
fn usage_units_counts_input_output_and_both_cache_kinds_with_ceiling() {
    let rows = [
        (0, 0, Some(Units(0))),
        (999, 0, Some(Units(1))),
        (500, 500, Some(Units(1))),
        (1001, 0, Some(Units(2))),
    ];
    for (input, output, expected) in rows {
        assert_eq!(
            usage_units(
                BudgetUnitKind::KiloTokens,
                &usage(UsageSourceKind::ApiResponse, input, output)
            ),
            expected
        );
    }
    // m4-wp14-vendor-r1-rulings (2): cache write and cache read each count one token.
    for (input, output, cache_write, cache_read, expected) in [
        (0, 0, 700_000, 0, Units(700)),
        (0, 0, 0, 900_000, Units(900)),
        (100_000, 20_000, 700_000, 900_000, Units(1720)),
        (1, 0, 0, 1_000, Units(2)),
    ] {
        assert_eq!(
            usage_units(
                BudgetUnitKind::KiloTokens,
                &usage_with_cache(input, output, cache_write, cache_read)
            ),
            Some(expected)
        );
    }
    assert_eq!(
        usage_units(
            BudgetUnitKind::KiloTokens,
            &usage_with_cache(u64::MAX, 1, 1, 1)
        ),
        Some(Units(u64::MAX / 1_000 + 1))
    );
    assert_eq!(
        usage_units(
            BudgetUnitKind::JobUnits,
            &usage(UsageSourceKind::ApiResponse, 9, 9)
        ),
        None
    );
    assert_eq!(
        usage_units(
            BudgetUnitKind::KiloTokens,
            &usage(UsageSourceKind::Unobservable, 9, 9)
        ),
        None
    );
}

#[test]
fn settlement_for_caps_usage_and_releases_unused_reservation() {
    let measured = usage(UsageSourceKind::ApiResponse, 180_000, 0);
    assert_eq!(
        settlement_for(BudgetUnitKind::KiloTokens, Units(100), Some(&measured)),
        SettlementOutcome {
            usage: Some(Units(180)),
            settle: Units(100),
            release: Units(0),
            overrun: Units(80),
        }
    );
    let lower = usage(UsageSourceKind::ApiResponse, 40_000, 0);
    assert_eq!(
        settlement_for(BudgetUnitKind::KiloTokens, Units(100), Some(&lower)),
        SettlementOutcome {
            usage: Some(Units(40)),
            settle: Units(40),
            release: Units(60),
            overrun: Units(0),
        }
    );
    assert_eq!(
        settlement_for(BudgetUnitKind::KiloTokens, Units(100), None),
        SettlementOutcome {
            usage: None,
            settle: Units(100),
            release: Units(0),
            overrun: Units(0),
        }
    );
}

#[test]
fn api_budget_helpers_preserve_profile_identity_and_saturate_remaining() {
    assert_eq!(api_budget_provider("primary"), "pi:primary");
    assert_eq!(
        api_budget_id("primary", 7),
        BudgetId("api:pi:primary:v7".into())
    );
    assert_eq!(
        api_profile_remaining(Units(100), Units(70), Units(40)),
        Units(0)
    );
    assert_eq!(
        api_profile_remaining(Units(100), Units(40), Units(30)),
        Units(30)
    );
    assert_eq!(pi_dispatchable_remaining(Units(99), Units(100)), Units(0));
    assert_eq!(
        pi_dispatchable_remaining(Units(100), Units(100)),
        Units(100)
    );
}

fn model(harness: &str, name: &str) -> AgentModel {
    AgentModel {
        harness: harness.into(),
        model: name.into(),
    }
}

fn subscription(name: &str, remaining: Option<u8>) -> SubscriptionAvailability {
    SubscriptionAvailability {
        subscription: name.into(),
        agent_model: model("codex", name),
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

fn quota_window(window: QuotaWindowKind, used_pct: u8, reset: Option<u64>) -> QuotaWindowRecord {
    QuotaWindowRecord {
        window,
        used_pct: Some(used_pct),
        resets_at_unix: reset,
        source: QuotaSourceKind::RealJobEvent,
        observed_unix: 100,
    }
}

fn reservation(
    subscription_name: &str,
    quota_pct: u8,
    slot: bool,
) -> SubscriptionReservationRecord {
    SubscriptionReservationRecord {
        subscription: subscription_name.into(),
        job: JobRef {
            job: JobId("job-reserved".into()),
            attempt: 1,
        },
        slot,
        quota_pct,
        reserved_seq: Seq(1),
        released_seq: None,
    }
}

fn resources(subscriptions: Vec<SubscriptionAvailability>, api_remaining: u64) -> ResourceFacts {
    ResourceFacts {
        subscriptions,
        api_budget_remaining: Units(api_remaining),
        running_jobs_global: 0,
        running_jobs_per_subscription: BTreeMap::new(),
        workspace_capacity: 1,
        subscription_reservations: Vec::new(),
        concurrency_limits: None,
        running_jobs_per_provider: Default::default(),
        provider_of_model: Default::default(),
        capability_tiers: None,
        reviewer_tier_rule: Default::default(),
        reservation_quota_pct: Default::default(),
        policy_slot_caps: Default::default(),
    }
}

#[test]
fn s17_2_quota_observation_expires_to_unknown_after_reset() {
    let previous = subscription("s1", None);
    let ttl_expired = merge_quota_windows(
        &previous,
        &[quota_window(QuotaWindowKind::Weekly, 60, Some(10_000))],
        4_000,
        3_600,
    );
    assert_eq!(ttl_expired.weekly_remaining_pct, None);

    let reset_passed = merge_quota_windows(
        &previous,
        &[quota_window(QuotaWindowKind::Weekly, 95, Some(2_000))],
        2_001,
        21_600,
    );
    assert_eq!(reset_passed.weekly_remaining_pct, None);
}

#[test]
fn s17_2_below_threshold_weekly_persists_until_reset() {
    let previous = subscription("s1", None);
    let long_reset = [quota_window(QuotaWindowKind::Weekly, 95, Some(400_000))];
    let before_reset = merge_quota_windows(&previous, &long_reset, 25_300, 21_600);
    assert_eq!(before_reset.weekly_remaining_pct, Some(5));
    assert_eq!(
        thala_domain::resource::decide_availability(&before_reset),
        AvailabilityDecision::SkipToNext
    );
    let after_reset = merge_quota_windows(&previous, &long_reset, 400_000, 21_600);
    assert_eq!(after_reset.weekly_remaining_pct, None);

    let no_reset = [quota_window(QuotaWindowKind::Weekly, 95, None)];
    assert_eq!(
        merge_quota_windows(&previous, &no_reset, 21_700, 21_600).weekly_remaining_pct,
        None
    );
}

#[test]
fn s17_2_five_hour_exhausted_until_reset_then_available() {
    let previous = subscription("s1", Some(80));
    let windows = [quota_window(QuotaWindowKind::FiveHour, 100, Some(2_000))];
    assert!(merge_quota_windows(&previous, &windows, 1_999, 21_600).five_hour_exhausted);
    assert!(!merge_quota_windows(&previous, &windows, 2_000, 21_600).five_hour_exhausted);

    let no_reset = [quota_window(QuotaWindowKind::FiveHour, 100, None)];
    assert!(merge_quota_windows(&previous, &no_reset, 3_699, 21_600).five_hour_exhausted);
    assert!(!merge_quota_windows(&previous, &no_reset, 3_700, 21_600).five_hour_exhausted);
}

#[test]
fn quota_window_without_usage_preserves_existing_weekly_observation() {
    let mut previous = subscription("s1", Some(7));
    previous.weekly_reset_unix = Some(50_000);
    previous.observed_unix = Some(100);
    previous.valid_until_unix = Some(50_000);
    let no_usage = QuotaWindowRecord {
        window: QuotaWindowKind::Weekly,
        used_pct: None,
        resets_at_unix: None,
        source: QuotaSourceKind::RealJobEvent,
        observed_unix: 200,
    };

    let merged = merge_quota_windows(&previous, &[no_usage], 201, 21_600);

    assert_eq!(merged.weekly_remaining_pct, Some(7));
    assert_eq!(merged.weekly_reset_unix, Some(50_000));
}

#[test]
fn five_hour_window_without_usage_preserves_existing_observation_until_reset() {
    let mut previous = subscription("s1", Some(40));
    previous.five_hour_exhausted = true;
    previous.five_hour_reset_unix = Some(10_000);
    previous.observed_unix = Some(100);
    let no_usage = QuotaWindowRecord {
        window: QuotaWindowKind::FiveHour,
        used_pct: None,
        resets_at_unix: None,
        source: QuotaSourceKind::RealJobEvent,
        observed_unix: 200,
    };

    let merged = merge_quota_windows(&previous, &[no_usage], 4_000, 21_600);

    assert!(merged.five_hour_exhausted);
    assert_eq!(merged.five_hour_reset_unix, Some(10_000));
    assert_eq!(merged.weekly_remaining_pct, Some(40));
}

#[test]
fn five_hour_expiry_does_not_clear_weekly_observation() {
    for remaining in [Some(5), Some(40)] {
        let mut previous = subscription("s1", remaining);
        previous.weekly_reset_unix = Some(100_000);
        previous.five_hour_exhausted = true;
        previous.five_hour_reset_unix = Some(1_000);
        previous.observed_unix = Some(100);
        // The old shared deadline is the five-hour reset; it must not expire weekly.
        previous.valid_until_unix = Some(1_000);
        previous.weekly_observed_unix = Some(100);
        previous.five_hour_observed_unix = Some(100);

        let merged = merge_quota_windows(&previous, &[], 1_500, 21_600);

        assert_eq!(merged.weekly_remaining_pct, remaining);
        assert!(!merged.five_hour_exhausted);
        assert_eq!(merged.observed_unix, Some(100));
        assert_eq!(merged.valid_until_unix, Some(1_000));
    }
}

#[test]
fn five_hour_recovery_does_not_change_weekly_observation() {
    let mut previous = subscription("s1", Some(40));
    previous.weekly_reset_unix = Some(100_000);
    previous.five_hour_exhausted = true;
    previous.five_hour_reset_unix = Some(1_000);
    previous.observed_unix = Some(100);
    previous.valid_until_unix = Some(1_000);
    previous.weekly_observed_unix = Some(100);
    previous.five_hour_observed_unix = Some(100);
    let recovery = QuotaWindowRecord {
        window: QuotaWindowKind::FiveHour,
        used_pct: Some(50),
        resets_at_unix: Some(12_000),
        source: QuotaSourceKind::RealJobEvent,
        observed_unix: 200,
    };

    let merged = merge_quota_windows(&previous, &[recovery], 1_500, 21_600);

    assert_eq!(merged.weekly_remaining_pct, Some(40));
    assert!(!merged.five_hour_exhausted);
}

#[test]
fn older_quota_event_does_not_replace_newer_window_observation() {
    let mut previous = subscription("s1", Some(40));
    previous.weekly_reset_unix = Some(10_000);
    previous.observed_unix = Some(300);
    previous.valid_until_unix = Some(10_000);
    previous.weekly_observed_unix = Some(300);
    let old_weekly = QuotaWindowRecord {
        window: QuotaWindowKind::Weekly,
        used_pct: Some(95),
        resets_at_unix: Some(5_000),
        source: QuotaSourceKind::RealJobEvent,
        observed_unix: 200,
    };

    let merged = merge_quota_windows(&previous, &[old_weekly], 400, 21_600);

    assert_eq!(merged.weekly_remaining_pct, Some(40));
    assert_eq!(merged.weekly_reset_unix, Some(10_000));
    assert_eq!(merged.weekly_observed_unix, Some(300));
}

#[test]
fn five_hour_event_without_usage_does_not_extend_exhaustion() {
    let mut previous = subscription("s1", None);
    previous.five_hour_exhausted = true;
    previous.observed_unix = Some(100);
    previous.five_hour_observed_unix = Some(100);
    let no_usage = QuotaWindowRecord {
        window: QuotaWindowKind::FiveHour,
        used_pct: None,
        resets_at_unix: None,
        source: QuotaSourceKind::RealJobEvent,
        observed_unix: 3_500,
    };

    let merged = merge_quota_windows(&previous, &[no_usage], 3_800, 21_600);

    assert!(!merged.five_hour_exhausted);
    assert_eq!(merged.five_hour_observed_unix, Some(100));
}

#[test]
fn five_hour_event_does_not_extend_weekly_ttl_from_its_observation_time() {
    let previous = subscription("s1", None);
    let weekly = QuotaWindowRecord {
        window: QuotaWindowKind::Weekly,
        used_pct: Some(60),
        resets_at_unix: Some(10_000),
        source: QuotaSourceKind::RealJobEvent,
        observed_unix: 100,
    };
    let five_hour = QuotaWindowRecord {
        window: QuotaWindowKind::FiveHour,
        used_pct: Some(20),
        resets_at_unix: Some(12_000),
        source: QuotaSourceKind::RealJobEvent,
        observed_unix: 200,
    };
    let first = merge_quota_windows(&previous, &[weekly, five_hour], 201, 300);
    assert_eq!(first.weekly_remaining_pct, Some(40));

    let no_new_weekly = merge_quota_windows(&first, &[], 400, 300);
    assert_eq!(no_new_weekly.weekly_remaining_pct, None);
}

#[test]
fn s12a_unknown_quota_not_reduced_by_reservation() {
    let observed = subscription("s1", None);
    let active = [reservation("s1", 5, true), reservation("s1", 9, true)];
    assert_eq!(effective_weekly_remaining(&observed, &active), None);
    assert_eq!(
        subscription_reservation_ok("s1", &active, &observed, 3, 20),
        Ok(())
    );
}

#[test]
fn effective_weekly_remaining_subtracts_active_reservations_only() {
    let observed = subscription("s1", Some(20));
    let mut released = reservation("s1", 4, true);
    released.released_seq = Some(Seq(3));
    let active = [reservation("s1", 5, false), released];
    assert_eq!(effective_weekly_remaining(&observed, &active), Some(15));
}

#[test]
fn subscription_reservation_reports_slot_and_weekly_quota_limits() {
    let observed = subscription("s1", Some(15));
    let slots = [reservation("s1", 0, true), reservation("s1", 0, true)];
    assert_eq!(
        subscription_reservation_ok("s1", &slots, &observed, 2, 0),
        Err(SubscriptionReservationError::SlotsFull {
            subscription: "s1".into(),
            limit: 2,
        })
    );
    let quota = [reservation("s1", 3, false)];
    assert_eq!(
        subscription_reservation_ok("s1", &quota, &observed, 4, 3),
        Err(SubscriptionReservationError::QuotaRefused {
            subscription: "s1".into(),
            refusal: thala_domain::resource::QuotaRefusalReason {
                kind: thala_domain::resource::QuotaRefusalKind::BelowReserveFloor,
                remaining_pct: 15,
                reserved_pct: 3,
                quota_pct: 3,
                max_used_pct: None,
                remaining_after_pct: 9,
                used_after_pct: 91,
            },
        })
    );
}

#[test]
fn s17_1_fallback_trace_explains_skip_and_pi() {
    let skipped = vec![
        {
            let mut entry = subscription("low-weekly", Some(7));
            entry.agent_model = model("codex", "weekly");
            entry.weekly_reset_unix = Some(90_000);
            entry
        },
        {
            let mut entry = subscription("five-hour", Some(50));
            entry.agent_model = model("claude", "five-hour");
            entry.five_hour_exhausted = true;
            entry.five_hour_reset_unix = Some(12_000);
            entry
        },
        {
            let mut entry = subscription("logged-out", Some(50));
            entry.agent_model = model("agy", "logged-out");
            entry.credential_ok = false;
            entry
        },
    ];
    let api = model("pi", "primary");
    let order = vec![
        model("codex", "weekly"),
        model("claude", "five-hour"),
        model("agy", "logged-out"),
        api.clone(),
    ];
    let trace = fallback_trace(
        &order,
        &resources(skipped, 500),
        ApiFallback::AllowedAfterSubscriptions,
        Units(100),
    );
    assert_eq!(trace.skipped.len(), 3);
    assert_eq!(trace.selected, Some(api));
    assert!(trace.entered_api);
    assert_eq!(trace.api_budget_remaining, Some(Units(500)));
    assert_eq!(trace.api_estimate, Some(Units(100)));
    assert_eq!(trace.skipped[0].decision, AvailabilityDecision::SkipToNext);
    assert_eq!(trace.skipped[0].reset_unix, Some(90_000));
}

#[test]
fn fallback_trace_treats_missing_snapshots_as_available_and_waiting_as_a_stop() {
    let codex = model("codex", "codex-model");
    let claude = model("claude", "claude-model");
    let pi = model("pi", "primary");
    let order = [codex.clone(), claude.clone(), pi.clone()];

    let no_snapshot = fallback_trace(
        &order,
        &resources(Vec::new(), 500),
        ApiFallback::AllowedAfterSubscriptions,
        Units(100),
    );
    assert_eq!(no_snapshot.selected, Some(codex.clone()));
    assert!(!no_snapshot.entered_api);

    let mut waiting_subscription = subscription("codex", Some(50));
    waiting_subscription.agent_model = codex.clone();
    waiting_subscription.rate_limited_retry_after_secs = Some(30);
    let mut available_subscription = subscription("claude", Some(50));
    available_subscription.agent_model = claude;
    let waiting = fallback_trace(
        &order,
        &resources(vec![waiting_subscription, available_subscription], 500),
        ApiFallback::AllowedAfterSubscriptions,
        Units(100),
    );
    assert_eq!(waiting.selected, None);
    assert!(!waiting.entered_api);
    assert_eq!(waiting.skipped.len(), 1);
    assert_eq!(
        waiting.skipped[0].decision,
        AvailabilityDecision::WaitingOnly {
            retry_after_secs: Some(30)
        }
    );

    let mut quota_subscription = subscription("codex", Some(15));
    quota_subscription.agent_model = codex.clone();
    let mut facts = resources(vec![quota_subscription], 500);
    facts
        .subscription_reservations
        .push(reservation("codex", 10, true));
    let trace = fallback_trace(
        &[codex.clone(), pi.clone()],
        &facts,
        ApiFallback::AllowedAfterSubscriptions,
        Units(100),
    );
    assert_eq!(trace.selected, Some(pi));
    assert!(trace.entered_api);
}

#[test]
fn s17_1_fallback_trace_five_hour_reset_is_the_blocking_window() {
    for weekly_reset in [Some(700000), None] {
        let mut sub = subscription("five-hour", Some(65));
        sub.five_hour_exhausted = true;
        sub.weekly_reset_unix = weekly_reset;
        sub.five_hour_reset_unix = Some(10000);
        let trace = fallback_trace(
            &[sub.agent_model.clone(), model("pi", "primary")],
            &resources(vec![sub], 500),
            ApiFallback::AllowedAfterSubscriptions,
            Units(100),
        );
        assert_eq!(
            trace.skipped[0].decision,
            AvailabilityDecision::TemporarilyUnavailable
        );
        assert_eq!(trace.skipped[0].reset_unix, Some(10000));
    }
}

proptest! {
    #[test]
    fn weekly_reservations_never_increase_the_observed_remaining(
        remaining in 0u8..=100,
        reserved in 0u8..=100,
    ) {
        let observed = subscription("s1", Some(remaining));
        let active = [reservation("s1", reserved, false)];
        let effective = effective_weekly_remaining(&observed, &active).unwrap();
        prop_assert!(effective <= remaining);
    }

    #[test]
    fn unknown_weekly_quota_remains_unknown_under_any_reservation(
        reserved in 0u8..=u8::MAX,
    ) {
        let observed = subscription("s1", None);
        let active = [reservation("s1", reserved, true)];
        prop_assert_eq!(effective_weekly_remaining(&observed, &active), None);
        prop_assert_eq!(subscription_reservation_ok("s1", &active, &observed, 2, u8::MAX), Ok(()));
    }

    #[test]
    fn exhausted_weekly_quota_is_not_released_by_ttl_before_reset(
        used in 91u8..=100,
        ttl in 0u64..100_000,
    ) {
        let previous = subscription("s1", None);
        let reset = 100_000_000;
        let mut window = quota_window(QuotaWindowKind::Weekly, used, Some(reset));
        window.observed_unix = 100;
        let merged = merge_quota_windows(&previous, &[window], 100 + ttl, ttl);
        prop_assert_eq!(merged.weekly_remaining_pct, Some(100 - used));
    }

    #[test]
    fn fallback_trace_never_enters_api_when_budget_is_zero(
        fallback_allowed in any::<bool>(),
    ) {
        let policy = if fallback_allowed { ApiFallback::AllowedAfterSubscriptions } else { ApiFallback::Forbidden };
        let trace = fallback_trace(&[model("pi", "primary")], &resources(Vec::new(), 0), policy, Units(100));
        prop_assert!(!trace.entered_api);
        prop_assert_eq!(trace.selected, None);
    }
}

fn release_manifest() -> ReleaseManifestRecord {
    ReleaseManifestRecord {
        format_version: 1,
        release: ReleaseId("build-release".into()),
        source_tree: Some(BuildId(Digest([3; 32]))),
        binary_sha256: Digest([1; 32]),
        schema_version: 5,
        daemon_protocol: 1,
        monitor_wire: 2,
        envelope_format: 1,
        terminal_contract: 1,
        stage_contract: 1,
        build_flavor: BuildFlavorKind::Release,
    }
}

fn runtime_contract(build_flavor: BuildFlavorKind) -> RuntimeContractFacts {
    RuntimeContractFacts {
        daemon_protocol: 1,
        monitor_wire: 2,
        daemon_schema_min: 5,
        daemon_schema_max: 6,
        db_schema_version: 5,
        running_envelope_formats: Default::default(),
        running_terminal_contracts: Default::default(),
        current_stage_contract: 1,
        active_jobs: 0,
        pending_git_operations: 0,
        drain_gate_active: true,
        daemon_build_flavor: build_flavor,
    }
}

#[test]
fn c8_d2_compat_combines_drain_and_migration_requirements() {
    let mut manifest = release_manifest();
    let mut facts = runtime_contract(BuildFlavorKind::TestSupport);
    manifest.schema_version = 6;
    assert_eq!(
        release_compat(&manifest, &facts),
        ReleaseCompatVerdict::DrainThenSwitch {
            migration: Some((5, 6))
        }
    );

    manifest.stage_contract = 2;
    assert_eq!(
        release_compat(&manifest, &facts),
        ReleaseCompatVerdict::DrainThenSwitch {
            migration: Some((5, 6))
        }
    );
    manifest.stage_contract = 1;
    facts.running_envelope_formats.insert(2);
    assert_eq!(
        release_compat(&manifest, &facts),
        ReleaseCompatVerdict::DrainThenSwitch {
            migration: Some((5, 6))
        }
    );

    manifest.schema_version = 5;
    facts.running_envelope_formats.clear();
    manifest.stage_contract = 2;
    assert_eq!(
        release_compat(&manifest, &facts),
        ReleaseCompatVerdict::DrainThenSwitch { migration: None }
    );
    manifest.stage_contract = 1;
    assert_eq!(
        release_compat(&manifest, &facts),
        ReleaseCompatVerdict::HotSwitch
    );

    manifest.schema_version = 6;
    manifest.monitor_wire = 3;
    assert_eq!(
        release_compat(&manifest, &facts),
        ReleaseCompatVerdict::RequiresImageUpgrade(vec![ReleaseIncompatReason::MonitorWire {
            release: 3,
            daemon: 2,
        }])
    );
}

proptest! {
    #[test]
    fn release_compat_never_drops_migration_when_drain_is_needed(stage_contract in 2u32..100) {
        let mut manifest = release_manifest();
        manifest.schema_version = 6;
        manifest.stage_contract = stage_contract;
        let facts = runtime_contract(BuildFlavorKind::TestSupport);
        prop_assert_eq!(release_compat(&manifest, &facts), ReleaseCompatVerdict::DrainThenSwitch { migration: Some((5, 6)) });
    }
}

#[test]
fn c8_d2_compat_first_phase_rejects_in_priority_order_and_respects_build_flavor() {
    let manifest = release_manifest();
    let facts = runtime_contract(BuildFlavorKind::Release);

    let mut cases = Vec::new();
    let mut input = manifest.clone();
    input.source_tree = None;
    input.build_flavor = BuildFlavorKind::TestSupport;
    input.daemon_protocol += 1;
    cases.push((
        input,
        facts.clone(),
        ReleaseCompatVerdict::Refused(vec![ReleaseIncompatReason::SourceTreeUnknown]),
    ));

    let mut input = manifest.clone();
    input.build_flavor = BuildFlavorKind::TestSupport;
    input.daemon_protocol += 1;
    cases.push((
        input,
        facts.clone(),
        ReleaseCompatVerdict::Refused(vec![ReleaseIncompatReason::TestSupportBuild]),
    ));

    let mut input = manifest.clone();
    input.daemon_protocol += 1;
    input.monitor_wire += 1;
    cases.push((
        input,
        facts.clone(),
        ReleaseCompatVerdict::RequiresImageUpgrade(vec![ReleaseIncompatReason::DaemonProtocol {
            release: 2,
            daemon: 1,
        }]),
    ));

    let mut input = manifest.clone();
    input.monitor_wire += 1;
    input.schema_version = 7;
    cases.push((
        input,
        facts.clone(),
        ReleaseCompatVerdict::RequiresImageUpgrade(vec![ReleaseIncompatReason::MonitorWire {
            release: 3,
            daemon: 2,
        }]),
    ));

    let mut input = manifest.clone();
    input.schema_version = 7;
    let mut out_of_range = facts.clone();
    out_of_range.db_schema_version = 8;
    cases.push((
        input,
        out_of_range,
        ReleaseCompatVerdict::RequiresImageUpgrade(vec![
            ReleaseIncompatReason::SchemaBeyondDaemonRange {
                release: 7,
                daemon_max: 6,
            },
        ]),
    ));

    let mut input = manifest.clone();
    input.schema_version = 4;
    let mut older_schema = facts.clone();
    older_schema.daemon_schema_min = 4;
    cases.push((
        input,
        older_schema,
        ReleaseCompatVerdict::Refused(vec![ReleaseIncompatReason::SchemaOlderThanDb {
            release: 4,
            db: 5,
        }]),
    ));

    for (manifest, facts, expected) in cases {
        assert_eq!(release_compat(&manifest, &facts), expected);
    }

    let mut fixture_manifest = manifest;
    fixture_manifest.build_flavor = BuildFlavorKind::TestSupport;
    assert_eq!(
        release_compat(
            &fixture_manifest,
            &runtime_contract(BuildFlavorKind::Release)
        ),
        ReleaseCompatVerdict::Refused(vec![ReleaseIncompatReason::TestSupportBuild])
    );
    assert_eq!(
        release_compat(
            &fixture_manifest,
            &runtime_contract(BuildFlavorKind::TestSupport)
        ),
        ReleaseCompatVerdict::HotSwitch
    );
}

fn promotion() -> ReleasePromotionRecord {
    ReleasePromotionRecord {
        id: thala_domain::release::PromotionId("promotion-1".into()),
        from: None,
        to: ReleaseId("build-release".into()),
        approved_sha256: Digest([1; 32]),
        origin: "operator".into(),
        state: PromotionStateKind::Requested,
        backup: None,
        backup_sha256: None,
        reason: None,
        requested_seq: Seq(1),
        updated_seq: Seq(1),
    }
}

#[test]
fn promotion_rehash_refuses_changed_binary_and_backup_advances_state() {
    let record = promotion();
    let (refused, outcome) = thala_domain::release::promotion_next(
        &record,
        &PromotionEvent::Rehashed {
            sha256: Digest([2; 32]),
        },
    );
    assert_eq!(refused.state, PromotionStateKind::Refused);
    assert!(matches!(outcome, PromotionOutcome::Refused { .. }));

    let (backed_up, outcome) = thala_domain::release::promotion_next(
        &record,
        &PromotionEvent::BackupWritten {
            path: "backups/db".into(),
        },
    );
    assert_eq!(backed_up.state, PromotionStateKind::BackedUp);
    assert_eq!(backed_up.backup.as_deref(), Some("backups/db"));
    assert_eq!(outcome, PromotionOutcome::SwitchNow);
}

fn gate(reason: DispatchGateReason, closed: bool) -> DispatchGateRecord {
    DispatchGateRecord {
        reason,
        opened_seq: Seq(1),
        closed_seq: closed.then_some(Seq(2)),
        detail: String::new(),
    }
}

#[test]
fn dispatch_gate_helpers_keep_intake_and_external_effect_scopes_distinct() {
    assert!(launch_allowed(&[gate(
        DispatchGateReason::IntakeClosed,
        false
    )]));
    assert!(!launch_allowed(&[gate(DispatchGateReason::Drain, false)]));
    assert!(!git_effects_allowed(&[gate(
        DispatchGateReason::ReleaseSwitch,
        false
    )]));
    assert!(git_effects_allowed(&[gate(
        DispatchGateReason::Drain,
        false
    )]));
    assert!(submit_allowed(
        &[gate(DispatchGateReason::IntakeClosed, false)],
        0,
        true
    ));
    assert!(!submit_allowed(
        &[gate(DispatchGateReason::IntakeClosed, false)],
        1,
        true
    ));
    assert!(!submit_allowed(
        &[gate(DispatchGateReason::ReleaseSwitch, false)],
        0,
        true
    ));
}

proptest! {
    #[test]
    fn release_switch_always_blocks_git_effects(closed in any::<bool>()) {
        prop_assert_eq!(git_effects_allowed(&[gate(DispatchGateReason::ReleaseSwitch, closed)]), closed);
    }
}

#[test]
fn schema_open_verdict_separates_migration_read_only_and_too_new() {
    let range = SchemaRangeRecord {
        readable_min: 5,
        readable_max: 6,
        writable_min: 6,
        writable_max: 6,
        migrates_to: Some(6),
    };
    assert_eq!(
        schema_open_verdict(&range, 4, Some((5, 5))),
        SchemaOpenVerdict::NeedsMigration { db: 4, target: 6 }
    );
    assert_eq!(
        schema_open_verdict(&range, 5, Some((5, 6))),
        SchemaOpenVerdict::ReadOnly
    );
    assert_eq!(
        schema_open_verdict(&range, 6, Some((5, 5))),
        SchemaOpenVerdict::ReadWrite
    );
    assert_eq!(
        schema_open_verdict(&range, 7, Some((7, 5))),
        SchemaOpenVerdict::TooNew {
            db: 7,
            max_known: 6
        }
    );
}

#[test]
fn schema_open_verdict_uses_compat_only_when_database_is_above_readable_max() {
    let range = SchemaRangeRecord {
        readable_min: 5,
        readable_max: 6,
        writable_min: 5,
        writable_max: 6,
        migrates_to: None,
    };
    assert_eq!(
        schema_open_verdict(&range, 7, Some((5, 6))),
        SchemaOpenVerdict::ReadWrite
    );
    assert_eq!(
        schema_open_verdict(&range, 7, Some((5, 7))),
        SchemaOpenVerdict::ReadOnly
    );
    assert_eq!(
        schema_open_verdict(&range, 7, Some((7, 7))),
        SchemaOpenVerdict::TooNew {
            db: 7,
            max_known: 6,
        }
    );
    assert_eq!(
        schema_open_verdict(&range, 7, None),
        SchemaOpenVerdict::TooNew {
            db: 7,
            max_known: 6,
        }
    );
    assert_eq!(
        schema_open_verdict(&range, 6, Some((7, 7))),
        SchemaOpenVerdict::ReadWrite
    );
}

proptest! {
    #[test]
    fn schema_open_never_reads_versions_above_known_max(db in 7u32..u32::MAX) {
        let range = SchemaRangeRecord { readable_min: 5, readable_max: 6, writable_min: 5, writable_max: 6, migrates_to: None };
        prop_assert_eq!(schema_open_verdict(&range, db, None), SchemaOpenVerdict::TooNew { db, max_known: 6 });
    }

    #[test]
    fn schema_open_compat_does_not_change_a_version_within_the_readable_range(
        db in 5u32..=6,
        min_reader in 0u32..20,
        min_writer in 0u32..20,
    ) {
        let range = SchemaRangeRecord { readable_min: 5, readable_max: 6, writable_min: 5, writable_max: 6, migrates_to: None };
        let baseline = schema_open_verdict(&range, db, None);
        let with_compat = schema_open_verdict(&range, db, Some((min_reader, min_writer)));
        prop_assert_eq!(with_compat, baseline);
    }

    #[test]
    fn schema_open_uses_binary_ranges_against_newer_database_compat(
        min_reader in 0u32..10,
        min_writer in 0u32..10,
    ) {
        let range = SchemaRangeRecord { readable_min: 5, readable_max: 6, writable_min: 5, writable_max: 6, migrates_to: None };
        let expected = if range.readable_max < min_reader {
            SchemaOpenVerdict::TooNew { db: 7, max_known: 6 }
        } else if range.writable_max < min_writer {
            SchemaOpenVerdict::ReadOnly
        } else {
            SchemaOpenVerdict::ReadWrite
        };
        prop_assert_eq!(schema_open_verdict(&range, 7, Some((min_reader, min_writer))), expected);
    }
}

fn volume_records(
    key: &VolumeSetKey,
    state: VolumeSetStateKind,
) -> Vec<(VolumeKind, Option<VolumeSetRecord>)> {
    [
        VolumeKind::State,
        VolumeKind::Git,
        VolumeKind::Claim,
        VolumeKind::Releases,
    ]
    .into_iter()
    .map(|volume| {
        (
            volume,
            Some(VolumeSetRecord {
                format_version: 1,
                key: key.clone(),
                state,
                created_unix: 1,
            }),
        )
    })
    .collect()
}

fn empty_volumes() -> Vec<(VolumeKind, bool)> {
    [
        VolumeKind::State,
        VolumeKind::Git,
        VolumeKind::Claim,
        VolumeKind::Releases,
    ]
    .into_iter()
    .map(|volume| (volume, false))
    .collect()
}

#[test]
fn volume_set_verdict_covers_fresh_resume_ready_and_mismatch() {
    let key = VolumeSetKey("same-key".into());
    let empty = empty_volumes();
    assert_eq!(
        volume_set_verdict(
            &[
                VolumeKind::State,
                VolumeKind::Git,
                VolumeKind::Claim,
                VolumeKind::Releases
            ]
            .map(|kind| (kind, None)),
            &empty,
            None,
            None
        ),
        VolumeSetVerdict::FreshInit
    );
    let mut partial = volume_records(&key, VolumeSetStateKind::Initializing);
    partial.pop();
    partial.push((VolumeKind::Releases, None));
    assert_eq!(
        volume_set_verdict(&partial, &empty, None, None),
        VolumeSetVerdict::ResumeInit { key: key.clone() }
    );
    let complete = volume_records(&key, VolumeSetStateKind::Complete);
    assert_eq!(
        volume_set_verdict(&complete, &empty, Some(5), Some(&key)),
        VolumeSetVerdict::Ready
    );
    assert!(matches!(
        volume_set_verdict(
            &complete,
            &empty,
            Some(5),
            Some(&VolumeSetKey("other".into()))
        ),
        VolumeSetVerdict::Refuse { .. }
    ));
}

#[test]
fn volume_set_verdict_refuses_complete_without_db_identity_and_nonempty_missing_volume() {
    let key = VolumeSetKey("same-key".into());
    let complete = volume_records(&key, VolumeSetStateKind::Complete);
    let initializing = volume_records(&key, VolumeSetStateKind::Initializing);
    let empty = empty_volumes();

    assert!(matches!(
        volume_set_verdict(&complete, &empty, None, None),
        VolumeSetVerdict::Refuse { .. }
    ));

    let mut missing_record = initializing.clone();
    missing_record.pop();
    missing_record.push((VolumeKind::Claim, None));
    let mut nonempty = empty;
    if let Some((_, value)) = nonempty
        .iter_mut()
        .find(|(volume, _)| *volume == VolumeKind::Claim)
    {
        *value = true;
    }
    assert!(matches!(
        volume_set_verdict(&missing_record, &nonempty, None, None),
        VolumeSetVerdict::Refuse { .. }
    ));

    assert!(matches!(
        volume_set_verdict(&initializing, &empty_volumes(), Some(1), None),
        VolumeSetVerdict::Refuse { .. }
    ));
}

#[test]
fn volume_set_verdict_resumes_init_after_core_init_crash_at_user_version_zero() {
    let key = VolumeSetKey("same-key".into());
    let initializing = volume_records(&key, VolumeSetStateKind::Initializing);

    assert_eq!(
        volume_set_verdict(&initializing, &empty_volumes(), Some(0), None),
        VolumeSetVerdict::ResumeInit { key }
    );
}

#[test]
fn volume_set_verdict_refuses_nonzero_user_version_without_db_identity() {
    let key = VolumeSetKey("same-key".into());
    let initializing = volume_records(&key, VolumeSetStateKind::Initializing);

    assert!(matches!(
        volume_set_verdict(&initializing, &empty_volumes(), Some(1), None),
        VolumeSetVerdict::Refuse { .. }
    ));
}

#[test]
fn volume_set_verdict_starts_fresh_init_when_db_is_absent() {
    let no_records = [
        VolumeKind::State,
        VolumeKind::Git,
        VolumeKind::Claim,
        VolumeKind::Releases,
    ]
    .map(|kind| (kind, None));

    assert_eq!(
        volume_set_verdict(&no_records, &empty_volumes(), None, None),
        VolumeSetVerdict::FreshInit
    );
}

#[test]
fn disk_condition_uses_available_bytes_and_critical_precedence() {
    let usage = VolumeUsageRecord {
        volume: VolumeKind::Claim,
        total_bytes: 100,
        available_bytes: 20,
        thala_bytes: None,
    };
    assert_eq!(disk_condition(&usage, 50, 10), DiskWatermarkCondition::Warn);
    assert_eq!(
        disk_condition(&usage, 20, 20),
        DiskWatermarkCondition::Critical
    );
    assert_eq!(
        disk_condition(&usage, 10, 5),
        DiskWatermarkCondition::Normal
    );
}

proptest! {
    #[test]
    fn disk_condition_never_warns_above_warn_threshold(available in 51u64..u64::MAX) {
        let usage = VolumeUsageRecord { volume: VolumeKind::State, total_bytes: available, available_bytes: available, thala_bytes: None };
        prop_assert_eq!(disk_condition(&usage, 50, 10), DiskWatermarkCondition::Normal);
    }
}

fn forge_budget() -> ExternalApiBudgetFacts {
    ExternalApiBudgetFacts {
        window_start_unix: 100,
        window_secs: 3_600,
        limit_requests: 10,
        used_requests: 10,
        backoff_until_unix: None,
        consecutive_failures: 0,
    }
}

#[test]
fn x8_backoff_honors_retry_after_and_reset() {
    assert_eq!(
        forge_refresh_verdict(&forge_budget(), 200),
        ForgeRefreshVerdict::BudgetExhausted { until_unix: 3_700 }
    );
    assert_eq!(
        forge_refresh_verdict(&forge_budget(), 3_700),
        ForgeRefreshVerdict::Allowed
    );
    let mut budget = forge_budget();
    budget.used_requests = 1;
    budget.backoff_until_unix = Some(250);
    assert_eq!(
        forge_refresh_verdict(&budget, 200),
        ForgeRefreshVerdict::Deferred { until_unix: 250 }
    );
    let failed = forge_budget_after(
        &budget,
        &ForgeResponseKind::TooManyRequests {
            retry_after_secs: Some(30),
            reset_unix: None,
        },
        200,
    );
    assert_eq!(failed.backoff_until_unix, Some(230));
    let reset = forge_budget_after(
        &budget,
        &ForgeResponseKind::Forbidden {
            retry_after_secs: None,
            reset_unix: Some(205),
        },
        200,
    );
    assert_eq!(reset.backoff_until_unix, Some(205));
    let next = forge_budget_after(&failed, &ForgeResponseKind::Transport, 230);
    assert_eq!(next.backoff_until_unix, Some(350));
    let recovered = forge_budget_after(&next, &ForgeResponseKind::Fresh, 400);
    assert_eq!(recovered.consecutive_failures, 0);
    assert_eq!(recovered.backoff_until_unix, None);
    let initial = forge_budget_after(
        &budget,
        &ForgeResponseKind::Forbidden {
            retry_after_secs: None,
            reset_unix: None,
        },
        500,
    );
    assert_eq!(initial.backoff_until_unix, Some(560));
}

proptest! {
    #[test]
    fn forge_backoff_is_capped_at_one_hour(failures in 0u32..100) {
        let mut budget = forge_budget();
        budget.used_requests = 0;
        budget.consecutive_failures = failures;
        let after = forge_budget_after(&budget, &ForgeResponseKind::Transport, 1_000);
        prop_assert!(after.backoff_until_unix.unwrap() <= 4_600);
    }
}

#[test]
fn c9_installer_next_never_removes_before_all_checks() {
    let base = InstallerRunRecord {
        id: InstallerRunId("run-1".into()),
        step: InstallerStepKind::AcquireLock,
        fence: ReplacementFence::default(),
        first_scan: None,
        post_shutdown_scan: None,
        stopped: None,
        deletion_started: false,
        recovered_from: None,
        install_progress: None,
        aborted: false,
        target: None,
        replacement: None,
        journal_seq: 0,
    };
    let run = installer_to_restart_check(
        base,
        LegacyScanRecord {
            non_terminal_claims: Vec::new(),
            active_attempts: 0,
            pending_effects: 0,
            live_writers: Vec::new(),
            scanned_unix: 1,
            settled_by_ruling: Vec::new(),
        },
    );
    let (removed, outcome) = installer_next(&run, &InstallerStepEvent::StepSucceeded);
    assert_eq!(removed.step, InstallerStepKind::RemoveLegacy);
    assert_eq!(
        outcome,
        InstallerStepOutcome::Advance(InstallerStepKind::RemoveLegacy)
    );
}

#[test]
fn c9_installer_journals_the_first_scan_before_fence_and_post_shutdown_scan_after_stop() {
    let scan = LegacyScanRecord {
        non_terminal_claims: Vec::new(),
        active_attempts: 0,
        pending_effects: 0,
        live_writers: Vec::new(),
        scanned_unix: 1,
        settled_by_ruling: Vec::new(),
    };
    let base = InstallerRunRecord {
        id: InstallerRunId("run-scan-order".into()),
        step: InstallerStepKind::AcquireLock,
        fence: ReplacementFence::default(),
        first_scan: None,
        post_shutdown_scan: None,
        stopped: None,
        deletion_started: false,
        recovered_from: None,
        install_progress: None,
        aborted: false,
        target: None,
        replacement: None,
        journal_seq: 0,
    };
    let (locked, _) = installer_next(&base, &InstallerStepEvent::LockAcquired);
    let (first, _) = installer_next(&locked, &InstallerStepEvent::Scanned(scan.clone()));
    assert_eq!(first.first_scan, Some(scan.clone()));
    assert_eq!(first.post_shutdown_scan, None);

    let (fenced, _) = installer_next(&first, &InstallerStepEvent::FenceEstablished);
    let (stopping, _) = installer_next(&fenced, &InstallerStepEvent::StepSucceeded);
    let (stopped, _) = installer_next(&stopping, &InstallerStepEvent::LegacyStopped);
    let (awaiting, _) = installer_next(
        &stopped,
        &InstallerStepEvent::ShutdownAcked { acknowledged: true },
    );
    let mut post_shutdown = scan;
    post_shutdown.scanned_unix = 2;
    let (after_scan, _) = installer_next(
        &awaiting,
        &InstallerStepEvent::Scanned(post_shutdown.clone()),
    );
    assert_eq!(
        after_scan.first_scan,
        Some(LegacyScanRecord {
            scanned_unix: 1,
            settled_by_ruling: Vec::new(),
            ..post_shutdown.clone()
        })
    );
    assert_eq!(after_scan.post_shutdown_scan, Some(post_shutdown));
}

fn installer_to_restart_check(
    mut run: InstallerRunRecord,
    scan: LegacyScanRecord,
) -> InstallerRunRecord {
    let (next, _) = installer_next(&run, &InstallerStepEvent::LockAcquired);
    run = next;
    let (next, _) = installer_next(&run, &InstallerStepEvent::FenceEstablished);
    run = next;
    let (next, _) = installer_next(&run, &InstallerStepEvent::StepSucceeded);
    run = next;
    let (next, _) = installer_next(&run, &InstallerStepEvent::LegacyStopped);
    run = next;
    let (next, _) = installer_next(
        &run,
        &InstallerStepEvent::ShutdownAcked { acknowledged: true },
    );
    run = next;
    let (next, _) = installer_next(&run, &InstallerStepEvent::Scanned(scan));
    run = next;
    let (next, _) = installer_next(&run, &InstallerStepEvent::StepSucceeded);
    run = next;
    let (next, _) = installer_next(&run, &InstallerStepEvent::StepSucceeded);
    run = next;
    let (next, _) = installer_next(
        &run,
        &InstallerStepEvent::AutoRestartProbe {
            writer: "writer".into(),
            can_restart: false,
        },
    );
    next
}

proptest! {
    #[test]
    fn c9_installer_remove_legacy_requires_zero_scan_and_no_restart(failure in 0u8..5, can_restart in any::<bool>()) {
        let mut scan = LegacyScanRecord { non_terminal_claims: Vec::new(), active_attempts: 0, pending_effects: 0, live_writers: Vec::new(), scanned_unix: 1, settled_by_ruling: Vec::new() };
        match failure {
            0 => scan.non_terminal_claims.push("open".into()),
            1 => scan.active_attempts = 1,
            2 => scan.pending_effects = 1,
            3 => scan.live_writers.push("writer".into()),
            _ => {}
        }
        let base = InstallerRunRecord { id: InstallerRunId("run".into()), step: InstallerStepKind::AcquireLock, fence: ReplacementFence::default(), first_scan: None, post_shutdown_scan: None, stopped: None, deletion_started: false, recovered_from: None, install_progress: None, aborted: false, target: None, replacement: None, journal_seq: 0 };
        let run = installer_to_restart_check(base, scan);
        let (after_probe, probe_outcome) = installer_next(&run, &InstallerStepEvent::AutoRestartProbe { writer: "writer".into(), can_restart });
        let (after_succeed, succeed_outcome) = if can_restart { (after_probe, probe_outcome) } else { installer_next(&after_probe, &InstallerStepEvent::StepSucceeded) };
        let removed = after_succeed.step == InstallerStepKind::RemoveLegacy || succeed_outcome == InstallerStepOutcome::Advance(InstallerStepKind::RemoveLegacy);
        prop_assert!(!removed || (failure == 4 && !can_restart));
    }
}

proptest! {
    #[test]
    fn api_profile_remaining_never_exceeds_the_active_limit(
        active in any::<u64>(),
        consumed in any::<u64>(),
        overrun in any::<u64>(),
    ) {
        prop_assert!(api_profile_remaining(Units(active), Units(consumed), Units(overrun)).0 <= active);
    }

    #[test]
    fn pi_dispatchable_remaining_is_zero_below_the_job_reserve(
        remaining in 0u64..1_000_000,
        reserve in 1u64..1_000_000,
    ) {
        let actual = pi_dispatchable_remaining(Units(remaining), Units(reserve));
        prop_assert_eq!(actual.0, if remaining < reserve { 0 } else { remaining });
    }

    #[test]
    fn settlement_for_never_settles_above_the_reservation(
        tokens in 0u64..1_000_000,
        reserve in 0u64..10_000,
    ) {
        let outcome = settlement_for(
            BudgetUnitKind::KiloTokens,
            Units(reserve),
            Some(&usage(UsageSourceKind::ApiResponse, tokens, 0)),
        );
        prop_assert!(outcome.settle.0 <= reserve);
        prop_assert_eq!(outcome.settle.0 + outcome.release.0, reserve);
    }
}

fn releasable_uid_facts() -> UidLeaseFacts {
    UidLeaseFacts {
        collected: true,
        tree_exit_recorded: true,
        live_pids_with_uid: Vec::new(),
        home_removed: true,
        tmpdir_removed: true,
        candidate_test_removed: true,
        worktree_released: true,
        attempt_objects_removed: true,
        residual_files_with_uid: 0,
        residual_ipc_with_uid: 0,
    }
}

#[test]
fn uid_release_condition_checks_exit_process_collection_then_cleanup() {
    let mut facts = releasable_uid_facts();
    facts.tree_exit_recorded = false;
    assert_eq!(
        uid_release_condition(&facts),
        UidReleaseCondition::TreeExitMissing
    );

    facts.tree_exit_recorded = true;
    facts.live_pids_with_uid = vec![21, 22];
    assert_eq!(
        uid_release_condition(&facts),
        UidReleaseCondition::ProcessesRemain { pids: vec![21, 22] }
    );

    facts.live_pids_with_uid.clear();
    facts.collected = false;
    assert_eq!(
        uid_release_condition(&facts),
        UidReleaseCondition::NotCollected
    );

    facts.collected = true;
    facts.residual_ipc_with_uid = 1;
    assert_eq!(
        uid_release_condition(&facts),
        UidReleaseCondition::CleanupPending
    );
    facts.residual_ipc_with_uid = 0;
    assert_eq!(
        uid_release_condition(&facts),
        UidReleaseCondition::Releasable
    );
}

#[test]
fn uid_pool_for_routes_personas_and_local_gate() {
    assert_eq!(uid_pool_for(Persona::Planner, false), UidPoolKind::Planner);
    assert_eq!(uid_pool_for(Persona::Builder, false), UidPoolKind::Builder);
    assert_eq!(
        uid_pool_for(Persona::Reviewer, false),
        UidPoolKind::Reviewer
    );
    assert_eq!(
        uid_pool_for(Persona::Builder, true),
        UidPoolKind::CandidateTest
    );
}

proptest! {
    #[test]
    fn uid_release_never_precedes_any_cleanup(failures in 0u8..6) {
        let mut facts = releasable_uid_facts();
        match failures {
            0 => facts.home_removed = false,
            1 => facts.tmpdir_removed = false,
            2 => facts.candidate_test_removed = false,
            3 => facts.worktree_released = false,
            4 => facts.attempt_objects_removed = false,
            _ => facts.residual_files_with_uid = 1,
        }
        prop_assert_eq!(uid_release_condition(&facts), UidReleaseCondition::CleanupPending);
    }
}

proptest! {
    #[test]
    fn api_profile_login_state_matches_key_presence_for_valid_profile(present in any::<bool>()) {
        let expected = if present { LoginState::LoggedIn } else { LoginState::LoggedOut };
        prop_assert_eq!(thala_domain::agent::api_profile_login_state(&profile(), present), expected);
    }

    #[test]
    fn api_budget_provider_keeps_profile_namespace(profile_name in "[a-zA-Z0-9_-]{1,32}") {
        prop_assert_eq!(api_budget_provider(&profile_name), format!("pi:{profile_name}"));
    }

    #[test]
    fn usage_units_rounds_observable_tokens_up(tokens in any::<u64>()) {
        let expected = tokens / 1_000 + u64::from(tokens % 1_000 != 0);
        prop_assert_eq!(usage_units(BudgetUnitKind::KiloTokens, &usage(UsageSourceKind::ApiResponse, tokens, 0)), Some(Units(expected)));
    }

    #[test]
    fn promotion_next_does_not_refuse_matching_approved_digest(seed in any::<u8>()) {
        let mut record = promotion();
        record.approved_sha256 = Digest([seed; 32]);
        let (next, outcome) = thala_domain::release::promotion_next(&record, &PromotionEvent::Rehashed { sha256: record.approved_sha256 });
        prop_assert_ne!(next.state, PromotionStateKind::Refused);
        prop_assert_ne!(outcome, PromotionOutcome::Refused { reason: "approved_sha256_mismatch".into() });
    }

    #[test]
    fn launch_gate_result_ignores_closed_gates_and_intake_only(reason_index in 0u8..6, closed in any::<bool>()) {
        let reason = [DispatchGateReason::Drain, DispatchGateReason::DiskCritical, DispatchGateReason::ReleaseSwitch, DispatchGateReason::IntakeClosed, DispatchGateReason::HostDiskLow, DispatchGateReason::DockerApiReachable][reason_index as usize];
        let expected = closed || reason == DispatchGateReason::IntakeClosed;
        prop_assert_eq!(launch_allowed(&[gate(reason, closed)]), expected);
    }

    #[test]
    fn intake_gate_allows_only_first_smoke_claim(existing in any::<u32>(), smoke in any::<bool>()) {
        prop_assert_eq!(submit_allowed(&[gate(DispatchGateReason::IntakeClosed, false)], existing, smoke), smoke && existing == 0);
    }

    #[test]
    fn forge_budget_allows_requests_after_window_end(now in 3_700u64..u64::MAX) {
        prop_assert_eq!(forge_refresh_verdict(&forge_budget(), now), ForgeRefreshVerdict::Allowed);
    }

    #[test]
    fn volume_set_rejects_database_identity_mismatch(other in "[a-z]{1,16}") {
        let key = VolumeSetKey("canonical".into());
        let other = VolumeSetKey(other);
        prop_assume!(other != key);
        let records = volume_records(&key, VolumeSetStateKind::Complete);
        prop_assert!(matches!(volume_set_verdict(&records, &empty_volumes(), Some(1), Some(&other)), VolumeSetVerdict::Refuse { .. }), "database identity mismatch must refuse");
    }
}

#[test]
fn m4_vendor_api_endpoint_anthropic_round_trips_as_snake_case() {
    let mut record = profile();
    record.endpoint = ApiEndpointKind::Anthropic;
    let value = serde_json::to_value(&record).unwrap();
    assert_eq!(value["endpoint"], "anthropic");
    assert_eq!(
        serde_json::from_value::<ApiProfileRecord>(value).unwrap(),
        record
    );
    assert_eq!(
        thala_domain::agent::api_profile_login_state(&record, true),
        LoginState::LoggedIn
    );
}
