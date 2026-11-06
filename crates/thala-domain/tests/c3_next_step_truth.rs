mod common;

use common::{assert_paths, continue_step, ensure_claim_budget, fixture};
use std::collections::BTreeSet;
use thala_domain::authorization::AgentModel;
use thala_domain::budget::Units;
use thala_domain::candidate::{CandidateIdentity, CandidateRefRecord};
use thala_domain::closure::Closure;
use thala_domain::evidence::{
    Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict, Finding, FindingDisposition,
    Provenance,
};
use thala_domain::git_operation::{
    ExpectedResult, GitOperation, GitOperationKind, GitOperationResult,
};
use thala_domain::ids::{
    AcceptanceCriterionId, DecisionId, EvidenceId, JobId, NonEmptyString, OperationId,
    ReservationId, Seq, StageId,
};
use thala_domain::job::{
    generation_after, FailureClass, InputManifest, Job, JobOutcome, JobRef, JobResult,
    JobResultBinding, JobState, Recovery, RuntimeEnvelope, RuntimeEvent, Shell, WaitKind,
};
use thala_domain::next_step::{
    BlockedReason, Derivation, DerivationTrace, GitOperationIntent, NextAction, NextStep, Question,
    ReconcileSummary, WaitingCondition,
};
use thala_domain::persona::Persona;
use thala_domain::ports::GitHistoryPort;
use thala_domain::resource::SubscriptionAvailability;
use thala_domain::workflow::WorkflowKind;
use thala_testkit::builders::{
    assert_both_paths, builder_model, facts_git_for_test, reviewer_model, ClaimFactsBuilder,
};
use thala_testkit::judgment_stub::JudgmentStub;

fn empty_m2_trace() -> DerivationTrace {
    DerivationTrace {
        reconciled: ReconcileSummary {
            applied_results: Vec::new(),
            history_only: Vec::new(),
            pending_git_ops: Vec::new(),
            target_moved_to: None,
            merge_reconciliation: None,
            current_tip: thala_domain::ids::CommitId::from("T0"),
            current_source: None,
            active_ship: None,
            children_terminal: Default::default(),
            running_current: Vec::new(),
            retry_counts: Default::default(),
            adversarial_rounds: 0,
        },
        definitions: thala_domain::next_step::DefinitionStatus {
            ok: true,
            problems: Vec::new(),
            low_confidence: Vec::new(),
        },
        criteria: Vec::new(),
        producers: Vec::new(),
        authorized: Vec::new(),
        removed: Vec::new(),
        scheduled: Vec::new(),
        judgments: Vec::new(),
        queue_event: None,
        derived_approval: None,
    }
}

#[test]
fn m2_adv_08_accepted_candidate_appends_candidate_ref_after_existing_actions() {
    let mut facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("adv08-tree", "T0")
        .build();
    let candidate = facts.candidates.last().unwrap().clone();
    facts
        .plan
        .as_mut()
        .unwrap()
        .required_closing_operations
        .insert(GitOperationKind::CreateCandidateRef);
    facts
        .authorization
        .allowed_git_operations
        .insert(GitOperationKind::CreateCandidateRef);

    let mut baseline = facts.clone();
    baseline
        .plan
        .as_mut()
        .unwrap()
        .required_closing_operations
        .remove(&GitOperationKind::CreateCandidateRef);
    let before = assert_both_paths(&baseline, &JudgmentStub::unavailable());
    let after = assert_both_paths(&facts, &JudgmentStub::unavailable());
    let before_actions = continue_step(&before).actions();
    let after_actions = continue_step(&after).actions();
    assert!(!before_actions.is_empty());
    assert_eq!(&after_actions[..before_actions.len()], before_actions);
    let commit = facts_git_for_test(&facts)
        .commit_of_candidate(&candidate.identity)
        .expect("candidate identity has a git commit");
    assert_eq!(
        after_actions.last(),
        Some(&NextAction::GitOperation(
            GitOperationIntent::CreateCandidateRef {
                candidate: candidate.id,
                source_commit: commit,
            }
        ))
    );
}

