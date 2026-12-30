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
    let codex = model("codex", "gpt-6.1-terra");
    facts.authorization.allowed_agent_models = vec![codex.clone(), m.clone()];
    facts.resources.subscriptions = vec![obs(codex, Some(15)), obs(m, Some(15))];
    let s = stage(Persona::Builder);
    let get = |f: &_| {
        scheduling_candidates(f, &s, s.persona, &ProduceReason::Initial)
            .unwrap()
            .0
            .remove(0)
    };
    let c = get(&facts);
    let candidates = scheduling_candidates(&facts, &s, s.persona, &ProduceReason::Initial)
        .unwrap()
        .0;
    // 同樣預留後剩 10%，claude 用量 90% 仍低於 95%，codex 則已達 90%。
    assert!(candidates[1].eligible);
    assert!(!c.eligible);
    let r = c
        .reasons
        .iter()
        .find(|r| r.kind == Kind::GuardLineReached)
        .unwrap();
    let detail = r.detail.as_ref().unwrap();
    for value in ["R=15%", "S=0%", "Q=5%", "G=90%"] {
        assert!(detail.contains(value));
    }
    facts.resources.subscriptions[0].weekly_remaining_pct = Some(16);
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
    facts.resources.subscriptions[0].weekly_remaining_pct = Some(14);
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
    use thala_domain::job::{
        FailureClass, InputManifest, Job, JobOutcome, JobRef, JobResult, JobResultBinding,
        JobState, RuntimeEnvelope, Shell,
    };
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
        agent_model: previous.clone(),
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
        state: JobState::Terminal { collected: true },
        last_runtime_envelope: Some(RuntimeEnvelope {
            runtime_instance_id: facts.current_runtime_instance_id.clone(),
            pid: 100,
            process_start_time: 10,
            process_group_id: 100,
            nonce: "failed".into(),
        }),
        current: true,
    });
    let failed = &facts.jobs[0];
    facts.pending_results.push(JobResult {
        binding: JobResultBinding {
            job: job_ref.clone(),
            stage_contract_digest: failed.stage_contract_digest,
            input_manifest_digest: failed.input.digest(),
            runtime_instance_id: facts.current_runtime_instance_id.clone(),
            resolved_agent_model: previous,
            actual_build: None,
        },
        outcome: JobOutcome::Failed(FailureClass::ModelUnavailable),
        used_skills: Vec::new(),
        result_seq: Seq(1),
        terminal_exit: None,
    });
    let reassign = scheduling_candidates(&facts, &s, s.persona, &ProduceReason::Reassign)
        .unwrap()
        .0;
    assert!(reassign[0]
        .reasons
        .iter()
        .any(|r| r.kind == Kind::ReassignExcludesPrevious));
    assert!(reassign[1].eligible);
    let mut ready = facts.jobs[0].clone();
    ready.r#ref = JobRef {
        job: JobId("ready".into()),
        attempt: 2,
    };
    ready.agent_model = facts.authorization.allowed_agent_models[1].clone();
    ready.state = JobState::Ready;
    ready.last_runtime_envelope = None;
    facts.jobs.push(ready);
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

#[test]
fn owner_disabled_and_tier_headroom_exclude_candidates() {
    use thala_domain::agent::{
        DiscoveryRecord, HarnessKind, LoginState, SkillSupport, UnavailableReasonKind,
    };
    use thala_domain::capability::{
        CapabilityEvidenceKind, CapabilityTierKind, CapabilityTierSetRecord, ModelCapabilityRecord,
        ReviewerTierRuleKind,
    };
    use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
    let mut facts = setup();
    let m = model("claude", "claude-sonnet-5-5");
    facts.authorization.allowed_agent_models = vec![m.clone()];
    let s = stage(Persona::Builder);
    facts.snapshots.insert(
        SnapshotKind::AgentCapability,
        Snapshot::new(
            SnapshotKind::AgentCapability,
            Seq(10),
            SnapshotBody::AgentCapability {
                available: vec![],
                discovered: vec![DiscoveryRecord {
                    harness: HarnessKind::Claude,
                    cli_present: false,
                    version: None,
                    available_models: vec![],
                    login: LoginState::Unknown,
                    quota_readable: false,
                    skill_support: SkillSupport::Unknown,
                    signals: BTreeSet::new(),
                    observed_unix: 10,
                    login_failure_valid_until_unix: None,
                    unavailable_reason: Some(UnavailableReasonKind::OwnerDisabled),
                }],
            },
        )
        .unwrap(),
    );
    let c = scheduling_candidates(&facts, &s, s.persona, &ProduceReason::Initial)
        .unwrap()
        .0
        .remove(0);
    assert!(!c.eligible && c.reasons.iter().any(|r| r.kind == Kind::OwnerDisabled));
    facts.snapshots.remove(&SnapshotKind::AgentCapability);
    facts.resources.reviewer_tier_rule = ReviewerTierRuleKind::ReviewerAboveBuilder;
    facts.resources.capability_tiers = Some(CapabilityTierSetRecord {
        revision: "test".into(),
        entries: vec![ModelCapabilityRecord {
            agent_model: m,
            tier: CapabilityTierKind::Tier2,
            evidence_source: CapabilityEvidenceKind::OwnerAssignment,
            evidence_revision: "test".into(),
        }],
    });
    let c = scheduling_candidates(&facts, &s, s.persona, &ProduceReason::Initial)
        .unwrap()
        .0
        .remove(0);
    assert!(
        !c.eligible
            && c.reasons
                .iter()
                .any(|r| r.kind == Kind::ReviewerHeadroomMissing)
    );
}

#[test]
fn review_independence_and_tier_reasons_exclude_candidates() {
    use thala_domain::authorization::IndependenceRequirement;
    use thala_domain::capability::{
        CapabilityEvidenceKind, CapabilityTierKind, CapabilityTierSetRecord, ModelCapabilityRecord,
        ReviewerTierRuleKind,
    };
    use thala_domain::plan::StageOutput;
    let mut facts = ClaimFactsBuilder::new("review-selection")
        .accepted_candidate("tree-tier", "T0")
        .build();
    facts.scheduling = setup().scheduling;
    let builder = model("claude", "claude-sonnet-5-5");
    let reviewer = model("codex", "gpt-6.1-terra");
    for job in &mut facts.jobs {
        if job.persona == Persona::Builder {
            job.agent_model = builder.clone();
        }
    }
    facts.authorization.allowed_agent_models = vec![builder.clone(), reviewer.clone()];
    facts.authorization.independence = IndependenceRequirement::DifferentAgentModel;
    let mut s = stage(Persona::Reviewer);
    s.outputs.push(StageOutput::Review);
    let candidates = scheduling_candidates(&facts, &s, s.persona, &ProduceReason::Initial)
        .unwrap()
        .0;
    assert!(
        !candidates[0].eligible
            && candidates[0]
                .reasons
                .iter()
                .any(|r| r.kind == Kind::NotIndependent)
    );
    facts.resources.reviewer_tier_rule = ReviewerTierRuleKind::ReviewerAboveBuilder;
    facts.resources.capability_tiers = Some(CapabilityTierSetRecord {
        revision: "test".into(),
        entries: [builder, reviewer]
            .into_iter()
            .map(|agent_model| ModelCapabilityRecord {
                agent_model,
                tier: CapabilityTierKind::Tier2,
                evidence_source: CapabilityEvidenceKind::OwnerAssignment,
                evidence_revision: "test".into(),
            })
            .collect(),
    });
    let candidates = scheduling_candidates(&facts, &s, s.persona, &ProduceReason::Initial)
        .unwrap()
        .0;
    assert!(
        !candidates[1].eligible
            && candidates[1]
                .reasons
                .iter()
                .any(|r| r.kind == Kind::ReviewerNotHigher)
    );
}

