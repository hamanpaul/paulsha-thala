use proptest::prelude::*;
use std::collections::{BTreeMap, BTreeSet};

use thala_domain::agent::{launch_recheck_for, SkillSupport};
use thala_domain::authorization::{
    AgentModel, ApiFallback, Authorization, IndependenceRequirement,
};
use thala_domain::budget::Units;
use thala_domain::digest::Digest;
use thala_domain::ids::{JobId, ReservationId, StageId};
use thala_domain::job::{
    capacity_neutral_facts, dispatch_capacity_ok, launch_capacity_ok, ready_binding_eq,
    reconcile_pending_ready, stage_dispatch_holds, DispatchHoldReason, InputManifest, Job, JobRef,
    JobState, RuntimeEnvelope, Shell, SlotUsage,
};
use thala_domain::next_step::{NextAction, ReadyJob, WaitingCondition};
use thala_domain::persona::Persona;
use thala_testkit::builders::ClaimFactsBuilder;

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
        false,
        false,
        0,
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
        false,
        false,
        0,
    );
    assert_eq!(
        missing_materialization.may_launch(),
        Err(vec![
            thala_domain::job::LaunchRefusal::PinnedSnapshotMissing
        ])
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
    assert_eq!(
        stage_dispatch_holds(&facts).get(&old_instance.stage),
        Some(&DispatchHoldReason::ExitUnconfirmed(
            old_instance.r#ref.clone()
        ))
    );

    facts
        .exited_process_trees
        .insert(old_instance.r#ref.clone());
    assert!(stage_dispatch_holds(&facts).is_empty());
}

#[test]
fn s7_2_kept_ready_is_not_also_reported_held_for_same_stage() {
    let mut facts = ClaimFactsBuilder::new("claim-capacity").build();
    facts.current_runtime_instance_id = "runtime".into();
    let mut launched = launched_job(1);
    launched.stage = StageId::from("build");
    facts.jobs.push(launched);
    let pending = ready_job(2);
    facts.jobs.push(pending.clone());
    let actions = [NextAction::ReadyJob(ready(3))];
    let outcome = reconcile_pending_ready(&facts, &actions, &actions);
    assert_eq!(outcome.keep_pending, vec![pending.r#ref]);
    assert!(outcome.supersede.is_empty());
    assert!(outcome.dispatch.is_empty());
    assert!(outcome.held.is_empty());
    assert_eq!(
        outcome.effective_actions,
        vec![NextAction::ReadyJob(ready(2))]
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
    assert!(launch_capacity_ok(&usage, &job, false, &auth(), 2));
    let mut full = usage.clone();
    full.launched_global = 2;
    assert!(!launch_capacity_ok(&full, &job, false, &auth(), 2));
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
    };
    assert!(launch_capacity_ok(&usage, &ready_job(1), false, &auth(), 2));
    let mut subscription_full = usage.clone();
    subscription_full
        .launched_per_subscription
        .insert("codex".into(), 1);
    assert!(!launch_capacity_ok(
        &subscription_full,
        &ready_job(1),
        false,
        &auth(),
        2
    ));

    let mut worktree_full = usage.clone();
    worktree_full.live_worktrees = 1;
    assert!(!launch_capacity_ok(
        &worktree_full,
        &ready_job(1),
        false,
        &auth(),
        1
    ));

    let mut gate = ready_job(1);
    gate.agent_model = AgentModel::local_gate();
    assert!(launch_capacity_ok(&usage, &gate, false, &auth(), 2));
    let mut full_global = usage;
    full_global.launched_global = 2;
    assert!(!launch_capacity_ok(&full_global, &gate, true, &auth(), 2));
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
        hold_build in any::<bool>(),
        hold_review in any::<bool>(),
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
        prop_assert!(outcome.dispatch.iter().all(|dispatch| !outcome.held.iter().any(|(stage, _)| stage == &dispatch.stage)));
        for stage in &stages {
            let dispatched = outcome.dispatch.iter().any(|ready| &ready.stage == stage);
            let kept = facts.jobs.iter().any(|job| {
                job.current && job.state == JobState::Ready && &job.stage == stage
                    && outcome.keep_pending.contains(&job.r#ref)
            });
            let held = outcome.held.iter().any(|(held_stage, _)| held_stage == stage);
            prop_assert!(u8::from(dispatched) + u8::from(kept) + u8::from(held) <= 1);
        }
    }

    #[test]
    fn s7_2_capacity_wait_never_supersedes_valid_pending_ready_property(
        attempt in 1u32..20,
        estimate in 0u64..1000,
    ) {
        let mut facts = ClaimFactsBuilder::new("claim-capacity").build();
        let mut pending = ready_job(attempt);
        pending.reservation = ReservationId::from(format!("reservation-{attempt}"));
        facts.jobs.push(pending.clone());
        let mut binding = ready(attempt + 1);
        binding.estimated_units = Units(estimate);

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
        prop_assert_eq!(&capacity.keep_pending, &vec![pending.r#ref.clone()]);
        prop_assert_eq!(&capacity.keep_pending, &ready.keep_pending);
        prop_assert!(capacity.supersede.is_empty());
        prop_assert!(capacity.dispatch.is_empty());
        prop_assert_eq!(capacity.effective_actions, vec![NextAction::Waiting(WaitingCondition::AgentCapacity)]);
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
        let mut binding_actions = vec![NextAction::ReadyJob(binding.clone())];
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
fn s7_2_capacity_neutral_facts_only_changes_capacity_inputs() {
    let mut facts = ClaimFactsBuilder::new("claim-capacity").build();
    facts.resources.running_jobs_global = 5;
    facts
        .resources
        .running_jobs_per_subscription
        .insert("codex".into(), 3);
    facts.resources.workspace_capacity = 0;
    let neutral = capacity_neutral_facts(&facts);
    assert_eq!(neutral.resources.running_jobs_global, 0);
    assert!(neutral.resources.running_jobs_per_subscription.is_empty());
    assert_eq!(neutral.resources.workspace_capacity, 1);
    assert_eq!(neutral.claim, facts.claim);
}

#[test]
fn s7_2_ready_binding_ignores_attempt_and_estimate() {
    let job = ready_job(1);
    let mut next = ready(9);
    next.estimated_units = Units(10);
    assert!(ready_binding_eq(&job, &next));
    next.stage_contract_digest = Digest([3; 32]);
    assert!(!ready_binding_eq(&job, &next));
}