#[test]
fn m2_adv_32_candidate_ref_actions_are_stable_when_candidates_are_reordered() {
    let mut facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("adv32-tree-c", "T0")
        .accepted_candidate("adv32-tree-a", "T0")
        .accepted_candidate("adv32-tree-b", "T0")
        .build();
    facts.evidence.clear();
    facts
        .plan
        .as_mut()
        .unwrap()
        .required_closing_operations
        .insert(GitOperationKind::CreateCandidateRef);
    facts
        .authorization
        .allowed_git_operations
        .insert(GitOperationKind::CreateCandidateRef);
    ensure_claim_budget(&mut facts);

    let mut without_ref_requirement = facts.clone();
    without_ref_requirement
        .plan
        .as_mut()
        .unwrap()
        .required_closing_operations
        .remove(&GitOperationKind::CreateCandidateRef);
    let baseline_derivation =
        assert_both_paths(&without_ref_requirement, &JudgmentStub::unavailable());
    let baseline = continue_step(&baseline_derivation);

    let mut reversed = facts.clone();
    reversed.candidates.reverse();
    let forward_derivation = assert_both_paths(&facts, &JudgmentStub::unavailable());
    let reverse_derivation = assert_both_paths(&reversed, &JudgmentStub::unavailable());
    let forward = continue_step(&forward_derivation);
    let reverse = continue_step(&reverse_derivation);
    assert_eq!(
        serde_json::to_vec(&forward).unwrap(),
        serde_json::to_vec(&reverse).unwrap(),
        "reordering accepted candidates must not change the serialized next step"
    );
    assert_eq!(forward.actions().first(), baseline.actions().first());

    let candidate_ids = forward
        .actions()
        .iter()
        .filter_map(|action| match action {
            NextAction::GitOperation(GitOperationIntent::CreateCandidateRef {
                candidate, ..
            }) => Some(candidate.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    let mut sorted_candidate_ids = candidate_ids.clone();
    sorted_candidate_ids.sort();
    assert_eq!(candidate_ids, sorted_candidate_ids);
    assert_eq!(candidate_ids.len(), 3);
}

#[test]
fn m2_adv_08_existing_pending_or_unrequested_candidate_ref_is_not_appended() {
    fn prepared_facts() -> thala_domain::facts::ClaimFacts {
        let mut facts = ClaimFactsBuilder::development_m2()
            .accepted_candidate("adv08-suppression-tree", "T0")
            .build();
        facts
            .plan
            .as_mut()
            .unwrap()
            .required_closing_operations
            .insert(GitOperationKind::CreateCandidateRef);
        facts
            .authorization
            .allowed_git_operations
            .insert(GitOperationKind::CreateCandidateRef);
        facts
    }

    fn has_candidate_ref_action(facts: &thala_domain::facts::ClaimFacts) -> bool {
        let derivation = assert_both_paths(facts, &JudgmentStub::unavailable());
        continue_step(&derivation).actions().iter().any(|action| {
            matches!(
                action,
                NextAction::GitOperation(GitOperationIntent::CreateCandidateRef { .. })
            )
        })
    }

    let mut no_plan_requirement = prepared_facts();
    no_plan_requirement
        .plan
        .as_mut()
        .unwrap()
        .required_closing_operations
        .remove(&GitOperationKind::CreateCandidateRef);
    assert!(!has_candidate_ref_action(&no_plan_requirement));

    let mut unauthorized = prepared_facts();
    unauthorized
        .authorization
        .allowed_git_operations
        .remove(&GitOperationKind::CreateCandidateRef);
    assert!(!has_candidate_ref_action(&unauthorized));
    let mut unauthorized_without_requirement = unauthorized.clone();
    unauthorized_without_requirement
        .plan
        .as_mut()
        .unwrap()
        .required_closing_operations
        .remove(&GitOperationKind::CreateCandidateRef);
    assert_eq!(
        continue_step(&assert_both_paths(
            &unauthorized,
            &JudgmentStub::unavailable()
        ))
        .actions(),
        continue_step(&assert_both_paths(
            &unauthorized_without_requirement,
            &JudgmentStub::unavailable()
        ))
        .actions(),
        "missing authorization does not add a ref action or a new Blocked action"
    );

    let mut pending = prepared_facts();
    let candidate = pending.candidates.last().unwrap().clone();
    let CandidateIdentity::Git { tree, .. } = &candidate.identity else {
        panic!("accepted fixture candidate is Git")
    };
    let source_commit = facts_git_for_test(&pending)
        .commit_of_candidate(&candidate.identity)
        .unwrap();
    pending.git_operations.push(GitOperation {
        id: OperationId::from("adv08-pending-ref"),
        claim: pending.claim.id.clone(),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: Some(source_commit),
        expected_target: None,
        strategy: None,
        expected_result: Some(ExpectedResult::ResultTree(tree.clone())),
        ship_candidate: None,
        candidate: Some(candidate.id.clone()),
        child_candidate: None,
        requested_seq: Seq(pending.observed_seq.0 + 10),
        result: None,
    });
    assert!(!has_candidate_ref_action(&pending));

    let mut retained = prepared_facts();
    let candidate = retained.candidates.last().unwrap().clone();
    let CandidateIdentity::Git { tree, .. } = &candidate.identity else {
        panic!("accepted fixture candidate is Git")
    };
    let operation_id = OperationId::from("adv08-successful-ref");
    let operation = GitOperation {
        id: operation_id.clone(),
        claim: retained.claim.id.clone(),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: Some(
            facts_git_for_test(&retained)
                .commit_of_candidate(&candidate.identity)
                .unwrap(),
        ),
        expected_target: None,
        strategy: None,
        expected_result: Some(ExpectedResult::ResultTree(tree.clone())),
        ship_candidate: None,
        candidate: Some(candidate.id.clone()),
        child_candidate: None,
        requested_seq: Seq(retained.observed_seq.0 + 10),
        result: Some(GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: None,
            archive: None,
            completed_seq: Seq(retained.observed_seq.0 + 11),
        }),
    };
    retained.git_operations.push(operation);
    assert!(!has_candidate_ref_action(&retained));
    retained.candidate_refs.push(CandidateRefRecord {
        claim: retained.claim.id.clone(),
        candidate: candidate.id.clone(),
        ref_name: format!(
            "refs/thala/candidates/{}/{}",
            retained.claim.id, candidate.id
        ),
        created_by: operation_id,
        recycled_by: None,
        retain_until_unix: None,
    });
    assert!(!has_candidate_ref_action(&retained));
}

#[test]
fn m2_adv_08_candidate_ref_keeps_waiting_and_blocked_actions_ahead() {
    fn accepted_with_ref_required() -> thala_domain::facts::ClaimFacts {
        let mut facts = ClaimFactsBuilder::development_m2()
            .accepted_candidate("adv08-order-tree", "T0")
            .build();
        facts.evidence.clear();
        facts
            .plan
            .as_mut()
            .unwrap()
            .required_closing_operations
            .insert(GitOperationKind::CreateCandidateRef);
        facts
            .authorization
            .allowed_git_operations
            .insert(GitOperationKind::CreateCandidateRef);
        ensure_claim_budget(&mut facts);
        facts
    }

    fn assert_ref_is_appended(facts: thala_domain::facts::ClaimFacts) -> Vec<NextAction> {
        let mut baseline = facts.clone();
        baseline
            .plan
            .as_mut()
            .unwrap()
            .required_closing_operations
            .remove(&GitOperationKind::CreateCandidateRef);
        let before = continue_step(&assert_both_paths(&baseline, &JudgmentStub::unavailable()))
            .actions()
            .to_vec();
        let after = continue_step(&assert_both_paths(&facts, &JudgmentStub::unavailable()))
            .actions()
            .to_vec();
        assert!(!before.is_empty(), "fixture must already have an action");
        assert_eq!(&after[..before.len()], before.as_slice());
        assert!(matches!(
            after.last(),
            Some(NextAction::GitOperation(
                GitOperationIntent::CreateCandidateRef { .. }
            ))
        ));
        before
    }

    let mut waiting = accepted_with_ref_required();
    waiting.authorization.max_concurrent_jobs_global = 1;
    waiting
        .budgets
        .iter_mut()
        .find(|budget| budget.scope == thala_domain::budget::BudgetScope::Claim)
        .unwrap()
        .limit = Units(i64::MAX as u64);
    let active_job = waiting.jobs[0].r#ref.clone();
    waiting
        .worktrees
        .push(thala_domain::worktree::WorktreeRecord {
            intent: thala_domain::worktree::WorktreeIntent {
                id: thala_domain::ids::WorktreeId("capacity-worktree".into()),
                job: active_job,
                claim: waiting.claim.id.clone(),
                path: "tmp/capacity-worktree".into(),
                branch: None,
                temp_ref: None,
            },
            events: vec![
                (
                    Seq(waiting.observed_seq.0 + 20),
                    thala_domain::worktree::WorktreeEvent::Intended,
                ),
                (
                    Seq(waiting.observed_seq.0 + 21),
                    thala_domain::worktree::WorktreeEvent::Created,
                ),
            ],
        });
    let waiting_actions = assert_ref_is_appended(waiting);
    assert!(
        waiting_actions.iter().any(|action| matches!(
            action,
            NextAction::Waiting(WaitingCondition::WorkspaceCapacity)
        )),
        "{waiting_actions:#?}"
    );

    let mut blocked = accepted_with_ref_required();
    ensure_claim_budget(&mut blocked);
    blocked
        .budgets
        .iter_mut()
        .find(|budget| budget.scope == thala_domain::budget::BudgetScope::Claim)
        .unwrap()
        .limit = Units(0);
    let blocked_actions = assert_ref_is_appended(blocked);
    assert!(blocked_actions.iter().any(|action| matches!(
        action,
        NextAction::Blocked {
            reason: BlockedReason::BudgetExhausted(_)
        }
    )));
}

fn disposition_case(disposition: FindingDisposition) -> (Vec<NextAction>, Derivation) {
    let mut fixture = fixture();
    let evidence = fixture
        .facts
        .evidence
        .iter_mut()
        .find(|evidence| {
            evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-2"))
        })
        .expect("review evidence exists");
    evidence.verdict = EvidenceVerdict::Fail {
        findings: vec![Finding {
            id: "finding-1".to_owned(),
            disposition,
        }],
    };
    ensure_claim_budget(&mut fixture.facts);
    let derivation = assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
    (continue_step(&derivation).actions().to_vec(), derivation)
}

#[test]
fn c3_1139_disposition_repair_vs_rereview_vs_spec_issue() {
    let (repair, repair_derivation) = disposition_case(FindingDisposition::Repair);
    assert_eq!(repair.len(), 1);
    assert!(matches!(
        &repair[0],
        NextAction::ReadyJob(job) if job.persona == Persona::Builder
    ));

    assert_eq!(
        thala_domain::projection::next_step_view(continue_step(&repair_derivation)).actions,
        vec!["啟動 job build"]
    );

    let (rereview, rereview_derivation) = disposition_case(FindingDisposition::ReReview);
    assert_eq!(rereview.len(), 1);
    assert!(matches!(
        &rereview[0],
        NextAction::ReadyJob(job) if job.persona == Persona::Reviewer
    ));
    assert_eq!(
        thala_domain::projection::next_step_view(continue_step(&rereview_derivation)).actions,
        vec!["啟動 job review"]
    );

    let (spec_issue, spec_derivation) = disposition_case(FindingDisposition::SpecIssue);
    assert!(spec_issue.iter().any(|action| matches!(
        action,
        NextAction::AskMainAgent(Question::ApproveSpecChange { .. })
    )));
    assert_eq!(
        thala_domain::projection::next_step_view(continue_step(&spec_derivation)).actions,
        vec!["請主 agent 核准 spec 變更"]
    );
}

#[test]
fn c3_rereview_then_new_pass_satisfies_the_same_subject() {
    let mut fixture = fixture();
    ensure_claim_budget(&mut fixture.facts);
    let old_review = fixture
        .facts
        .evidence
        .iter_mut()
        .find(|evidence| {
            evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-2"))
        })
        .expect("review evidence exists");
    old_review.producer = EvidenceProducer::Reviewer { round: 1 };
    old_review.verdict = EvidenceVerdict::Fail {
        findings: vec![Finding {
            id: "rereview-finding".into(),
            disposition: FindingDisposition::ReReview,
        }],
    };
    let source = fixture.facts.candidates[0].clone();
    let accepted = Evidence::new(
        Evidence {
            id: EvidenceId::from("review-pass-after-rereview"),
            claim: fixture.facts.claim.id.clone(),
            subject: EvidenceSubject::Candidate(source.id.clone()),
            producer: EvidenceProducer::Reviewer { round: 2 },
            criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-2")]),
            required_surfaces: source
                .surfaces(fixture.facts.spec.content_digest())
                .surfaces,
            verdict: EvidenceVerdict::Pass,
            origin: JobRef {
                job: JobId::from("review-job-after-rereview"),
                attempt: 1,
            },
            provenance: Provenance {
                agent_model: reviewer_model(),
                persona: Persona::Reviewer,
                workflow_kind: WorkflowKind::SatisfyUntilDone,
                candidate_origin: None,
            },
            freshness: None,
            accepted: true,
        },
        Persona::Reviewer,
    )
    .expect("reviewer evidence is valid");
    let pass_origin = accepted.origin.clone();
    fixture.facts.evidence.push(accepted);
    let review_stage = fixture
        .facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("review"))
        .unwrap()
        .clone();
    let runtime = RuntimeEnvelope {
        runtime_instance_id: "review-runtime-after-rereview".into(),
        pid: 101,
        process_start_time: 102,
        process_group_id: 103,
        nonce: "review-nonce-after-rereview".into(),
    };
    let input = InputManifest {
        skill_list_digest: fixture.facts.plan.as_ref().unwrap().skill_list_digest,
        required_skill_digests: review_stage.required_skill_digests.clone(),
        seed_inputs: Default::default(),
        candidate_input: Some(source.id.clone()),
        ship_candidate_input: None,
        memory_bundle: None,

        expected_build: None,
        child_inputs: Default::default(),
    };
    let origin_job = Job {
        r#ref: pass_origin.clone(),
        claim: fixture.facts.claim.id.clone(),
        stage: review_stage.id.clone(),
        persona: Persona::Reviewer,
        agent_model: reviewer_model(),
        shell: Shell::Bash,
        stage_contract_digest: review_stage.contract_digest(),
        input: input.clone(),
        reservation: ReservationId::from("review-reservation-after-rereview"),
        generation: 1,
        state: JobState::Terminal { collected: true },
        last_runtime_envelope: Some(runtime.clone()),
        current: true,
    };
    fixture.facts.jobs.push(origin_job.clone());
    fixture.facts.pending_results.push(JobResult {
        binding: JobResultBinding {
            job: pass_origin,
            stage_contract_digest: origin_job.stage_contract_digest,
            input_manifest_digest: input.digest(),
            runtime_instance_id: runtime.runtime_instance_id,
            resolved_agent_model: origin_job.agent_model.clone(),

            actual_build: None,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::json!({}),
        },
        used_skills: Vec::new(),
        result_seq: Seq(1_000),

        terminal_exit: None,
    });

    let derivation = thala_domain::next_step::derive_next_step(
        &fixture.facts,
        &fixture.git,
        &JudgmentStub::unavailable(),
    );
    let step = continue_step(&derivation);
    assert!(matches!(
        step.trace
            .criteria
            .iter()
            .find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-2"))
            .unwrap()
            .verdict,
        thala_domain::next_step::CriterionVerdict::Satisfied { .. }
    ));
    assert_eq!(step.trace.reconciled.adversarial_rounds, 1);
    assert!(
        !step.actions().iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(job) if job.persona == Persona::Reviewer
        )),
        "a newer Pass for the same subject must end the ReReview loop: {:?}",
        step.actions()
    );
}

