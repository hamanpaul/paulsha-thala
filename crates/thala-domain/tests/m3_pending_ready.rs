use proptest::prelude::*;
use std::collections::{BTreeMap, BTreeSet};

use thala_domain::agent::{launch_recheck_for, SkillSupport};
use thala_domain::authorization::{
    AgentModel, ApiFallback, Authorization, IndependenceRequirement,
};
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerKind, Units};
use thala_domain::digest::Digest;
use thala_domain::ids::{AcceptanceCriterionId, BudgetId, JobId, ReservationId, Seq, StageId};
use thala_domain::job::{
    capacity_neutral_facts, dispatch_capacity_ok, launch_capacity_ok, ready_binding_eq,
    reconcile_pending_ready, stage_dispatch_holds, DispatchHoldReason, FailureClass, InputManifest,
    Job, JobIsolation, JobOutcome, JobRef, JobResult, JobResultBinding, JobState, RuntimeEnvelope,
    Shell, SlotUsage,
};
use thala_domain::next_step::{
    derive_next_step, Derivation, NextAction, NextStep, ReadyJob, WaitingCondition,
};
use thala_domain::persona::Persona;
use thala_domain::projection::{admit, next_step_view};
use thala_domain::resource::SubscriptionAvailability;
use thala_testkit::builders::{facts_git_for_test, reviewer_model, ClaimFactsBuilder};

fn model() -> AgentModel {
    AgentModel {
        harness: "codex".into(),
        model: "model".into(),
    }
}

fn auth() -> Authorization {
    Authorization {
        version: 1,
        allowed_agent_models: vec![model()],
        retry_limit: 3,
        adversarial_review_limit: 8,
        allowed_git_operations: BTreeSet::new(),
        api_fallback: ApiFallback::Forbidden,
        auto_adopt_judgment: BTreeMap::new(),
        independence: IndependenceRequirement::None,
        max_concurrent_jobs_global: 2,
        max_concurrent_jobs_per_subscription: 1,
        cancel_running_on_tighten: false,
        require_plan_review_on_risk: false,
        blocked_ask_after_secs: None,
        same_uid_opt_in: false,
        measurement_freeze: None,
        child_claim_allowance: None,
        expiry: None,
    }
}

fn manifest() -> InputManifest {
    InputManifest {
        skill_list_digest: Digest([1; 32]),
        required_skill_digests: BTreeSet::new(),
        seed_inputs: BTreeMap::new(),
        candidate_input: None,
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: None,
        child_inputs: BTreeMap::new(),
    }
}

fn ready(attempt: u32) -> ReadyJob {
    ReadyJob {
        stage: StageId::from("build"),
        persona: Persona::Builder,
        attempt,
        agent_model: model(),
        input: manifest(),
        stage_contract_digest: Digest([2; 32]),
        estimated_units: Units(1),
    }
}

fn ready_job(attempt: u32) -> Job {
    Job {
        r#ref: JobRef {
            job: JobId::from("job-build"),
            attempt,
        },
        claim: "claim-capacity".into(),
        stage: StageId::from("build"),
        persona: Persona::Builder,
        agent_model: model(),
        shell: Shell::Bash,
        stage_contract_digest: Digest([2; 32]),
        input: manifest(),
        reservation: ReservationId::from(format!("reservation-{attempt}")),
        generation: 0,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: true,
    }
}

fn launched_job(attempt: u32) -> Job {
    let mut job = ready_job(attempt);
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "runtime".into(),
        pid: 2,
        process_start_time: 3,
        process_group_id: 2,
        nonce: "n".into(),
    };
    job.state = JobState::Launched(envelope.clone());
    job.last_runtime_envelope = Some(envelope);
    job
}

fn m2_review_case() -> thala_domain::facts::ClaimFacts {
    let mut facts = ClaimFactsBuilder::scenario_a();
    facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-2"))
    });
    facts.budgets.push(
        Budget::new(
            BudgetId::from("m2-selection-golden-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
    );
    facts
}

fn m2_failed_review(
    mut facts: thala_domain::facts::ClaimFacts,
    failure: FailureClass,
) -> thala_domain::facts::ClaimFacts {
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("review"))
        .unwrap()
        .clone();
    let agent_model = reviewer_model();
    let input = InputManifest {
        skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
        required_skill_digests: stage.required_skill_digests.clone(),
        seed_inputs: BTreeMap::new(),
        candidate_input: Some(facts.candidates[0].id.clone()),
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: None,
        child_inputs: BTreeMap::new(),
    };
    let job_ref = JobRef {
        job: JobId::from("m2-selection-golden-failed-review"),
        attempt: 1,
    };
    let envelope = RuntimeEnvelope {
        runtime_instance_id: facts.current_runtime_instance_id.clone(),
        pid: 1,
        process_start_time: 1,
        process_group_id: 1,
        nonce: "m2-selection-golden".into(),
    };
    let job = Job {
        r#ref: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona: stage.persona,
        agent_model: agent_model.clone(),
        shell: Shell::Bash,
        stage_contract_digest: stage.contract_digest(),
        input: input.clone(),
        reservation: ReservationId::from("m2-selection-golden-reservation"),
        generation: 1,
        state: JobState::Terminal { collected: false },
        last_runtime_envelope: Some(envelope.clone()),
        current: true,
    };
    facts.pending_results.push(JobResult {
        binding: JobResultBinding {
            job: job_ref,
            stage_contract_digest: stage.contract_digest(),
            input_manifest_digest: input.digest(),
            runtime_instance_id: envelope.runtime_instance_id,
            resolved_agent_model: agent_model,
            actual_build: None,
        },
        outcome: JobOutcome::Failed(failure),
        used_skills: Vec::new(),
        result_seq: Seq(facts.observed_seq.0 + 1),
        terminal_exit: Some(1),
    });
    facts.jobs.push(job);
    facts
}

fn m2_selection_actions(facts: &thala_domain::facts::ClaimFacts) -> serde_json::Value {
    let git = facts_git_for_test(facts);
    let Derivation::Continue(step) =
        derive_next_step(facts, &git, &thala_domain::ports::DeterministicFallback)
    else {
        panic!("selection golden fixture unexpectedly closed the claim");
    };
    serde_json::to_value(step.actions()).unwrap()
}

