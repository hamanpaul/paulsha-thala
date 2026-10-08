mod common;

use common::{assert_paths, continue_step, ensure_claim_budget, fixture};
use std::collections::BTreeSet;
use thala_domain::authorization::AgentModel;
use thala_domain::closure::Closure;
use thala_domain::evidence::{
    Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict, Finding, FindingDisposition,
    Provenance,
};
use thala_domain::git_operation::{GitOperation, GitOperationKind};
use thala_domain::ids::{
    AcceptanceCriterionId, DecisionId, EvidenceId, JobId, NonEmptyString, OperationId,
    ReservationId, Seq, StageId,
};
use thala_domain::job::{
    FailureClass, InputManifest, Job, JobOutcome, JobRef, JobResult, JobResultBinding, JobState,
    RuntimeEnvelope, Shell,
};
use thala_domain::next_step::{BlockedReason, Derivation, NextAction, Question, WaitingCondition};
use thala_domain::persona::Persona;
use thala_domain::workflow::WorkflowKind;
use thala_testkit::builders::{builder_model, reviewer_model};
use thala_testkit::judgment_stub::JudgmentStub;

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
    let (repair, _) = disposition_case(FindingDisposition::Repair);
    assert_eq!(repair.len(), 1);
    assert!(matches!(
        &repair[0],
        NextAction::ReadyJob(job) if job.persona == Persona::Builder
    ));

    let (rereview, _) = disposition_case(FindingDisposition::ReReview);
    assert_eq!(rereview.len(), 1);
    assert!(matches!(
        &rereview[0],
        NextAction::ReadyJob(job) if job.persona == Persona::Reviewer
    ));

    let (spec_issue, _) = disposition_case(FindingDisposition::SpecIssue);
    assert!(spec_issue.iter().any(|action| matches!(
        action,
        NextAction::AskMainAgent(Question::ApproveSpecChange { .. })
    )));

    let (_, derivation) = disposition_case(FindingDisposition::Repair);
    let step = continue_step(&derivation);
    let view = thala_domain::projection::next_step_view(step);
    assert_eq!(view.actions.len(), step.actions().len());
    let requested = Ok(Box::new(step.actions()[0].clone()));
    assert_eq!(thala_domain::projection::admit(step, &requested), Ok(()));
}

#[test]
fn c3_1170_projected_action_is_admitted() {
    let fixture = fixture();
    let derivation = assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
    let step = continue_step(&derivation);
    let view = thala_domain::projection::next_step_view(step);
    assert_eq!(view.actions.len(), step.actions().len());
    assert!(
        thala_domain::projection::admit(step, &Ok(Box::new(step.actions()[0].clone()))).is_ok()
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
    assert!(continue_step(&derivation)
        .actions()
        .iter()
        .any(|action| matches!(
            action,
            NextAction::ReadyJob(job) if job.persona == Persona::Builder
        )));
}

fn failed_stage_facts(class: FailureClass, stage_id: &str, model: AgentModel) -> common::Fixture {
    let mut fixture = fixture();
    ensure_claim_budget(&mut fixture.facts);
    fixture.facts.authorization.independence =
        thala_domain::authorization::IndependenceRequirement::None;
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
        },
        outcome: JobOutcome::Failed(class),
        used_skills: Vec::new(),
        result_seq: Seq(fixture.facts.observed_seq.0 + 1),
    };
    fixture.facts.jobs.push(job);
    fixture.facts.pending_results.push(result);
    fixture
}

#[test]
fn c3_1306_mechanical_failure_not_blocked() {
    let mechanical = [
        FailureClass::Timeout,
        FailureClass::ProcessCrash,
        FailureClass::WeeklyQuotaLow,
        FailureClass::WeeklyQuotaExhausted,
        FailureClass::ModelUnavailable,
        FailureClass::ModelMismatch,
        FailureClass::RateLimited,
        FailureClass::Capacity,
    ];
    for class in mechanical {
        let fixture = failed_stage_facts(class, "unit-gate", builder_model());
        let derivation = assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
        assert!(
            continue_step(&derivation)
                .actions()
                .iter()
                .any(|action| matches!(action, NextAction::ReadyJob(_))),
            "{class:?} must have a mechanical path"
        );
        assert!(
            continue_step(&derivation)
                .actions()
                .iter()
                .all(|action| !matches!(action, NextAction::Blocked { .. })),
            "{class:?} must not become blocked"
        );
    }

    let fixture = failed_stage_facts(
        FailureClass::ContractViolation,
        "unit-gate",
        builder_model(),
    );
    let derivation = assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
    assert!(continue_step(&derivation)
        .trace
        .authorized
        .iter()
        .any(|producer| matches!(
            producer,
            thala_domain::next_step::AuthorizedProducer::Stage { agent_model, .. }
                if agent_model == &builder_model()
        )));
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
    fixture.facts.jobs.push(Job {
        r#ref: JobRef {
            job: JobId::from("running-unit-gate"),
            attempt: 1,
        },
        claim: fixture.facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona: stage.persona,
        agent_model: reviewer_model(),
        shell: Shell::Bash,
        stage_contract_digest: stage.contract_digest(),
        input,
        reservation: ReservationId::from("running-reservation"),
        generation: 0,
        state: JobState::Launched(runtime.clone()),
        last_runtime_envelope: Some(runtime),
        current: true,
    });
    let old = fixture.facts.jobs[0].clone();
    fixture.facts.pending_results.push(JobResult {
        binding: JobResultBinding {
            job: old.r#ref,
            stage_contract_digest: old.stage_contract_digest,
            input_manifest_digest: old.input.digest(),
            runtime_instance_id: "old-runtime".into(),
            resolved_agent_model: old.agent_model,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::json!({"late": true}),
        },
        used_skills: Vec::new(),
        result_seq: Seq(fixture.facts.observed_seq.0 + 1),
    });
    fixture.facts.git_operations.push(GitOperation {
        id: OperationId::from("pending-pr"),
        claim: fixture.facts.claim.id.clone(),
        kind: GitOperationKind::CreatePullRequest,
        expected_source: None,
        expected_target: None,
        strategy: None,
        expected_result: None,
        ship_candidate: None,
        requested_seq: Seq(fixture.facts.observed_seq.0 + 1),
        result: None,
    });
    let derivation = assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
    let step = continue_step(&derivation);
    assert!(!step.trace.reconciled.history_only.is_empty());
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
    fixture.facts.claim.closure = Some(Closure::Reject {
        reason: NonEmptyString::new("cancelled by main agent").unwrap(),
        decided_by: DecisionId::from("decision-reject"),
    });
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