#[test]
fn c3_1170_projected_action_is_admitted() {
    let fixture = fixture();
    let derivation = assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
    let step = continue_step(&derivation);
    let view = thala_domain::projection::next_step_view(step);
    assert_eq!(view.actions.len(), step.actions().len());
    assert!(view.actions.iter().all(|action| !action.is_empty()));
    for (projected, action) in view.actions.iter().zip(step.actions()) {
        assert_eq!(projected, "等待 merge queue 輪次");
        assert_eq!(
            thala_domain::projection::admit(step, &Ok(Box::new(action.clone()))),
            Ok(())
        );
    }
    assert_eq!(
        thala_domain::projection::admit(
            step,
            &Err(NonEmptyString::new("reject requested").unwrap())
        ),
        Ok(())
    );
    let unlisted = NextAction::AskMainAgent(Question::FinalApproval(
        thala_domain::ids::ShipCandidateId::from("unlisted"),
    ));
    assert!(thala_domain::projection::admit(step, &Ok(Box::new(unlisted))).is_err());
}

#[test]
fn c3_1184_single_action_list() {
    let fixture = fixture();
    let derivation = assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
    let step = continue_step(&derivation);
    let encoded = serde_json::to_value(step).expect("next step serializes");
    assert!(encoded.get("actions").is_some());
    assert!(encoded.get("next_actions").is_none());
    assert_eq!(
        thala_domain::projection::next_step_view(step).actions.len(),
        step.actions().len()
    );
}

