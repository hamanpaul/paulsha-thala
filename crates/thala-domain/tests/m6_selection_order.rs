use std::collections::BTreeSet;
use thala_domain::authorization::AgentModel;
use thala_domain::ids::NonEmptyString;
use thala_domain::ids::{Seq, StageId};
use thala_domain::next_step::{scheduling_candidates, ProduceReason};
use thala_domain::persona::Persona;
use thala_domain::plan::Stage;
use thala_domain::resource::SubscriptionAvailability;
use thala_domain::scheduling::{
    ProfileNameKind, SchedulingActivationRecord, SchedulingPolicyRecord,
    SchedulingPolicyVersionRecord, SchedulingSelectionFacts, SelectionReasonKind as Kind,
};
use thala_testkit::builders::ClaimFactsBuilder;

fn model(harness: &str, name: &str) -> AgentModel {
    AgentModel {
        harness: harness.into(),
        model: name.into(),
    }
}
fn stage(persona: Persona) -> Stage {
    Stage {
        id: StageId("test".into()),
        persona,
        inputs: vec![],
        outputs: vec![],
        required_skill_digests: BTreeSet::new(),
        required_skill_names: BTreeSet::new(),
    }
}
fn setup() -> thala_domain::facts::ClaimFacts {
    let mut facts = ClaimFactsBuilder::new("selection-order").build();
    let policy =
        SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    let supported = policy
        .models
        .iter()
        .map(|m| m.agent_model.clone())
        .collect();
    let activation = SchedulingActivationRecord {
        version: SchedulingPolicyVersionRecord {
            revision: policy.revision.clone(),
            policy_digest: policy.digest(),
            schema_version: policy.schema_version,
            policy,
            recorded_unix: 1,
            recorded_seq: Seq(1),
        },
        profile: ProfileNameKind::Balanced,
        activated_seq: Seq(2),
        previous_activated_seq: None,
        reason: NonEmptyString::new("測試").unwrap(),
    };
    facts.scheduling = Some(SchedulingSelectionFacts::new(activation, supported, vec![]));
    facts
}
fn obs(model: AgentModel, remaining: Option<u8>) -> SubscriptionAvailability {
    SubscriptionAvailability {
        subscription: model.harness.clone(),
        agent_model: model,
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
#[test]
fn policy_and_availability_are_deterministic() {
    let mut facts = setup();
    let sonnet = model("claude", "claude-sonnet-5-5");
    let opus = model("claude", "claude-opus-5-5");
    facts.authorization.allowed_agent_models = vec![sonnet.clone(), opus];
    let s = stage(Persona::Planner);
    let result = scheduling_candidates(&facts, &s, s.persona, &ProduceReason::Initial).unwrap();
    assert_eq!(
        result,
        scheduling_candidates(&facts, &s, s.persona, &ProduceReason::Initial).unwrap()
    );
    assert!(result.0[0]
        .reasons
        .iter()
        .any(|r| r.kind == Kind::RoleMismatch));
    assert!(result.0[0]
        .reasons
        .iter()
        .any(|r| r.kind == Kind::BelowRoleMinTier));
    assert!(result.0[1].eligible);
    assert!(result.0[1].diagnostic.is_some());
    assert!(result.1.iter().any(|r| r.kind == Kind::NotAuthorized));
    facts
        .scheduling
        .as_mut()
        .unwrap()
        .adapter_supported
        .retain(|m| m != &sonnet);
    facts
        .scheduling
        .as_mut()
        .unwrap()
        .dispatch_disabled_harnesses
        .push("claude".into());
    let c = scheduling_candidates(&facts, &s, s.persona, &ProduceReason::Initial)
        .unwrap()
        .0;
    assert!(c[0]
        .reasons
        .iter()
        .any(|r| r.kind == Kind::AdapterUnsupported));
    assert!(c[0]
        .reasons
        .iter()
        .any(|r| r.kind == Kind::DispatchDisabled));
}
#[test]
fn guard_boundary_and_unknown() {
    let mut facts = setup();
    let m = model("claude", "claude-sonnet-5-5");
    facts.authorization.allowed_agent_models = vec![m.clone()];
    facts.resources.subscriptions = vec![obs(m, Some(20))];
    let s = stage(Persona::Builder);
    let get = |f: &_| {
        scheduling_candidates(f, &s, s.persona, &ProduceReason::Initial)
            .unwrap()
            .0
            .remove(0)
    };
    let c = get(&facts);
    assert!(!c.eligible);
    let r = c
        .reasons
        .iter()
        .find(|r| r.kind == Kind::GuardLineReached)
        .unwrap();
    let detail = r.detail.as_ref().unwrap();
    for value in ["R=20%", "S=0%", "Q=5%", "G=85%"] {
        assert!(detail.contains(value));
    }
    facts.resources.subscriptions[0].weekly_remaining_pct = Some(21);
    assert!(get(&facts).eligible);
    facts.resources.subscriptions[0].weekly_remaining_pct = None;
    let c = get(&facts);
    assert!(c.eligible);
    assert!(c
        .reasons
        .iter()
        .any(|r| r.kind == Kind::QuotaUnknownGuardNotEvaluated));
}

#[test]
fn availability_reasons_and_tier_headroom() {
    use thala_domain::capability::ReviewerTierRuleKind;
    let mut facts = setup();
    let m = model("claude", "claude-sonnet-5-5");
    facts.authorization.allowed_agent_models = vec![m.clone()];
    facts.resources.subscriptions = vec![obs(m, Some(9))];
    let s = stage(Persona::Builder);
    let get = |f: &_| {
        scheduling_candidates(f, &s, s.persona, &ProduceReason::Initial)
            .unwrap()
            .0
            .remove(0)
    };
    assert!(get(&facts)
        .reasons
        .iter()
        .any(|r| r.kind == Kind::WeeklyQuotaLow));
    facts.resources.subscriptions[0].weekly_remaining_pct = Some(12);
    assert!(get(&facts)
        .reasons
        .iter()
        .any(|r| r.kind == Kind::ReserveFloorRefused));
    facts.resources.subscriptions[0].weekly_remaining_pct = Some(100);
    facts.resources.subscriptions[0].five_hour_exhausted = true;
    assert!(get(&facts)
        .reasons
        .iter()
        .any(|r| r.kind == Kind::FiveHourExhausted));
    facts.resources.subscriptions[0].five_hour_exhausted = false;
    facts.resources.subscriptions[0].credential_ok = false;
    assert!(get(&facts)
        .reasons
        .iter()
        .any(|r| r.kind == Kind::SubscriptionDoctorUnavailable));
    facts.resources.subscriptions[0].credential_ok = true;
    facts.resources.subscriptions[0].rate_limited_retry_after_secs = Some(42);
    assert!(get(&facts)
        .reasons
        .iter()
        .any(|r| r.kind == Kind::RateLimited));
    facts.resources.reviewer_tier_rule = ReviewerTierRuleKind::ReviewerAboveBuilder;
    facts.resources.capability_tiers = None;
    assert!(get(&facts)
        .reasons
        .iter()
        .any(|r| r.kind == Kind::TierUnknown));
}

#[test]
fn repair_and_reassign_keep_the_requested_model_constraint() {
    use std::collections::BTreeMap;
    use thala_domain::digest::Digest;
    use thala_domain::ids::{JobId, ReservationId};
    use thala_domain::job::{InputManifest, Job, JobRef, JobState, Shell};
    let mut facts = setup();
    let previous = model("claude", "claude-sonnet-5-5");
    let other = model("codex", "gpt-6.1-terra");
    facts.authorization.allowed_agent_models = vec![previous.clone(), other];
    let s = stage(Persona::Builder);
    let job_ref = JobRef {
        job: JobId("previous".into()),
        attempt: 1,
    };
    facts.jobs.push(Job {
        r#ref: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: s.id.clone(),
        persona: s.persona,
        agent_model: previous,
        shell: Shell::Bash,
        stage_contract_digest: Digest([0; 32]),
        input: InputManifest {
            skill_list_digest: Digest([0; 32]),
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input: None,
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
            child_inputs: BTreeMap::new(),
        },
        reservation: ReservationId("reservation".into()),
        generation: 1,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: false,
    });
    let reassign = scheduling_candidates(&facts, &s, s.persona, &ProduceReason::Reassign)
        .unwrap()
        .0;
    assert!(reassign[0]
        .reasons
        .iter()
        .any(|r| r.kind == Kind::ReassignExcludesPrevious));
    assert!(reassign[1].eligible);
    let repair = scheduling_candidates(
        &facts,
        &s,
        s.persona,
        &ProduceReason::SemanticRepair {
            failed_attempt: job_ref,
        },
    )
    .unwrap()
    .0;
    assert!(repair[0].eligible);
    assert!(repair[1]
        .reasons
        .iter()
        .any(|r| r.kind == Kind::SemanticRepairKeepsModel));
}