#[test]
fn active_policy_is_recorded_in_selection_trace() {
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
    use thala_domain::ids::BudgetId;
    use thala_domain::next_step::{derive_next_step, Derivation};
    use thala_domain::ports::DeterministicFallback;
    use thala_testkit::builders::facts_git_for_test;
    let mut facts = ClaimFactsBuilder::new("policy-trace")
        .queue_position(0, &[])
        .build();
    facts.scheduling = setup().scheduling;
    facts.authorization.allowed_agent_models = vec![model("claude", "claude-opus-5-5")];
    facts.budgets.push(
        Budget::new(
            BudgetId::from("budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
    );
    let Derivation::Continue(step) =
        derive_next_step(&facts, &facts_git_for_test(&facts), &DeterministicFallback)
    else {
        panic!("意外結束")
    };
    assert!(!step.selection_traces.is_empty());
    assert!(step
        .selection_traces
        .values()
        .all(|trace| trace.scheduling.is_some()));
}

#[test]
fn policy_rejects_unsupported_adapter_in_derived_selection() {
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
    use thala_domain::ids::BudgetId;
    use thala_domain::next_step::{derive_next_step, Derivation, NextAction};
    use thala_domain::ports::DeterministicFallback;
    use thala_testkit::builders::facts_git_for_test;
    let mut facts = ClaimFactsBuilder::new("policy-adapter")
        .queue_position(0, &[])
        .build();
    facts.scheduling = setup().scheduling;
    let unsupported = model("claude", "claude-sonnet-5-5");
    let supported = model("codex", "gpt-6.1-terra");
    facts.authorization.allowed_agent_models = vec![unsupported.clone(), supported.clone()];
    facts
        .scheduling
        .as_mut()
        .unwrap()
        .adapter_supported
        .retain(|m| m != &unsupported);
    facts.budgets.push(
        Budget::new(
            BudgetId::from("budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
    );
    let Derivation::Continue(step) =
        derive_next_step(&facts, &facts_git_for_test(&facts), &DeterministicFallback)
    else {
        panic!("意外結束")
    };
    assert!(step
        .actions()
        .iter()
        .any(|action| matches!(action, NextAction::ReadyJob(job) if job.agent_model == supported)));
    assert!(step.selection_traces.values().any(|trace| trace
        .scheduling
        .as_ref()
        .unwrap()
        .reasons
        .iter()
        .any(
            |r| r.kind == Kind::AdapterUnsupported && r.agent_model.as_ref() == Some(&unsupported)
        )));
}

#[test]
fn policy_exclusion_is_visible_in_existing_trace() {
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
    use thala_domain::ids::BudgetId;
    use thala_domain::next_step::{derive_next_step, Derivation};
    use thala_domain::ports::DeterministicFallback;
    use thala_testkit::builders::facts_git_for_test;
    let mut facts = ClaimFactsBuilder::new("policy-visible")
        .queue_position(0, &[])
        .build();
    facts.scheduling = setup().scheduling;
    let unsupported = model("claude", "claude-sonnet-5-5");
    facts.authorization.allowed_agent_models =
        vec![unsupported.clone(), model("codex", "gpt-6.1-terra")];
    facts
        .scheduling
        .as_mut()
        .unwrap()
        .adapter_supported
        .retain(|m| m != &unsupported);
    facts.budgets.push(
        Budget::new(
            BudgetId::from("budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
    );
    let Derivation::Continue(step) =
        derive_next_step(&facts, &facts_git_for_test(&facts), &DeterministicFallback)
    else {
        panic!("意外結束")
    };
    assert!(step.selection_traces.values().any(|trace| trace
        .excluded
        .iter()
        .any(|(m, reason)| m == &unsupported && reason == "策略：adapter 不支援")));
}

fn derived_facts() -> thala_domain::facts::ClaimFacts {
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
    use thala_domain::ids::BudgetId;
    let mut facts = ClaimFactsBuilder::new("policy-entry")
        .queue_position(0, &[])
        .build();
    facts.scheduling = setup().scheduling;
    facts.budgets.push(
        Budget::new(
            BudgetId::from("budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
    );
    facts
}

fn derive(facts: &thala_domain::facts::ClaimFacts) -> thala_domain::next_step::NextStep {
    use thala_domain::next_step::{derive_next_step, Derivation};
    use thala_domain::ports::DeterministicFallback;
    use thala_testkit::builders::facts_git_for_test;
    let Derivation::Continue(step) =
        derive_next_step(facts, &facts_git_for_test(facts), &DeterministicFallback)
    else {
        panic!("意外結束")
    };
    step
}

#[test]
fn no_policy_preserves_trace_and_selection() {
    let mut facts = derived_facts();
    let chosen = model("claude", "claude-sonnet-5-5");
    facts.authorization.allowed_agent_models = vec![chosen.clone()];
    facts.scheduling = None;
    let step = derive(&facts);
    assert!(step
        .selection_traces
        .values()
        .all(|trace| trace.scheduling.is_none()));
    assert!(step.actions().iter().any(|action| matches!(action, thala_domain::next_step::NextAction::ReadyJob(job) if job.agent_model == chosen)));
}

#[test]
fn guard_line_selects_next_authorized_model() {
    use thala_domain::next_step::NextAction;
    let mut facts = derived_facts();
    let first = model("codex", "gpt-6.1-terra");
    let second = model("claude", "claude-sonnet-5-5");
    facts.authorization.allowed_agent_models = vec![first.clone(), second.clone()];
    facts.resources.subscriptions =
        vec![obs(first.clone(), Some(15)), obs(second.clone(), Some(80))];
    let step = derive(&facts);
    assert!(step
        .actions()
        .iter()
        .any(|action| matches!(action, NextAction::ReadyJob(job) if job.agent_model == second)));
    assert!(step.selection_traces.values().any(|trace| trace
        .scheduling
        .as_ref()
        .unwrap()
        .reasons
        .iter()
        .any(|reason| reason.agent_model.as_ref() == Some(&first)
            && reason.kind == Kind::GuardLineReached)));
}

#[test]
fn waiting_first_blocks_and_waiting_second_is_excluded() {
    use thala_domain::next_step::{NextAction, WaitingCondition};
    let mut facts = derived_facts();
    let first = model("claude", "claude-sonnet-5-5");
    let second = model("codex", "gpt-6.1-terra");
    facts.authorization.allowed_agent_models = vec![first.clone(), second.clone()];
    let mut limited = obs(first.clone(), Some(80));
    limited.rate_limited_retry_after_secs = Some(30);
    facts.resources.subscriptions = vec![limited, obs(second.clone(), Some(80))];
    struct NoJudgment;
    impl thala_domain::ports::JudgmentPort for NoJudgment {
        fn ask(
            &self,
            _: &thala_domain::judgment::JudgmentRequest,
        ) -> thala_domain::judgment::JudgmentReply {
            panic!("冷卻時不應呼叫判斷")
        }
    }
    let thala_domain::next_step::Derivation::Continue(step) =
        thala_domain::next_step::derive_next_step(
            &facts,
            &thala_testkit::builders::facts_git_for_test(&facts),
            &NoJudgment,
        )
    else {
        panic!("意外結束")
    };
    assert!(step.actions().iter().any(|a| matches!(
        a,
        NextAction::Waiting(WaitingCondition::RateLimitRetryAfter { .. })
    )));
    assert!(!step
        .actions()
        .iter()
        .any(|a| matches!(a, NextAction::ReadyJob(_))));
    facts.resources.subscriptions[0].rate_limited_retry_after_secs = None;
    facts.resources.subscriptions[1].rate_limited_retry_after_secs = Some(30);
    let step = derive(&facts);
    assert!(step
        .actions()
        .iter()
        .any(|a| matches!(a, NextAction::ReadyJob(job) if job.agent_model == first)));
    assert!(step.selection_traces.values().any(|trace| trace
        .scheduling
        .as_ref()
        .unwrap()
        .reasons
        .iter()
        .any(|reason| reason.agent_model.as_ref() == Some(&second)
            && reason.kind == Kind::RateLimited)));
}

#[test]
fn planner_policy_filters_role_and_tier_at_derivation() {
    use thala_domain::next_step::NextAction;
    let mut facts = derived_facts();
    facts.plan = None;
    let sonnet = model("claude", "claude-sonnet-5-5");
    let opus = model("claude", "claude-opus-5-5");
    facts.authorization.allowed_agent_models = vec![sonnet.clone(), opus.clone()];
    let step = derive(&facts);
    assert!(step
        .actions()
        .iter()
        .any(|a| matches!(a, NextAction::ReadyJob(job) if job.agent_model == opus)));
    let reasons = &step
        .selection_traces
        .values()
        .next()
        .unwrap()
        .scheduling
        .as_ref()
        .unwrap()
        .reasons;
    for kind in [Kind::RoleMismatch, Kind::BelowRoleMinTier] {
        assert!(reasons
            .iter()
            .any(|r| r.agent_model.as_ref() == Some(&sonnet) && r.kind == kind));
    }
    assert!(reasons.iter().any(|r| r.kind == Kind::SingleCandidate));
}

#[test]
fn planner_judgment_cannot_adopt_excluded_model() {
    use thala_domain::judgment::{JudgmentPoint, JudgmentReply, JudgmentRequest, QualificationKey};
    use thala_domain::next_step::{derive_next_step, Derivation, NextAction};
    use thala_domain::ports::JudgmentPort;
    struct Answer(QualificationKey);
    impl JudgmentPort for Answer {
        fn ask(&self, request: &JudgmentRequest) -> JudgmentReply {
            assert!(
                matches!(&request.input, thala_domain::judgment::JudgmentInput::AgentSelection { eligible, .. } if eligible.len() == 2)
            );
            JudgmentReply::Answer {
                value: serde_json::json!({"harness":"claude", "model":"claude-sonnet-5-5"}),
                qualification: self.0.clone(),
            }
        }
    }
    let mut facts = derived_facts();
    facts.plan = None;
    let opus = model("claude", "claude-opus-5-5");
    facts.authorization.allowed_agent_models = vec![
        model("claude", "claude-sonnet-5-5"),
        opus.clone(),
        model("codex", "gpt-6.1-sol"),
    ];
    let key = QualificationKey {
        model_rev: "m".into(),
        criteria_rev: "c".into(),
        schema_rev: "s".into(),
        domain: "agent-model-selection".into(),
        dataset_rev: "d".into(),
    };
    facts
        .authorization
        .auto_adopt_judgment
        .insert(JudgmentPoint::AgentModelSelection, key.clone());
    let Derivation::Continue(step) = derive_next_step(
        &facts,
        &thala_testkit::builders::facts_git_for_test(&facts),
        &Answer(key),
    ) else {
        panic!("意外結束")
    };
    assert!(step
        .actions()
        .iter()
        .any(|a| matches!(a, NextAction::ReadyJob(job) if job.agent_model == opus)));
    let reasons = &step
        .selection_traces
        .values()
        .next()
        .unwrap()
        .scheduling
        .as_ref()
        .unwrap()
        .reasons;
    assert!(reasons
        .iter()
        .any(|r| r.kind == Kind::JudgmentOutputNotCandidate));
    assert!(reasons.iter().any(|r| r.kind == Kind::JudgmentFallback));
}

fn failed_review_facts(
    previous: AgentModel,
    failure: thala_domain::job::FailureClass,
) -> thala_domain::facts::ClaimFacts {
    use std::collections::BTreeMap;
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
    use thala_domain::ids::{BudgetId, JobId, ReservationId};
    use thala_domain::job::{
        InputManifest, Job, JobOutcome, JobRef, JobResult, JobResultBinding, JobState,
        RuntimeEnvelope, Shell,
    };
    let mut facts = ClaimFactsBuilder::new("policy-repair")
        .accepted_candidate("tree-repair", "T0")
        .build();
    facts.scheduling = setup().scheduling;
    facts.evidence.retain(|e| {
        !e.criteria
            .contains(&thala_domain::ids::AcceptanceCriterionId::from("AC-2"))
    });
    facts.authorization.independence = thala_domain::authorization::IndependenceRequirement::None;
    facts.authorization.allowed_agent_models =
        vec![model("codex", "gpt-6.1-terra"), previous.clone()];
    facts.budgets.push(
        Budget::new(
            BudgetId::from("budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
    );
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|s| s.id == StageId::from("review"))
        .unwrap()
        .clone();
    let input = InputManifest {
        skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
        required_skill_digests: BTreeSet::new(),
        seed_inputs: BTreeMap::new(),
        candidate_input: Some(facts.candidates[0].id.clone()),
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: None,
        child_inputs: BTreeMap::new(),
    };
    let envelope = RuntimeEnvelope {
        runtime_instance_id: facts.current_runtime_instance_id.clone(),
        pid: 100,
        process_start_time: 10,
        process_group_id: 100,
        nonce: "failed".into(),
    };
    let job_ref = JobRef {
        job: JobId::from("failed-review"),
        attempt: 1,
    };
    facts.jobs.push(Job {
        r#ref: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona: stage.persona,
        agent_model: previous.clone(),
        shell: Shell::Bash,
        stage_contract_digest: stage.contract_digest(),
        input: input.clone(),
        reservation: ReservationId::from("failed-reservation"),
        generation: 1,
        state: JobState::Terminal { collected: true },
        last_runtime_envelope: Some(envelope.clone()),
        current: true,
    });
    facts.pending_results.push(JobResult {
        binding: JobResultBinding {
            job: job_ref,
            stage_contract_digest: stage.contract_digest(),
            input_manifest_digest: input.digest(),
            runtime_instance_id: envelope.runtime_instance_id,
            resolved_agent_model: previous,
            actual_build: None,
        },
        outcome: JobOutcome::Failed(failure),
        used_skills: Vec::new(),
        result_seq: Seq(facts.observed_seq.0 + 1),
        terminal_exit: None,
    });
    facts
}

#[test]
fn semantic_repair_wait_preserves_skipped_trace() {
    use thala_domain::job::FailureClass;
    use thala_domain::next_step::{NextAction, WaitingCondition};
    use thala_domain::resource::AvailabilityDecision;

    let previous = model("claude", "claude-sonnet-5-5");
    let mut facts = failed_review_facts(previous.clone(), FailureClass::OutputInvalid);
    let mut subscription = obs(previous.clone(), Some(80));
    subscription.rate_limited_retry_after_secs = Some(30);
    subscription.weekly_reset_unix = Some(1234);
    facts.resources.subscriptions = vec![subscription];
    let step = derive(&facts);
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::Waiting(WaitingCondition::RateLimitRetryAfter { .. })
    )));
    let trace = step
        .selection_traces
        .values()
        .find(|trace| matches!(trace.reason, Some(ProduceReason::SemanticRepair { .. })))
        .unwrap();
    assert_eq!(trace.skipped.len(), 1);
    let skipped = &trace.skipped[0];
    assert_eq!(skipped.agent_model, previous);
    assert_eq!(skipped.subscription, "claude");
    assert_eq!(skipped.reset_unix, Some(1234));
    assert_eq!(
        skipped.decision,
        AvailabilityDecision::WaitingOnly {
            retry_after_secs: Some(30)
        }
    );
}

#[test]
fn d5_semantic_and_unknown_keep_original_model_at_derivation() {
    use thala_domain::job::FailureClass;
    use thala_domain::next_step::NextAction;
    let previous = model("claude", "claude-sonnet-5-5");
    for failure in [FailureClass::OutputInvalid, FailureClass::Unknown] {
        let step = derive(&failed_review_facts(previous.clone(), failure));
        assert!(
            step.actions()
                .iter()
                .any(|a| matches!(a, NextAction::ReadyJob(job) if job.agent_model == previous)),
            "{:?}",
            step.actions()
        );
        assert!(step
            .selection_traces
            .values()
            .any(|t| matches!(t.reason, Some(ProduceReason::SemanticRepair { .. }))));
    }
}

#[test]
fn semantic_repair_rejects_ineligible_original_including_pi() {
    use thala_domain::job::FailureClass;
    use thala_domain::next_step::{BlockedReason, NextAction};
    for previous in [
        model("claude", "claude-haiku-5-5"),
        model("pi", "claude-haiku-5-5"),
    ] {
        let mut facts = failed_review_facts(previous.clone(), FailureClass::OutputInvalid);
        facts.authorization.api_fallback =
            thala_domain::authorization::ApiFallback::AllowedAfterSubscriptions;
        facts.resources.api_budget_remaining = thala_domain::budget::Units(100);
        let step = derive(&facts);
        assert!(
            step.actions().iter().any(|a| matches!(
                a,
                NextAction::Blocked {
                    reason: BlockedReason::NoEligibleAgentModel
                }
            )),
            "{:?}",
            step.actions()
        );
        assert!(!step
            .actions()
            .iter()
            .any(|a| matches!(a, NextAction::ReadyJob(_))));
        assert!(
            step.selection_traces.values().any(|t| {
                t.scheduling.as_ref().unwrap().reasons.iter().any(|r| {
                    r.agent_model.as_ref() == Some(&previous) && r.kind == Kind::RoleMismatch
                })
            }),
            "{:?}",
            step.selection_traces
        );
    }
}

#[test]
fn adopted_last_candidate_does_not_claim_stable_tie() {
    use thala_domain::judgment::{JudgmentPoint, JudgmentReply, JudgmentRequest, QualificationKey};
    use thala_domain::next_step::{derive_next_step, Derivation, NextAction};
    use thala_domain::ports::JudgmentPort;
    struct Reply(JudgmentReply);
    impl JudgmentPort for Reply {
        fn ask(&self, _: &JudgmentRequest) -> JudgmentReply {
            self.0.clone()
        }
    }
    let mut facts = derived_facts();
    let first = model("claude", "claude-sonnet-5-5");
    let last = model("codex", "gpt-6.1-terra");
    facts.authorization.allowed_agent_models = vec![first.clone(), last.clone()];
    let mut earlier = obs(first.clone(), Some(80));
    earlier.weekly_reset_unix = Some(100);
    let mut later = obs(last.clone(), Some(80));
    later.weekly_reset_unix = Some(200);
    facts.resources.subscriptions = vec![earlier, later];
    let key = QualificationKey {
        model_rev: "m".into(),
        criteria_rev: "c".into(),
        schema_rev: "s".into(),
        domain: "agent-model-selection".into(),
        dataset_rev: "d".into(),
    };
    facts
        .authorization
        .auto_adopt_judgment
        .insert(JudgmentPoint::AgentModelSelection, key.clone());
    let reply = Reply(JudgmentReply::Answer {
        value: serde_json::to_value(&last).unwrap(),
        qualification: key,
    });
    let Derivation::Continue(step) = derive_next_step(
        &facts,
        &thala_testkit::builders::facts_git_for_test(&facts),
        &reply,
    ) else {
        panic!("意外結束")
    };
    assert!(step
        .actions()
        .iter()
        .any(|a| matches!(a, NextAction::ReadyJob(job) if job.agent_model == last)));
    let trace = step
        .selection_traces
        .values()
        .find_map(|t| {
            t.scheduling
                .as_ref()
                .filter(|s| s.order.iter().any(|r| r.agent_model == last))
        })
        .unwrap();
    assert_eq!(
        trace
            .order
            .iter()
            .map(|r| &r.agent_model)
            .collect::<Vec<_>>(),
        vec![&first, &last]
    );
    assert!(trace
        .reasons
        .iter()
        .any(|r| r.agent_model.as_ref() == Some(&last) && r.kind == Kind::JudgmentAdopted));
    assert!(!trace
        .reasons
        .iter()
        .any(|r| r.agent_model.as_ref() == Some(&last) && r.kind == Kind::StableTieBreak));
}

#[test]
fn judgment_adoption_and_fallback_are_recorded() {
    use thala_domain::judgment::{JudgmentPoint, JudgmentReply, JudgmentRequest, QualificationKey};
    use thala_domain::next_step::{derive_next_step, Derivation, NextAction};
    use thala_domain::ports::JudgmentPort;
    struct Reply(JudgmentReply);
    impl JudgmentPort for Reply {
        fn ask(&self, _: &JudgmentRequest) -> JudgmentReply {
            self.0.clone()
        }
    }
    let mut facts = derived_facts();
    let first = model("claude", "claude-sonnet-5-5");
    let second = model("codex", "gpt-6.1-terra");
    facts.authorization.allowed_agent_models = vec![first.clone(), second.clone()];
    let key = QualificationKey {
        model_rev: "m".into(),
        criteria_rev: "c".into(),
        schema_rev: "s".into(),
        domain: "agent-model-selection".into(),
        dataset_rev: "d".into(),
    };
    facts
        .authorization
        .auto_adopt_judgment
        .insert(JudgmentPoint::AgentModelSelection, key.clone());
    for (reply, selected, kind) in [
        (
            JudgmentReply::Answer {
                value: serde_json::to_value(&second).unwrap(),
                qualification: key,
            },
            second,
            Kind::JudgmentAdopted,
        ),
        (JudgmentReply::Unavailable, first, Kind::JudgmentFallback),
    ] {
        let Derivation::Continue(step) = derive_next_step(
            &facts,
            &thala_testkit::builders::facts_git_for_test(&facts),
            &Reply(reply),
        ) else {
            panic!("意外結束")
        };
        assert!(step
            .actions()
            .iter()
            .any(|a| matches!(a, NextAction::ReadyJob(job) if job.agent_model == selected)));
        assert!(step.selection_traces.values().any(|t| t
            .scheduling
            .as_ref()
            .unwrap()
            .reasons
            .iter()
            .any(|r| r.kind == kind)));
    }
}

#[test]
fn reviewer_guard_line_removes_builder_headroom() {
    use thala_domain::capability::{
        CapabilityEvidenceKind, CapabilityTierKind as Tier, CapabilityTierSetRecord,
        ModelCapabilityRecord, ReviewerTierRuleKind,
    };
    let mut facts = derived_facts();
    let sonnet = model("claude", "claude-sonnet-5-5");
    let luna = model("codex", "gpt-6-luna");
    let sol = model("codex", "gpt-6.1-sol");
    facts.authorization.allowed_agent_models = vec![sonnet.clone(), luna.clone(), sol.clone()];
    facts.resources.reviewer_tier_rule = ReviewerTierRuleKind::ReviewerAboveBuilder;
    facts.resources.capability_tiers = Some(CapabilityTierSetRecord {
        revision: "test".into(),
        entries: [
            (sonnet.clone(), Tier::Tier2),
            (luna.clone(), Tier::Tier1),
            (sol.clone(), Tier::Tier3),
        ]
        .into_iter()
        .map(|(agent_model, tier)| ModelCapabilityRecord {
            agent_model,
            tier,
            evidence_source: CapabilityEvidenceKind::OwnerAssignment,
            evidence_revision: "test".into(),
        })
        .collect(),
    });
    facts.resources.subscriptions = vec![
        obs(sonnet.clone(), Some(100)),
        obs(luna.clone(), Some(100)),
        // reviewer 預留 3%，預留後用量恰達 codex 守門線 90%。
        obs(sol, Some(13)),
    ];
    let s = stage(Persona::Builder);
    let candidates = scheduling_candidates(&facts, &s, s.persona, &ProduceReason::Initial)
        .unwrap()
        .0;
    assert!(candidates[0]
        .reasons
        .iter()
        .any(|r| r.kind == Kind::ReviewerHeadroomMissing));
    assert!(candidates[1].eligible);
    let step = derive(&facts);
    assert!(step.actions().iter().any(|action| matches!(action,
        thala_domain::next_step::NextAction::ReadyJob(job) if job.agent_model == luna)));
    assert!(!step.actions().iter().any(|action| matches!(action,
        thala_domain::next_step::NextAction::ReadyJob(job) if job.agent_model == sonnet)));
}

#[test]
fn ordering_uses_policy_keys_and_is_independent_of_input_order() {
    use thala_domain::capability::CapabilityTierKind as Tier;
    use thala_domain::scheduling::{order_candidates, CandidateOrderFacts};
    let facts = setup();
    let selection = facts.scheduling.as_ref().unwrap();
    let make = |name: &str, tier, subscription: Option<&str>, expiry, remaining, seq| {
        CandidateOrderFacts {
            agent_model: model(
                if subscription.is_some() {
                    "claude"
                } else {
                    "pi"
                },
                name,
            ),
            tier,
            subscription: subscription.map(str::to_owned),
            expiry_unix: expiry,
            effective_remaining_pct: remaining,
            last_selected_seq: seq,
        }
    };
    let inputs = vec![
        make("api", Tier::Tier2, None, Some(1), Some(100), None),
        make(
            "late",
            Tier::Tier2,
            Some("claude"),
            Some(20),
            Some(100),
            None,
        ),
        make("low", Tier::Tier2, Some("claude"), Some(10), Some(20), None),
        make(
            "high",
            Tier::Tier2,
            Some("claude"),
            Some(10),
            Some(30),
            None,
        ),
        make("unknown", Tier::Tier2, Some("claude"), None, None, None),
        make(
            "tier1",
            Tier::Tier1,
            Some("claude"),
            Some(1),
            Some(100),
            None,
        ),
    ];
    let ordered = order_candidates(selection, Persona::Builder, &inputs);
    assert_eq!(
        ordered
            .iter()
            .map(|r| r.agent_model.model.as_str())
            .collect::<Vec<_>>(),
        vec!["high", "low", "late", "unknown", "tier1", "api"]
    );
    let mut reversed = inputs;
    reversed.reverse();
    assert_eq!(
        ordered,
        order_candidates(selection, Persona::Builder, &reversed)
    );
}

#[test]
fn ordering_rotation_unlisted_tiers_and_stable_ties() {
    use thala_domain::capability::CapabilityTierKind as Tier;
    use thala_domain::scheduling::{order_candidates, CandidateOrderFacts};
    let mut facts = setup();
    let selection = facts.scheduling.as_mut().unwrap();
    selection.profile = ProfileNameKind::Stable;
    let make = |name: &str, tier, seq| CandidateOrderFacts {
        agent_model: model("claude", name),
        tier,
        subscription: Some("claude".into()),
        expiry_unix: None,
        effective_remaining_pct: None,
        last_selected_seq: seq,
    };
    let items = vec![
        make("z", Tier::Tier2, Some(Seq(2))),
        make("b", Tier::Tier2, None),
        make("a", Tier::Tier2, None),
        make("early", Tier::Tier2, Some(Seq(1))),
        make("unlisted1", Tier::Tier1, None),
        make("unlisted4", Tier::Tier4, None),
    ];
    let ordered = order_candidates(selection, Persona::Reviewer, &items);
    assert_eq!(
        ordered
            .iter()
            .map(|r| r.agent_model.model.as_str())
            .collect::<Vec<_>>(),
        vec!["a", "b", "early", "z", "unlisted4", "unlisted1"]
    );
}

#[test]
fn order_facts_exclude_current_ready_reservation() {
    use thala_domain::ids::{JobId, ReservationId};
    use thala_domain::job::{Job, JobRef, JobState, Shell};
    use thala_domain::resource::SubscriptionReservationRecord;
    use thala_domain::scheduling::candidate_order_facts;
    let mut facts = setup();
    let s = stage(Persona::Builder);
    let m = model("claude", "claude-sonnet-5-5");
    let mut observation = obs(m.clone(), Some(20));
    observation.weekly_reset_unix = Some(123);
    observation.valid_until_unix = Some(1);
    facts.resources.subscriptions.push(observation);
    let own = JobRef {
        job: JobId::from("own"),
        attempt: 1,
    };
    facts.jobs.push(Job {
        r#ref: own.clone(),
        claim: facts.claim.id.clone(),
        stage: s.id.clone(),
        persona: s.persona,
        agent_model: m.clone(),
        shell: Shell::Bash,
        stage_contract_digest: s.contract_digest(),
        input: thala_domain::job::InputManifest {
            skill_list_digest: thala_domain::digest::Digest([0; 32]),
            required_skill_digests: Default::default(),
            seed_inputs: Default::default(),
            candidate_input: None,
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
            child_inputs: Default::default(),
        },
        reservation: ReservationId::from("own-reservation"),
        generation: 0,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: true,
    });
    let reservation =
        |job, quota_pct, reserved_seq, released_seq: Option<u64>| SubscriptionReservationRecord {
            subscription: "claude".into(),
            job,
            slot: true,
            quota_pct,
            reserved_seq: Seq(reserved_seq),
            released_seq: released_seq.map(Seq),
        };
    facts.resources.subscription_reservations = vec![
        reservation(own, 80, 99, None),
        reservation(
            JobRef {
                job: JobId::from("other"),
                attempt: 1,
            },
            30,
            3,
            None,
        ),
        reservation(
            JobRef {
                job: JobId::from("released"),
                attempt: 1,
            },
            50,
            5,
            Some(Seq(6).0),
        ),
    ];
    let calculated = candidate_order_facts(&facts, &s, s.persona, &m).unwrap();
    assert_eq!(calculated.effective_remaining_pct, Some(-10));
    assert_eq!(calculated.last_selected_seq, Some(Seq(5)));
    assert_eq!(calculated.expiry_unix, Some(123));
    facts.resources.subscriptions[0].weekly_remaining_pct = None;
    assert_eq!(
        candidate_order_facts(&facts, &s, s.persona, &m)
            .unwrap()
            .effective_remaining_pct,
        None
    );
}

#[test]
fn subscription_without_observation_still_precedes_api() {
    use thala_domain::capability::CapabilityTierKind as Tier;
    use thala_domain::scheduling::{order_candidates, CandidateOrderFacts};
    let facts = setup();
    let make = |harness: &str| CandidateOrderFacts {
        agent_model: model(harness, "model"),
        tier: Tier::Tier2,
        subscription: None,
        expiry_unix: None,
        effective_remaining_pct: None,
        last_selected_seq: None,
    };
    let result = order_candidates(
        facts.scheduling.as_ref().unwrap(),
        Persona::Builder,
        &[make("pi"), make("claude")],
    );
    assert_eq!(result[0].agent_model.harness, "claude");
}

#[test]
fn derived_selection_uses_expiry_order_and_records_it() {
    use thala_domain::next_step::NextAction;
    let mut facts = derived_facts();
    facts.plan = None;
    let late = model("claude", "claude-opus-5-5");
    let early = model("codex", "gpt-6.1-sol");
    facts.authorization.allowed_agent_models = vec![late.clone(), early.clone()];
    let mut a = obs(late, Some(80));
    let mut b = obs(early.clone(), Some(80));
    a.weekly_reset_unix = Some(200);
    b.weekly_reset_unix = Some(100);
    facts.resources.subscriptions = vec![a, b];
    let step = derive(&facts);
    assert!(step
        .actions()
        .iter()
        .any(|action| matches!(action, NextAction::ReadyJob(job) if job.agent_model == early)));
    let trace = step
        .selection_traces
        .values()
        .next()
        .unwrap()
        .scheduling
        .as_ref()
        .unwrap();
    assert_eq!(trace.order[0].agent_model, early);
    assert!(trace
        .reasons
        .iter()
        .any(|reason| reason.kind == Kind::ExpiryFirst
            && reason.agent_model.as_ref() == Some(&early)));
}

fn selected(facts: &thala_domain::facts::ClaimFacts) -> AgentModel {
    derive(facts)
        .actions()
        .iter()
        .find_map(|a| match a {
            thala_domain::next_step::NextAction::ReadyJob(job) => Some(job.agent_model.clone()),
            _ => None,
        })
        .expect("應產生 Ready job")
}

#[test]
fn derived_profile_switch_changes_builder_selection() {
    let mut facts = derived_facts();
    let sonnet = model("claude", "claude-sonnet-5-5");
    let luna = model("codex", "gpt-6-luna");
    facts.authorization.allowed_agent_models = vec![luna.clone(), sonnet.clone()];
    facts.resources.subscriptions =
        vec![obs(sonnet.clone(), Some(80)), obs(luna.clone(), Some(80))];
    assert_eq!(selected(&facts), sonnet);
    facts.scheduling.as_mut().unwrap().profile = ProfileNameKind::Fast;
    assert_eq!(selected(&facts), luna);
}

#[test]
fn derived_expiry_rotation_and_remaining_are_replayable() {
    use thala_domain::ids::JobId;
    use thala_domain::job::JobRef;
    use thala_domain::resource::SubscriptionReservationRecord;
    let mut facts = derived_facts();
    facts.plan = None;
    let a = model("claude", "claude-opus-5-5");
    let b = model("codex", "gpt-6.1-sol");
    facts.authorization.allowed_agent_models = vec![a.clone(), b.clone()];
    let mut oa = obs(a.clone(), Some(80));
    let mut ob = obs(b.clone(), Some(90));
    oa.weekly_reset_unix = Some(200);
    ob.weekly_reset_unix = Some(100);
    facts.resources.subscriptions = vec![oa, ob];
    assert_eq!(selected(&facts), b);
    facts.resources.subscriptions[0].weekly_reset_unix = None;
    facts.resources.subscriptions[1].weekly_reset_unix = None;
    facts.scheduling.as_mut().unwrap().profile = ProfileNameKind::Stable;
    let first = selected(&facts);
    assert_eq!(selected(&facts), first);
    facts
        .resources
        .subscription_reservations
        .push(SubscriptionReservationRecord {
            subscription: first.harness.clone(),
            job: JobRef {
                job: JobId::from("released"),
                attempt: 1,
            },
            slot: true,
            quota_pct: 5,
            reserved_seq: Seq(10),
            released_seq: Some(Seq(11)),
        });
    assert_ne!(selected(&facts), first);
    facts.scheduling.as_mut().unwrap().profile = ProfileNameKind::Balanced;
    assert_eq!(selected(&facts), b);
}

#[test]
fn derived_judgment_receives_order_and_trace_roundtrips() {
    use std::cell::RefCell;
    use thala_domain::judgment::{JudgmentInput, JudgmentReply, JudgmentRequest};
    use thala_domain::ports::JudgmentPort;
    struct Capture(RefCell<Vec<AgentModel>>);
    impl JudgmentPort for Capture {
        fn ask(&self, request: &JudgmentRequest) -> JudgmentReply {
            if let JudgmentInput::AgentSelection { eligible, .. } = &request.input {
                *self.0.borrow_mut() = eligible.clone();
            }
            JudgmentReply::Unavailable
        }
    }
    let mut facts = derived_facts();
    facts.plan = None;
    let a = model("claude", "claude-opus-5-5");
    let b = model("codex", "gpt-6.1-sol");
    facts.authorization.allowed_agent_models = vec![a.clone(), b.clone()];
    let mut oa = obs(a.clone(), Some(70));
    let mut ob = obs(b.clone(), Some(80));
    oa.weekly_reset_unix = Some(200);
    ob.weekly_reset_unix = Some(100);
    facts.resources.subscriptions = vec![oa, ob];
    let capture = Capture(RefCell::new(vec![]));
    let thala_domain::next_step::Derivation::Continue(step) =
        thala_domain::next_step::derive_next_step(
            &facts,
            &thala_testkit::builders::facts_git_for_test(&facts),
            &capture,
        )
    else {
        panic!("意外結束")
    };
    assert_eq!(*capture.0.borrow(), vec![b.clone(), a]);
    assert!(step.actions().iter().any(
        |a| matches!(a, thala_domain::next_step::NextAction::ReadyJob(job) if job.agent_model == b)
    ));
    let trace = step.selection_traces.values().next().unwrap();
    let order = &trace.scheduling.as_ref().unwrap().order[0];
    assert_eq!(order.agent_model, b);
    assert_eq!(
        order.tier,
        thala_domain::capability::CapabilityTierKind::Tier3
    );
    assert_eq!(order.tier_rank, 0);
    assert_eq!(order.expiry_unix, Some(100));
    assert_eq!(order.effective_remaining_pct, Some(80));
    assert_eq!(order.last_selected_seq, None);
    let json = serde_json::to_string(trace).unwrap();
    let decoded: thala_domain::resource::FallbackTrace = serde_json::from_str(&json).unwrap();
    assert_eq!(*trace, decoded);
}

#[test]
fn derived_ready_excludes_own_reservation_from_order_and_reconciles() {
    use thala_domain::ids::{JobId, ReservationId};
    use thala_domain::job::{
        capacity_neutral_facts, ready_binding_eq, reconcile_pending_ready, Job, JobRef, JobState,
        Shell,
    };
    use thala_domain::next_step::NextAction;
    use thala_domain::resource::SubscriptionReservationRecord;
    let mut facts = derived_facts();
    facts.plan = None;
    let a = model("claude", "claude-opus-5-5");
    let b = model("codex", "gpt-6.1-sol");
    facts.authorization.allowed_agent_models = vec![a.clone(), b.clone()];
    facts.resources.subscriptions = vec![obs(a.clone(), Some(82)), obs(b.clone(), Some(80))];
    let initial = derive(&facts)
        .actions()
        .iter()
        .find_map(|a| match a {
            NextAction::ReadyJob(job) => Some(job.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(initial.agent_model, a);
    let job_ref = JobRef {
        job: JobId::from("pending-order"),
        attempt: initial.attempt,
    };
    let job = Job {
        r#ref: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: initial.stage.clone(),
        persona: initial.persona,
        agent_model: a.clone(),
        shell: Shell::Bash,
        stage_contract_digest: initial.stage_contract_digest,
        input: initial.input.clone(),
        reservation: ReservationId::from("pending-order-reservation"),
        generation: 0,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: true,
    };
    facts.jobs.push(job.clone());
    facts
        .resources
        .subscription_reservations
        .push(SubscriptionReservationRecord {
            subscription: "claude".into(),
            job: job_ref.clone(),
            slot: true,
            quota_pct: 5,
            reserved_seq: Seq(1),
            released_seq: None,
        });
    let step = derive(&facts);
    assert!(step
        .actions()
        .iter()
        .any(|a| matches!(a, NextAction::ReadyJob(ready) if ready_binding_eq(&job, ready))));
    let binding = derive(&capacity_neutral_facts(&facts));
    let reconciliation = reconcile_pending_ready(&facts, step.actions(), binding.actions());
    assert_eq!(reconciliation.keep_pending, vec![job_ref]);
    assert!(reconciliation.supersede.is_empty());
    facts.jobs.clear();
    assert_eq!(selected(&facts), b);
}

#[test]
fn api_is_last_and_explains_its_decision() {
    use thala_domain::authorization::ApiFallback;
    use thala_domain::budget::Units;
    use thala_domain::next_step::{BlockedReason, NextAction, WaitingCondition};
    let mut facts = derived_facts();
    let subscription = model("claude", "claude-sonnet-5-5");
    let pi = model("pi", "claude-sonnet-5-5");
    facts.authorization.allowed_agent_models = vec![subscription.clone(), pi.clone()];
    facts.resources.provider_of_model.insert(
        pi.clone(),
        thala_domain::measurement::ProviderClassKind::Unclassified,
    );
    facts.authorization.api_fallback = ApiFallback::AllowedAfterSubscriptions;
    facts.resources.api_budget_remaining = Units(100);
    facts.resources.subscriptions = vec![obs(subscription.clone(), Some(80))];
    let has_reason = |step: &thala_domain::next_step::NextStep, kind| {
        step.selection_traces.values().any(|t| {
            t.scheduling
                .as_ref()
                .unwrap()
                .reasons
                .iter()
                .any(|r| r.kind == kind)
        })
    };
    let step = derive(&facts);
    assert!(step
        .actions()
        .iter()
        .any(|a| matches!(a, NextAction::ReadyJob(j) if j.agent_model == subscription)));
    assert!(has_reason(&step, Kind::ApiDeferredSubscriptionFirst));
    facts.resources.subscriptions[0].weekly_remaining_pct = Some(5);
    let step = derive(&facts);
    assert!(
        step.actions()
            .iter()
            .any(|a| matches!(a, NextAction::ReadyJob(j) if j.agent_model == pi)),
        "{step:#?}"
    );
    assert!(has_reason(&step, Kind::ApiNoSubscriptionApplicable));
    assert!(has_reason(&step, Kind::WeeklyQuotaLow));
    facts.authorization.api_fallback = ApiFallback::Forbidden;
    let step = derive(&facts);
    assert!(has_reason(&step, Kind::ApiNotAuthorized));
    facts.authorization.api_fallback = ApiFallback::AllowedAfterSubscriptions;
    facts.resources.api_budget_remaining = Units(0);
    let step = derive(&facts);
    assert!(step.actions().iter().any(|a| matches!(
        a,
        NextAction::Blocked {
            reason: BlockedReason::NoEligibleAgentModel,
            ..
        }
    )));
    assert!(has_reason(&step, Kind::ApiBudgetInsufficient));
    facts.resources.api_budget_remaining = Units(100);
    facts
        .scheduling
        .as_mut()
        .unwrap()
        .adapter_supported
        .retain(|m| m != &pi);
    assert!(has_reason(&derive(&facts), Kind::AdapterUnsupported));
    facts
        .scheduling
        .as_mut()
        .unwrap()
        .adapter_supported
        .push(pi);
    facts.resources.subscriptions[0].weekly_remaining_pct = Some(80);
    facts.resources.subscriptions[0].rate_limited_retry_after_secs = Some(30);
    let step = derive(&facts);
    assert!(step.actions().iter().any(|a| matches!(
        a,
        NextAction::Waiting(WaitingCondition::RateLimitRetryAfter { .. })
    )));
}

#[test]
fn api_ignores_waiting_subscription_that_fails_quota_checks() {
    use thala_domain::authorization::ApiFallback;
    use thala_domain::budget::Units;
    use thala_domain::next_step::NextAction;
    let mut facts = derived_facts();
    let subscription = model("codex", "gpt-6.1-terra");
    let pi = model("pi", "claude-sonnet-5-5");
    facts.authorization.allowed_agent_models = vec![subscription.clone(), pi.clone()];
    facts.resources.provider_of_model.insert(
        pi.clone(),
        thala_domain::measurement::ProviderClassKind::Unclassified,
    );
    facts.authorization.api_fallback = ApiFallback::AllowedAfterSubscriptions;
    facts.resources.api_budget_remaining = Units(100);
    for (remaining, expected) in [(5, Kind::WeeklyQuotaLow), (15, Kind::GuardLineReached)] {
        let mut observation = obs(subscription.clone(), Some(remaining));
        observation.rate_limited_retry_after_secs = Some(30);
        facts.resources.subscriptions = vec![observation];
        let step = derive(&facts);
        assert!(
            step.actions()
                .iter()
                .any(|a| matches!(a, NextAction::ReadyJob(j) if j.agent_model == pi)),
            "{step:#?}"
        );
        let reasons = &step
            .selection_traces
            .values()
            .next()
            .unwrap()
            .scheduling
            .as_ref()
            .unwrap()
            .reasons;
        assert!(reasons
            .iter()
            .any(|r| r.kind == Kind::ApiNoSubscriptionApplicable));
        assert!(reasons
            .iter()
            .any(|r| r.agent_model.as_ref() == Some(&subscription) && r.kind == expected));
    }
}

#[test]
fn api_skips_unsupported_pi_and_selects_later_supported_pi() {
    use thala_domain::authorization::ApiFallback;
    use thala_domain::budget::Units;
    use thala_domain::next_step::NextAction;

    let mut facts = derived_facts();
    let subscription = model("claude", "claude-sonnet-5-5");
    let unsupported = model("pi", "claude-sonnet-5-5");
    let supported = model("pi", "claude-haiku-5-5");
    facts.authorization.allowed_agent_models =
        vec![subscription.clone(), unsupported.clone(), supported.clone()];
    facts.authorization.api_fallback = ApiFallback::AllowedAfterSubscriptions;
    facts.resources.api_budget_remaining = Units(100);
    facts.resources.subscriptions = vec![obs(subscription, Some(5))];
    for pi in [&unsupported, &supported] {
        facts.resources.provider_of_model.insert(
            pi.clone(),
            thala_domain::measurement::ProviderClassKind::Unclassified,
        );
    }
    facts
        .scheduling
        .as_mut()
        .unwrap()
        .adapter_supported
        .retain(|m| m != &unsupported);
    let step = derive(&facts);
    assert!(
        step.actions()
            .iter()
            .any(|a| matches!(a, NextAction::ReadyJob(j) if j.agent_model == supported)),
        "{step:#?}"
    );
    assert!(step.selection_traces.values().any(|trace| trace
        .scheduling
        .as_ref()
        .unwrap()
        .reasons
        .iter()
        .any(|reason| reason.agent_model.as_ref() == Some(&unsupported)
            && reason.kind == Kind::AdapterUnsupported)));
}

// ---- b0slotfull：訂閱滿格改派 ----

fn limit_facts() -> thala_domain::facts::ClaimFacts {
    use thala_domain::resource::ConcurrencyLimitRecord;
    let mut facts = derived_facts();
    facts.authorization.max_concurrent_jobs_global = 10;
    facts.authorization.max_concurrent_jobs_per_subscription = 10;
    facts.resources.concurrency_limits = Some(ConcurrencyLimitRecord {
        global: 5,
        default_per_subscription: 2,
        per_subscription: Default::default(),
        per_provider: Default::default(),
    });
    facts
}

fn ready_model(step: &thala_domain::next_step::NextStep) -> Option<AgentModel> {
    use thala_domain::next_step::NextAction;
    step.actions().iter().find_map(|a| match a {
        NextAction::ReadyJob(job) => Some(job.agent_model.clone()),
        _ => None,
    })
}

fn waits_agent_capacity(step: &thala_domain::next_step::NextStep) -> bool {
    use thala_domain::next_step::{NextAction, WaitingCondition};
    step.actions()
        .iter()
        .any(|a| matches!(a, NextAction::Waiting(WaitingCondition::AgentCapacity)))
}

fn slot_full_reason(
    step: &thala_domain::next_step::NextStep,
    model: &AgentModel,
    kind: Kind,
) -> Option<String> {
    step.selection_traces
        .values()
        .filter_map(|t| t.scheduling.as_ref())
        .flat_map(|s| s.reasons.iter())
        .find(|r| r.agent_model.as_ref() == Some(model) && r.kind == kind)
        .map(|r| r.detail.clone().unwrap_or_default())
}

#[test]
fn slot_full_reassigns_to_available_subscription_and_records_reason() {
    let mut facts = limit_facts();
    let a = model("claude", "claude-sonnet-5-5");
    let b = model("codex", "gpt-6.1-terra");
    facts.authorization.allowed_agent_models = vec![a.clone(), b.clone()];
    facts.resources.subscriptions = vec![obs(a.clone(), Some(80)), obs(b.clone(), Some(80))];
    facts.resources.running_jobs_global = 2;
    facts.resources.running_jobs_per_subscription = [("claude".to_owned(), 2)].into();
    let step = derive(&facts);
    assert_eq!(ready_model(&step), Some(b.clone()));
    assert_eq!(
        slot_full_reason(&step, &a, Kind::SubscriptionSlotsFull).as_deref(),
        Some("進行中 2、上限 2")
    );
    // 選模紀錄序列化往返。
    let trace = step
        .selection_traces
        .values()
        .find_map(|t| t.scheduling.clone())
        .unwrap();
    let json = serde_json::to_string(&trace).unwrap();
    assert_eq!(
        serde_json::from_str::<thala_domain::scheduling::SchedulingSelectionTrace>(&json).unwrap(),
        trace
    );
}

#[test]
fn full_and_rate_limited_candidates_keep_distinct_trace_orders() {
    use thala_domain::next_step::{NextAction, WaitingCondition};
    let mut facts = limit_facts();
    let full = model("claude", "claude-sonnet-5-5");
    let limited = model("codex", "gpt-6.1-terra");
    let other = model("agy", "gemini-4-neon-high");
    facts.authorization.allowed_agent_models = vec![
        other.clone(),
        full.clone(),
        limited.clone(),
        limited.clone(),
    ];
    let mut early = obs(limited.clone(), Some(80));
    early.weekly_reset_unix = Some(100);
    early.rate_limited_retry_after_secs = Some(30);
    facts.resources.subscriptions = vec![
        obs(full.clone(), Some(80)),
        early,
        obs(other.clone(), Some(80)),
    ];
    facts.resources.running_jobs_global = 2;
    facts.resources.running_jobs_per_subscription = [("claude".to_owned(), 2)].into();

    let step = derive(&facts);
    assert!(step.actions().iter().any(|a| matches!(
        a,
        NextAction::Waiting(WaitingCondition::RateLimitRetryAfter { .. })
    )));
    let trace = step
        .selection_traces
        .values()
        .find_map(|t| t.scheduling.as_ref())
        .unwrap();
    let reasons = trace
        .reasons
        .iter()
        .filter(|r| matches!(r.kind, Kind::RateLimited | Kind::SubscriptionSlotsFull))
        .map(|r| r.agent_model.as_ref().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(reasons, [&full, &limited, &limited]);
    let order = trace
        .order
        .iter()
        .map(|entry| &entry.agent_model)
        .collect::<Vec<_>>();
    assert_eq!(order, [&limited, &limited, &other]);
}

#[test]
fn all_subscriptions_full_wait_and_never_enter_api() {
    use thala_domain::authorization::ApiFallback;
    use thala_domain::budget::Units;
    use thala_domain::next_step::{BlockedReason, NextAction};
    let mut facts = limit_facts();
    let a = model("claude", "claude-sonnet-5-5");
    let b = model("codex", "gpt-6.1-terra");
    let pi = model("pi", "claude-sonnet-5-5");
    facts.authorization.allowed_agent_models = vec![a.clone(), b.clone(), pi.clone()];
    facts.resources.provider_of_model.insert(
        pi.clone(),
        thala_domain::measurement::ProviderClassKind::Unclassified,
    );
    facts.authorization.api_fallback = ApiFallback::AllowedAfterSubscriptions;
    facts.resources.api_budget_remaining = Units(100);
    facts.resources.subscriptions = vec![obs(a.clone(), Some(80)), obs(b.clone(), Some(80))];
    facts.resources.running_jobs_global = 4;
    facts.resources.running_jobs_per_subscription =
        [("claude".to_owned(), 2), ("codex".to_owned(), 2)].into();
    let step = derive(&facts);
    assert!(waits_agent_capacity(&step), "{:?}", step.actions());
    assert!(ready_model(&step).is_none());
    assert!(!step.actions().iter().any(|a| matches!(
        a,
        NextAction::Blocked {
            reason: BlockedReason::NoEligibleAgentModel,
            ..
        }
    )));
}

#[test]
fn global_or_workspace_full_waits_without_slot_reasons() {
    let a = model("claude", "claude-sonnet-5-5");
    let b = model("codex", "gpt-6.1-terra");
    for global_full in [true, false] {
        let mut facts = limit_facts();
        facts.authorization.allowed_agent_models = vec![a.clone(), b.clone()];
        facts.resources.subscriptions = vec![obs(a.clone(), Some(80)), obs(b.clone(), Some(80))];
        facts.resources.running_jobs_per_subscription = [("claude".to_owned(), 2)].into();
        if global_full {
            facts.resources.running_jobs_global = 5;
        } else {
            facts.resources.workspace_capacity = 0;
        }
        let step = derive(&facts);
        if global_full {
            assert!(waits_agent_capacity(&step), "{:?}", step.actions());
        }
        assert!(ready_model(&step).is_none(), "{:?}", step.actions());
        assert!(step
            .selection_traces
            .values()
            .filter_map(|t| t.scheduling.as_ref())
            .flat_map(|s| s.reasons.iter())
            .all(|r| r.kind != Kind::SubscriptionSlotsFull));
    }
}

#[test]
fn semantic_repair_and_unknown_retry_wait_on_full_original_model() {
    use thala_domain::job::FailureClass;
    let previous = model("claude", "claude-sonnet-5-5");
    for failure in [FailureClass::OutputInvalid, FailureClass::Unknown] {
        let mut facts = failed_review_facts(previous.clone(), failure);
        facts.resources.concurrency_limits = limit_facts().resources.concurrency_limits;
        facts.authorization.max_concurrent_jobs_global = 10;
        facts.authorization.max_concurrent_jobs_per_subscription = 10;
        facts.resources.subscriptions = vec![
            obs(previous.clone(), Some(80)),
            obs(model("codex", "gpt-6.1-terra"), Some(80)),
        ];
        facts.resources.running_jobs_per_subscription = [("claude".to_owned(), 2)].into();
        let step = derive(&facts);
        assert!(waits_agent_capacity(&step), "{:?}", step.actions());
        assert!(ready_model(&step).is_none());
    }
}

#[test]
fn slot_full_with_other_candidate_quota_low_waits_not_no_eligible() {
    use thala_domain::next_step::{BlockedReason, NextAction};
    let mut facts = limit_facts();
    let a = model("claude", "claude-sonnet-5-5");
    let b = model("codex", "gpt-6.1-terra");
    facts.authorization.allowed_agent_models = vec![a.clone(), b.clone()];
    facts.resources.subscriptions = vec![obs(a, Some(80)), obs(b, Some(5))];
    facts.resources.running_jobs_per_subscription = [("claude".to_owned(), 2)].into();
    let step = derive(&facts);
    assert!(waits_agent_capacity(&step), "{:?}", step.actions());
    assert!(!step.actions().iter().any(|a| matches!(
        a,
        NextAction::Blocked {
            reason: BlockedReason::NoEligibleAgentModel,
            ..
        }
    )));
}

#[test]
fn reviewer_slot_full_keeps_tier_and_independence_reasons() {
    let mut facts = limit_facts();
    let full = model("claude", "claude-sonnet-5-5");
    let weak = model("claude-b", "claude-haiku-5-5");
    let open = model("codex", "gpt-6.1-terra");
    facts.authorization.allowed_agent_models = vec![full.clone(), weak, open.clone()];
    facts.resources.subscriptions = vec![obs(full.clone(), Some(80)), obs(open.clone(), Some(80))];
    facts.resources.running_jobs_per_subscription = [("claude".to_owned(), 2)].into();
    let s = stage(Persona::Reviewer);
    let candidates = scheduling_candidates(&facts, &s, s.persona, &ProduceReason::Initial)
        .unwrap()
        .0;
    let find = |m: &AgentModel| candidates.iter().find(|c| &c.agent_model == m).unwrap();
    assert!(!find(&full).eligible);
    assert!(find(&full)
        .reasons
        .iter()
        .any(|r| r.kind == Kind::SubscriptionSlotsFull));
    assert!(find(&open).eligible);
    // 已被其他條件排除的候選不加滿格原因。
    assert!(candidates
        .iter()
        .filter(|c| !c.eligible && c.agent_model != full)
        .all(|c| c
            .reasons
            .iter()
            .all(|r| r.kind != Kind::SubscriptionSlotsFull)));
}

#[test]
fn without_policy_full_subscription_still_waits_as_before() {
    let mut facts = limit_facts();
    let a = model("claude", "claude-sonnet-5-5");
    let b = model("codex", "gpt-6.1-terra");
    facts.authorization.allowed_agent_models = vec![a.clone()];
    facts.scheduling = None;
    facts.resources.subscriptions = vec![obs(a, Some(80)), obs(b, Some(80))];
    facts.resources.running_jobs_per_subscription = [("claude".to_owned(), 2)].into();
    let step = derive(&facts);
    assert!(waits_agent_capacity(&step), "{:?}", step.actions());
    assert!(step
        .selection_traces
        .values()
        .all(|t| t.scheduling.is_none()));
}

#[test]
fn quota_shrinks_slots_from_three_to_two_and_selection_moves_on() {
    use thala_domain::resource::ConcurrencyLimitRecord;
    use thala_domain::scheduling::{
        cap_subscription_limit, subscription_slot_cap, ConcurrencyRuleRecord,
    };
    let mut facts = limit_facts();
    let a = model("claude", "claude-sonnet-5-5");
    let b = model("codex", "gpt-6.1-terra");
    facts.authorization.allowed_agent_models = vec![a.clone(), b.clone()];
    facts.resources.concurrency_limits = Some(ConcurrencyLimitRecord {
        global: 5,
        default_per_subscription: 3,
        per_subscription: Default::default(),
        per_provider: Default::default(),
    });
    let mut policy = facts.scheduling.as_ref().unwrap().policy.clone();
    policy.subscriptions.insert(
        "claude".into(),
        thala_domain::scheduling::SubscriptionPolicyRecord {
            max_used_pct: None,
            concurrency_rules: vec![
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
            ],
        },
    );
    facts.resources.running_jobs_global = 4;
    facts.resources.running_jobs_per_subscription =
        [("claude".to_owned(), 2), ("codex".to_owned(), 2)].into();
    let mut available = [obs(a.clone(), Some(60)), obs(b.clone(), Some(80))];
    let mut step_for = |remaining: u8| {
        available[0].weekly_remaining_pct = Some(remaining);
        let cap = subscription_slot_cap(&policy, "claude", Some(&available[0]), 1_000);
        let mut f = facts.clone();
        f.resources.subscriptions = available.to_vec();
        f.resources.policy_slot_caps = cap.map(|c| (a.clone(), c)).into_iter().collect();
        // 只有 claude 被策略縮小；codex 維持 3 格（2 進行中仍有空）。
        assert_eq!(cap_subscription_limit(3, cap), cap.unwrap_or(3));
        derive(&f)
    };
    let wide = step_for(60);
    assert!(slot_full_reason(&wide, &a, Kind::SubscriptionSlotsFull).is_none());
    let narrow = step_for(30);
    assert_eq!(
        slot_full_reason(&narrow, &a, Kind::SubscriptionSlotsFull).as_deref(),
        Some("進行中 2、上限 2")
    );
    assert_eq!(ready_model(&narrow), Some(b));
}

// ---- 規格 D4、設計第 6 張驗收 2：經 derive_next_step 選模時，選中模型的排序依據與判斷候選 ----

/// 選中的 build 模型，與它的紀錄中屬於排序依據的原因。
fn selected_with_ordering_reasons(
    facts: &thala_domain::facts::ClaimFacts,
) -> (AgentModel, Vec<Kind>) {
    use thala_domain::next_step::NextAction;
    let step = derive(facts);
    let selected = step
        .actions()
        .iter()
        .find_map(|action| match action {
            NextAction::ReadyJob(job) if job.stage == StageId::from("build") => {
                Some(job.agent_model.clone())
            }
            _ => None,
        })
        .expect("有 build 的 ReadyJob");
    let trace = step
        .selection_traces
        .get(&StageId::from("build"))
        .and_then(|trace| trace.scheduling.as_ref())
        .expect("策略的選模紀錄");
    let reasons = trace
        .reasons
        .iter()
        .filter(|reason| reason.agent_model.as_ref() == Some(&selected))
        .map(|reason| reason.kind)
        .filter(|kind| {
            matches!(
                kind,
                Kind::HigherRemainingFirst
                    | Kind::StableTieBreak
                    | Kind::LeastRecentlySelectedFirst
                    | Kind::TierPreference
            )
        })
        .collect();
    (selected, reasons)
}

#[test]
fn selected_model_has_exactly_one_ordering_reason() {
    use thala_domain::ids::JobId;
    use thala_domain::job::JobRef;
    use thala_domain::resource::SubscriptionReservationRecord;
    let sonnet = model("claude", "claude-sonnet-5-5");
    let terra = model("codex", "gpt-6.1-terra");
    let haiku = model("claude", "claude-haiku-5-5");
    let with = |allowed: Vec<AgentModel>, quotas: Vec<(AgentModel, u8)>| {
        let mut facts = derived_facts();
        facts.authorization.allowed_agent_models = allowed;
        facts.resources.subscriptions = quotas
            .into_iter()
            .map(|(agent, remaining)| obs(agent, Some(remaining)))
            .collect();
        facts
    };
    // 剩餘比例較高者優先。
    let facts = with(
        vec![sonnet.clone(), terra.clone()],
        vec![(sonnet.clone(), 60), (terra.clone(), 80)],
    );
    assert_eq!(
        selected_with_ordering_reasons(&facts),
        (terra.clone(), vec![Kind::HigherRemainingFirst])
    );
    // 完全同分：以模型識別排序。
    let facts = with(
        vec![terra.clone(), sonnet.clone()],
        vec![(sonnet.clone(), 80), (terra.clone(), 80)],
    );
    assert_eq!(
        selected_with_ordering_reasons(&facts),
        (sonnet.clone(), vec![Kind::StableTieBreak])
    );
    // stable 策略：較久沒被選的優先（sonnet 的訂閱最近預留過）。
    let mut facts = with(
        vec![sonnet.clone(), terra.clone()],
        vec![(sonnet.clone(), 80), (terra.clone(), 80)],
    );
    facts.scheduling.as_mut().unwrap().profile = ProfileNameKind::Stable;
    facts.resources.subscription_reservations = vec![SubscriptionReservationRecord {
        subscription: "claude".into(),
        job: JobRef {
            job: JobId::from("earlier"),
            attempt: 1,
        },
        slot: true,
        quota_pct: 0,
        reserved_seq: Seq(5),
        released_seq: Some(Seq(6)),
    }];
    assert_eq!(
        selected_with_ordering_reasons(&facts),
        (terra.clone(), vec![Kind::LeastRecentlySelectedFirst])
    );
    // tier 較前者優先（與授權順序無關）。
    let facts = with(
        vec![haiku.clone(), sonnet.clone()],
        vec![(haiku, 80), (sonnet.clone(), 80)],
    );
    assert_eq!(
        selected_with_ordering_reasons(&facts),
        (sonnet, vec![Kind::TierPreference])
    );
}

#[test]
fn judgment_receives_only_the_two_subscriptions_when_api_pi_is_authorized() {
    use std::cell::RefCell;
    use thala_domain::authorization::ApiFallback;
    use thala_domain::budget::Units;
    use thala_domain::judgment::{JudgmentInput, JudgmentReply, JudgmentRequest};
    use thala_domain::next_step::{derive_next_step, Derivation};
    use thala_domain::ports::{DeterministicFallback, JudgmentPort};
    struct Recording(RefCell<Vec<Vec<AgentModel>>>);
    impl JudgmentPort for Recording {
        fn ask(&self, request: &JudgmentRequest) -> JudgmentReply {
            if let JudgmentInput::AgentSelection { eligible, .. } = &request.input {
                self.0.borrow_mut().push(eligible.clone());
            }
            DeterministicFallback.ask(request)
        }
    }
    let sonnet = model("claude", "claude-sonnet-5-5");
    let terra = model("codex", "gpt-6.1-terra");
    let pi = model("pi", "claude-sonnet-5-5");
    for policy in [false, true] {
        let mut facts = derived_facts();
        if !policy {
            facts.scheduling = None;
        }
        facts.authorization.allowed_agent_models = vec![sonnet.clone(), terra.clone(), pi.clone()];
        facts.authorization.api_fallback = ApiFallback::AllowedAfterSubscriptions;
        facts.resources.api_budget_remaining = Units(100);
        facts.resources.provider_of_model.insert(
            pi.clone(),
            thala_domain::measurement::ProviderClassKind::Unclassified,
        );
        facts.resources.subscriptions =
            vec![obs(sonnet.clone(), Some(80)), obs(terra.clone(), Some(80))];
        let port = Recording(RefCell::new(Vec::new()));
        let Derivation::Continue(_) = derive_next_step(
            &facts,
            &thala_testkit::builders::facts_git_for_test(&facts),
            &port,
        ) else {
            panic!("意外結束")
        };
        let asked = port.0.into_inner();
        assert_eq!(asked.len(), 1, "policy={policy}");
        let mut candidates = asked[0].clone();
        candidates.sort();
        let mut expected = vec![sonnet.clone(), terra.clone()];
        expected.sort();
        assert_eq!(candidates, expected, "policy={policy}");
    }
}