#[test]
fn c3_1206_legal_repair_present() {
    let mut fixture = fixture();
    fixture.facts.authorization.retry_limit = 3;
    let evidence = fixture
        .facts
        .evidence
        .iter_mut()
        .find(|evidence| {
            evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-1"))
        })
        .expect("unit evidence exists");
    evidence.verdict = EvidenceVerdict::Fail {
        findings: vec![Finding {
            id: "failed-unit-gate".into(),
            disposition: FindingDisposition::Repair,
        }],
    };
    ensure_claim_budget(&mut fixture.facts);
    let derivation = assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
    let step = continue_step(&derivation);
    let retry_limit = fixture.facts.authorization.retry_limit;
    let repair_stage = fixture
        .facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.persona == Persona::Builder)
        .unwrap()
        .id
        .clone();
    assert!(
        step.actions().iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(job)
                if job.stage == repair_stage
                        && job.persona == Persona::Builder
                        && job.attempt < retry_limit
        )),
        "actions={:?}, criteria={:?}",
        step.actions(),
        step.trace.criteria
    );
}

fn failed_stage_facts(class: FailureClass, stage_id: &str, model: AgentModel) -> common::Fixture {
    let mut fixture = fixture();
    ensure_claim_budget(&mut fixture.facts);
    fixture.facts.authorization.independence =
        thala_domain::authorization::IndependenceRequirement::None;
    let criterion = if stage_id == "review" { "AC-2" } else { "AC-1" };
    fixture.facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from(criterion))
    });
    let stage = fixture
        .facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from(stage_id))
        .unwrap()
        .clone();
    let reference = JobRef {
        job: JobId::from(format!("fixture-{stage_id}-failure")),
        attempt: 1,
    };
    let runtime = RuntimeEnvelope {
        runtime_instance_id: "fixture-runtime".into(),
        pid: 22,
        process_start_time: 33,
        process_group_id: 44,
        nonce: "fixture-nonce".into(),
    };
    let input = InputManifest {
        skill_list_digest: fixture.facts.plan.as_ref().unwrap().skill_list_digest,
        required_skill_digests: BTreeSet::new(),
        seed_inputs: Default::default(),
        candidate_input: None,
        ship_candidate_input: None,
        memory_bundle: None,

        expected_build: None,
        child_inputs: Default::default(),
    };
    let job = Job {
        r#ref: reference.clone(),
        claim: fixture.facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona: stage.persona,
        agent_model: model.clone(),
        shell: Shell::Bash,
        stage_contract_digest: stage.contract_digest(),
        input: input.clone(),
        reservation: ReservationId::from("fixture-reservation"),
        generation: 1,
        state: JobState::Terminal { collected: true },
        last_runtime_envelope: Some(runtime.clone()),
        current: false,
    };
    let result = JobResult {
        binding: JobResultBinding {
            job: reference,
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: input.digest(),
            runtime_instance_id: runtime.runtime_instance_id,
            resolved_agent_model: model,

            actual_build: None,
        },
        outcome: JobOutcome::Failed(class),
        used_skills: Vec::new(),
        result_seq: Seq(fixture.facts.observed_seq.0 + 1),

        terminal_exit: None,
    };
    fixture.facts.jobs.push(job);
    fixture.facts.pending_results.push(result);
    fixture
}

