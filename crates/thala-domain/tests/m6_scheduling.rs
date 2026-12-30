use thala_domain::scheduling::SchedulingPolicyRecord;

type Edit = Box<dyn Fn(&mut serde_json::Value)>;

const EXAMPLE: &str = include_str!("../../../config/scheduling.json");

fn mutate(f: impl FnOnce(&mut serde_json::Value)) -> String {
    let mut v: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
    f(&mut v);
    v.to_string()
}

#[test]
fn example_parses_and_all_three_profiles_resolve() {
    let p = SchedulingPolicyRecord::parse(EXAMPLE).unwrap();
    for name in ["fast", "balanced", "stable"] {
        let json = mutate(|v| v["active_profile"] = name.into());
        let q = SchedulingPolicyRecord::parse(&json).unwrap();
        assert!(!q.active().tier_order_per_role.builder.is_empty());
    }
    assert_eq!(
        p.active_profile,
        thala_domain::scheduling::ProfileNameKind::Balanced
    );
}

#[test]
fn digest_is_deterministic_and_field_sensitive() {
    let a = SchedulingPolicyRecord::parse(EXAMPLE).unwrap().digest();
    assert_eq!(a, SchedulingPolicyRecord::parse(EXAMPLE).unwrap().digest());
    let edits: Vec<Edit> = vec![
        Box::new(|v| v["revision"] = "x".into()),
        Box::new(|v| v["active_profile"] = "fast".into()),
        Box::new(|v| v["models"][0]["tier"] = "tier2".into()),
        Box::new(|v| v["subscriptions"]["claude"]["max_used_pct"] = 80.into()),
        Box::new(|v| {
            v["profiles"]["fast"]["same_tier_order"] = "least_recently_selected_first".into()
        }),
    ];
    for e in edits {
        let b = SchedulingPolicyRecord::parse(&mutate(e)).unwrap().digest();
        assert_ne!(a, b);
    }
}