#[test]
fn s7_5_non_gate_stage_selection_matches_feature_m3_core_m2_golden() {
    // Captured once by `git archive feature/m3-core` at c320feb, then running a
    // temporary `m2_golden_dump` integration test. This freezes complete actions
    // across selection, quota, per-subscription capacity, both recovery modes,
    // blocked output, and mixed outputs. For the mixed gate row, only the approved
    // Q-29 M3 delta replaces the M2 model with local_gate().
    const M2_REVIEW_READY: &str = r#"[{"ready_job":{"stage":"review","persona":"reviewer","attempt":1,"agent_model":{"harness":"claude","model":"haiku"},"input":{"skill_list_digest":"4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945","required_skill_digests":[],"seed_inputs":{},"candidate_input":"e9f204cb0790777af56134ffb56912a2abd1f4d4407bba2fda1ee110efa07d03","ship_candidate_input":null,"memory_bundle":null,"expected_build":"9d12a455f8d66db2848614ac05a531b90c11ac5c5806bc82402c8afe6b18fe12"},"stage_contract_digest":"905f7e7545a6be9d0d5acc6dfac4f112b242da24ee289e6083097f4744da3e8f","estimated_units":1}}]"#;
    let ready: serde_json::Value = serde_json::from_str(M2_REVIEW_READY).unwrap();
    let mut semantic_ready = ready.clone();
    semantic_ready[0]["ready_job"]["attempt"] = serde_json::json!(2);
    let mut reassigned_ready = semantic_ready.clone();
    reassigned_ready[0]["ready_job"]["agent_model"] = serde_json::json!({
        "harness": "claude",
        "model": "sonnet"
    });

    let mut multi_model = m2_review_case();
    multi_model.authorization.allowed_agent_models = vec![
        reviewer_model(),
        AgentModel {
            harness: "claude".into(),
            model: "sonnet".into(),
        },
    ];
    assert_eq!(m2_selection_actions(&multi_model), ready);

    let mut quota = m2_review_case();
    quota.resources.subscriptions = vec![SubscriptionAvailability {
        subscription: "review".into(),
        agent_model: reviewer_model(),
        weekly_remaining_pct: Some(80),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: Some(30),
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: None,
        five_hour_reset_unix: None,
        observed_unix: None,
        valid_until_unix: None,
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
    }];
    assert_eq!(
        m2_selection_actions(&quota),
        serde_json::json!([{"waiting":{"rate_limit_retry_after":{"subscription":"review","retry_after_secs":30}}}])
    );

    let mut subscription_capacity = m2_review_case();
    subscription_capacity.resources.subscriptions = vec![SubscriptionAvailability {
        subscription: "review".into(),
        agent_model: reviewer_model(),
        weekly_remaining_pct: Some(80),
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
    }];
    subscription_capacity
        .resources
        .running_jobs_per_subscription
        .insert("claude".into(), 1);
    assert_eq!(
        m2_selection_actions(&subscription_capacity),
        serde_json::json!([{"waiting":"agent_capacity"}])
    );

    let semantic = m2_failed_review(m2_review_case(), FailureClass::ContractViolation);
    assert_eq!(m2_selection_actions(&semantic), semantic_ready);

    let mut reassign = m2_failed_review(m2_review_case(), FailureClass::ModelUnavailable);
    reassign
        .authorization
        .allowed_agent_models
        .push(AgentModel {
            harness: "claude".into(),
            model: "sonnet".into(),
        });
    assert_eq!(m2_selection_actions(&reassign), reassigned_ready);

    let mut mixed = ClaimFactsBuilder::scenario_a();
    mixed.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-1"))
            && !evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-2"))
    });
    mixed.budgets.push(
        Budget::new(
            BudgetId::from("m2-selection-golden-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(mixed.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
    );
    let mut mixed_expected = serde_json::Value::Array(Vec::new());
    let mut gate_ready = ready[0].clone();
    gate_ready["ready_job"]["stage"] = serde_json::json!("unit-gate");
    gate_ready["ready_job"]["stage_contract_digest"] =
        serde_json::json!("d2d0f4c1d55f5a09188c68e883bf74e337ef2557414c9579f3862071a6a73dab");
    gate_ready["ready_job"]["agent_model"] =
        serde_json::to_value(AgentModel::local_gate()).unwrap();
    mixed_expected
        .as_array_mut()
        .unwrap()
        .extend([gate_ready, ready[0].clone()]);
    assert_eq!(m2_selection_actions(&mixed), mixed_expected);

    let mut blocked = m2_review_case();
    blocked.authorization.allowed_agent_models.clear();
    assert_eq!(
        m2_selection_actions(&blocked),
        serde_json::json!([{"blocked":{"reason":"no_eligible_agent_model"}}])
    );
}

#[test]
fn s7_2_stage_dispatch_holds_exit_evidence_basics() {
    let mut facts = ClaimFactsBuilder::new("claim-capacity").build();
    facts.current_runtime_instance_id = "runtime".into();
    facts.jobs.push(launched_job(1));
    assert_eq!(
        stage_dispatch_holds(&facts).get(&StageId::from("build")),
        Some(&DispatchHoldReason::ExitUnconfirmed(
            facts.jobs[0].r#ref.clone()
        ))
    );

    facts
        .exited_process_trees
        .insert(facts.jobs[0].r#ref.clone());
    assert!(stage_dispatch_holds(&facts).is_empty());
}

#[test]
fn s7_5_gate_launch_recheck_skips_model_discovery_and_quota() {
    let mut facts = ClaimFactsBuilder::development_m3().build();
    facts.authorization.allowed_agent_models.clear();
    facts.resources.subscriptions.clear();
    let skill_list_digest = match &facts
        .snapshots
        .get(&thala_domain::snapshot::SnapshotKind::SkillList)
        .unwrap()
        .body
    {
        thala_domain::snapshot::SnapshotBody::SkillList(list) => list.list_digest(),
        _ => unreachable!(),
    };

    let mut job = ready_job(1);
    job.stage = StageId::from("unit-gate");
    job.agent_model = AgentModel::local_gate();
    job.input.skill_list_digest = skill_list_digest;
    let recheck = launch_recheck_for(
        &job,
        &facts,
        true,
        true,
        SkillSupport::Unknown,
        JobIsolation::UidSeparated,
        false,
        true,
        100,
    );
    assert!(recheck.job_current);
    assert!(recheck.authorization_applies);
    assert!(recheck.agent_model_eligible);
    assert!(recheck.reservation_valid);
    assert!(recheck.pinned_snapshots_present);
    assert_eq!(recheck.may_launch(), Ok(()));

    let missing_materialization = launch_recheck_for(
        &job,
        &facts,
        true,
        false,
        SkillSupport::Unknown,
        JobIsolation::UidSeparated,
        true,
        true,
        100,
    );
    assert_eq!(
        missing_materialization.may_launch(),
        Err(vec![
            thala_domain::job::LaunchRefusal::PinnedSnapshotMissing
        ])
    );
}

#[test]
fn s7_5_launch_recheck_requires_open_claim_and_ready_state() {
    let mut facts = ClaimFactsBuilder::development_m3().build();
    let mut gate = ready_job(1);
    gate.stage = StageId::from("unit-gate");
    gate.agent_model = AgentModel::local_gate();

    facts.claim.closure = Some(thala_domain::closure::Closure::Reject {
        reason: thala_domain::ids::NonEmptyString::new("closed").unwrap(),
        decided_by: thala_domain::ids::DecisionId::from("closed-decision"),
    });
    let closed = launch_recheck_for(
        &gate,
        &facts,
        true,
        true,
        SkillSupport::Unknown,
        JobIsolation::UidSeparated,
        false,
        true,
        100,
    );
    assert!(closed.job_current);
    assert!(
        !closed.authorization_applies,
        "L1: a closed claim cannot launch"
    );
    assert!(
        closed.agent_model_eligible,
        "L7: gate ignores dispatch_enabled"
    );

    let mut terminalized = gate.clone();
    terminalized.state = JobState::Launched(RuntimeEnvelope {
        runtime_instance_id: "runtime".into(),
        pid: 4,
        process_start_time: 5,
        process_group_id: 4,
        nonce: "gate-nonce".into(),
    });
    let not_ready = launch_recheck_for(
        &terminalized,
        &facts,
        true,
        true,
        SkillSupport::Unknown,
        JobIsolation::UidSeparated,
        false,
        true,
        100,
    );
    assert!(!not_ready.job_current, "L14: only Ready rows can launch");
}

#[test]
fn s7_5_missing_quota_recheck_is_available_quota_unknown() {
    let mut facts = ClaimFactsBuilder::new("claim-missing-quota").build();
    facts.authorization.allowed_agent_models = vec![model()];
    facts.resources.subscriptions.clear();
    let mut job = ready_job(1);
    job.input.required_skill_digests.clear();

    let recheck = launch_recheck_for(
        &job,
        &facts,
        true,
        true,
        SkillSupport::Unknown,
        JobIsolation::UidSeparated,
        true,
        true,
        100,
    );
    assert!(recheck.agent_model_eligible);
    assert_eq!(recheck.may_launch(), Ok(()));
}

#[test]
fn s7_5_launch_recheck_blocks_other_launch_pending_ready_on_same_stage() {
    let mut facts = ClaimFactsBuilder::new("claim-launch-recheck-pending").build();
    let job = ready_job(1);
    facts.authorization.allowed_agent_models = vec![job.agent_model.clone()];

    let mut other = ready_job(1);
    other.r#ref.job = JobId::from("other-pending-job");
    other.current = false;
    let other_ref = other.r#ref.clone();
    facts.jobs.push(other);
    facts.launch_pending_jobs.insert(other_ref);

    let recheck = launch_recheck_for(
        &job,
        &facts,
        true,
        true,
        SkillSupport::Unknown,
        JobIsolation::UidSeparated,
        true,
        true,
        100,
    );
    assert!(!recheck.job_current);
    assert_eq!(
        recheck.may_launch(),
        Err(vec![thala_domain::job::LaunchRefusal::JobNotCurrent]),
        "same-stage launch_pending Ready is a hold even when it is non-current and has no higher attempt"
    );
}

#[test]
fn s7_2_stage_dispatch_holds_is_order_independent_and_ignores_decisions() {
    let mut facts = ClaimFactsBuilder::new("claim-capacity").build();
    facts.current_runtime_instance_id = "runtime".into();
    let first = launched_job(1);
    let mut second = launched_job(2);
    second.r#ref.job = JobId::from("aaa");
    facts.jobs = vec![first.clone(), second.clone()];

    let before = stage_dispatch_holds(&facts);
    facts.jobs.reverse();
    assert_eq!(stage_dispatch_holds(&facts), before);
    assert_eq!(
        before.get(&StageId::from("build")),
        Some(&DispatchHoldReason::ExitUnconfirmed(second.r#ref.clone()))
    );

    facts.decisions.push(thala_domain::decision::Decision {
        id: "blocked-resolved".into(),
        claim: Some(facts.claim.id.clone()),
        kind: thala_domain::decision::DecisionKind::BlockedResolved {
            reason_resolved: "operator decision is not process-exit evidence".into(),
        },
        seq: thala_domain::ids::Seq(1),
    });
    assert_eq!(stage_dispatch_holds(&facts), before);
}

proptest! {
    #[test]
    fn s7_2_stage_dispatch_holds_ignores_any_decision_sequence_property(
        permutation_keys in prop::collection::vec(any::<u8>(), 11),
        decision_tail in prop::collection::vec(0usize..11, 0..32),
    ) {
        use thala_domain::decision::{Decision, DecisionKind};

        let decision_kinds: Vec<DecisionKind> = [
            serde_json::json!({"final_approval":{"work_diff":"diff","spec_version":1,"source_candidate":"candidate"}}),
            serde_json::json!({"derived_approval":{"original":"old-decision","new_source":"candidate","resolution_diff":"d1d0f4c1d55f5a09188c68e883bf74e337ef2557414c9579f3862071a6a73dab","reviewer_evidence":"evidence","judgment":"judgment","authorization_version":1}}),
            serde_json::json!({"reject":{"reason":"rejected"}}),
            serde_json::json!({"spec_adopted":{"spec":{"spec_id":"spec","version":1},"derived_from":null}}),
            serde_json::json!({"plan_adopted":{"plan":"plan","revision":1,"plan_review":null}}),
            serde_json::json!({"authorization_changed":{"version":1}}),
            serde_json::json!({"child_claim_authorized":{"child":"child","name":"child-name"}}),
            serde_json::json!({"candidate_selected":{"selected":"candidate","considered":["candidate"],"selection_evidence":["evidence"],"spec_version":1}}),
            serde_json::json!({"candidate_not_retained":{"commit":"commit","job":{"job":"candidate-job","attempt":1},"reason":"not retained"}}),
            serde_json::json!({"blocked_resolved":{"reason_resolved":"resolved"}}),
            serde_json::json!({"finding_disposition_override":{"evidence":"evidence","finding":"finding","disposition":"repair"}}),
        ]
        .into_iter()
        .map(|wire| serde_json::from_value(wire).unwrap())
        .collect();
        prop_assert_eq!(decision_kinds.len(), 11);

        let mut bases = Vec::new();
        let mut launched_facts = ClaimFactsBuilder::new("claim-capacity-launched").build();
        launched_facts.current_runtime_instance_id = "runtime".into();
        launched_facts.jobs.push(launched_job(1));
        bases.push(launched_facts);

        for current in [true, false] {
            let mut pending_facts = ClaimFactsBuilder::new("claim-capacity-pending").build();
            let mut pending = ready_job(1);
            pending.current = current;
            let pending_ref = pending.r#ref.clone();
            pending_facts.jobs.push(pending);
            pending_facts.launch_pending_jobs.insert(pending_ref);
            bases.push(pending_facts);
        }

        let mut ordered_indices = (0..decision_kinds.len())
            .map(|index| (permutation_keys[index], index))
            .collect::<Vec<_>>();
        ordered_indices.sort();
        let ordered_indices = ordered_indices.into_iter().map(|(_, index)| index).collect::<Vec<_>>();

        for mut facts in bases {
            let expected = stage_dispatch_holds(&facts);
            let all_indices = ordered_indices.iter().copied().chain(decision_tail.iter().copied());
            facts.decisions = all_indices.enumerate().map(|(seq, kind_index)| {
                Decision {
                    id: format!("decision-{seq}").into(),
                    claim: Some(facts.claim.id.clone()),
                    kind: decision_kinds[kind_index].clone(),
                    seq: thala_domain::ids::Seq(seq as u64 + 1),
                }
            }).collect();
            prop_assert_eq!(stage_dispatch_holds(&facts), expected);
        }
    }
}

#[test]
fn m3_wp10_r12_reconciliation_leaves_at_most_one_current_attempt() {
    let mut facts = ClaimFactsBuilder::new("claim-capacity").build();
    facts.jobs = vec![ready_job(1), ready_job(2)];
    let actions = [NextAction::ReadyJob(ready(2))];

    let outcome = reconcile_pending_ready(&facts, &actions, &actions);

    assert_eq!(outcome.keep_pending.len(), 1);
    assert_eq!(outcome.supersede.len(), 1);
    assert_eq!(
        facts
            .jobs
            .iter()
            .filter(|job| job.current && !outcome.supersede.contains(&job.r#ref))
            .count(),
        1,
        "at most one current attempt of the same job may survive reconciliation"
    );
    assert!(outcome.dispatch.is_empty());
}

#[test]
fn s7_2_stage_dispatch_holds_table() {
    let mut facts = ClaimFactsBuilder::new("claim-capacity").build();
    facts.current_runtime_instance_id = "runtime".into();

    let mut same_instance = launched_job(1);
    same_instance.current = false;
    facts.jobs = vec![same_instance.clone()];
    assert!(stage_dispatch_holds(&facts).contains_key(&same_instance.stage));

    facts.jobs[0].state = JobState::Terminal { collected: false };
    assert!(stage_dispatch_holds(&facts).is_empty());

    let mut old_instance = launched_job(1);
    if let JobState::Launched(envelope) = &mut old_instance.state {
        envelope.runtime_instance_id = "old-runtime".into();
    }
    facts.jobs = vec![old_instance.clone()];
    assert!(stage_dispatch_holds(&facts).is_empty());

    facts
        .exited_process_trees
        .insert(old_instance.r#ref.clone());
    assert!(stage_dispatch_holds(&facts).is_empty());

    for current in [true, false] {
        let mut pending = ready_job(3);
        pending.current = current;
        let pending_ref = pending.r#ref.clone();
        facts.jobs = vec![pending];
        facts.exited_process_trees.clear();
        facts.launch_pending_jobs = BTreeSet::from([pending_ref.clone()]);
        assert_eq!(
            stage_dispatch_holds(&facts).get(&StageId::from("build")),
            Some(&DispatchHoldReason::ExitUnconfirmed(pending_ref)),
            "launch-pending Ready rows hold the stage regardless of current"
        );
    }
}

#[test]
fn s7_2_ready_launch_pending_holds_stage_until_exit_evidence() {
    let mut facts = ClaimFactsBuilder::new("claim-launch-pending").build();
    let pending = ready_job(1);
    facts.authorization.allowed_agent_models = vec![pending.agent_model.clone()];
    facts.authorization.allowed_agent_models = vec![pending.agent_model.clone()];
    let pending_ref = pending.r#ref.clone();
    let stage = pending.stage.clone();
    facts.jobs = vec![pending.clone()];
    facts.launch_pending_jobs.insert(pending_ref.clone());
    let actions = [NextAction::ReadyJob(ready(2))];

    assert_eq!(
        stage_dispatch_holds(&facts).get(&stage),
        Some(&DispatchHoldReason::ExitUnconfirmed(pending_ref.clone()))
    );
    let outcome = reconcile_pending_ready(&facts, &actions, &actions);
    assert_eq!(outcome.keep_pending, vec![pending_ref.clone()]);
    assert!(outcome.supersede.is_empty());
    assert!(outcome.dispatch.is_empty());
    assert!(outcome.held.is_empty());
    assert_eq!(
        outcome.effective_actions,
        vec![NextAction::ReadyJob(ready(1))]
    );
    assert!(launch_recheck_for(
        &pending,
        &facts,
        true,
        true,
        SkillSupport::Unknown,
        JobIsolation::UidSeparated,
        true,
        true,
        100,
    )
    .may_launch()
    .is_err());

    facts.exited_process_trees.insert(pending_ref.clone());
    assert_eq!(
        stage_dispatch_holds(&facts).get(&stage),
        Some(&DispatchHoldReason::ExitUnconfirmed(pending_ref.clone())),
        "a Ready launch-pending row is released only by clear_launch_pending"
    );
    facts.launch_pending_jobs.clear();
    assert!(stage_dispatch_holds(&facts).is_empty());

    facts.exited_process_trees.clear();
    facts.launch_pending_jobs.insert(pending_ref.clone());
    facts.jobs[0].state = JobState::Launched(RuntimeEnvelope {
        runtime_instance_id: facts.current_runtime_instance_id.clone(),
        pid: 9,
        process_start_time: 10,
        process_group_id: 9,
        nonce: "pending-nonce".into(),
    });
    assert_eq!(
        stage_dispatch_holds(&facts).get(&stage),
        Some(&DispatchHoldReason::ExitUnconfirmed(pending_ref.clone()))
    );
    facts.exited_process_trees.insert(pending_ref);
    assert!(stage_dispatch_holds(&facts).is_empty());
}

#[test]
fn s7_2_duplicate_stage_actions_never_create_multiple_dispatches() {
    let facts = ClaimFactsBuilder::new("claim-capacity").build();
    let first = NextAction::ReadyJob(ready(2));
    let mut conflicting = ready(3);
    conflicting.stage_contract_digest = Digest([9; 32]);
    let actions = [first.clone(), NextAction::ReadyJob(conflicting.clone())];

    let outcome = reconcile_pending_ready(&facts, &actions, &actions);
    assert!(outcome.dispatch.is_empty());
    assert_eq!(
        outcome.effective_actions,
        vec![NextAction::Blocked {
            reason: thala_domain::next_step::BlockedReason::NoLegalPath {
                diagnostics: vec![thala_domain::next_step::Diagnostic::ResourcePolicy(
                    "同一 stage 推導出兩個綁定不同的 job：build".into(),
                )],
            },
        }],
        "conflicting actions need a visible non-empty fail-closed outcome"
    );

    let duplicates = [first.clone(), first];
    let deduplicated = reconcile_pending_ready(&facts, &duplicates, &duplicates);
    assert_eq!(deduplicated.dispatch.len(), 1);
    assert_eq!(deduplicated.dispatch[0].stage, StageId::from("build"));
    let wire = serde_json::to_value(&deduplicated).unwrap();
    assert_eq!(wire["dispatch"].as_array().unwrap().len(), 1);
}

proptest! {
    #[test]
    fn s7_2_duplicate_stage_action_property_is_unique(
        first_attempt in 1u32..20,
        second_attempt in 1u32..20,
        conflicting_binding in any::<bool>(),
    ) {
        let facts = ClaimFactsBuilder::new("claim-capacity").build();
        let first = ready(first_attempt);
        let mut second = ready(second_attempt);
        if conflicting_binding {
            second.stage_contract_digest = Digest([99; 32]);
        }
        let actions = [NextAction::ReadyJob(first.clone()), NextAction::ReadyJob(second.clone())];
        let outcome = reconcile_pending_ready(&facts, &actions, &actions);
        let reversed_actions = [actions[1].clone(), actions[0].clone()];
        let reversed = reconcile_pending_ready(&facts, &reversed_actions, &reversed_actions);
        prop_assert_eq!(&outcome.effective_actions, &reversed.effective_actions);
        let ready_count = outcome.effective_actions.iter().filter(|action| {
            matches!(action, NextAction::ReadyJob(job) if job.stage == first.stage)
        }).count();
        prop_assert!(ready_count <= 1);
        prop_assert!(outcome.dispatch.iter().filter(|job| job.stage == first.stage).count() <= 1);
        if conflicting_binding {
            prop_assert!(!outcome.dispatch.iter().any(|job| job.stage == first.stage));
            prop_assert_eq!(ready_count, 0);
        } else {
            prop_assert_eq!(outcome.dispatch.iter().filter(|job| job.stage == first.stage).count(), 1);
        }
    }
}

#[test]
fn s7_2_effective_actions_are_the_admission_and_projection_step() {
    let mut facts = ClaimFactsBuilder::new("claim-capacity").build();
    let pending = ready_job(1);
    facts.jobs.push(pending.clone());
    let stale_ready = NextAction::ReadyJob(ready(2));
    let outcome = reconcile_pending_ready(
        &facts,
        std::slice::from_ref(&stale_ready),
        std::slice::from_ref(&stale_ready),
    );
    assert_eq!(
        outcome.effective_actions,
        vec![NextAction::ReadyJob(ready(1))]
    );

    let base = match thala_domain::next_step::derive_next_step(
        &facts,
        &facts_git_for_test(&facts),
        &thala_domain::ports::DeterministicFallback,
    ) {
        thala_domain::next_step::Derivation::Continue(step) => step,
        thala_domain::next_step::Derivation::Close(_) => panic!("claim is open"),
    };
    let effective = NextStep::new(
        outcome.effective_actions[0].clone(),
        outcome.effective_actions[1..].to_vec(),
        base.diagnostics.clone(),
        base.trace.clone(),
    );
    let view = next_step_view(&effective);
    assert_eq!(view.actions.len(), effective.actions().len());
    for action in effective.actions() {
        assert_eq!(admit(&effective, &Ok(Box::new(action.clone()))), Ok(()));
    }
    assert_eq!(
        admit(&effective, &Ok(Box::new(stale_ready.clone()))),
        Err(thala_domain::projection::AdmissionError::NotAdmitted)
    );

    let mut held_facts = ClaimFactsBuilder::new("claim-capacity").build();
    held_facts.current_runtime_instance_id = "runtime".into();
    let mut launched = launched_job(1);
    launched.stage = StageId::from("build");
    held_facts.jobs.push(launched.clone());
    let requested_ready = NextAction::ReadyJob(ready(2));
    let held = reconcile_pending_ready(
        &held_facts,
        std::slice::from_ref(&requested_ready),
        std::slice::from_ref(&requested_ready),
    );
    assert_eq!(
        held.effective_actions,
        vec![NextAction::Waiting(WaitingCondition::RunningJob(
            launched.r#ref.clone()
        ))]
    );
    let base = match thala_domain::next_step::derive_next_step(
        &held_facts,
        &facts_git_for_test(&held_facts),
        &thala_domain::ports::DeterministicFallback,
    ) {
        thala_domain::next_step::Derivation::Continue(step) => step,
        thala_domain::next_step::Derivation::Close(_) => panic!("claim is open"),
    };
    let effective_held = NextStep::new(
        held.effective_actions[0].clone(),
        held.effective_actions[1..].to_vec(),
        base.diagnostics.clone(),
        base.trace.clone(),
    );
    let held_view = next_step_view(&effective_held);
    assert_eq!(held_view.actions.len(), effective_held.actions().len());
    assert_eq!(
        admit(&effective_held, &Ok(Box::new(requested_ready))),
        Err(thala_domain::projection::AdmissionError::NotAdmitted)
    );
    for action in effective_held.actions() {
        assert_eq!(
            admit(&effective_held, &Ok(Box::new(action.clone()))),
            Ok(())
        );
    }
}

#[test]
fn s7_2_kept_ready_reservation_waits_while_stage_has_unconfirmed_process() {
    let mut facts = ClaimFactsBuilder::new("claim-capacity").build();
    facts.current_runtime_instance_id = "runtime".into();
    let mut launched = launched_job(1);
    launched.stage = StageId::from("build");
    facts.jobs.push(launched);
    let pending = ready_job(2);
    facts.jobs.push(pending.clone());
    let actions = [NextAction::ReadyJob(ready(3))];
    let outcome = reconcile_pending_ready(&facts, &actions, &actions);
    assert_eq!(outcome.keep_pending, vec![pending.r#ref.clone()]);
    assert!(outcome.supersede.is_empty());
    assert!(outcome.dispatch.is_empty());
    assert!(outcome.held.is_empty());
    assert_eq!(
        outcome.effective_actions,
        vec![NextAction::ReadyJob(ready(2))]
    );
}

#[test]
fn s7_2_pending_ready_waits_for_unconfirmed_older_attempt_before_launch() {
    let mut facts = ClaimFactsBuilder::new("claim-capacity").build();
    facts.current_runtime_instance_id = "runtime".into();
    let mut launched = launched_job(1);
    launched.current = false;
    let old_ref = launched.r#ref.clone();
    let pending = ready_job(2);
    facts.authorization.allowed_agent_models = vec![pending.agent_model.clone()];
    facts.jobs = vec![launched, pending.clone()];
    let requested = NextAction::ReadyJob(ready(3));

    let outcome = reconcile_pending_ready(
        &facts,
        std::slice::from_ref(&requested),
        std::slice::from_ref(&requested),
    );
    assert_eq!(outcome.keep_pending, vec![pending.r#ref.clone()]);
    assert!(
        outcome.supersede.is_empty(),
        "the reservation remains current"
    );
    assert!(outcome.dispatch.is_empty());
    assert!(outcome.held.is_empty());
    assert_eq!(
        outcome.effective_actions,
        vec![NextAction::ReadyJob(ready(2))]
    );

    let usage = SlotUsage {
        pending_ready_global: 0,
        pending_ready_per_subscription: BTreeMap::new(),
        launched_global: 1,
        launched_per_subscription: BTreeMap::from([("codex".into(), 1)]),
        live_worktrees: 0,
        reserved_worktrees: 0,
        ..Default::default()
    };
    let mut available_capacity = auth();
    available_capacity.max_concurrent_jobs_per_subscription = 2;
    assert!(launch_capacity_ok(
        &usage,
        &pending,
        true,
        true,
        &available_capacity,
        2
    ));
    assert!(launch_recheck_for(
        &pending,
        &facts,
        true,
        true,
        SkillSupport::Unknown,
        JobIsolation::UidSeparated,
        true,
        true,
        100,
    )
    .may_launch()
    .is_err());

    facts.exited_process_trees.insert(old_ref);
    let after_exit = reconcile_pending_ready(
        &facts,
        std::slice::from_ref(&requested),
        std::slice::from_ref(&requested),
    );
    assert!(after_exit.held.is_empty());
    assert_eq!(
        after_exit.effective_actions,
        vec![NextAction::ReadyJob(ready(2))]
    );
    assert_eq!(
        launch_recheck_for(
            &pending,
            &facts,
            true,
            true,
            SkillSupport::Unknown,
            JobIsolation::UidSeparated,
            true,
            true,
            100,
        )
        .may_launch(),
        Ok(())
    );
}

#[test]
fn s7_2_actual_binding_change_supersedes_pending_ready() {
    let mut facts = ClaimFactsBuilder::new("claim-capacity").build();
    let pending = ready_job(1);
    facts.jobs.push(pending.clone());
    let mut live_choice = ready(2);
    live_choice.agent_model = AgentModel {
        harness: "claude".into(),
        model: "reviewer".into(),
    };
    let reserved_binding = ready(8);

    let outcome = reconcile_pending_ready(
        &facts,
        &[NextAction::ReadyJob(live_choice.clone())],
        &[NextAction::ReadyJob(reserved_binding)],
    );

    assert!(outcome.keep_pending.is_empty());
    assert_eq!(outcome.supersede, vec![pending.r#ref.clone()]);
    assert_eq!(outcome.dispatch, vec![live_choice.clone()]);
    assert_eq!(
        outcome.effective_actions,
        vec![NextAction::ReadyJob(live_choice)],
        "actual derivation determines the replacement binding"
    );
}

#[test]
fn s7_2_dispatch_and_launch_capacity_tables() {
    let usage = SlotUsage {
        pending_ready_global: 1,
        pending_ready_per_subscription: BTreeMap::from([("codex".into(), 1)]),
        launched_global: 0,
        launched_per_subscription: BTreeMap::new(),
        live_worktrees: 0,
        reserved_worktrees: 0,
        ..Default::default()
    };
    assert!(!dispatch_capacity_ok(
        &usage,
        Some("codex"),
        true,
        &auth(),
        2
    ));
    assert!(dispatch_capacity_ok(&usage, None, true, &auth(), 2));

    let job = ready_job(1);
    assert!(launch_capacity_ok(&usage, &job, true, false, &auth(), 2));
    let mut full = usage.clone();
    full.launched_global = 2;
    assert!(!launch_capacity_ok(&full, &job, true, false, &auth(), 2));
}

#[test]
fn s7_2_dispatch_capacity_ok_table() {
    let mut usage = SlotUsage {
        pending_ready_global: 1,
        pending_ready_per_subscription: BTreeMap::from([("codex".into(), 1)]),
        launched_global: 0,
        launched_per_subscription: BTreeMap::new(),
        live_worktrees: 0,
        reserved_worktrees: 0,
        ..Default::default()
    };
    assert!(!dispatch_capacity_ok(
        &usage,
        Some("codex"),
        true,
        &auth(),
        2
    ));
    assert!(dispatch_capacity_ok(&usage, None, true, &auth(), 2));

    usage.launched_global = 1;
    assert!(!dispatch_capacity_ok(&usage, None, false, &auth(), 2));
    usage.launched_global = 0;
    usage.pending_ready_per_subscription.clear();
    usage.live_worktrees = 2;
    assert!(!dispatch_capacity_ok(&usage, None, true, &auth(), 2));
}

#[test]
fn s7_2_launch_capacity_ok_table() {
    let usage = SlotUsage {
        pending_ready_global: 5,
        pending_ready_per_subscription: BTreeMap::from([("codex".into(), 9)]),
        launched_global: 1,
        launched_per_subscription: BTreeMap::new(),
        live_worktrees: 0,
        reserved_worktrees: 0,
        ..Default::default()
    };
    assert!(launch_capacity_ok(
        &usage,
        &ready_job(1),
        true,
        false,
        &auth(),
        2
    ));
    let mut subscription_full = usage.clone();
    subscription_full
        .launched_per_subscription
        .insert("codex".into(), 1);
    assert!(!launch_capacity_ok(
        &subscription_full,
        &ready_job(1),
        true,
        false,
        &auth(),
        2
    ));

    let mut worktree_full = usage.clone();
    worktree_full.live_worktrees = 1;
    assert!(!launch_capacity_ok(
        &worktree_full,
        &ready_job(1),
        true,
        false,
        &auth(),
        1
    ));
    assert!(launch_capacity_ok(
        &worktree_full,
        &ready_job(1),
        false,
        false,
        &auth(),
        1,
    ));

    let mut gate = ready_job(1);
    gate.agent_model = AgentModel::local_gate();
    assert!(launch_capacity_ok(&usage, &gate, false, false, &auth(), 2));
    let mut full_global = usage;
    full_global.launched_global = 2;
    assert!(!launch_capacity_ok(
        &full_global,
        &gate,
        false,
        true,
        &auth(),
        2
    ));
}

#[test]
fn s7_2_capacity_wait_never_supersedes_valid_pending_ready() {
    let mut facts = ClaimFactsBuilder::new("claim-capacity").build();
    facts.jobs.push(ready_job(1));
    let actions = [NextAction::Waiting(WaitingCondition::AgentCapacity)];
    let binding_actions = [NextAction::ReadyJob(ready(2))];

    let outcome = reconcile_pending_ready(&facts, &actions, &binding_actions);
    assert_eq!(outcome.keep_pending, vec![facts.jobs[0].r#ref.clone()]);
    assert!(outcome.supersede.is_empty());
    assert!(outcome.dispatch.is_empty());
    assert_eq!(outcome.effective_actions, actions);
}

#[test]
fn s7_2_reconcile_prefers_actual_binding_and_rewrites_only_attempt() {
    let mut facts = ClaimFactsBuilder::new("claim-capacity").build();
    let pending = ready_job(1);
    facts.jobs.push(pending.clone());

    let mut actual = ready(7);
    actual.estimated_units = Units(7);
    let mut binding_only = ready(9);
    binding_only.agent_model.model = "different-binding".into();
    binding_only.estimated_units = Units(99);
    let outcome = reconcile_pending_ready(
        &facts,
        &[NextAction::ReadyJob(actual.clone())],
        &[NextAction::ReadyJob(binding_only)],
    );
    let mut expected_actual = actual;
    expected_actual.attempt = pending.r#ref.attempt;
    assert_eq!(outcome.keep_pending, vec![pending.r#ref.clone()]);
    assert!(outcome.supersede.is_empty());
    assert_eq!(
        outcome.effective_actions,
        vec![NextAction::ReadyJob(expected_actual)]
    );

    let waiting = [NextAction::Waiting(WaitingCondition::AgentCapacity)];
    let mut neutral_binding = ready(9);
    neutral_binding.estimated_units = Units(99);
    let outcome =
        reconcile_pending_ready(&facts, &waiting, &[NextAction::ReadyJob(neutral_binding)]);
    assert_eq!(outcome.keep_pending, vec![pending.r#ref.clone()]);
    assert_eq!(outcome.effective_actions, waiting);

    let mut conflicting = ready(8);
    conflicting.agent_model.model = "conflicting-actual-binding".into();
    let conflict = reconcile_pending_ready(
        &facts,
        &[
            NextAction::ReadyJob(ready(7)),
            NextAction::ReadyJob(conflicting),
        ],
        &[NextAction::ReadyJob(ready(9))],
    );
    assert!(conflict.keep_pending.is_empty());
    assert_eq!(conflict.supersede, vec![pending.r#ref.clone()]);
    assert!(conflict.dispatch.is_empty());
    assert!(matches!(
        conflict.effective_actions.as_slice(),
        [NextAction::Blocked { .. }]
    ));

    let neutral_first = ready(7);
    let mut neutral_second = neutral_first.clone();
    neutral_second.agent_model.model = "neutral-second-binding".into();
    let conflicting_neutral = reconcile_pending_ready(
        &facts,
        &waiting,
        &[
            NextAction::ReadyJob(neutral_first),
            NextAction::ReadyJob(neutral_second),
        ],
    );
    assert!(conflicting_neutral.keep_pending.is_empty());
    assert_eq!(conflicting_neutral.supersede, vec![pending.r#ref]);
    assert!(conflicting_neutral.dispatch.is_empty());
    assert_eq!(
        conflicting_neutral.effective_actions, waiting,
        "two binding-different neutral ReadyJobs leave no safe candidate"
    );
}

fn derived_actions(facts: &thala_domain::facts::ClaimFacts) -> Vec<NextAction> {
    match thala_domain::next_step::derive_next_step(
        facts,
        &facts_git_for_test(facts),
        &thala_domain::ports::DeterministicFallback,
    ) {
        thala_domain::next_step::Derivation::Continue(step) => step.actions().to_vec(),
        thala_domain::next_step::Derivation::Close(closure) => {
            panic!("claim unexpectedly closed: {closure:?}")
        }
    }
}

fn pending_ready_facts() -> (thala_domain::facts::ClaimFacts, ReadyJob) {
    use thala_domain::budget::{
        ledger_apply, Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind,
    };
    use thala_domain::ids::{BudgetId, LedgerEntryId, ReservationId, Seq};

    let mut facts = ClaimFactsBuilder::development_m3().build();
    facts.authorization.allowed_agent_models = vec![model()];
    facts.resources.running_jobs_global = 0;
    facts.resources.running_jobs_per_subscription.clear();
    facts.resources.workspace_capacity = 8;
    let budget_id = BudgetId::from("pending-ready-budget");
    facts
        .budgets
        .retain(|budget| budget.scope != BudgetScope::Claim);
    let budget = Budget::new(
        budget_id.clone(),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(1),
    )
    .unwrap();
    facts.budgets.push(budget.clone());
    facts.resources.api_budget_remaining = Units(100);
    let available = thala_domain::resource::SubscriptionAvailability {
        subscription: "codex".into(),
        agent_model: model(),
        weekly_remaining_pct: Some(80),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: None,
        five_hour_reset_unix: None,
        observed_unix: Some(100),
        valid_until_unix: None,
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
    };
    facts.resources.subscriptions = vec![available];

    let initial_ready = derived_actions(&facts)
        .into_iter()
        .find_map(|action| match action {
            NextAction::ReadyJob(ready) if ready.agent_model == model() => Some(ready),
            _ => None,
        })
        .expect("development facts should derive a harness ReadyJob");
    assert_eq!(initial_ready.estimated_units, Units(1));

    let job_ref = JobRef {
        job: JobId::from("pending-ready-existing"),
        attempt: initial_ready.attempt,
    };
    let reservation = ReservationId::from("pending-ready-reservation");
    facts.jobs.push(Job {
        r#ref: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: initial_ready.stage.clone(),
        persona: initial_ready.persona,
        agent_model: initial_ready.agent_model.clone(),
        shell: Shell::Bash,
        stage_contract_digest: initial_ready.stage_contract_digest,
        input: initial_ready.input.clone(),
        reservation: reservation.clone(),
        generation: 0,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: true,
    });
    for (offset, kind) in [(1, LedgerKind::Estimate), (2, LedgerKind::Reserve)] {
        let entry = LedgerEntry {
            id: LedgerEntryId::from(format!("pending-ready-ledger-{offset}")),
            budget: budget_id.clone(),
            reservation: reservation.clone(),
            kind,
            amount: initial_ready.estimated_units,
            job: None,
            settlement_key: None,
            seq: Seq(facts.observed_seq.0 + offset),
        };
        ledger_apply(&budget, &facts.ledger, &entry)
            .expect("Estimate -> Reserve must be a valid pending reservation chain");
        facts.ledger.push(entry);
    }
    (facts, initial_ready)
}

#[test]
fn s7_2_pending_ready_reservation_survives_rate_limit_and_five_hour_races() {
    let (base_facts, expected_ready) = pending_ready_facts();
    for resource_race in ["rate_limited", "five_hour"] {
        let mut facts = base_facts.clone();
        facts.budgets[0].limit = Units(10);
        assert!(
            derived_actions(&facts).iter().any(|action| matches!(
                action,
                NextAction::ReadyJob(ready) if ready.stage == expected_ready.stage
            )),
            "{resource_race}: budget must permit a Ready before the quota failure is injected"
        );
        match resource_race {
            "rate_limited" => {
                facts.resources.subscriptions[0].rate_limited_retry_after_secs = Some(30);
            }
            "five_hour" => {
                facts.resources.subscriptions[0].five_hour_exhausted = true;
                facts.resources.subscriptions[0].five_hour_reset_unix = Some(500);
            }
            _ => unreachable!(),
        }

        let actions = derived_actions(&facts);
        assert!(
            actions.iter().all(|action| !matches!(
                action,
                NextAction::ReadyJob(ready) if ready.stage == expected_ready.stage
            )),
            "{resource_race}: new dispatch must not pass current budget or quota admission"
        );
        let binding_actions = derived_actions(&capacity_neutral_facts(&facts));
        assert!(binding_actions.iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(ready) if ready.stage == expected_ready.stage
                && ready.agent_model == expected_ready.agent_model
        )), "{resource_race}: binding derivation must ignore the existing reservation's temporary resource refusal");
        let outcome = reconcile_pending_ready(&facts, &actions, &binding_actions);
        assert_eq!(
            outcome.keep_pending,
            vec![facts.jobs[0].r#ref.clone()],
            "{resource_race}"
        );
        assert!(outcome.supersede.is_empty(), "{resource_race}");
        assert!(
            outcome
                .dispatch
                .iter()
                .all(|ready| ready.stage != expected_ready.stage),
            "{resource_race}"
        );

        assert!(
            actions.iter().any(|action| matches!(
                (resource_race, action),
                (
                    "rate_limited",
                    NextAction::Waiting(WaitingCondition::RateLimitRetryAfter {
                        retry_after_secs: Some(30),
                        ..
                    }),
                ) | (
                    "five_hour",
                    NextAction::Blocked {
                        reason: thala_domain::next_step::BlockedReason::NoEligibleAgentModel,
                    },
                )
            )),
            "{resource_race}: quota refusal must be the concrete wait reason: {actions:?}"
        );
        assert!(
            !launch_recheck_for(
                &facts.jobs[0],
                &facts,
                true,
                true,
                SkillSupport::Unknown,
                JobIsolation::UidSeparated,
                true,
                true,
                100,
            )
            .agent_model_eligible,
            "{resource_race}: launch recheck must reject the still-unavailable subscription"
        );

        facts.resources.subscriptions[0].rate_limited_retry_after_secs = None;
        facts.resources.subscriptions[0].five_hour_exhausted = false;
        facts.resources.subscriptions[0].five_hour_reset_unix = None;
        facts.resources.subscriptions[0].valid_until_unix = None;
        let recovered_actions = derived_actions(&facts);
        let recovered_binding = derived_actions(&capacity_neutral_facts(&facts));
        let recovered = reconcile_pending_ready(&facts, &recovered_actions, &recovered_binding);
        assert_eq!(recovered.keep_pending, vec![facts.jobs[0].r#ref.clone()]);
        assert!(recovered.supersede.is_empty());
        assert!(recovered
            .dispatch
            .iter()
            .all(|ready| ready.stage != expected_ready.stage));
        assert!(recovered.effective_actions.iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(ready)
                if ready.stage == expected_ready.stage && ready.attempt == expected_ready.attempt
        )), "{resource_race}: recovery must retain the original pending Ready binding");
        assert_eq!(
            facts
                .ledger
                .iter()
                .filter(|entry| entry.kind == LedgerKind::Reserve)
                .count(),
            1,
            "{resource_race}: recovery keeps the original reservation"
        );
    }
}

#[test]
fn s7_2_f_a4_actual_alternate_binding_supersedes_pending_ready() {
    let (mut facts, _) = pending_ready_facts();
    let original = facts.jobs[0].clone();
    let alternate = AgentModel {
        harness: "codex".into(),
        model: "backup".into(),
    };
    facts.authorization.allowed_agent_models = vec![model(), alternate.clone()];
    facts.resources.subscriptions = vec![
        thala_domain::resource::SubscriptionAvailability {
            weekly_remaining_pct: Some(5),
            valid_until_unix: Some(500),
            ..facts.resources.subscriptions[0].clone()
        },
        thala_domain::resource::SubscriptionAvailability {
            subscription: "codex-backup".into(),
            agent_model: alternate.clone(),
            weekly_remaining_pct: Some(80),
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: None,
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: None,
            five_hour_reset_unix: None,
            observed_unix: Some(100),
            valid_until_unix: None,
            weekly_observed_unix: None,
            five_hour_observed_unix: None,
        },
    ];
    let actions = derived_actions(&facts);
    let replacement = actions.iter().find_map(|action| match action {
        NextAction::ReadyJob(ready) if ready.stage == original.stage => Some(ready.clone()),
        _ => None,
    });
    assert_eq!(
        replacement.as_ref().map(|ready| &ready.agent_model),
        Some(&alternate)
    );

    let binding_actions = derived_actions(&capacity_neutral_facts(&facts));
    let outcome = reconcile_pending_ready(&facts, &actions, &binding_actions);
    assert_eq!(outcome.supersede, vec![original.r#ref]);
    assert!(outcome.keep_pending.is_empty());
    assert_eq!(outcome.dispatch, vec![replacement.unwrap()]);
}

#[test]
fn s7_2_credential_or_cli_loss_supersedes_without_replacement() {
    let (base, expected_ready) = pending_ready_facts();
    for lose_cli in [false, true] {
        let mut facts = base.clone();
        let availability = &mut facts.resources.subscriptions[0];
        if lose_cli {
            availability.cli_present = false;
        } else {
            availability.credential_ok = false;
        }
        let actions = derived_actions(&facts);
        let binding_actions = derived_actions(&capacity_neutral_facts(&facts));
        let outcome = reconcile_pending_ready(&facts, &actions, &binding_actions);
        assert_eq!(outcome.supersede, vec![facts.jobs[0].r#ref.clone()]);
        assert!(outcome.keep_pending.is_empty());
        assert!(outcome
            .dispatch
            .iter()
            .all(|ready| ready.stage != expected_ready.stage));
    }
}

#[test]
fn s7_2_effective_step_only_rewrites_pending_attempts() {
    let mut facts = ClaimFactsBuilder::new("claim-capacity").build();
    facts.jobs.push(ready_job(1));
    let actions = [NextAction::ReadyJob(ready(2))];
    let outcome = reconcile_pending_ready(&facts, &actions, &actions);
    assert_eq!(outcome.keep_pending, vec![facts.jobs[0].r#ref.clone()]);
    assert_eq!(
        outcome.effective_actions,
        vec![NextAction::ReadyJob(ready(1))]
    );
    assert!(outcome.supersede.is_empty());
}

proptest! {
    #[test]
    fn s7_2_reconcile_pending_ready_never_two_current_ready_per_stage(
        build_ready_count in 0usize..5,
        review_ready_count in 0usize..5,
        capacity_wait in any::<bool>(),
        binding_matches in any::<bool>(),
        actions_binding_matches in any::<bool>(),
        hold_build in any::<bool>(),
        hold_review in any::<bool>(),
        launch_pending_build in any::<bool>(),
        launch_pending_review in any::<bool>(),
    ) {
        let mut facts = ClaimFactsBuilder::new("claim-capacity").build();
        facts.current_runtime_instance_id = "runtime".into();
        for (stage, count) in [
            (StageId::from("build"), build_ready_count),
            (StageId::from("review"), review_ready_count),
        ] {
            for attempt in 1..=count {
                let mut job = ready_job(attempt as u32);
                job.r#ref.job = JobId::from(format!("job-{stage}-{attempt}"));
                job.stage = stage.clone();
                if stage == StageId::from("review") {
                    job.persona = Persona::Reviewer;
                }
                facts.jobs.push(job);
            }
        }
        for (stage, hold) in [
            (StageId::from("build"), hold_build),
            (StageId::from("review"), hold_review),
        ] {
            if hold {
                let mut launched = launched_job(1);
                launched.r#ref.job = JobId::from(format!("launched-{stage}"));
                launched.stage = stage;
                facts.jobs.push(launched);
            }
        }
        for (stage, launch_pending, count) in [
            (StageId::from("build"), launch_pending_build, build_ready_count),
            (StageId::from("review"), launch_pending_review, review_ready_count),
        ] {
            if launch_pending && count > 0 {
                let pending_ref = facts.jobs.iter()
                    .find(|job| job.stage == stage && job.state == JobState::Ready)
                    .unwrap()
                    .r#ref
                    .clone();
                facts.launch_pending_jobs.insert(pending_ref);
            }
        }
        let stages = [StageId::from("build"), StageId::from("review")];
        let actions = if capacity_wait {
            vec![NextAction::Waiting(WaitingCondition::AgentCapacity)]
        } else {
            stages
                .iter()
                .map(|stage| {
                    let mut ready = ready(88);
                    ready.stage = stage.clone();
                    if stage == &StageId::from("review") {
                        ready.persona = Persona::Reviewer;
                    }
                    if !actions_binding_matches {
                        ready.stage_contract_digest = Digest([88; 32]);
                    }
                    NextAction::ReadyJob(ready)
                })
                .collect()
        };
        let binding_actions = stages
            .iter()
            .map(|stage| {
                let mut binding = ready(77);
                binding.stage = stage.clone();
                if stage == &StageId::from("review") {
                    binding.persona = Persona::Reviewer;
                }
                if !binding_matches {
                    binding.stage_contract_digest = Digest([99; 32]);
                }
                NextAction::ReadyJob(binding)
            })
            .collect::<Vec<_>>();

        let outcome = reconcile_pending_ready(&facts, &actions, &binding_actions);
        prop_assert_eq!(outcome.keep_pending.len() + outcome.supersede.len(), build_ready_count + review_ready_count);
        for keep in &outcome.keep_pending {
            prop_assert!(!outcome.supersede.contains(keep));
        }

        let mut resulting_ready_by_stage = BTreeMap::<StageId, usize>::new();
        for job in facts.jobs.iter().filter(|job| {
            job.current && job.state == JobState::Ready && !outcome.supersede.contains(&job.r#ref)
        }) {
            *resulting_ready_by_stage.entry(job.stage.clone()).or_default() += 1;
        }
        for dispatch in &outcome.dispatch {
            *resulting_ready_by_stage.entry(dispatch.stage.clone()).or_default() += 1;
        }
        prop_assert!(resulting_ready_by_stage.values().all(|count| *count <= 1));
        let dispatch_stages = outcome.dispatch.iter().map(|ready| ready.stage.clone()).collect::<BTreeSet<_>>();
        let pending_stages = outcome.keep_pending.iter().filter_map(|job_ref| {
            facts.jobs.iter().find(|job| &job.r#ref == job_ref).map(|job| job.stage.clone())
        }).collect::<BTreeSet<_>>();
        let held_stages = outcome.held.iter().map(|(stage, _)| stage.clone()).collect::<BTreeSet<_>>();
        let selected_binding_matches = if capacity_wait { binding_matches } else { actions_binding_matches };
        prop_assert!(dispatch_stages.is_disjoint(&pending_stages));
        prop_assert!(dispatch_stages.is_disjoint(&held_stages));
        prop_assert!(pending_stages.is_disjoint(&held_stages));
        prop_assert!(outcome.dispatch.iter().all(|dispatch| !outcome.held.iter().any(|(stage, _)| stage == &dispatch.stage)));
        for stage in &stages {
            let dispatched = outcome.dispatch.iter().any(|ready| &ready.stage == stage);
            let pending_count = facts.jobs.iter().filter(|job| {
                job.current && job.state == JobState::Ready && &job.stage == stage
            }).count();
            let kept = facts.jobs.iter().any(|job| {
                job.current && job.state == JobState::Ready && &job.stage == stage
                    && outcome.keep_pending.contains(&job.r#ref)
            });
            let held = outcome.held.iter().any(|(held_stage, _)| held_stage == stage);
            prop_assert!(!(dispatched && kept));
            prop_assert!(!dispatched || !held);
            if !capacity_wait && !held && (!selected_binding_matches || pending_count == 0) {
                prop_assert!(dispatched, "supersede must permit the new stage dispatch");
            }
            if !held && selected_binding_matches && pending_count > 0 {
                prop_assert!(kept, "matching reservation must be retained");
                prop_assert!(!dispatched);
            }
        }
    }

    #[test]
    fn s7_2_capacity_wait_never_supersedes_valid_pending_ready_property(
        attempt in 1u32..20,
        estimate in 0u64..1000,
        binding_change in 0u8..4,
    ) {
        let mut facts = ClaimFactsBuilder::new("claim-capacity").build();
        let mut pending = ready_job(attempt);
        pending.reservation = ReservationId::from(format!("reservation-{attempt}"));
        facts.jobs.push(pending.clone());
        let mut binding = ready(attempt + 1);
        binding.estimated_units = Units(estimate);
        match binding_change {
            0 => {}
            1 => {
                binding.agent_model = AgentModel {
                    harness: "claude".into(),
                    model: "reviewer".into(),
                };
            }
            2 => {
                binding.input.seed_inputs.insert(
                    "changed-seed".into(),
                    Digest([binding_change; 32]),
                );
            }
            3 => binding.stage_contract_digest = Digest([binding_change; 32]),
            _ => unreachable!(),
        }
        let same_binding = binding_change == 0;

        let capacity = reconcile_pending_ready(
            &facts,
            &[NextAction::Waiting(WaitingCondition::AgentCapacity)],
            &[NextAction::ReadyJob(binding.clone())],
        );
        let ready = reconcile_pending_ready(
            &facts,
            &[NextAction::ReadyJob(binding.clone())],
            &[NextAction::ReadyJob(binding)],
        );
        if same_binding {
            prop_assert_eq!(&capacity.keep_pending, &vec![pending.r#ref.clone()]);
            prop_assert!(capacity.supersede.is_empty());
        } else {
            prop_assert!(capacity.keep_pending.is_empty());
            prop_assert_eq!(&capacity.supersede, &vec![pending.r#ref.clone()]);
        }
        prop_assert_eq!(&capacity.keep_pending, &ready.keep_pending);
        prop_assert_eq!(&capacity.supersede, &ready.supersede);
        prop_assert!(capacity.dispatch.is_empty());
        prop_assert_eq!(capacity.effective_actions, vec![NextAction::Waiting(WaitingCondition::AgentCapacity)]);
    }

    #[test]
    fn s7_2_dispatch_capacity_cross_product_property(
        pending_global in 0u32..4,
        pending_subscription in 0u32..4,
        launched_global in 0u32..4,
        launched_subscription in 0u32..4,
        live_worktrees in 0u32..4,
        reserved_worktrees in 0u32..4,
        use_harness in any::<bool>(),
        needs_worktree in any::<bool>(),
        max_global in 0u32..8,
        max_subscription in 0u32..8,
        worktree_capacity in 0u32..8,
    ) {
        let usage = SlotUsage {
            pending_ready_global: pending_global,
            pending_ready_per_subscription: BTreeMap::from([("codex".into(), pending_subscription)]),
            launched_global,
            launched_per_subscription: BTreeMap::from([("codex".into(), launched_subscription)]),
            live_worktrees,
            reserved_worktrees,
            ..Default::default()
        };
        let mut authorization = auth();
        authorization.max_concurrent_jobs_global = max_global;
        authorization.max_concurrent_jobs_per_subscription = max_subscription;
        let harness = use_harness.then_some("codex");
        let expected = pending_global.saturating_add(launched_global).saturating_add(1)
            <= max_global
            && (harness.is_none()
                || pending_subscription
                    .saturating_add(launched_subscription)
                    .saturating_add(1)
                    <= max_subscription)
            && (!needs_worktree
                || live_worktrees
                    .saturating_add(reserved_worktrees)
                    .saturating_add(1)
                    <= worktree_capacity);
        prop_assert_eq!(
            dispatch_capacity_ok(&usage, harness, needs_worktree, &authorization, worktree_capacity),
            expected
        );
    }

    #[test]
    fn s7_2_launch_capacity_cross_product_property(
        launched_global in 0u32..4,
        launched_subscription in 0u32..4,
        live_worktrees in 0u32..4,
        reserved_worktrees in 0u32..4,
        local_gate in any::<bool>(),
        needs_worktree in any::<bool>(),
        own_worktree_created in any::<bool>(),
        max_global in 0u32..8,
        max_subscription in 0u32..8,
        worktree_capacity in 0u32..8,
    ) {
        let usage = SlotUsage {
            pending_ready_global: 0,
            pending_ready_per_subscription: BTreeMap::new(),
            launched_global,
            launched_per_subscription: BTreeMap::from([("codex".into(), launched_subscription)]),
            live_worktrees,
            reserved_worktrees,
            ..Default::default()
        };
        let mut authorization = auth();
        authorization.max_concurrent_jobs_global = max_global;
        authorization.max_concurrent_jobs_per_subscription = max_subscription;
        let mut job = ready_job(1);
        if local_gate {
            job.agent_model = AgentModel::local_gate();
        }
        let expected = launched_global.saturating_add(1) <= max_global
            && (local_gate || launched_subscription.saturating_add(1) <= max_subscription)
            && (!needs_worktree
                || own_worktree_created
                || live_worktrees.saturating_add(1) <= worktree_capacity);
        prop_assert_eq!(
            launch_capacity_ok(&usage, &job, needs_worktree, own_worktree_created, &authorization, worktree_capacity),
            expected
        );
    }

    #[test]
    fn s7_2_effective_step_only_rewrites_pending_attempts_property(
        attempt in 1u32..20,
        estimate in 0u64..1000,
        hold_other_stage in any::<bool>(),
    ) {
        let mut facts = ClaimFactsBuilder::new("claim-capacity").build();
        facts.current_runtime_instance_id = "runtime".into();
        let pending = ready_job(attempt);
        facts.jobs.push(pending.clone());

        let mut binding = ready(attempt + 10);
        binding.estimated_units = Units(estimate);
        let mut actions = vec![NextAction::ReadyJob(binding.clone())];
        let mut neutral_binding = binding.clone();
        neutral_binding.agent_model = AgentModel {
            harness: "claude".into(),
            model: "neutral-reselection".into(),
        };
        neutral_binding.estimated_units = Units(estimate.saturating_add(1));
        neutral_binding
            .input
            .seed_inputs
            .insert("neutral-binding".into(), Digest([3; 32]));
        let mut binding_actions = vec![NextAction::ReadyJob(neutral_binding)];
        let held_ref = if hold_other_stage {
            let mut launched = launched_job(1);
            launched.stage = StageId::from("review");
            launched.r#ref.job = JobId::from("job-review");
            let job_ref = launched.r#ref.clone();
            facts.jobs.push(launched);
            let mut review = ready(attempt + 11);
            review.stage = StageId::from("review");
            actions.push(NextAction::ReadyJob(review.clone()));
            binding_actions.push(NextAction::ReadyJob(review));
            Some(job_ref)
        } else {
            None
        };

        let outcome = reconcile_pending_ready(&facts, &actions, &binding_actions);
        let mut expected = actions.clone();
        if let NextAction::ReadyJob(ready) = &mut expected[0] {
            ready.attempt = attempt;
        }
        if let Some(job_ref) = held_ref {
            expected[1] = NextAction::Waiting(WaitingCondition::RunningJob(job_ref));
        }
        prop_assert_eq!(outcome.effective_actions, expected);
        prop_assert!(outcome.held.iter().all(|(stage, _)| !outcome.dispatch.iter().any(|ready| &ready.stage == stage)));
        prop_assert_eq!(outcome.keep_pending, vec![pending.r#ref]);
        prop_assert!(outcome.supersede.is_empty());
    }
}

#[test]
fn s7_2_capacity_neutral_facts_clears_slot_counts_and_floors_worktree_capacity() {
    let mut facts = ClaimFactsBuilder::new("claim-capacity").build();
    facts.resources.running_jobs_global = 5;
    facts
        .resources
        .running_jobs_per_subscription
        .insert("codex".into(), 3);
    facts.resources.workspace_capacity = 0;
    let reservation_ledger = facts.ledger.clone();
    let neutral = capacity_neutral_facts(&facts);
    assert_eq!(neutral.resources.running_jobs_global, 0);
    assert!(neutral.resources.running_jobs_per_subscription.is_empty());
    assert_eq!(neutral.resources.workspace_capacity, 1);
    assert_eq!(neutral.claim, facts.claim);
    assert_eq!(
        neutral.ledger, reservation_ledger,
        "budget ledger is correctness state"
    );
}

#[test]
fn s7_2_capacity_neutral_facts_changes_only_slot_and_pending_model_quota() {
    let (mut facts, pending) = pending_ready_facts();
    let pending_model = pending.agent_model.clone();
    let backup = AgentModel {
        harness: "codex".into(),
        model: "backup".into(),
    };
    facts.resources.subscriptions[0].weekly_remaining_pct = Some(5);
    facts.resources.subscriptions[0].five_hour_exhausted = true;
    facts.resources.subscriptions[0].rate_limited_retry_after_secs = Some(30);
    facts.resources.subscriptions[0].weekly_reset_unix = Some(400);
    facts.resources.subscriptions[0].five_hour_reset_unix = Some(300);
    facts.resources.subscriptions[0].observed_unix = Some(100);
    facts.resources.subscriptions[0].valid_until_unix = Some(130);
    facts.resources.subscriptions[0].credential_ok = false;
    facts.resources.subscriptions[0].cli_present = false;
    let unrelated = thala_domain::resource::SubscriptionAvailability {
        subscription: "codex-backup".into(),
        agent_model: backup.clone(),
        weekly_remaining_pct: Some(5),
        five_hour_exhausted: true,
        rate_limited_retry_after_secs: Some(60),
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: Some(500),
        five_hour_reset_unix: Some(500),
        observed_unix: Some(90),
        valid_until_unix: Some(150),
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
    };
    facts.resources.subscriptions.push(unrelated.clone());
    let weekly_at_threshold = thala_domain::resource::SubscriptionAvailability {
        subscription: "codex-weekly-threshold".into(),
        agent_model: pending_model.clone(),
        weekly_remaining_pct: Some(10),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: Some(900),
        five_hour_reset_unix: None,
        observed_unix: Some(800),
        valid_until_unix: Some(1_000),
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
    };
    facts
        .resources
        .subscriptions
        .push(weekly_at_threshold.clone());

    for (id, state) in [
        ("other-ready", JobState::Ready),
        (
            "other-launched",
            JobState::Launched(RuntimeEnvelope {
                runtime_instance_id: "runtime".into(),
                pid: 21,
                process_start_time: 22,
                process_group_id: 21,
                nonce: "other-launched".into(),
            }),
        ),
        ("other-terminal", JobState::Terminal { collected: true }),
    ] {
        let mut job = ready_job(1);
        job.r#ref.job = JobId::from(id);
        job.stage = StageId::from(id);
        job.agent_model = backup.clone();
        job.current = id == "other-launched";
        job.state = state;
        facts.jobs.push(job);
    }
    let original_ledger = facts.ledger.clone();
    let neutral = capacity_neutral_facts(&facts);

    assert_eq!(neutral.ledger, original_ledger);
    assert_eq!(neutral.budgets, facts.budgets);
    assert_eq!(neutral.jobs, facts.jobs);
    let neutral_pending = neutral
        .resources
        .subscriptions
        .iter()
        .find(|value| value.agent_model == pending_model)
        .unwrap();
    assert_eq!(neutral_pending.weekly_remaining_pct, None);
    assert!(!neutral_pending.five_hour_exhausted);
    assert_eq!(neutral_pending.rate_limited_retry_after_secs, None);
    assert_eq!(neutral_pending.weekly_reset_unix, None);
    assert_eq!(neutral_pending.five_hour_reset_unix, None);
    assert_eq!(neutral_pending.observed_unix, None);
    assert_eq!(neutral_pending.valid_until_unix, None);
    assert!(!neutral_pending.credential_ok);
    assert!(!neutral_pending.cli_present);
    let neutral_threshold = neutral
        .resources
        .subscriptions
        .iter()
        .find(|value| value.subscription == weekly_at_threshold.subscription)
        .unwrap();
    assert_eq!(neutral_threshold.weekly_remaining_pct, Some(10));
    let neutral_unrelated = neutral
        .resources
        .subscriptions
        .iter()
        .find(|value| value.subscription == unrelated.subscription)
        .unwrap();
    assert_eq!(
        neutral_unrelated, &unrelated,
        "a current Launched job and non-current Ready or Terminal jobs do not make their model quota-neutral"
    );
}

#[test]
fn s7_2_ready_binding_ignores_attempt_and_estimate() {
    let job = ready_job(1);
    let mut next = ready(9);
    next.estimated_units = Units(10);
    assert!(ready_binding_eq(&job, &next));
    next.persona = Persona::Reviewer;
    assert!(!ready_binding_eq(&job, &next));
    next.persona = Persona::Builder;
    next.stage_contract_digest = Digest([3; 32]);
    assert!(!ready_binding_eq(&job, &next));
}

mod launch_recheck_tests {
    use std::collections::BTreeSet;

    use thala_domain::agent::{
        launch_recheck_for, DiscoveryRecord, DiscoverySignalKind, HarnessKind, LoginState,
        SkillSupport,
    };
    use thala_domain::authorization::AgentModel;
    use thala_domain::digest::Digest;
    use thala_domain::facts::ClaimFacts;
    use thala_domain::ids::{JobId, ReservationId, Seq, StageId};
    use thala_domain::job::{InputManifest, Job, JobIsolation, JobRef, JobState, Shell};
    use thala_domain::persona::Persona;
    use thala_domain::resource::SubscriptionAvailability;
    use thala_domain::skill::{SkillListEntry, SkillListSnapshot, SkillValidation};
    use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
    use thala_testkit::builders::ClaimFactsBuilder;

    fn agent(harness: &str, model: &str) -> AgentModel {
        AgentModel {
            harness: harness.into(),
            model: model.into(),
        }
    }

    fn discovery(harness: HarnessKind, models: &[&str], login: LoginState) -> DiscoveryRecord {
        DiscoveryRecord {
            harness,
            unavailable_reason: None,
            cli_present: true,
            version: Some("test".into()),
            available_models: models.iter().map(|model| (*model).into()).collect(),
            login,
            quota_readable: true,
            skill_support: SkillSupport::Unknown,
            signals: BTreeSet::from([DiscoverySignalKind::CliVersion]),
            observed_unix: 10,
            login_failure_valid_until_unix: None,
        }
    }

    fn subscription(model: AgentModel) -> SubscriptionAvailability {
        SubscriptionAvailability {
            subscription: format!("{}-sub", model.harness),
            agent_model: model,
            weekly_remaining_pct: Some(50),
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: None,
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: None,
            five_hour_reset_unix: None,
            observed_unix: Some(10),
            valid_until_unix: None,
            weekly_observed_unix: None,
            five_hour_observed_unix: None,
        }
    }

    fn facts_for(models: &[AgentModel]) -> ClaimFacts {
        let mut facts = ClaimFactsBuilder::new("claim-launch-recheck").build();
        facts.authorization.allowed_agent_models = models.to_vec();
        facts.resources.subscriptions = models.iter().cloned().map(subscription).collect();
        let mut discovered = Vec::new();
        if models.iter().any(|model| model.harness == "codex") {
            let available = models
                .iter()
                .filter(|model| model.harness == "codex")
                .map(|model| model.model.as_str())
                .collect::<Vec<_>>();
            discovered.push(discovery(
                HarnessKind::Codex,
                &available,
                LoginState::LoggedIn,
            ));
        }
        if models.iter().any(|model| model.harness == "claude") {
            let available = models
                .iter()
                .filter(|model| model.harness == "claude")
                .map(|model| model.model.as_str())
                .collect::<Vec<_>>();
            discovered.push(discovery(
                HarnessKind::Claude,
                &available,
                LoginState::LoggedIn,
            ));
        }
        facts.snapshots.insert(
            SnapshotKind::AgentCapability,
            Snapshot::new(
                SnapshotKind::AgentCapability,
                Seq(20),
                SnapshotBody::AgentCapability {
                    available: models.to_vec(),
                    discovered,
                },
            )
            .unwrap(),
        );
        if let Some(model) = models.last() {
            facts.snapshots.insert(
                SnapshotKind::Quota,
                Snapshot::new(
                    SnapshotKind::Quota,
                    Seq(21),
                    SnapshotBody::Quota(subscription(model.clone())),
                )
                .unwrap(),
            );
        }
        facts
    }

    fn ready_job(facts: &ClaimFacts, model: AgentModel, required: BTreeSet<Digest>) -> Job {
        let list = match &facts.snapshots[&SnapshotKind::SkillList].body {
            SnapshotBody::SkillList(list) => list,
            _ => unreachable!(),
        };
        Job {
            r#ref: JobRef {
                job: JobId::from("job-launch-recheck"),
                attempt: 1,
            },
            claim: facts.claim.id.clone(),
            stage: StageId::from("review"),
            persona: Persona::Reviewer,
            agent_model: model,
            shell: Shell::Bash,
            stage_contract_digest: Digest([1; 32]),
            input: InputManifest {
                skill_list_digest: list.list_digest(),
                required_skill_digests: required,
                seed_inputs: Default::default(),
                candidate_input: None,
                ship_candidate_input: None,
                memory_bundle: None,
                expected_build: None,
                child_inputs: Default::default(),
            },
            reservation: ReservationId::from("reservation-launch-recheck"),
            generation: 1,
            state: JobState::Ready,
            last_runtime_envelope: None,
            current: true,
        }
    }

    fn check(
        job: &Job,
        facts: &ClaimFacts,
        materialized: bool,
        skill_support: SkillSupport,
        dispatch_enabled: bool,
        usage_reporting: bool,
        now_unix: u64,
    ) -> thala_domain::job::LaunchRecheck {
        launch_recheck_for(
            job,
            facts,
            true,
            materialized,
            skill_support,
            JobIsolation::UidSeparated,
            dispatch_enabled,
            usage_reporting,
            now_unix,
        )
    }

    #[test]
    fn s7_5_non_gate_launch_recheck_fails_closed_for_each_input() {
        let selected = agent("codex", "model-a");
        let mut facts = facts_for(std::slice::from_ref(&selected));
        let job = ready_job(&facts, selected.clone(), BTreeSet::new());
        let success = check(&job, &facts, true, SkillSupport::Unknown, true, false, 50);
        assert_eq!(success.may_launch(), Ok(()));
        assert!(
            !check(&job, &facts, true, SkillSupport::Unknown, false, false, 50)
                .agent_model_eligible
        );

        facts.authorization.allowed_agent_models.clear();
        assert!(
            !check(&job, &facts, true, SkillSupport::Unknown, true, false, 50)
                .authorization_applies
        );
        facts.authorization.allowed_agent_models = vec![selected.clone()];
        let mut unavailable_facts = facts.clone();
        unavailable_facts.resources.subscriptions[0].credential_ok = false;
        assert!(
            !check(
                &job,
                &unavailable_facts,
                true,
                SkillSupport::Unknown,
                true,
                false,
                50
            )
            .agent_model_eligible
        );

        let with_skill = ready_job(&facts, selected.clone(), BTreeSet::from([Digest([8; 32])]));
        assert!(
            !check(
                &with_skill,
                &facts,
                true,
                SkillSupport::Unsupported,
                true,
                true,
                50
            )
            .agent_model_eligible
        );
        assert!(
            !check(
                &with_skill,
                &facts,
                true,
                SkillSupport::MaterializedDirectory,
                true,
                false,
                50
            )
            .agent_model_eligible,
            "required skill use evidence is fail-closed"
        );
        assert_eq!(
            check(
                &with_skill,
                &facts,
                false,
                SkillSupport::MaterializedDirectory,
                true,
                true,
                50
            )
            .may_launch(),
            Err(vec![
                thala_domain::job::LaunchRefusal::PinnedSnapshotMissing
            ])
        );

        let mut stale = job.clone();
        stale.current = false;
        assert!(!check(&stale, &facts, true, SkillSupport::Unknown, true, false, 50).job_current);
        let mut superseded = facts.clone();
        let mut newer = job.clone();
        newer.r#ref.attempt = 2;
        superseded.jobs.push(newer);
        assert!(
            !check(
                &job,
                &superseded,
                true,
                SkillSupport::Unknown,
                true,
                false,
                50
            )
            .job_current
        );
        assert!(
            !launch_recheck_for(
                &job,
                &facts,
                false,
                true,
                SkillSupport::Unknown,
                JobIsolation::UidSeparated,
                true,
                true,
                50,
            )
            .reservation_valid
        );

        let same_uid = ready_job(&facts, selected.clone(), BTreeSet::new());
        facts.authorization.same_uid_opt_in = false;
        assert!(
            !launch_recheck_for(
                &same_uid,
                &facts,
                true,
                true,
                SkillSupport::Unknown,
                JobIsolation::SameUidOptIn,
                true,
                true,
                50,
            )
            .authorization_applies
        );
        facts.authorization.same_uid_opt_in = true;
        assert!(
            launch_recheck_for(
                &same_uid,
                &facts,
                true,
                true,
                SkillSupport::Unknown,
                JobIsolation::SameUidOptIn,
                true,
                true,
                50,
            )
            .authorization_applies
        );
    }

    #[test]
    fn s7_5_missing_quota_launch_recheck_uses_discovery_login_and_cli_state() {
        let selected = agent("codex", "model-a");
        for (cli_present, login, expected_eligible) in [
            (true, LoginState::LoggedOut, false),
            (false, LoginState::LoggedIn, false),
            (true, LoginState::Unknown, true),
        ] {
            let mut facts = facts_for(std::slice::from_ref(&selected));
            facts.resources.subscriptions.clear();
            let snapshot = facts
                .snapshots
                .get_mut(&SnapshotKind::AgentCapability)
                .unwrap();
            let SnapshotBody::AgentCapability { discovered, .. } = &mut snapshot.body else {
                unreachable!();
            };
            discovered[0].cli_present = cli_present;
            discovered[0].login = login;
            assert_eq!(
                thala_domain::agent::merge_quota_observation(None, None, &discovered[0], 50),
                None
            );

            let job = ready_job(&facts, selected.clone(), BTreeSet::new());
            let recheck = launch_recheck_for(
                &job,
                &facts,
                true,
                true,
                SkillSupport::Unknown,
                JobIsolation::UidSeparated,
                true,
                true,
                50,
            );
            assert_eq!(recheck.agent_model_eligible, expected_eligible);
        }
    }

    #[test]
    fn s7_5_launch_recheck_applies_quota_expiry_at_the_deadline() {
        let selected = agent("codex", "model-a");
        let mut facts = facts_for(std::slice::from_ref(&selected));
        let availability = &mut facts.resources.subscriptions[0];
        availability.rate_limited_retry_after_secs = Some(30);
        availability.observed_unix = Some(100);
        availability.valid_until_unix = Some(130);
        let job = ready_job(&facts, selected, BTreeSet::new());

        for (now_unix, expected) in [(129, false), (130, true), (131, true)] {
            assert_eq!(
                check(
                    &job,
                    &facts,
                    true,
                    SkillSupport::Unknown,
                    true,
                    false,
                    now_unix
                )
                .agent_model_eligible,
                expected,
                "quota validity boundary at now={now_unix}"
            );
        }
    }

    #[test]
    fn s7_5_launch_recheck_recovers_expired_login_failure() {
        let selected = agent("codex", "model-a");
        let mut facts = facts_for(std::slice::from_ref(&selected));
        let snapshot = facts
            .snapshots
            .get_mut(&SnapshotKind::AgentCapability)
            .unwrap();
        let SnapshotBody::AgentCapability { discovered, .. } = &mut snapshot.body else {
            unreachable!();
        };
        discovered[0].login = LoginState::LoggedOut;
        discovered[0].login_failure_valid_until_unix = Some(50);
        facts.resources.subscriptions[0].credential_ok = false;
        let job = ready_job(&facts, selected, BTreeSet::new());

        assert!(
            !check(&job, &facts, true, SkillSupport::Unknown, true, false, 49).agent_model_eligible
        );
        assert!(
            check(&job, &facts, true, SkillSupport::Unknown, true, false, 50).agent_model_eligible
        );
    }

    #[test]
    fn s7_5_gate_and_harness_both_require_verified_materialization() {
        let codex = agent("codex", "model-a");
        let facts = facts_for(std::slice::from_ref(&codex));
        let empty = BTreeSet::new();
        let required = BTreeSet::from([Digest([8; 32])]);
        for model in [AgentModel::local_gate(), codex.clone()] {
            for skills in [&empty, &required] {
                let job = ready_job(&facts, model.clone(), skills.clone());
                let support = if skills.is_empty() {
                    SkillSupport::Unknown
                } else {
                    SkillSupport::MaterializedDirectory
                };
                let reporting = !skills.is_empty();
                assert!(
                    check(&job, &facts, true, support, true, reporting, 50)
                        .pinned_snapshots_present
                );
                assert_eq!(
                    check(&job, &facts, false, support, true, reporting, 50).may_launch(),
                    Err(vec![
                        thala_domain::job::LaunchRefusal::PinnedSnapshotMissing
                    ])
                );
            }
        }
    }

    #[test]
    fn s7_5_launch_recheck_uses_matching_subscription_not_latest_quota() {
        let codex_a = agent("codex", "model-a");
        let codex_b = agent("codex", "model-b");
        let claude = agent("claude", "sonnet");
        let all = vec![codex_a.clone(), codex_b.clone(), claude.clone()];
        let mut facts = facts_for(&all);
        for latest in [&codex_a, &claude] {
            facts.snapshots.insert(
                SnapshotKind::Quota,
                Snapshot::new(
                    SnapshotKind::Quota,
                    Seq(30),
                    SnapshotBody::Quota(subscription(latest.clone())),
                )
                .unwrap(),
            );
            for model in [&codex_a, &codex_b, &claude] {
                let job = ready_job(&facts, model.clone(), BTreeSet::new());
                assert!(
                    check(&job, &facts, true, SkillSupport::Unknown, true, false, 50)
                        .agent_model_eligible
                );
            }
        }
    }

    #[test]
    fn s7_5_launch_recheck_accepts_historical_job_skill_snapshot() {
        let model = agent("codex", "model-a");
        let mut facts = facts_for(std::slice::from_ref(&model));
        let adopted = SkillListSnapshot {
            entries: vec![SkillListEntry {
                name: "adopted-skill".into(),
                description: "plan adopted list".into(),
                digest: Digest([1; 32]),
                validation: SkillValidation::Valid,
            }],
            scanned_seq: Seq(10),
            source: None,
        };
        let historical_job_list = SkillListSnapshot {
            entries: vec![SkillListEntry {
                name: "job-pinned-skill".into(),
                description: "historical list pinned by the Ready job".into(),
                digest: Digest([2; 32]),
                validation: SkillValidation::Valid,
            }],
            scanned_seq: Seq(11),
            source: None,
        };
        let latest = SkillListSnapshot {
            entries: vec![SkillListEntry {
                name: "refreshed-skill".into(),
                description: "newest refreshed list".into(),
                digest: Digest([3; 32]),
                validation: SkillValidation::Valid,
            }],
            scanned_seq: Seq(12),
            source: None,
        };
        facts.adopted_skill_list = Some(adopted);
        facts.snapshots.insert(
            SnapshotKind::SkillList,
            Snapshot::new(
                SnapshotKind::SkillList,
                Seq(12),
                SnapshotBody::SkillList(latest),
            )
            .unwrap(),
        );
        let mut job = ready_job(&facts, model.clone(), BTreeSet::new());
        job.input.skill_list_digest = historical_job_list.list_digest();
        assert!(
            check(&job, &facts, true, SkillSupport::Unknown, true, false, 50)
                .pinned_snapshots_present,
            "the caller confirms the historical B snapshot still exists"
        );
        assert!(
            !check(&job, &facts, false, SkillSupport::Unknown, true, false, 50)
                .pinned_snapshots_present,
            "a missing historical B snapshot must fail closed"
        );
    }
}

#[test]
fn retained_ready_keeps_first_estimate_at_selected_position_and_actual_conflicts_block() {
    let mut facts = ClaimFactsBuilder::new("claim-capacity").build();
    facts.jobs = vec![ready_job(7), ready_job(5)];
    let mut first = ready(4);
    first.estimated_units = Units(17);
    let wait = NextAction::Waiting(WaitingCondition::AgentCapacity);
    let mut chosen = ready(2);
    chosen.estimated_units = Units(1);
    let binding = [NextAction::ReadyJob(chosen.clone())];
    let mut actions = [
        NextAction::ReadyJob(first.clone()),
        wait.clone(),
        NextAction::ReadyJob(chosen.clone()),
    ];
    let outcome = reconcile_pending_ready(&facts, &actions, &binding);
    first.attempt = 5;
    assert_eq!(outcome.keep_pending, [ready_job(5).r#ref]);
    assert_eq!(outcome.supersede, [ready_job(7).r#ref]);
    assert_eq!(
        outcome.effective_actions,
        [wait.clone(), NextAction::ReadyJob(first)]
    );
    assert!(outcome.dispatch.is_empty());

    chosen.stage_contract_digest = Digest([7; 32]);
    actions[2] = NextAction::ReadyJob(chosen);
    let conflict = reconcile_pending_ready(&facts, &actions, &binding);
    assert!(conflict.keep_pending.is_empty());
    assert_eq!(conflict.supersede, [ready_job(5).r#ref, ready_job(7).r#ref]);
    assert!(
        matches!(conflict.effective_actions.as_slice(), [NextAction::Blocked { .. }, action] if action == &wait)
    );
    assert!(conflict.dispatch.is_empty());
}

#[test]
fn ready_attempt_shared_by_stages_preserves_pending_membership() {
    let mut facts = ClaimFactsBuilder::new("claim-capacity").build();
    let mut alias = ready_job(3);
    alias.stage = StageId::from("other");
    alias.stage_contract_digest = Digest([8; 32]);
    facts.jobs = vec![ready_job(3), alias];
    let mut other = ready(7);
    other.stage = StageId::from("other");
    let actions = [
        NextAction::ReadyJob(ready(5)),
        NextAction::ReadyJob(other.clone()),
    ];
    let outcome = reconcile_pending_ready(&facts, &actions, &[]);
    other.attempt = 3;
    assert_eq!(outcome.keep_pending, [ready_job(3).r#ref]);
    assert_eq!(outcome.supersede, [ready_job(3).r#ref]);
    assert_eq!(
        outcome.effective_actions,
        [NextAction::ReadyJob(ready(3)), NextAction::ReadyJob(other)]
    );
    assert!(outcome.dispatch.is_empty());
}