fn add_running_jobs_to_capacity(facts: &mut thala_domain::facts::ClaimFacts, count: u32) {
    let template = facts.jobs[0].clone();
    for index in 0..count {
        let runtime = RuntimeEnvelope {
            runtime_instance_id: format!("capacity-runtime-{index}"),
            pid: 100 + u64::from(index),
            process_start_time: 200 + u64::from(index),
            process_group_id: 300 + u64::from(index),
            nonce: format!("capacity-nonce-{index}"),
        };
        let mut running = template.clone();
        running.r#ref = JobRef {
            job: JobId::from(format!("capacity-job-{index}")),
            attempt: 1,
        };
        running.stage = StageId::from(if index % 2 == 0 { "build" } else { "review" });
        let stage = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id == running.stage)
            .unwrap();
        running.persona = stage.persona;
        running.stage_contract_digest = stage.contract_digest();
        running.reservation = ReservationId::from(format!("capacity-reservation-{index}"));
        running.current = true;
        running.state = JobState::Launched(runtime.clone());
        running.last_runtime_envelope = Some(runtime);
        facts.jobs.push(running);
    }
    facts.resources.running_jobs_global = count;
}

#[test]
fn c3_1306_mechanical_failure_not_blocked() {
    let failure_classes = [
        FailureClass::RateLimited,
        FailureClass::WeeklyQuotaLow,
        FailureClass::WeeklyQuotaExhausted,
        FailureClass::Capacity,
        FailureClass::Auth,
        FailureClass::Sandbox,
        FailureClass::ExecutorConfig,
        FailureClass::ModelUnavailable,
        FailureClass::ModelMismatch,
        FailureClass::ContractViolation,
        FailureClass::OutputInvalid,
        FailureClass::Timeout,
        FailureClass::ProcessCrash,
        FailureClass::InputMutation,
        FailureClass::BranchMutation,
        FailureClass::Unknown,
    ];
    let mechanical = failure_classes
        .iter()
        .copied()
        .filter(|class| {
            matches!(
                class.recovery(),
                Recovery::Retry | Recovery::Reassign | Recovery::Wait(_)
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(mechanical.len(), 8);
    let semantic = failure_classes
        .iter()
        .copied()
        .filter(|class| matches!(class.recovery(), Recovery::Semantic))
        .collect::<Vec<_>>();
    assert!(!semantic.is_empty(), "fixture enumerates Semantic classes");

    for class in mechanical {
        let stage_id = if matches!(
            class.recovery(),
            Recovery::Retry | Recovery::Reassign | Recovery::Semantic
        ) || matches!(class, FailureClass::RateLimited | FailureClass::Capacity)
        {
            "review"
        } else {
            "unit-gate"
        };
        let mut fixture = failed_stage_facts(class, stage_id, builder_model());
        if stage_id == "review" {
            fixture.facts.evidence.retain(|evidence| {
                !evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-2"))
            });
        }
        let derivation = assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
        let step = continue_step(&derivation);
        let job = fixture
            .facts
            .jobs
            .iter()
            .find(|job| job.stage == StageId::from(stage_id))
            .expect("the failed attempt is present on its non-gate recovery stage");
        assert!(step.trace.reconciled.applied_results.iter().any(|result| {
            result.binding.job == job.r#ref && result.outcome == JobOutcome::Failed(class)
        }));
        assert!(step
            .actions()
            .iter()
            .all(|action| !matches!(action, NextAction::Blocked { .. })));

        match class.recovery() {
            Recovery::Retry => assert!(step.actions().iter().any(|action| matches!(
                action,
                NextAction::ReadyJob(next)
                    if next.stage == job.stage && next.attempt == job.r#ref.attempt + 1
            ))),
            Recovery::Reassign => assert!(step.actions().iter().any(|action| matches!(
                action,
                NextAction::ReadyJob(next)
                    if next.stage == job.stage && next.agent_model != job.agent_model
            ))),
            Recovery::Wait(WaitKind::RateLimit) => {
                fixture.facts.resources.subscriptions = vec![SubscriptionAvailability {
                    subscription: "fixture-rate-limited".into(),
                    agent_model: job.agent_model.clone(),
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
                let rate_limited_derivation =
                    assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
                let rate_limited_step = continue_step(&rate_limited_derivation);
                assert!(rate_limited_step
                    .trace
                    .reconciled
                    .applied_results
                    .iter()
                    .any(|result| result.binding.job == job.r#ref
                        && result.outcome == JobOutcome::Failed(FailureClass::RateLimited)));
                assert!(
                    rate_limited_step.actions().iter().any(|action| matches!(
                        action,
                        NextAction::Waiting(WaitingCondition::RateLimitRetryAfter {
                            subscription,
                            retry_after_secs: Some(30),
                        }) if subscription == "fixture-rate-limited"
                    )),
                    "actions={:?}; authorized={:?}; applied={:?}",
                    rate_limited_step.actions(),
                    rate_limited_step.trace.authorized,
                    rate_limited_step.trace.reconciled.applied_results
                );
                assert!(!rate_limited_step.actions().iter().any(|action| matches!(
                    action,
                    NextAction::ReadyJob(next) if next.stage == job.stage
                )));
            }
            Recovery::Wait(WaitKind::AgentCapacity) => {
                let mut capacity = failed_stage_facts(class, "review", builder_model());
                add_running_jobs_to_capacity(&mut capacity.facts, 2);
                let build_stage_contract = capacity
                    .facts
                    .plan
                    .as_ref()
                    .unwrap()
                    .stages
                    .iter()
                    .find(|stage| stage.id == StageId::from("build"))
                    .unwrap()
                    .contract_digest();
                for job in capacity
                    .facts
                    .jobs
                    .iter_mut()
                    .filter(|job| job.r#ref.job.0.starts_with("capacity-job-"))
                {
                    job.stage = StageId::from("build");
                    job.persona = Persona::Builder;
                    job.stage_contract_digest = build_stage_contract;
                }
                let capacity_derivation =
                    assert_paths(&capacity.facts, &capacity.git, &JudgmentStub::unavailable());
                assert!(continue_step(&capacity_derivation).actions().iter().any(
                    |action| matches!(action, NextAction::Waiting(WaitingCondition::AgentCapacity))
                ));
            }
            Recovery::Semantic | Recovery::Blocked => {
                unreachable!("the recovery filter admits only mechanical classes")
            }
        }
    }

    for class in semantic {
        let fixture = failed_stage_facts(class, "review", builder_model());
        let derivation = assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
        let step = continue_step(&derivation);
        let semantic_reference = JobRef {
            job: JobId::from("fixture-review-failure"),
            attempt: 1,
        };
        assert!(
            step.trace.reconciled.applied_results.iter().any(|result| {
                result.binding.job == semantic_reference
                    && result.outcome == JobOutcome::Failed(class)
            }),
            "class={class:?}; applied={:?}; history={:?}",
            step.trace.reconciled.applied_results,
            step.trace.reconciled.history_only
        );
        assert!(step.trace.producers.iter().any(|producer| matches!(
            producer,
            thala_domain::next_step::Producer::Stage {
                stage,
                reason: thala_domain::next_step::ProduceReason::SemanticRepair { failed_attempt },
                ..
            } if stage == &StageId::from("review")
                && failed_attempt == &semantic_reference
        )));
        assert!(step.trace.authorized.iter().any(|producer| matches!(
            producer,
            thala_domain::next_step::AuthorizedProducer::Stage {
                agent_model,
                reason: thala_domain::next_step::ProduceReason::SemanticRepair { failed_attempt },
                ..
            } if agent_model == &builder_model() && failed_attempt == &semantic_reference
        )));
    }
}

#[test]
fn c3_m2_selection_and_gate_change_questions_have_render_text() {
    let trace = DerivationTrace {
        reconciled: ReconcileSummary {
            applied_results: Vec::new(),
            history_only: Vec::new(),
            pending_git_ops: Vec::new(),
            target_moved_to: None,
            merge_reconciliation: None,
            current_tip: thala_domain::ids::CommitId::from("T0"),
            current_source: None,
            active_ship: None,
            children_terminal: Default::default(),
            running_current: Vec::new(),
            retry_counts: Default::default(),
            adversarial_rounds: 0,
        },
        definitions: thala_domain::next_step::DefinitionStatus {
            ok: true,
            problems: Vec::new(),
            low_confidence: Vec::new(),
        },
        criteria: Vec::new(),
        producers: Vec::new(),
        authorized: Vec::new(),
        removed: Vec::new(),
        scheduled: Vec::new(),
        judgments: Vec::new(),
        queue_event: None,
        derived_approval: None,
    };
    let step = NextStep::new(
        NextAction::AskMainAgent(Question::SelectCandidate {
            considered: BTreeSet::from([thala_domain::ids::CandidateId::from("candidate-1")]),
        }),
        vec![NextAction::AskMainAgent(Question::ApproveGateChange {
            gate: thala_domain::ids::GateId::from("unit"),
            candidate: thala_domain::ids::CandidateId::from("candidate-1"),
        })],
        Vec::new(),
        trace,
    );

    assert_eq!(
        thala_domain::projection::next_step_view(&step).actions,
        ["請主 agent 選擇 candidate", "請主 agent 核准 gate 變更"]
    );
}

#[test]
fn c3_m2_resync_operation_has_render_text() {
    let step = NextStep::new(
        NextAction::GitOperation(thala_domain::next_step::GitOperationIntent::Resync {
            source: thala_domain::ids::CandidateId::from("candidate-1"),
            source_commit: thala_domain::ids::CommitId::from("source-commit"),
            new_base: thala_domain::ship_candidate::TargetTip {
                repo: "repo".into(),
                branch: "main".into(),
                commit: "target-1".into(),
            },
        }),
        Vec::new(),
        Vec::new(),
        empty_m2_trace(),
    );

    assert_eq!(
        thala_domain::projection::next_step_view(&step).actions,
        ["git 操作：sync candidate 到新 target"]
    );
}

#[test]
fn c3_m2_new_question_and_skill_blockers_have_render_text() {
    let step = NextStep::new(
        NextAction::Blocked {
            reason: BlockedReason::RequiredSkillMissing {
                name: "missing-digest".into(),
            },
        },
        vec![
            NextAction::Blocked {
                reason: BlockedReason::RequiredSkillInvalid {
                    name: "fixture-skill".into(),
                },
            },
            NextAction::AskMainAgent(Question::FindingDisposition {
                evidence: EvidenceId::from("finding-evidence"),
                finding: "finding-1".into(),
            }),
        ],
        Vec::new(),
        empty_m2_trace(),
    );

    assert_eq!(
        thala_domain::projection::next_step_view(&step).actions,
        [
            "目前受阻：缺少必要 skill missing-digest",
            "目前受阻：必要 skill fixture-skill 無效",
            "請主 agent 決定發現事項 finding-1 的處置",
        ]
    );
}

#[test]
fn c3_1338_restart_reconcile_has_exit() {
    let mut fixture = fixture();
    fixture.facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-1"))
    });
    let stage = fixture
        .facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("unit-gate"))
        .unwrap()
        .clone();
    let input = fixture.facts.jobs[0].input.clone();
    let runtime = RuntimeEnvelope {
        runtime_instance_id: "runtime-after-restart".into(),
        pid: 45,
        process_start_time: 67,
        process_group_id: 89,
        nonce: "nonce-after-restart".into(),
    };
    let running_ref = JobRef {
        job: JobId::from("restart-unit-gate"),
        attempt: 2,
    };
    let old_runtime = RuntimeEnvelope {
        runtime_instance_id: "runtime-before-restart".into(),
        pid: 44,
        process_start_time: 55,
        process_group_id: 66,
        nonce: "nonce-before-restart".into(),
    };
    let old_attempt = JobRef {
        job: running_ref.job.clone(),
        attempt: running_ref.attempt - 1,
    };
    let old_attempt_job = Job {
        r#ref: old_attempt.clone(),
        claim: fixture.facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona: stage.persona,
        agent_model: reviewer_model(),
        shell: Shell::Bash,
        stage_contract_digest: stage.contract_digest(),
        input: input.clone(),
        reservation: ReservationId::from("old-attempt-reservation"),
        generation: 0,
        state: JobState::Terminal { collected: true },
        last_runtime_envelope: Some(old_runtime.clone()),
        current: false,
    };
    let running_generation = 1;
    let restarted_generation = generation_after(running_generation, &RuntimeEvent::DaemonRestart);
    assert_eq!(restarted_generation, running_generation);
    fixture.facts.jobs.push(old_attempt_job.clone());
    fixture.facts.jobs.push(Job {
        r#ref: running_ref.clone(),
        claim: fixture.facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona: stage.persona,
        agent_model: reviewer_model(),
        shell: Shell::Bash,
        stage_contract_digest: stage.contract_digest(),
        input,
        reservation: ReservationId::from("running-reservation"),
        generation: restarted_generation,
        state: JobState::Launched(runtime.clone()),
        last_runtime_envelope: Some(runtime),
        current: true,
    });
    let late_result = JobResult {
        binding: JobResultBinding {
            job: old_attempt.clone(),
            stage_contract_digest: old_attempt_job.stage_contract_digest,
            input_manifest_digest: old_attempt_job.input.digest(),
            runtime_instance_id: "stale-runtime-result".into(),
            resolved_agent_model: old_attempt_job.agent_model.clone(),

            actual_build: None,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::json!({"late": true}),
        },
        used_skills: Vec::new(),
        result_seq: Seq(fixture.facts.observed_seq.0 + 1),

        terminal_exit: None,
    };
    assert_eq!(late_result.binding.job, old_attempt);
    assert_eq!(late_result.binding.job.job, running_ref.job);
    assert!(late_result.binding.job.attempt < running_ref.attempt);
    fixture.facts.pending_results.push(late_result);
    fixture.facts.git_operations.push(GitOperation {
        id: OperationId::from("pending-pr"),
        claim: fixture.facts.claim.id.clone(),
        kind: GitOperationKind::CreatePullRequest,
        expected_source: None,
        expected_target: None,
        strategy: None,
        expected_result: None,
        ship_candidate: None,
        candidate: None,
        child_candidate: None,
        requested_seq: Seq(fixture.facts.observed_seq.0 + 1),
        result: None,
    });
    let derivation = assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
    let step = continue_step(&derivation);
    let running_job = fixture
        .facts
        .jobs
        .iter()
        .find(|job| job.r#ref == running_ref)
        .unwrap();
    assert_eq!(running_job.generation, restarted_generation);
    assert!(matches!(running_job.state, JobState::Launched(_)));
    assert!(step
        .trace
        .reconciled
        .running_current
        .contains(&running_job.r#ref));
    assert!(step
        .trace
        .reconciled
        .history_only
        .iter()
        .any(|(reference, mismatches)| {
            reference == &old_attempt
                && mismatches == &[thala_domain::job::BindingMismatch::RuntimeInstance]
        }));
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::Waiting(
            WaitingCondition::RunningJob(_) | WaitingCondition::GitOperationPending(_)
        )
    )));
    assert!(!step.actions().is_empty());
}

fn eight_rounds(deadline_passed: bool) -> common::Fixture {
    let mut fixture = fixture();
    fixture.facts.blocked_deadline_passed = deadline_passed;
    let source = fixture.facts.candidates[0].clone();
    let surfaces = source
        .surfaces(fixture.facts.spec.content_digest())
        .surfaces;
    let first = fixture
        .facts
        .evidence
        .iter_mut()
        .find(|evidence| {
            evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-2"))
        })
        .unwrap();
    first.producer = EvidenceProducer::Reviewer { round: 1 };
    first.verdict = EvidenceVerdict::Fail {
        findings: vec![Finding {
            id: "review-fail-1".into(),
            disposition: FindingDisposition::ReReview,
        }],
    };
    for round in 2..=8 {
        fixture.facts.evidence.push(
            Evidence::new(
                Evidence {
                    id: EvidenceId::from(format!("review-fail-{round}")),
                    claim: fixture.facts.claim.id.clone(),
                    subject: EvidenceSubject::Candidate(source.id.clone()),
                    producer: EvidenceProducer::Reviewer { round },
                    criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-2")]),
                    required_surfaces: surfaces.clone(),
                    verdict: EvidenceVerdict::Fail {
                        findings: vec![Finding {
                            id: format!("finding-{round}"),
                            disposition: FindingDisposition::ReReview,
                        }],
                    },
                    origin: JobRef {
                        job: JobId::from(format!("review-job-{round}")),
                        attempt: 1,
                    },
                    provenance: Provenance {
                        agent_model: reviewer_model(),
                        persona: Persona::Reviewer,
                        workflow_kind: WorkflowKind::SatisfyUntilDone,
                        candidate_origin: None,
                    },
                    freshness: None,
                    accepted: true,
                },
                Persona::Reviewer,
            )
            .expect("reviewer evidence is valid"),
        );
    }
    fixture
}

#[test]
fn s7_4_r22_eight_rounds_blocked() {
    for (deadline_passed, should_ask) in [(false, false), (true, true)] {
        let fixture = eight_rounds(deadline_passed);
        let derivation = assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
        let step = continue_step(&derivation);
        assert!(step.actions().iter().any(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::AdversarialReviewExhausted { rounds: 8 }
            }
        )));
        assert_eq!(
            step.actions().iter().any(|action| matches!(
                action,
                NextAction::AskMainAgent(Question::ResolveBlocked(_))
            )),
            should_ask
        );
        assert!(!step.actions().iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(job) if job.persona == Persona::Reviewer
        )));
    }
}