#[test]
fn invalid_inputs_are_rejected() {
    let bad: Vec<(&str, Edit)> = vec![
        (
            "duplicate model",
            Box::new(|v| {
                let m = v["models"][0].clone();
                v["models"][1] = m;
            }),
        ),
        (
            "missing evidence",
            Box::new(|v| v["models"][0]["evidence_revision"] = "".into()),
        ),
        (
            "no evidence field",
            Box::new(|v| {
                v["models"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("evidence_source");
            }),
        ),
        (
            "planner floor",
            Box::new(|v| v["role_min_tier"]["planner"] = "tier2".into()),
        ),
        (
            "reviewer not above builder",
            Box::new(|v| v["role_min_tier"]["reviewer"] = "tier1".into()),
        ),
        (
            "dup tier",
            Box::new(|v| {
                v["profiles"]["fast"]["tier_order_per_role"]["builder"] =
                    serde_json::json!(["tier1", "tier1"])
            }),
        ),
        (
            "bad pct",
            Box::new(|v| v["subscriptions"]["claude"]["max_used_pct"] = 101.into()),
        ),
        (
            "zero slots",
            Box::new(|v| v["subscriptions"]["claude"]["concurrency_rules"][0]["slots"] = 0.into()),
        ),
        (
            "unknown profile",
            Box::new(|v| v["active_profile"] = "turbo".into()),
        ),
        ("unknown field", Box::new(|v| v["extra"] = 1.into())),
        (
            "duplicate persona",
            Box::new(|v| v["models"][0]["personas"] = serde_json::json!(["builder", "builder"])),
        ),
    ];
    for (name, e) in bad {
        assert!(SchedulingPolicyRecord::parse(&mutate(e)).is_err(), "{name}");
    }
}

#[test]
fn builder_floor_below_tier1_is_unrepresentable_so_tier1_is_accepted() {
    // tier1 是最低等級，builder 下限即使設為 tier1 也合法；高於下限的值同樣合法。
    let json = mutate(|v| v["role_min_tier"]["builder"] = "tier1".into());
    assert!(SchedulingPolicyRecord::parse(&json).is_ok());
}

#[test]
fn selection_contract_uses_activation_and_checks_eligibility() {
    use thala_domain::authorization::AgentModel;
    use thala_domain::capability::CapabilityTierKind;
    use thala_domain::ids::{NonEmptyString, Seq};
    use thala_domain::persona::Persona;
    use thala_domain::scheduling::{
        policy_eligibility, ProfileNameKind, SchedulingActivationRecord,
        SchedulingPolicyVersionRecord, SchedulingSelectionFacts, SelectionReasonKind,
    };
    let policy = SchedulingPolicyRecord::parse(EXAMPLE).unwrap();
    assert_eq!(policy.profile(ProfileNameKind::Balanced), policy.active());
    assert_eq!(policy.profile(ProfileNameKind::Fast), &policy.profiles.fast);
    assert_eq!(
        policy.profile(ProfileNameKind::Stable),
        &policy.profiles.stable
    );
    let activation = SchedulingActivationRecord {
        version: SchedulingPolicyVersionRecord {
            revision: policy.revision.clone(),
            policy_digest: policy.digest(),
            schema_version: policy.schema_version,
            policy: policy.clone(),
            recorded_unix: 1,
            recorded_seq: Seq(1),
        },
        profile: ProfileNameKind::Fast,
        activated_seq: Seq(2),
        previous_activated_seq: None,
        reason: NonEmptyString::new("測試").unwrap(),
    };
    let supported = policy
        .models
        .iter()
        .filter(|m| m.agent_model.harness != "pi")
        .map(|m| m.agent_model.clone())
        .collect();
    let facts = SchedulingSelectionFacts::new(activation, supported, vec![]);
    assert_eq!(facts.active_profile_record(), &policy.profiles.fast);
    assert_eq!(facts.guard_line("claude"), Some(95));
    for subscription in ["codex", "copilot", "agy"] {
        assert_eq!(facts.guard_line(subscription), Some(90));
    }
    assert_eq!(facts.guard_line("pi"), None);
    assert_eq!(facts.guard_line("missing"), None);
    assert!(facts.adapter_supported.windows(2).all(|w| w[0] < w[1]));
    let model = |h: &str, m: &str| AgentModel {
        harness: h.into(),
        model: m.into(),
    };
    assert_eq!(
        policy_eligibility(
            &facts,
            Persona::Planner,
            &model("claude", "claude-opus-5-5")
        ),
        Ok(CapabilityTierKind::Tier3)
    );
    assert_eq!(
        policy_eligibility(
            &facts,
            Persona::Planner,
            &model("claude", "claude-sonnet-5-5")
        ),
        Err(vec![
            SelectionReasonKind::RoleMismatch,
            SelectionReasonKind::BelowRoleMinTier
        ])
    );
    assert_eq!(
        policy_eligibility(
            &facts,
            Persona::Reviewer,
            &model("claude", "claude-haiku-5-5")
        ),
        Err(vec![
            SelectionReasonKind::RoleMismatch,
            SelectionReasonKind::BelowRoleMinTier
        ])
    );
    assert_eq!(
        policy_eligibility(&facts, Persona::Reviewer, &model("pi", "claude-haiku-5-5")),
        Err(vec![
            SelectionReasonKind::RoleMismatch,
            SelectionReasonKind::BelowRoleMinTier,
            SelectionReasonKind::AdapterUnsupported
        ])
    );
    let unknown = model("unknown", "unknown");
    let mut modified = facts.clone();
    modified.adapter_supported.push(unknown.clone());
    assert_eq!(
        policy_eligibility(&modified, Persona::Builder, &unknown),
        Err(vec![SelectionReasonKind::TierUnknown])
    );
    modified
        .policy
        .models
        .iter_mut()
        .find(|m| m.agent_model == model("claude", "claude-sonnet-5-5"))
        .unwrap()
        .personas
        .push(Persona::Planner);
    assert_eq!(
        policy_eligibility(
            &modified,
            Persona::Planner,
            &model("claude", "claude-sonnet-5-5")
        ),
        Err(vec![SelectionReasonKind::BelowRoleMinTier])
    );
    assert_eq!(
        policy_eligibility(&facts, Persona::Builder, &model("pi", "claude-sonnet-5-5")),
        Err(vec![SelectionReasonKind::AdapterUnsupported])
    );
}

#[test]
fn optional_scheduling_fields_preserve_old_json_and_round_trip() {
    use thala_domain::facts::ClaimFacts;
    use thala_domain::ids::Seq;
    use thala_domain::resource::FallbackTrace;
    use thala_domain::scheduling::{
        ProfileNameKind, SchedulingSelectionTrace, SelectionPolicyRef, SelectionReasonKind,
        SelectionReasonRecord,
    };
    let policy = SchedulingPolicyRecord::parse(EXAMPLE).unwrap();
    let trace = SchedulingSelectionTrace {
        policy: SelectionPolicyRef {
            revision: policy.revision.clone(),
            policy_digest: policy.digest(),
            profile: ProfileNameKind::Fast,
            activated_seq: Seq(2),
        },
        reasons: vec![SelectionReasonRecord {
            agent_model: None,
            subscription: None,
            kind: SelectionReasonKind::QuotaUnknownGuardNotEvaluated,
            detail: Some("R=unknown".into()),
        }],
        order: vec![],
    };
    let facts = thala_testkit::builders::ClaimFactsBuilder::new("selection-serde").build();
    let json = serde_json::to_value(&facts).unwrap();
    assert!(json.get("scheduling").is_none());
    let mut decoded: ClaimFacts = serde_json::from_value(json).unwrap();
    assert!(decoded.scheduling.is_none());
    let activation = thala_domain::scheduling::SchedulingActivationRecord {
        version: thala_domain::scheduling::SchedulingPolicyVersionRecord {
            revision: policy.revision.clone(),
            policy_digest: policy.digest(),
            schema_version: policy.schema_version,
            policy,
            recorded_unix: 1,
            recorded_seq: Seq(1),
        },
        profile: ProfileNameKind::Fast,
        activated_seq: Seq(2),
        previous_activated_seq: None,
        reason: thala_domain::ids::NonEmptyString::new("測試").unwrap(),
    };
    decoded.scheduling = Some(thala_domain::scheduling::SchedulingSelectionFacts::new(
        activation,
        vec![],
        vec![],
    ));
    assert_eq!(
        decoded,
        serde_json::from_str(&serde_json::to_string(&decoded).unwrap()).unwrap()
    );
    let old = serde_json::json!({"skipped":[],"selected":null,"entered_api":false,"api_budget_remaining":null,"api_estimate":null,"refusal":null});
    let mut fallback: FallbackTrace = serde_json::from_value(old).unwrap();
    assert!(fallback.scheduling.is_none());
    assert!(serde_json::to_value(&fallback)
        .unwrap()
        .get("scheduling")
        .is_none());
    fallback.scheduling = Some(trace);
    assert_eq!(
        fallback,
        serde_json::from_str(&serde_json::to_string(&fallback).unwrap()).unwrap()
    );
}

#[test]
fn selection_reason_names_are_snake_case() {
    use thala_domain::scheduling::SelectionReasonKind::*;
    for kind in [
        NotAuthorized,
        RoleMismatch,
        BelowRoleMinTier,
        TierUnknown,
        AdapterUnsupported,
        OwnerDisabled,
        DispatchDisabled,
        NotIndependent,
        ReassignExcludesPrevious,
        SemanticRepairKeepsModel,
        ReviewerHeadroomMissing,
        ReviewerNotHigher,
        WeeklyQuotaLow,
        FiveHourExhausted,
        SubscriptionDoctorUnavailable,
        ReserveFloorRefused,
        GuardLineReached,
        QuotaUnknownGuardNotEvaluated,
        RateLimited,
        TierPreference,
        ExpiryFirst,
        HigherRemainingFirst,
        LeastRecentlySelectedFirst,
        StableTieBreak,
        SingleCandidate,
        JudgmentAdopted,
        JudgmentFallback,
        JudgmentOutputNotCandidate,
        JudgmentAskMainAgent,
        ApiDeferredSubscriptionFirst,
        ApiNoSubscriptionApplicable,
        ApiNotAuthorized,
        ApiBudgetInsufficient,
    ] {
        let value = serde_json::to_value(kind).unwrap();
        let name = value.as_str().unwrap();
        assert!(name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'));
        assert_eq!(kind, serde_json::from_value(value).unwrap());
    }
}

mod concurrency_slots_tests {
    use super::*;
    use thala_domain::scheduling::{
        concurrency_slots, ConcurrencyRuleRecord, ConcurrencySlotOutcome, SelectionReasonKind,
    };

    const NOW: u64 = 1_000_000;

    fn claude_rules() -> Vec<ConcurrencyRuleRecord> {
        let p = SchedulingPolicyRecord::parse(EXAMPLE).unwrap();
        p.subscriptions["claude"].concurrency_rules.clone()
    }

    fn rule(rem: Option<u8>, exp: Option<u64>, slots: u32) -> ConcurrencyRuleRecord {
        ConcurrencyRuleRecord {
            remaining_gte_pct: rem,
            expires_within_secs: exp,
            slots,
        }
    }

    fn m(rule_index: usize, slots: u32) -> ConcurrencySlotOutcome {
        ConcurrencySlotOutcome::Matched { rule_index, slots }
    }

    #[test]
    fn claude_rules_from_example() {
        let r = claude_rules();
        let day = 86_400;
        assert_eq!(
            concurrency_slots(&r, Some(60), Some(NOW + 2 * day), NOW),
            m(1, 3)
        );
        assert_eq!(
            concurrency_slots(&r, Some(10), Some(NOW + 12 * 3600), NOW),
            m(0, 3)
        );
        assert_eq!(
            concurrency_slots(&r, Some(30), Some(NOW + 2 * day), NOW),
            m(2, 2)
        );
        assert_eq!(
            concurrency_slots(&r, Some(0), Some(NOW + 2 * day), NOW),
            m(3, 1)
        );
    }

    #[test]
    fn boundaries_are_inclusive() {
        let r = [rule(Some(50), None, 3)];
        assert_eq!(concurrency_slots(&r, Some(50), None, NOW), m(0, 3));
        assert_eq!(
            concurrency_slots(&r, Some(49), None, NOW),
            ConcurrencySlotOutcome::Fixed
        );
        let r = [rule(None, Some(100), 2)];
        assert_eq!(concurrency_slots(&r, None, Some(NOW + 100), NOW), m(0, 2));
        assert_eq!(
            concurrency_slots(&r, None, Some(NOW + 101), NOW),
            ConcurrencySlotOutcome::Fixed
        );
    }

    #[test]
    fn expired_reset_is_unknown() {
        let r = [rule(None, Some(100), 2), rule(Some(0), None, 1)];
        for reset in [NOW, NOW - 1] {
            assert_eq!(
                concurrency_slots(&r, Some(90), Some(reset), NOW),
                ConcurrencySlotOutcome::Fixed
            );
        }
    }

    #[test]
    fn unknown_first_rule_value_returns_fixed_without_fallthrough() {
        let r = claude_rules();
        assert_eq!(
            concurrency_slots(&r, Some(60), None, NOW),
            ConcurrencySlotOutcome::Fixed
        );
        let r = [rule(Some(50), None, 3), rule(None, Some(10), 2)];
        assert_eq!(
            concurrency_slots(&r, None, Some(NOW + 5), NOW),
            ConcurrencySlotOutcome::Fixed
        );
    }

    #[test]
    fn both_conditions_must_hold() {
        let r = [rule(Some(50), Some(100), 3), rule(Some(0), None, 1)];
        assert_eq!(
            concurrency_slots(&r, Some(60), Some(NOW + 50), NOW),
            m(0, 3)
        );
        assert_eq!(
            concurrency_slots(&r, Some(40), Some(NOW + 50), NOW),
            m(1, 1)
        );
        assert_eq!(
            concurrency_slots(&r, Some(60), Some(NOW + 500), NOW),
            m(1, 1)
        );
    }

    #[test]
    fn empty_and_unmatched_return_fixed() {
        assert_eq!(
            concurrency_slots(&[], Some(90), Some(NOW + 1), NOW),
            ConcurrencySlotOutcome::Fixed
        );
        let r = [rule(Some(80), None, 3)];
        assert_eq!(
            concurrency_slots(&r, Some(10), None, NOW),
            ConcurrencySlotOutcome::Fixed
        );
    }

    #[test]
    fn capacity_reason_kinds_roundtrip() {
        for (kind, s) in [
            (
                SelectionReasonKind::SubscriptionSlotsFull,
                "subscription_slots_full",
            ),
            (
                SelectionReasonKind::GlobalCapacityFull,
                "global_capacity_full",
            ),
            (
                SelectionReasonKind::ProviderCapacityFull,
                "provider_capacity_full",
            ),
            (
                SelectionReasonKind::WorktreeCapacityFull,
                "worktree_capacity_full",
            ),
            (
                SelectionReasonKind::ConcurrencyRuleMatched,
                "concurrency_rule_matched",
            ),
        ] {
            let j = serde_json::to_string(&kind).unwrap();
            assert_eq!(j, format!("\"{s}\""));
            assert_eq!(
                serde_json::from_str::<SelectionReasonKind>(&j).unwrap(),
                kind
            );
        }
    }

    #[test]
    fn legacy_trace_without_capacity_reasons_still_parses() {
        let json = r#"{"policy":{"revision":"r","policy_digest":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","profile":"balanced","activated_seq":1},"reasons":[{"agent_model":null,"subscription":null,"kind":"rate_limited","detail":null}],"order":[]}"#;
        let t: thala_domain::scheduling::SchedulingSelectionTrace = match serde_json::from_str(json)
        {
            Ok(t) => t,
            Err(e) => panic!("{e}"),
        };
        assert_eq!(t.reasons[0].kind, SelectionReasonKind::RateLimited);
    }
}