#[test]
fn s7_4_cancel_is_reject_with_reason() {
    let mut fixture = fixture();
    let reject_id = DecisionId::from("decision-reject");
    let reject_reason = NonEmptyString::new("cancelled by main agent").unwrap();
    fixture
        .facts
        .decisions
        .push(thala_domain::decision::Decision {
            id: reject_id.clone(),
            claim: Some(fixture.facts.claim.id.clone()),
            kind: thala_domain::decision::DecisionKind::Reject {
                reason: reject_reason.clone(),
            },
            seq: Seq(fixture.facts.observed_seq.0 + 1),
        });
    fixture.facts.claim.closure = Some(Closure::Reject {
        reason: reject_reason.clone(),
        decided_by: reject_id.clone(),
    });
    assert!(fixture.facts.decisions.iter().any(|decision| {
        decision.id == reject_id
            && decision.claim.as_ref() == Some(&fixture.facts.claim.id)
            && matches!(
                &decision.kind,
                thala_domain::decision::DecisionKind::Reject { reason }
                    if reason == &reject_reason
            )
    }));
    assert!(matches!(
        &fixture.facts.claim.closure,
        Some(Closure::Reject { reason, decided_by })
            if reason == &reject_reason && decided_by == &reject_id
    ));
    let derivation = assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
    assert!(matches!(
        derivation,
        Derivation::Close(Closure::Reject { .. })
    ));
}

#[test]
fn s17_2_blocked_ask_only_after_deadline() {
    for (deadline_passed, should_ask) in [(false, false), (true, true)] {
        let fixture = eight_rounds(deadline_passed);
        let derivation = assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
        let step = continue_step(&derivation);
        assert_eq!(
            step.actions().iter().any(|action| matches!(
                action,
                NextAction::AskMainAgent(Question::ResolveBlocked(_))
            )),
            should_ask
        );
        assert!(step
            .actions()
            .iter()
            .any(|action| matches!(action, NextAction::Blocked { .. })));
    }
}
