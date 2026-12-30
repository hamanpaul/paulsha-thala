#[allow(dead_code)]
mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::{continue_step, ensure_claim_budget};
use thala_domain::authorization::AgentModel;
use thala_domain::candidate::{CandidateOrigin, Surface};
use thala_domain::decision::{Decision, DecisionKind};
use thala_domain::digest::Digest;
use thala_domain::evidence::{
    evidence_admissible, evidence_applicability, Applicability, Evidence, EvidenceProducer,
    EvidenceSubject, EvidenceVerdict, NotApplicableReason, Provenance,
};
use thala_domain::facts::ClaimFacts;
use thala_domain::gate::{gate_self_modification, Gate, GateIdentity};
use thala_domain::ids::{
    AcceptanceCriterionId, BuildId, CommitId, DecisionId, EvidenceId, GateId, GateRevision, JobId,
    ReservationId, Seq, StageId, TreeId, WorkDiffId,
};
use thala_domain::job::{
    accept_job_result, BindingMismatch, InputManifest, Job, JobOutcome, JobRef, JobResult,
    JobResultBinding, JobState, ResultAcceptance, RuntimeEnvelope, Shell,
};
use thala_domain::next_step::{
    BlockedReason, DefinitionProblem, Diagnostic, NextAction, Producer, Question,
};
use thala_domain::persona::Persona;
use thala_domain::plan::{validate_plan_against_gates, GatePin, PlanValidationError, StageOutput};
use thala_domain::ports::{DeterministicFallback, GitHistoryPort};
use thala_domain::ship_candidate::{
    ship_eligibility, MergeStrategy, ShipBlocker, ShipCandidate, ShipEligibility, TargetTip,
};
use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
use thala_domain::workflow::WorkflowKind;
use thala_testkit::builders::{
    assert_both_paths, assert_both_paths_with_git, assert_both_paths_with_plan_validation_error,
    facts_git_for_test, reviewer_model, ClaimFactsBuilder,
};
use thala_testkit::git_sim::SimGit;

fn development_facts() -> ClaimFacts {
    ClaimFactsBuilder::development_m2()
        .accepted_candidate("c4-source-tree", "T0")
        .build()
}

fn candidate(facts: &ClaimFacts) -> &thala_domain::candidate::Candidate {
    &facts.candidates[0]
}

fn gate(facts: &ClaimFacts, id: &str) -> Gate {
    facts
        .gates
        .iter()
        .find(|gate| gate.id == GateId::from(id))
        .expect("fixture gate exists")
        .clone()
}

fn gate_evidence(
    facts: &ClaimFacts,
    gate: &Gate,
    criterion: &str,
    origin: &JobRef,
    required_surfaces: BTreeMap<Surface, Digest>,
    verdict: EvidenceVerdict,
) -> Evidence {
    Evidence {
        id: EvidenceId::from(format!("evidence-{criterion}-{}", gate.id)),
        claim: facts.claim.id.clone(),
        subject: EvidenceSubject::Candidate(candidate(facts).id.clone()),
        producer: EvidenceProducer::Gate {
            identity: gate.identity(),
        },
        criteria: BTreeSet::from([AcceptanceCriterionId::from(criterion)]),
        required_surfaces,
        verdict,
        origin: origin.clone(),
        provenance: Provenance {
            agent_model: reviewer_model(),
            persona: Persona::Reviewer,
            workflow_kind: WorkflowKind::SatisfyUntilDone,
            candidate_origin: Some(candidate(facts).lineage.origin.clone()),
        },
        freshness: None,
        accepted: false,
    }
}

fn gate_job_result(
    facts: &ClaimFacts,
    stage_id: &str,
    reference: &str,
    expected_build: Option<BuildId>,
    actual_build: Option<BuildId>,
    outcome: JobOutcome,
    terminal_exit: Option<i32>,
) -> (Job, JobResult) {
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from(stage_id))
        .expect("fixture plan stage exists");
    let job_ref = JobRef {
        job: JobId::from(reference),
        attempt: 1,
    };
    let runtime = RuntimeEnvelope {
        runtime_instance_id: format!("runtime-{reference}"),
        pid: 13,
        process_start_time: 14,
        process_group_id: 15,
        nonce: format!("nonce-{reference}"),
    };
    let input = InputManifest {
        skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
        required_skill_digests: stage.required_skill_digests.clone(),
        seed_inputs: BTreeMap::new(),
        candidate_input: Some(candidate(facts).id.clone()),
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build,
        child_inputs: BTreeMap::new(),
    };
    let job = Job {
        r#ref: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona: Persona::Reviewer,
        agent_model: reviewer_model(),
        shell: Shell::Bash,
        stage_contract_digest: stage.contract_digest(),
        input: input.clone(),
        reservation: ReservationId::from(format!("reservation-{reference}")),
        generation: 1,
        state: JobState::Terminal { collected: true },
        last_runtime_envelope: Some(runtime.clone()),
        current: false,
    };
    let result = JobResult {
        binding: JobResultBinding {
            job: job_ref,
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: input.digest(),
            runtime_instance_id: runtime.runtime_instance_id,
            resolved_agent_model: job.agent_model.clone(),
            actual_build,
        },
        outcome,
        used_skills: Vec::new(),
        result_seq: Seq(facts.observed_seq.0 + 1),
        terminal_exit,
    };
    (job, result)
}

fn candidate_tree_gate_source_facts() -> (ClaimFacts, SimGit, CommitId, GateIdentity) {
    let mut facts = development_facts();
    ensure_claim_budget(&mut facts);
    let mut git = SimGit::new();
    let target = CommitId::from("T0");
    git.seed_branch_history(
        &facts.claim.repo,
        &facts.claim.target_branch,
        std::slice::from_ref(&target),
    );
    let candidate_commit = git.commit_with_work_diff(
        std::slice::from_ref(&target),
        TreeId::from("candidate-edited-gate-tree"),
        WorkDiffId::from("candidate-edited-gate-diff"),
    );
    let unit_identity = gate(&facts, "unit").identity();
    facts.gate_sources.insert(unit_identity, candidate_commit);
    let mut planner = facts.plan.as_ref().unwrap().stages[0].clone();
    planner.id = StageId::from("planner");
    planner.persona = Persona::Planner;
    planner.inputs = vec![thala_domain::plan::StageInput::Spec];
    planner.outputs = vec![thala_domain::plan::StageOutput::Plan];
    facts.plan.as_mut().unwrap().stages.push(planner);
    (facts, git, target, unit_identity)
}

fn surfaces_for_candidate(facts: &ClaimFacts) -> BTreeMap<Surface, Digest> {
    candidate(facts)
        .surfaces(facts.spec.content_digest())
        .surfaces
}

fn validate_with_facts(facts: &ClaimFacts) -> Result<(), Vec<PlanValidationError>> {
    let skills = facts
        .snapshots
        .get(&SnapshotKind::SkillList)
        .and_then(|snapshot| match &snapshot.body {
            SnapshotBody::SkillList(skills) => Some(skills),
            _ => None,
        })
        .unwrap();
    validate_plan_against_gates(
        facts.plan.as_ref().unwrap(),
        None,
        &facts.gates,
        &facts.gate_sources,
        &|_| true,
        skills,
        &facts.spec,
        &facts.workflow,
    )
}

#[test]
fn c4_380_unpinned_gate_plan_rejected() {
    let mut facts = development_facts();
    let unit = gate(&facts, "unit");
    let mut no_unit_pin = facts.plan.clone().unwrap();
    no_unit_pin
        .gate_pins
        .retain(|pin| pin.gate != GateId::from("unit"));
    assert!(matches!(
        thala_domain::plan::validate_plan(&no_unit_pin, &facts.spec, &facts.workflow),
        thala_domain::plan::PlanValidation::Invalid(errors)
            if errors.contains(&PlanValidationError::AutomatedCriterionNotPinned(
                AcceptanceCriterionId::from("AC-1")
            ))
    ));
    let mut unpinned = facts.plan.clone().unwrap();
    unpinned
        .gate_pins
        .iter_mut()
        .find(|pin| pin.gate == GateId::from("unit"))
        .unwrap()
        .revision = GateRevision(2);
    assert!(matches!(
        validate_plan_against_gates(
            &unpinned,
            None,
            &facts.gates,
            &facts.gate_sources,
            &|_| true,
            facts.snapshots.get(&SnapshotKind::SkillList).and_then(|snapshot| match &snapshot.body { SnapshotBody::SkillList(skills) => Some(skills), _ => None }).unwrap(),
            &facts.spec,
            &facts.workflow,
        ),
        Err(errors) if errors.contains(&PlanValidationError::GatePinUnresolved(GatePin {
            gate: GateId::from("unit"), revision: GateRevision(2)
        }))
    ));
    let evidence = &facts.evidence[0];
    assert_eq!(
        evidence_applicability(
            evidence,
            &evidence.subject,
            &candidate(&facts).surfaces(facts.spec.content_digest()),
            &unpinned
                .gate_pins
                .iter()
                .map(GatePin::identity)
                .collect::<Vec<_>>(),
        ),
        Applicability::NotApplicable(NotApplicableReason::GateNotPinned(unit.identity()))
    );
    let mut unresolved_facts = facts.clone();
    unresolved_facts.plan = Some(unpinned.clone());
    let unresolved = assert_both_paths(&unresolved_facts, &DeterministicFallback);
    let unresolved_step = continue_step(&unresolved);
    assert!(!unresolved_step.trace.definitions.ok);
    assert!(unresolved_step
        .trace
        .definitions
        .problems
        .contains(&DefinitionProblem::PlanInvalid));
    assert!(unresolved_step.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-1")
            && !matches!(
                criterion.verdict,
                thala_domain::next_step::CriterionVerdict::Satisfied { .. }
            )
    }));
    assert!(
        validate_with_facts(&facts).is_ok(),
        "pinned unit gate is the positive control"
    );

    let mut revised_gate = unit;
    revised_gate.revision = GateRevision(2);
    let revised_identity = revised_gate.identity();
    facts.gates.push(revised_gate);
    facts
        .gate_sources
        .insert(revised_identity, CommitId::from("T0"));
    facts.plan = Some(unpinned);
    let revised_evidence = facts
        .evidence
        .iter_mut()
        .find(|evidence| {
            evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-1"))
        })
        .unwrap();
    revised_evidence.producer = EvidenceProducer::Gate {
        identity: revised_identity,
    };
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    assert!(continue_step(&derivation)
        .trace
        .criteria
        .iter()
        .any(|criterion| {
            criterion.id == AcceptanceCriterionId::from("AC-1")
                && matches!(
                    criterion.verdict,
                    thala_domain::next_step::CriterionVerdict::Satisfied { .. }
                )
        }));
}

#[test]
fn c4_379_builder_payload_green_is_not_evidence() {
    // Builder-produced Evidence is rejected by Evidence::new before it can enter ClaimFacts,
    // so this constructor boundary has no facts/store two-path form.
    let facts = development_facts();
    let unit = gate(&facts, "unit");
    let origin = JobRef {
        job: JobId::from("c4-builder-payload"),
        attempt: 1,
    };
    let mut evidence = gate_evidence(
        &facts,
        &unit,
        "AC-1",
        &origin,
        surfaces_for_candidate(&facts),
        EvidenceVerdict::Pass,
    );
    evidence.provenance.persona = Persona::Builder;
    assert_eq!(
        Evidence::new(evidence, Persona::Builder),
        Err(thala_domain::ids::DomainError::EvidenceBuilderOrigin)
    );
}

#[test]
fn c4_379_failed_result_cannot_yield_pass_evidence() {
    let mut facts = development_facts();
    ensure_claim_budget(&mut facts);
    let unit = gate(&facts, "unit");
    let (job, failed) = gate_job_result(
        &facts,
        "unit-gate",
        "c4-failed-gate-job",
        Some(BuildId::of_candidate(&candidate(&facts).identity)),
        Some(BuildId::of_candidate(&candidate(&facts).identity)),
        JobOutcome::Failed(thala_domain::job::FailureClass::OutputInvalid),
        Some(1),
    );
    let pass = gate_evidence(
        &facts,
        &unit,
        "AC-1",
        &job.r#ref,
        surfaces_for_candidate(&facts),
        EvidenceVerdict::Pass,
    );
    assert_eq!(
        evidence_admissible(
            &pass,
            &job,
            &[(failed.clone(), ResultAcceptance::Applied)],
            &facts.gates,
            &facts.candidates
        ),
        Err(thala_domain::ids::DomainError::EvidenceOriginNotCompleted)
    );

    facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-1"))
    });
    facts.jobs.push(job);
    facts.pending_results.push(failed);
    facts.evidence.push(pass.clone());
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let step = continue_step(&derivation);
    assert!(step.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-1")
            && matches!(
                criterion.verdict,
                thala_domain::next_step::CriterionVerdict::Missing
            )
    }));
    assert!(
        step.actions().iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(job) if job.stage == StageId::from("unit-gate")
        )),
        "failed gate execution remains history-only and dispatches again: {step:?}"
    );

    let (positive_job, completed) = gate_job_result(
        &facts,
        "unit-gate",
        "c4-completed-gate-job",
        Some(BuildId::of_candidate(&candidate(&facts).identity)),
        Some(BuildId::of_candidate(&candidate(&facts).identity)),
        JobOutcome::Completed {
            payload: serde_json::json!({"probe":"green"}),
        },
        Some(0),
    );
    let mut accepted = pass;
    accepted.origin = completed.binding.job.clone();
    accepted.accepted = true;
    assert!(evidence_admissible(
        &accepted,
        &positive_job,
        &[(completed.clone(), ResultAcceptance::Applied)],
        &facts.gates,
        &facts.candidates
    )
    .is_ok());
    let mut positive_facts = facts.clone();
    positive_facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-1"))
    });
    positive_facts.jobs.push(positive_job);
    positive_facts.pending_results.push(completed);
    positive_facts.evidence.push(accepted.clone());
    let derivation = assert_both_paths(&positive_facts, &DeterministicFallback);
    let step = continue_step(&derivation);
    assert!(step.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-1")
            && matches!(&criterion.verdict, thala_domain::next_step::CriterionVerdict::Satisfied { evidence } if evidence == &accepted.id)
    }));
}

#[test]
fn c4_379_completed_with_nonzero_exit_cannot_yield_pass_evidence() {
    let mut facts = development_facts();
    let unit = gate(&facts, "unit");
    let expected = Some(BuildId::of_candidate(&candidate(&facts).identity));
    for (reference, exit) in [("c4-exit-two", Some(2)), ("c4-exit-missing", None)] {
        let (job, result) = gate_job_result(
            &facts,
            "unit-gate",
            reference,
            expected,
            expected,
            JobOutcome::Completed {
                payload: serde_json::json!({"probe":"green"}),
            },
            exit,
        );
        let pass = gate_evidence(
            &facts,
            &unit,
            "AC-1",
            &job.r#ref,
            surfaces_for_candidate(&facts),
            EvidenceVerdict::Pass,
        );
        assert_eq!(
            evidence_admissible(
                &pass,
                &job,
                &[(result, ResultAcceptance::Applied)],
                &facts.gates,
                &facts.candidates
            ),
            Err(thala_domain::ids::DomainError::EvidenceOriginNotCompleted)
        );
    }
    let (job, result) = gate_job_result(
        &facts,
        "unit-gate",
        "c4-fail-verdict-exit-two",
        expected,
        expected,
        JobOutcome::Completed {
            payload: serde_json::json!({"probe":"red"}),
        },
        Some(2),
    );
    let fail = gate_evidence(
        &facts,
        &unit,
        "AC-1",
        &job.r#ref,
        surfaces_for_candidate(&facts),
        EvidenceVerdict::Fail {
            findings: Vec::new(),
        },
    );
    assert!(evidence_admissible(
        &fail,
        &job,
        &[(result.clone(), ResultAcceptance::Applied)],
        &facts.gates,
        &facts.candidates
    )
    .is_ok());

    let (job, result) = gate_job_result(
        &facts,
        "unit-gate",
        "c4-nonzero-exit-both-paths",
        expected,
        expected,
        JobOutcome::Completed {
            payload: serde_json::json!({"probe":"green"}),
        },
        Some(2),
    );
    let mut rejected = gate_evidence(
        &facts,
        &unit,
        "AC-1",
        &job.r#ref,
        surfaces_for_candidate(&facts),
        EvidenceVerdict::Pass,
    );
    rejected.accepted = false;
    facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-1"))
    });
    facts.jobs.push(job);
    facts.pending_results.push(result);
    facts.evidence.push(rejected);
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    assert!(continue_step(&derivation)
        .trace
        .criteria
        .iter()
        .any(|criterion| {
            criterion.id == AcceptanceCriterionId::from("AC-1")
                && matches!(
                    criterion.verdict,
                    thala_domain::next_step::CriterionVerdict::Missing
                )
        }));
}

#[test]
fn c4_379_payload_verdict_is_not_evidence_verdict() {
    // §13.8 wp6-dev-04: M2 checks admission only; harvest verdict formation belongs to M3.
    let facts = development_facts();
    let unit = gate(&facts, "unit");
    let expected = Some(BuildId::of_candidate(&candidate(&facts).identity));
    let (job, result) = gate_job_result(
        &facts,
        "unit-gate",
        "c4-payload-verdict-job",
        expected,
        expected,
        JobOutcome::Completed {
            payload: serde_json::json!({"verdict":"pass"}),
        },
        Some(1),
    );
    let evidence = gate_evidence(
        &facts,
        &unit,
        "AC-1",
        &job.r#ref,
        surfaces_for_candidate(&facts),
        EvidenceVerdict::Pass,
    );
    let JobOutcome::Completed { payload } = &result.outcome else {
        unreachable!("fixture result is completed")
    };
    assert_eq!(payload["verdict"], "pass");
    assert_eq!(
        evidence_admissible(
            &evidence,
            &job,
            &[(result.clone(), ResultAcceptance::Applied)],
            &facts.gates,
            &facts.candidates
        ),
        Err(thala_domain::ids::DomainError::EvidenceOriginNotCompleted)
    );

    let mut successful_result = result.clone();
    successful_result.terminal_exit = Some(0);
    assert!(evidence_admissible(
        &evidence,
        &job,
        &[(successful_result.clone(), ResultAcceptance::Applied)],
        &facts.gates,
        &facts.candidates
    )
    .is_ok());

    let mut successful_facts = facts.clone();
    successful_facts.evidence.retain(|existing| {
        !existing
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-1"))
    });
    let mut accepted_evidence = evidence.clone();
    accepted_evidence.accepted = true;
    successful_facts.jobs.push(job.clone());
    successful_facts
        .pending_results
        .push(successful_result.clone());
    successful_facts.evidence.push(accepted_evidence.clone());

    let mut invalid_facts = facts;
    invalid_facts.evidence.retain(|existing| {
        !existing
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-1"))
    });
    invalid_facts.jobs.push(job);
    invalid_facts.pending_results.push(result);
    invalid_facts.evidence.push(evidence);
    let derivation = assert_both_paths(&invalid_facts, &DeterministicFallback);
    assert!(continue_step(&derivation)
        .trace
        .criteria
        .iter()
        .any(|criterion| {
            criterion.id == AcceptanceCriterionId::from("AC-1")
                && matches!(
                    criterion.verdict,
                    thala_domain::next_step::CriterionVerdict::Missing
                )
        }));

    let successful_derivation = assert_both_paths(&successful_facts, &DeterministicFallback);
    assert!(continue_step(&successful_derivation)
        .trace
        .criteria
        .iter()
        .any(|criterion| {
            criterion.id == AcceptanceCriterionId::from("AC-1")
                && matches!(&criterion.verdict, thala_domain::next_step::CriterionVerdict::Satisfied { evidence } if evidence == &accepted_evidence.id)
        }));
}

#[test]
fn c4_715_probe_gate_pass_does_not_satisfy_pinned_gate() {
    let mut facts = development_facts();
    ensure_claim_budget(&mut facts);
    let probe = Gate {
        id: GateId::from("unit-probe"),
        revision: GateRevision(1),
        how_to_execute: "cargo test --probe".into(),
        required_environment: String::new(),
        evidence_surfaces: BTreeSet::from([Surface::Spec]),
        ship_required: false,
        implementation_paths: BTreeSet::new(),
    };
    let identity = probe.identity();
    facts.gates.push(probe);
    let expected = BuildId::of_candidate(&candidate(&facts).identity);
    let (job, result) = gate_job_result(
        &facts,
        "unit-gate",
        "c4-probe-gate-result",
        Some(expected),
        Some(expected),
        JobOutcome::Completed {
            payload: serde_json::json!({"probe":"pass"}),
        },
        Some(0),
    );
    let ev = gate_evidence(
        &facts,
        facts.gates.last().unwrap(),
        "AC-1",
        &job.r#ref,
        BTreeMap::from([(Surface::Spec, facts.spec.content_digest())]),
        EvidenceVerdict::Pass,
    );
    let mut ev = ev;
    ev.accepted = true;
    facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-1"))
    });
    facts.jobs.push(job);
    facts.pending_results.push(result);
    facts.evidence.push(ev.clone());
    let pin_ids = facts
        .plan
        .as_ref()
        .unwrap()
        .gate_pins
        .iter()
        .map(GatePin::identity)
        .collect::<Vec<_>>();
    assert_eq!(
        evidence_applicability(
            &ev,
            &ev.subject,
            &candidate(&facts).surfaces(facts.spec.content_digest()),
            &pin_ids
        ),
        Applicability::NotApplicable(NotApplicableReason::GateNotPinned(identity))
    );
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let step = continue_step(&derivation);
    assert!(step.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-1")
            && matches!(
                criterion.verdict,
                thala_domain::next_step::CriterionVerdict::Missing
            )
    }));
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::ReadyJob(job) if job.stage == StageId::from("unit-gate")
    )));

    let unit = gate(&facts, "unit");
    let mut positive = ev;
    positive.producer = EvidenceProducer::Gate {
        identity: unit.identity(),
    };
    positive.required_surfaces = surfaces_for_candidate(&facts);
    assert_eq!(
        evidence_applicability(
            &positive,
            &positive.subject,
            &candidate(&facts).surfaces(facts.spec.content_digest()),
            &pin_ids
        ),
        Applicability::Applicable
    );
    let mut positive_facts = facts;
    positive_facts
        .evidence
        .retain(|evidence| evidence.id != positive.id);
    positive_facts.evidence.push(positive.clone());
    let derivation = assert_both_paths(&positive_facts, &DeterministicFallback);
    assert!(continue_step(&derivation).trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-1")
            && matches!(&criterion.verdict, thala_domain::next_step::CriterionVerdict::Satisfied { evidence } if evidence == &positive.id)
    }));
}

#[test]
fn c4_gate_evidence_unknown_identity_not_admissible() {
    let facts = development_facts();
    let unit = gate(&facts, "unit");
    let (job, result) = gate_job_result(
        &facts,
        "unit-gate",
        "c4-unknown-gate-origin",
        None,
        None,
        JobOutcome::Completed {
            payload: serde_json::json!({"done":true}),
        },
        Some(0),
    );
    let mut unknown = gate_evidence(
        &facts,
        &unit,
        "AC-1",
        &job.r#ref,
        surfaces_for_candidate(&facts),
        EvidenceVerdict::Pass,
    );
    unknown.producer = EvidenceProducer::Gate {
        identity: GateIdentity(Digest::of("never-bootstrapped")),
    };
    assert_eq!(
        evidence_admissible(
            &unknown,
            &job,
            &[(result.clone(), ResultAcceptance::Applied)],
            &facts.gates,
            &facts.candidates
        ),
        Err(thala_domain::ids::DomainError::EvidenceGateUnknown(
            match unknown.producer {
                EvidenceProducer::Gate { identity } => identity,
                _ => unreachable!(),
            }
        ))
    );
    let mut rejected_facts = facts.clone();
    ensure_claim_budget(&mut rejected_facts);
    rejected_facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-1"))
    });
    let mut rejected = unknown.clone();
    rejected.accepted = false;
    rejected_facts.jobs.push(job.clone());
    rejected_facts.pending_results.push(result.clone());
    rejected_facts.evidence.push(rejected);
    let derivation = assert_both_paths(&rejected_facts, &DeterministicFallback);
    assert!(continue_step(&derivation)
        .trace
        .criteria
        .iter()
        .any(|criterion| {
            criterion.id == AcceptanceCriterionId::from("AC-1")
                && matches!(
                    criterion.verdict,
                    thala_domain::next_step::CriterionVerdict::Missing
                )
        }));
    let known_unpinned = Gate {
        id: GateId::from("unit-probe"),
        revision: GateRevision(1),
        how_to_execute: "probe".into(),
        required_environment: String::new(),
        evidence_surfaces: BTreeSet::from([Surface::Spec]),
        ship_required: false,
        implementation_paths: BTreeSet::new(),
    };
    let known_identity = known_unpinned.identity();
    let mut known = unknown;
    known.producer = EvidenceProducer::Gate {
        identity: known_identity,
    };
    known.accepted = true;
    let mut known_gates = facts.gates.clone();
    known_gates.push(known_unpinned);
    assert!(evidence_admissible(
        &known,
        &job,
        &[(result, ResultAcceptance::Applied)],
        &known_gates,
        &facts.candidates
    )
    .is_ok());
    assert_eq!(
        evidence_applicability(
            &known,
            &known.subject,
            &candidate(&facts).surfaces(facts.spec.content_digest()),
            &facts
                .plan
                .as_ref()
                .unwrap()
                .gate_pins
                .iter()
                .map(GatePin::identity)
                .collect::<Vec<_>>()
        ),
        Applicability::NotApplicable(NotApplicableReason::GateNotPinned(known_identity))
    );
}

#[test]
fn c4_1289_gate_evidence_surfaces_must_be_covered() {
    let mut complete_facts = development_facts();
    ensure_claim_budget(&mut complete_facts);
    complete_facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-3"))
    });
    let integration_index = complete_facts
        .gates
        .iter()
        .position(|gate| gate.id == GateId::from("integration"))
        .unwrap();
    complete_facts.gates[integration_index].evidence_surfaces =
        BTreeSet::from([Surface::IntegrationTree, Surface::Base]);

    // All three cases share the same accepted evidence, ShipCandidate, job, and result. Each
    // negative case removes exactly one required surface from that complete baseline.
    let evidence_id = add_integration_gate_pass(&mut complete_facts, "c4-1289-complete");
    let complete_evidence = complete_facts
        .evidence
        .iter()
        .find(|evidence| evidence.id == evidence_id)
        .unwrap()
        .clone();
    let complete_job = complete_facts
        .jobs
        .iter()
        .find(|job| job.r#ref == complete_evidence.origin)
        .unwrap();
    let complete_result = complete_facts
        .pending_results
        .iter()
        .find(|result| result.binding.job == complete_evidence.origin)
        .unwrap();
    let acceptance = accept_job_result(complete_job, complete_result);
    assert_eq!(acceptance, ResultAcceptance::Applied);
    assert!(complete_evidence.accepted);
    assert!(evidence_admissible(
        &complete_evidence,
        complete_job,
        &[(complete_result.clone(), acceptance)],
        &complete_facts.gates,
        &complete_facts.candidates
    )
    .is_ok());

    let complete_derivation = assert_both_paths(&complete_facts, &DeterministicFallback);
    assert!(continue_step(&complete_derivation)
        .trace
        .criteria
        .iter()
        .any(|criterion| {
            criterion.id == AcceptanceCriterionId::from("AC-3")
                && matches!(&criterion.verdict, thala_domain::next_step::CriterionVerdict::Satisfied { evidence } if evidence == &evidence_id)
        }));

    for missing in [Surface::IntegrationTree, Surface::Base] {
        let mut incomplete_facts = complete_facts.clone();
        let incomplete = incomplete_facts
            .evidence
            .iter_mut()
            .find(|evidence| evidence.id == evidence_id)
            .unwrap();
        assert!(incomplete.accepted, "the surface counterexample is history");
        assert!(incomplete.required_surfaces.remove(&missing).is_some());

        let origin = incomplete_facts
            .jobs
            .iter()
            .find(|job| job.r#ref == incomplete.origin)
            .unwrap();
        let result = incomplete_facts
            .pending_results
            .iter()
            .find(|result| result.binding.job == incomplete.origin)
            .unwrap();
        let result_acceptance = accept_job_result(origin, result);
        assert_eq!(result_acceptance, ResultAcceptance::Applied);
        assert_eq!(
            evidence_admissible(
                incomplete,
                origin,
                &[(result.clone(), result_acceptance)],
                &incomplete_facts.gates,
                &incomplete_facts.candidates
            ),
            Err(thala_domain::ids::DomainError::EvidenceSurfacesIncomplete(
                missing
            ))
        );

        let derivation = assert_both_paths(&incomplete_facts, &DeterministicFallback);
        assert!(
            continue_step(&derivation)
                .trace
                .criteria
                .iter()
                .any(|criterion| {
                    criterion.id == AcceptanceCriterionId::from("AC-3")
                        && matches!(
                            criterion.verdict,
                            thala_domain::next_step::CriterionVerdict::Missing
                        )
                }),
            "accepted evidence missing {missing:?} must be excluded by both paths"
        );
    }
}

#[test]
fn c4_gate_evidence_without_surfaces_not_admissible() {
    let mut facts = development_facts();
    ensure_claim_budget(&mut facts);
    let unit = gate(&facts, "unit");
    let (job, result) = gate_job_result(
        &facts,
        "unit-gate",
        "c4-empty-surfaces",
        None,
        None,
        JobOutcome::Completed {
            payload: serde_json::json!({"pass":true}),
        },
        Some(0),
    );
    let empty = gate_evidence(
        &facts,
        &unit,
        "AC-1",
        &job.r#ref,
        BTreeMap::new(),
        EvidenceVerdict::Pass,
    );
    assert!(matches!(
        evidence_admissible(
            &empty,
            &job,
            &[(result.clone(), ResultAcceptance::Applied)],
            &facts.gates,
            &facts.candidates
        ),
        Err(thala_domain::ids::DomainError::EvidenceSurfacesIncomplete(
            _
        ))
    ));
    let mut pending = empty;
    pending.accepted = false;
    facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-1"))
    });
    facts.jobs.push(job);
    facts.pending_results.push(result);
    facts.evidence.push(pending);
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    assert!(continue_step(&derivation)
        .trace
        .criteria
        .iter()
        .any(|criterion| {
            criterion.id == AcceptanceCriterionId::from("AC-1")
                && matches!(
                    criterion.verdict,
                    thala_domain::next_step::CriterionVerdict::Missing
                )
        }));
}

#[test]
fn c4_skill_is_not_gate_conventions_requires_evidence() {
    let mut facts = development_facts();
    facts.candidate_touched_paths.insert(
        candidate(&facts).id.clone(),
        BTreeSet::from(["src/app.rs".to_owned()]),
    );
    let skill = facts
        .snapshots
        .get(&SnapshotKind::SkillList)
        .and_then(|snapshot| match &snapshot.body {
            SnapshotBody::SkillList(skills) => skills
                .entries
                .iter()
                .find(|entry| entry.name == "paulsha-conventions"),
            _ => None,
        })
        .unwrap()
        .clone();
    let (mut job, mut result) = gate_job_result(
        &facts,
        "conventions-gate",
        "c4-skill-only-job",
        None,
        None,
        JobOutcome::Completed {
            payload: serde_json::json!({"skill":"read"}),
        },
        Some(0),
    );
    job.input.candidate_input = None;
    let ship = ShipCandidate::new(
        facts.claim.id.clone(),
        candidate(&facts).id.clone(),
        TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: CommitId::from("T0"),
        },
        MergeStrategy::MergeCommit,
        TreeId::from("c4-skill-integration"),
        None,
        Seq(facts.observed_seq.0 + 2),
    );
    job.input.ship_candidate_input = Some(ship.id.clone());
    job.input.expected_build = Some(BuildId::of_integration_tree(&ship.result_tree));
    result.binding.stage_contract_digest = job.stage_contract_digest;
    result.binding.input_manifest_digest = job.input.digest();
    result.binding.runtime_instance_id = job
        .last_runtime_envelope
        .as_ref()
        .unwrap()
        .runtime_instance_id
        .clone();
    result.binding.actual_build = job.input.expected_build;
    result.used_skills = vec![(skill.name, skill.digest)];
    facts.ship_candidates.push(ship.clone());
    facts.jobs.push(job);
    facts.pending_results.push(result);
    let derived = assert_both_paths(&facts, &DeterministicFallback);
    let step = continue_step(&derived);
    assert!(step.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-4")
            && matches!(
                criterion.verdict,
                thala_domain::next_step::CriterionVerdict::Missing
            )
    }));
    assert!(!facts.evidence.iter().any(|evidence| {
        evidence.producer
            == (EvidenceProducer::Gate {
                identity: gate(&facts, "conventions").identity(),
            })
    }));
    assert!(matches!(
        ship_eligibility(&facts, &ship, CommitId::from("source-commit"), &step.trace.criteria),
        ShipEligibility::NotEligible(blockers)
            if blockers.contains(&ShipBlocker::ShipGateNotPassed(GateId::from("conventions")))
    ));

    let mut evidence_facts = facts.clone();
    for result in &mut evidence_facts.pending_results {
        result
            .used_skills
            .retain(|(name, _)| name != "paulsha-conventions");
    }
    assert!(!evidence_facts.pending_results.iter().any(|result| {
        result
            .used_skills
            .iter()
            .any(|(name, _)| name == "paulsha-conventions")
    }));
    let conventions = gate(&evidence_facts, "conventions");
    let expected = BuildId::of_integration_tree(&ship.result_tree);
    let (mut evidence_job, mut evidence_result) = gate_job_result(
        &evidence_facts,
        "conventions-gate",
        "c4-conventions-evidence-without-skill",
        Some(expected),
        Some(expected),
        JobOutcome::Completed {
            payload: serde_json::json!({"gate":"pass"}),
        },
        Some(0),
    );
    evidence_job.input.candidate_input = None;
    evidence_job.input.ship_candidate_input = Some(ship.id.clone());
    evidence_result.binding.input_manifest_digest = evidence_job.input.digest();
    let ship_surfaces = ship
        .surfaces(
            candidate(&evidence_facts),
            evidence_facts.spec.content_digest(),
        )
        .surfaces;
    let evidence = Evidence {
        id: EvidenceId::from("c4-conventions-evidence-no-skill"),
        claim: evidence_facts.claim.id.clone(),
        subject: EvidenceSubject::ShipCandidate(ship.id.clone()),
        producer: EvidenceProducer::Gate {
            identity: conventions.identity(),
        },
        criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-4")]),
        required_surfaces: conventions
            .evidence_surfaces
            .iter()
            .map(|surface| (*surface, ship_surfaces[surface]))
            .collect(),
        verdict: EvidenceVerdict::Pass,
        origin: evidence_job.r#ref.clone(),
        provenance: Provenance {
            agent_model: reviewer_model(),
            persona: Persona::Reviewer,
            workflow_kind: WorkflowKind::SatisfyUntilDone,
            candidate_origin: None,
        },
        freshness: None,
        accepted: true,
    };
    evidence_facts.jobs.push(evidence_job);
    evidence_facts.pending_results.push(evidence_result);
    evidence_facts.evidence.push(evidence);
    let evidence_derivation = assert_both_paths(&evidence_facts, &DeterministicFallback);
    let evidence_step = continue_step(&evidence_derivation);
    assert!(
        evidence_step.trace.criteria.iter().any(|criterion| {
            criterion.id == AcceptanceCriterionId::from("AC-4")
                && matches!(
                    criterion.verdict,
                    thala_domain::next_step::CriterionVerdict::Satisfied { .. }
                )
        }),
        "{evidence_step:?}"
    );
    assert!(!matches!(
        ship_eligibility(&evidence_facts, &ship, CommitId::from("source-commit"), &evidence_step.trace.criteria),
        ShipEligibility::NotEligible(blockers)
            if blockers.contains(&ShipBlocker::ShipGateNotPassed(GateId::from("conventions")))
    ));
}

#[test]
fn c4_ship_gate_not_pinned_plan_rejected() {
    let facts = development_facts();
    let mut plan = facts.plan.clone().unwrap();
    plan.gate_pins
        .retain(|pin| pin.gate != GateId::from("conventions"));
    assert!(matches!(
        validate_plan_against_gates(
            &plan,
            None,
            &facts.gates,
            &facts.gate_sources,
            &|_| true,
            facts.snapshots.get(&SnapshotKind::SkillList).and_then(|snapshot| match &snapshot.body { SnapshotBody::SkillList(skills) => Some(skills), _ => None }).unwrap(),
            &facts.spec,
            &facts.workflow,
        ),
        Err(errors) if errors.contains(&PlanValidationError::ShipGateNotPinned(GateId::from("conventions")))
    ));

    let mut unpinned_facts = facts.clone();
    unpinned_facts
        .plan
        .as_mut()
        .unwrap()
        .gate_pins
        .retain(|pin| pin.gate != GateId::from("conventions"));
    let unpinned_derivation = assert_both_paths_with_plan_validation_error(
        &unpinned_facts,
        PlanValidationError::ShipGateNotPinned(GateId::from("conventions")),
        &[PlanValidationError::AutomatedCriterionNotPinned(
            AcceptanceCriterionId::from("AC-4"),
        )],
        &DeterministicFallback,
    );
    let unpinned_step = continue_step(&unpinned_derivation);
    assert!(!unpinned_step.trace.definitions.ok);
    assert!(unpinned_step
        .trace
        .definitions
        .problems
        .contains(&DefinitionProblem::PlanInvalid));

    let positive_derivation = assert_both_paths(&facts, &DeterministicFallback);
    assert!(continue_step(&positive_derivation).trace.definitions.ok);
}

#[test]
fn c4_ship_gate_pin_to_older_revision_rejected() {
    let facts = development_facts();
    let mut gates = facts.gates.clone();
    let mut newer = gate(&facts, "conventions");
    newer.revision = GateRevision(2);
    let newer_identity = newer.identity();
    gates.push(newer);
    let mut sources = facts.gate_sources.clone();
    sources.insert(newer_identity, CommitId::from("T0"));
    assert!(matches!(
        validate_with_gates(&facts, &gates, &sources),
        Err(errors) if errors.contains(&PlanValidationError::GatePinDowngradeUnflagged(GatePin { gate: GateId::from("conventions"), revision: GateRevision(1) }))
    ));
    let mut old_pin_facts = facts.clone();
    old_pin_facts.gates = gates.clone();
    old_pin_facts.gate_sources = sources.clone();
    old_pin_facts
        .plan
        .as_mut()
        .unwrap()
        .planning_risk
        .modifies_gate_infrastructure = false;
    assert!(old_pin_facts
        .plan
        .as_ref()
        .unwrap()
        .gate_pins
        .contains(&GatePin {
            gate: GateId::from("conventions"),
            revision: GateRevision(1),
        }));
    let old_pin_derivation = assert_both_paths_with_plan_validation_error(
        &old_pin_facts,
        PlanValidationError::GatePinDowngradeUnflagged(GatePin {
            gate: GateId::from("conventions"),
            revision: GateRevision(1),
        }),
        &[],
        &DeterministicFallback,
    );
    let old_pin_step = continue_step(&old_pin_derivation);
    assert!(!old_pin_step.trace.definitions.ok);
    assert!(old_pin_step
        .trace
        .definitions
        .problems
        .contains(&DefinitionProblem::PlanInvalid));

    let mut latest_plan = facts.plan.clone().unwrap();
    latest_plan
        .gate_pins
        .iter_mut()
        .find(|pin| pin.gate == GateId::from("conventions"))
        .unwrap()
        .revision = GateRevision(2);
    assert!(validate_plan_against_gates(
        &latest_plan,
        None,
        &gates,
        &sources,
        &|_| true,
        facts
            .snapshots
            .get(&SnapshotKind::SkillList)
            .and_then(|snapshot| match &snapshot.body {
                SnapshotBody::SkillList(skills) => Some(skills),
                _ => None,
            })
            .unwrap(),
        &facts.spec,
        &facts.workflow,
    )
    .is_ok());
    let mut latest_pin_facts = facts.clone();
    latest_pin_facts.gates = gates.clone();
    latest_pin_facts.gate_sources = sources.clone();
    latest_pin_facts.plan = Some(latest_plan.clone());
    let latest_pin_derivation = assert_both_paths(&latest_pin_facts, &DeterministicFallback);
    assert!(continue_step(&latest_pin_derivation).trace.definitions.ok);

    let mut high_risk = facts.clone();
    high_risk.gates = gates.clone();
    high_risk.gate_sources = sources.clone();
    high_risk
        .plan
        .as_mut()
        .unwrap()
        .planning_risk
        .modifies_gate_infrastructure = true;
    high_risk.authorization.require_plan_review_on_risk = true;
    assert!(
        validate_plan_against_gates(
            high_risk.plan.as_ref().unwrap(),
            None,
            &high_risk.gates,
            &high_risk.gate_sources,
            &|_| true,
            high_risk
                .snapshots
                .get(&SnapshotKind::SkillList)
                .and_then(|snapshot| match &snapshot.body {
                    SnapshotBody::SkillList(skills) => Some(skills),
                    _ => None,
                })
                .unwrap(),
            &high_risk.spec,
            &high_risk.workflow,
        )
        .is_ok(),
        "gate infrastructure risk permits an older pin only through plan review"
    );
    let missing_review = assert_both_paths(&high_risk, &DeterministicFallback);
    let missing_review_step = continue_step(&missing_review);
    assert!(!missing_review_step.trace.definitions.ok);
    assert!(missing_review_step
        .trace
        .definitions
        .problems
        .contains(&DefinitionProblem::PlanInvalid));

    let plan = high_risk.plan.as_ref().unwrap().clone();
    let review_stage = plan
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("review"))
        .unwrap();
    let (job, result) = gate_job_result(
        &high_risk,
        "review",
        "c4-old-ship-gate-plan-review",
        None,
        None,
        JobOutcome::Completed {
            payload: serde_json::json!({"plan_review":"pass"}),
        },
        Some(0),
    );
    let plan_review = Evidence {
        id: EvidenceId::from("c4-old-ship-gate-plan-review-evidence"),
        claim: high_risk.claim.id.clone(),
        subject: EvidenceSubject::Plan {
            plan: plan.id.clone(),
            revision: plan.revision,
        },
        producer: EvidenceProducer::Reviewer { round: 1 },
        criteria: BTreeSet::new(),
        required_surfaces: BTreeMap::new(),
        verdict: EvidenceVerdict::Pass,
        origin: job.r#ref.clone(),
        provenance: Provenance {
            agent_model: job.agent_model.clone(),
            persona: Persona::Reviewer,
            workflow_kind: high_risk.workflow.kind,
            candidate_origin: None,
        },
        freshness: None,
        accepted: true,
    };
    let plan_review_id = plan_review.id.clone();
    high_risk.jobs.push(job);
    high_risk.pending_results.push(result);
    high_risk.evidence.push(plan_review);
    high_risk.decisions.push(Decision {
        id: DecisionId::from("c4-old-ship-gate-plan-adopted"),
        claim: Some(high_risk.claim.id.clone()),
        kind: DecisionKind::PlanAdopted {
            plan: plan.id,
            revision: plan.revision,
            plan_review: Some(plan_review_id),
        },
        seq: Seq(high_risk.observed_seq.0 + 3),
    });
    assert_eq!(review_stage.id, StageId::from("review"));
    let reviewed = assert_both_paths(&high_risk, &DeterministicFallback);
    assert!(continue_step(&reviewed).trace.definitions.ok);
}

fn validate_with_gates(
    facts: &ClaimFacts,
    gates: &[Gate],
    sources: &BTreeMap<GateIdentity, CommitId>,
) -> Result<(), Vec<PlanValidationError>> {
    validate_plan_against_gates(
        facts.plan.as_ref().unwrap(),
        None,
        gates,
        sources,
        &|_| true,
        facts
            .snapshots
            .get(&SnapshotKind::SkillList)
            .and_then(|snapshot| match &snapshot.body {
                SnapshotBody::SkillList(skills) => Some(skills),
                _ => None,
            })
            .unwrap(),
        &facts.spec,
        &facts.workflow,
    )
}

fn add_integration_gate_pass(facts: &mut ClaimFacts, suffix: &str) -> EvidenceId {
    let source = candidate(facts).clone();
    let integration = gate(facts, "integration");
    let ship = ShipCandidate::new(
        facts.claim.id.clone(),
        source.id.clone(),
        TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: facts.merge_queue.current_tip.clone(),
        },
        MergeStrategy::MergeCommit,
        TreeId::from(format!("{suffix}-integration-tree")),
        None,
        Seq(facts.observed_seq.0 + 1),
    );
    let expected = BuildId::of_integration_tree(&ship.result_tree);
    let (mut job, mut result) = gate_job_result(
        facts,
        "integration-gate",
        &format!("{suffix}-integration-job"),
        Some(expected),
        Some(expected),
        JobOutcome::Completed {
            payload: serde_json::json!({"integration":"pass"}),
        },
        Some(0),
    );
    job.input.candidate_input = None;
    job.input.ship_candidate_input = Some(ship.id.clone());
    job.input.expected_build = Some(expected);
    result.binding.input_manifest_digest = job.input.digest();
    result.binding.actual_build = Some(expected);
    let evidence = Evidence {
        id: EvidenceId::from(format!("{suffix}-integration-evidence")),
        claim: facts.claim.id.clone(),
        subject: EvidenceSubject::ShipCandidate(ship.id.clone()),
        producer: EvidenceProducer::Gate {
            identity: integration.identity(),
        },
        criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-3")]),
        required_surfaces: ship.surfaces(&source, facts.spec.content_digest()).surfaces,
        verdict: EvidenceVerdict::Pass,
        origin: job.r#ref.clone(),
        provenance: Provenance {
            agent_model: reviewer_model(),
            persona: Persona::Reviewer,
            workflow_kind: facts.workflow.kind,
            candidate_origin: Some(source.lineage.origin.clone()),
        },
        freshness: None,
        accepted: true,
    };
    facts.ship_candidates.push(ship);
    facts.jobs.push(job);
    facts.pending_results.push(result);
    facts.evidence.push(evidence.clone());
    evidence.id
}

#[test]
fn c4_gate_self_modification_not_accepted() {
    let mut facts = development_facts();
    let integration_evidence = add_integration_gate_pass(&mut facts, "c4-self-mod");
    let gate_index = facts
        .gates
        .iter()
        .position(|gate| gate.id == GateId::from("unit"))
        .unwrap();
    facts.gates[gate_index].implementation_paths = BTreeSet::from(["src/gate.rs/".into()]);
    let id = candidate(&facts).id.clone();
    facts
        .candidate_touched_paths
        .insert(id.clone(), BTreeSet::from(["src/gate.rs/check.rs".into()]));
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let step = continue_step(&derivation);
    assert!(step.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-1")
            && matches!(
                criterion.verdict,
                thala_domain::next_step::CriterionVerdict::Missing
            )
    }));
    assert!(step.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-3")
            && matches!(&criterion.verdict, thala_domain::next_step::CriterionVerdict::Satisfied { evidence } if evidence == &integration_evidence)
    }));
    assert!(step.diagnostics.iter().any(|diagnostic| matches!(diagnostic, Diagnostic::GateImplementationTouched { gate, candidate, path } if gate == &GateId::from("unit") && candidate == &id && path == "src/gate.rs/")));
    assert!(step.trace.producers.iter().any(|producer| matches!(producer, Producer::Ask(Question::ApproveGateChange { gate, candidate }) if gate == &GateId::from("unit") && candidate == &id)));
    assert!(!step.trace.producers.iter().any(|producer| matches!(
        producer,
        Producer::Stage {
            stage,
            input: thala_domain::plan::StageInput::CurrentCandidate,
            ..
        } if stage == &StageId::from("build")
    )));
    assert_eq!(
        gate_self_modification(
            &facts.gates[gate_index],
            facts.candidate_touched_paths.get(&id)
        ),
        Err("src/gate.rs/".into())
    );

    let mut missing_touched_paths = facts.clone();
    missing_touched_paths.candidate_touched_paths.remove(&id);
    let missing_derivation = assert_both_paths(&missing_touched_paths, &DeterministicFallback);
    let missing_step = continue_step(&missing_derivation);
    assert!(missing_step.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-1")
            && matches!(
                criterion.verdict,
                thala_domain::next_step::CriterionVerdict::Missing
            )
    }));
    assert!(missing_step.diagnostics.iter().any(|diagnostic| matches!(
        diagnostic,
        Diagnostic::GateImplementationTouched { gate, candidate, path }
            if gate == &GateId::from("unit") && candidate == &id && path == "<unknown>"
    )));
    assert!(missing_step.actions().iter().any(|action| matches!(
        action,
        NextAction::AskMainAgent(Question::ApproveGateChange { gate, candidate })
            if gate == &GateId::from("unit") && candidate == &id
    )));
    assert!(
        !missing_step.trace.producers.iter().any(|producer| matches!(
            producer,
            Producer::Stage {
                stage,
                input: thala_domain::plan::StageInput::CurrentCandidate,
                ..
            } if stage == &StageId::from("build")
        ))
    );

    facts
        .candidate_touched_paths
        .insert(id.clone(), BTreeSet::from(["src/app.rs".into()]));
    let positive_derivation = assert_both_paths(&facts, &DeterministicFallback);
    let positive = continue_step(&positive_derivation);
    assert!(positive.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-1")
            && matches!(
                criterion.verdict,
                thala_domain::next_step::CriterionVerdict::Satisfied { .. }
            )
    }));
    assert!(!positive
        .trace
        .producers
        .iter()
        .any(|producer| matches!(producer, Producer::Ask(Question::ApproveGateChange { .. }))));

    facts
        .candidate_touched_paths
        .insert(id.clone(), BTreeSet::new());
    // SQLite rejects a known nonempty work_diff with touched_paths_json='[]'. Exercise this
    // fail-closed domain branch directly; the nonempty/untouched facts above use both paths.
    let git = facts_git_for_test(&facts);
    let empty_derivation =
        thala_domain::next_step::derive_next_step(&facts, &git, &DeterministicFallback);
    let empty_touched = continue_step(&empty_derivation);
    assert!(empty_touched.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-1")
            && matches!(
                criterion.verdict,
                thala_domain::next_step::CriterionVerdict::Missing
            )
    }));
    assert!(empty_touched.diagnostics.iter().any(|diagnostic| matches!(diagnostic, Diagnostic::GateImplementationTouched { gate, candidate, .. } if gate == &GateId::from("unit") && candidate == &id)));
    assert!(empty_touched.actions().iter().any(|action| matches!(
        action,
        NextAction::AskMainAgent(Question::ApproveGateChange { .. })
    )));
    assert!(!empty_touched
        .trace
        .producers
        .iter()
        .any(|producer| matches!(
            producer,
            Producer::Stage {
                stage,
                input: thala_domain::plan::StageInput::CurrentCandidate,
                ..
            } if stage == &StageId::from("build")
        )));
}

#[test]
fn c4_gate_definition_from_candidate_tree_rejected() {
    let (facts, git, target, unit_identity) = candidate_tree_gate_source_facts();
    let derivation = assert_both_paths_with_git(&facts, &git, &DeterministicFallback);
    let step = continue_step(&derivation);
    assert!(!step.trace.definitions.ok);
    assert!(step
        .trace
        .definitions
        .problems
        .contains(&DefinitionProblem::PlanInvalid));
    let planner_stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| {
            stage.persona == Persona::Planner && stage.outputs.contains(&StageOutput::Plan)
        })
        .expect("candidate-tree fixture includes a planner stage that outputs a Plan");
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::ReadyJob(job)
            if job.stage == planner_stage.id && job.persona == Persona::Planner
    )));
    assert!(!step.actions().iter().any(|action| matches!(
        action,
        NextAction::Blocked {
            reason: BlockedReason::DefinitionUnresolved(_)
        }
    )));

    let mut positive_facts = facts.clone();
    positive_facts.gate_sources.insert(unit_identity, target);
    let positive_derivation =
        assert_both_paths_with_git(&positive_facts, &git, &DeterministicFallback);
    assert!(continue_step(&positive_derivation).trace.definitions.ok);
}

#[test]
fn c4_1302_actual_equals_expected_applied() {
    let mut facts = development_facts();
    let expected = BuildId::of_candidate(&candidate(&facts).identity);
    let (job, result) = gate_job_result(
        &facts,
        "unit-gate",
        "c4-1302-matching-build",
        Some(expected),
        Some(expected),
        JobOutcome::Completed {
            payload: serde_json::json!({"ok":true}),
        },
        Some(0),
    );
    assert_eq!(accept_job_result(&job, &result), ResultAcceptance::Applied);
    let unit = gate(&facts, "unit");
    facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-1"))
    });
    let mut evidence = gate_evidence(
        &facts,
        &unit,
        "AC-1",
        &job.r#ref,
        surfaces_for_candidate(&facts),
        EvidenceVerdict::Pass,
    );
    evidence.accepted = true;
    assert!(evidence_admissible(
        &evidence,
        &job,
        &[(result.clone(), ResultAcceptance::Applied)],
        &facts.gates,
        &facts.candidates
    )
    .is_ok());
    facts.jobs.push(job);
    facts.pending_results.push(result);
    facts.evidence.push(evidence.clone());
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let step = continue_step(&derivation);
    assert!(step.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-1")
            && matches!(
                &criterion.verdict,
                thala_domain::next_step::CriterionVerdict::Satisfied { evidence: actual }
                    if actual == &evidence.id
            )
    }));
}

#[test]
fn m2_adv_12_latest_reviewer_verdict_matches_facts_and_sqlite_paths() {
    let mut facts = ClaimFactsBuilder::t0();
    facts.workflow = serde_json::from_str(include_str!("fixtures/workflow/cross_validation.json"))
        .expect("cross-validation workflow fixture is valid");
    facts.workflow.params = thala_domain::workflow::KindParams::CrossValidation {
        required_independent_reviews: 2,
        independence: thala_domain::authorization::IndependenceRequirement::DifferentAgentModel,
    };
    let workflow_identity = facts.workflow.identity();
    facts.claim.workflow = workflow_identity.clone();
    let plan = facts.plan.as_mut().expect("builder fixture has a plan");
    plan.workflow = workflow_identity;
    plan.acceptance_mapping.clear();
    plan.acceptance_mapping.insert(
        AcceptanceCriterionId::from("AC-1"),
        thala_domain::plan::AcceptanceProducer::Stage(StageId::from("review")),
    );
    facts
        .spec
        .acceptance_criteria
        .retain(|criterion| criterion.id == AcceptanceCriterionId::from("AC-1"));
    facts.spec.acceptance_criteria[0].verification = thala_domain::spec::VerificationKind::Review {
        independence: thala_domain::authorization::IndependenceRequirement::DifferentAgentModel,
    };

    let source = candidate(&facts).clone();
    let current_surfaces = source.surfaces(facts.spec.content_digest()).surfaces;
    let mut template = facts
        .evidence
        .iter()
        .find(|evidence| matches!(evidence.producer, EvidenceProducer::Reviewer { .. }))
        .expect("builder fixture has reviewer evidence")
        .clone();
    facts.evidence.clear();
    facts.evidence_seq.clear();

    let reviewer_a = thala_domain::authorization::AgentModel {
        harness: "review-harness-a".into(),
        model: "reviewer-a".into(),
    };
    let reviewer_b = thala_domain::authorization::AgentModel {
        harness: "review-harness-b".into(),
        model: "reviewer-b".into(),
    };
    template.subject = EvidenceSubject::Candidate(source.id.clone());
    template.criteria = BTreeSet::from([AcceptanceCriterionId::from("AC-1")]);
    template.required_surfaces = current_surfaces;
    template.provenance.workflow_kind = WorkflowKind::CrossValidation;
    template.provenance.candidate_origin = Some(source.lineage.origin.clone());
    template.provenance.agent_model = reviewer_a.clone();
    template.id = EvidenceId::from("review-a-pass");
    template.origin.job = JobId::from("review-a-pass-job");
    template.verdict = EvidenceVerdict::Pass;
    let a_pass = template.clone();

    let mut b_pass = a_pass.clone();
    b_pass.id = EvidenceId::from("review-b-pass");
    b_pass.origin.job = JobId::from("review-b-pass-job");
    b_pass.provenance.agent_model = reviewer_b;

    let mut a_fail = a_pass.clone();
    a_fail.id = EvidenceId::from("review-a-fail");
    a_fail.origin.job = JobId::from("review-a-fail-job");
    a_fail.verdict = EvidenceVerdict::Fail {
        findings: vec![thala_domain::evidence::Finding {
            id: "review-failed".into(),
            disposition: thala_domain::evidence::FindingDisposition::ReReview,
        }],
    };
    facts
        .evidence
        .extend([a_pass.clone(), b_pass.clone(), a_fail.clone()]);
    facts.evidence_seq = BTreeMap::from([
        (a_pass.id.clone(), Seq(10)),
        (b_pass.id.clone(), Seq(15)),
        (a_fail.id.clone(), Seq(20)),
    ]);
    facts.authorization.allowed_agent_models =
        vec![reviewer_a.clone(), b_pass.provenance.agent_model.clone()];
    facts.budgets.push(
        thala_domain::budget::Budget::new(
            thala_domain::ids::BudgetId::from("m2-adv-12-review-budget"),
            thala_domain::budget::BudgetScope::Claim,
            thala_domain::budget::BudgetOwner::Claim(facts.claim.id.clone()),
            thala_domain::budget::Units(100),
        )
        .expect("review budget is valid"),
    );

    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let step = continue_step(&derivation);
    assert!(step.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-1")
            && matches!(
                criterion.verdict,
                thala_domain::next_step::CriterionVerdict::Failed { ref evidence, .. }
                    if evidence == &a_fail.id
            )
    }));
    assert_eq!(
        thala_domain::projection::workflow_progress(&facts.workflow, &facts),
        thala_domain::projection::WorkflowProgress::Reviews {
            satisfied: 1,
            required: 2,
        }
    );
    assert!(
        step.actions().iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(job)
                if job.stage == StageId::from("review") && job.agent_model == reviewer_a
        )),
        "actions: {:?}; producers: {:?}; scheduled: {:?}",
        step.actions(),
        step.trace.producers,
        step.trace.scheduled
    );
}

#[test]
fn c4_1302_actual_is_runtime_pin_rejected() {
    let mut facts = development_facts();
    ensure_claim_budget(&mut facts);
    let expected = BuildId::of_candidate(&candidate(&facts).identity);
    let wrong = BuildId::of_candidate(&thala_domain::candidate::CandidateIdentity::Git {
        tree: TreeId::from("runtime-pin-tree"),
        base: CommitId::from("T0"),
        work_diff: WorkDiffId::from("same-runtime-pin-diff"),
    });
    let (mut job, mut result) = gate_job_result(
        &facts,
        "unit-gate",
        "c4-1302-runtime-pin",
        Some(expected),
        Some(wrong),
        JobOutcome::Completed {
            payload: serde_json::json!({"ok":true}),
        },
        Some(0),
    );
    job.agent_model = AgentModel::local_gate();
    result.binding.resolved_agent_model = job.agent_model.clone();
    assert_eq!(
        accept_job_result(&job, &result),
        ResultAcceptance::HistoryOnly(vec![BindingMismatch::BuildId])
    );
    let unit = gate(&facts, "unit");
    let pending = gate_evidence(
        &facts,
        &unit,
        "AC-1",
        &job.r#ref,
        surfaces_for_candidate(&facts),
        EvidenceVerdict::Pass,
    );
    assert_eq!(
        evidence_admissible(
            &pending,
            &job,
            &[(result.clone(), accept_job_result(&job, &result))],
            &facts.gates,
            &facts.candidates
        ),
        Err(thala_domain::ids::DomainError::EvidenceOriginNotCompleted)
    );

    let mut pending_variant = facts.clone();
    pending_variant.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-1"))
    });
    let mut pending_evidence = pending.clone();
    pending_evidence.id = EvidenceId::from("c4-1302-pending-runtime-pin");
    pending_variant.evidence.push(pending_evidence);
    pending_variant.jobs.push(job.clone());
    pending_variant.pending_results.push(result.clone());
    let pending_derivation = assert_both_paths(&pending_variant, &DeterministicFallback);
    let pending_step = continue_step(&pending_derivation);
    assert!(pending_step
        .trace
        .reconciled
        .history_only
        .iter()
        .any(|(reference, mismatches)| reference == &job.r#ref
            && mismatches.contains(&BindingMismatch::BuildId)));
    assert!(pending_step.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-1")
            && matches!(
                criterion.verdict,
                thala_domain::next_step::CriterionVerdict::Missing
            )
    }));
    assert!(
        pending_step.trace.producers.iter().any(|producer| matches!(
            producer,
            Producer::Stage {
                stage,
                input: thala_domain::plan::StageInput::CurrentCandidate,
                reason: thala_domain::next_step::ProduceReason::SemanticRepair { failed_attempt },
            } if stage == &StageId::from("unit-gate") && failed_attempt == &job.r#ref
        )),
        "runtime pin mismatch must be attributed to its failed attempt: {pending_step:?}"
    );
    assert!(
        pending_step.actions().iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(retry)
                if retry.stage == StageId::from("unit-gate") && retry.agent_model == job.agent_model
        )),
        "runtime pin repair must retain the failed attempt's model: {pending_step:?}"
    );

    let mut accepted_variant = facts.clone();
    ensure_claim_budget(&mut accepted_variant);
    accepted_variant.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-1"))
    });
    let mut stale = facts
        .evidence
        .iter()
        .find(|evidence| {
            evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-1"))
        })
        .unwrap()
        .clone();
    stale.id = EvidenceId::from("c4-1302-already-accepted-runtime-pin");
    stale.accepted = true;
    stale.origin = job.r#ref.clone();
    accepted_variant.evidence.push(stale);
    accepted_variant.jobs.push(job.clone());
    accepted_variant.pending_results.push(result);
    let derivation = assert_both_paths(&accepted_variant, &DeterministicFallback);
    let step = continue_step(&derivation);
    assert!(step
        .trace
        .reconciled
        .history_only
        .iter()
        .any(|(_, mismatches)| mismatches.contains(&BindingMismatch::BuildId)));
    assert!(step.trace.criteria.iter().any(|criterion| criterion.id
        == AcceptanceCriterionId::from("AC-1")
        && matches!(
            criterion.verdict,
            thala_domain::next_step::CriterionVerdict::Missing
        )));
    assert!(step.actions().iter().any(|action| matches!(action, NextAction::ReadyJob(job) if job.stage == StageId::from("unit-gate"))), "{step:?}");
    assert!(
        step.trace.producers.iter().any(|producer| matches!(
            producer,
            Producer::Stage {
                stage,
                input: thala_domain::plan::StageInput::CurrentCandidate,
                reason: thala_domain::next_step::ProduceReason::SemanticRepair { failed_attempt },
            } if stage == &StageId::from("unit-gate") && failed_attempt == &job.r#ref
        )),
        "accepted runtime pin evidence must still identify the failed attempt: {step:?}"
    );
    assert!(
        step.actions().iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(retry)
                if retry.stage == StageId::from("unit-gate") && retry.agent_model == job.agent_model
        )),
        "accepted runtime pin repair must retain the failed attempt's model: {step:?}"
    );
}

fn gate_measurements(measured: &[bool]) -> ClaimFacts {
    let mut facts = development_facts();
    ensure_claim_budget(&mut facts);
    facts.authorization.retry_limit = 1;
    facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-1"))
    });
    let expected = BuildId::of_candidate(&candidate(&facts).identity);
    for (index, &success) in measured.iter().enumerate() {
        let attempt = index as u32 + 1;
        let (mut job, mut result) = gate_job_result(
            &facts,
            "unit-gate",
            &format!("m7-measurement-{attempt}"),
            Some(expected),
            success.then_some(expected),
            if success {
                JobOutcome::Completed {
                    payload: serde_json::Value::Null,
                }
            } else {
                JobOutcome::Failed(thala_domain::job::FailureClass::ExecutorConfig)
            },
            Some(0),
        );
        job.agent_model = AgentModel::local_gate();
        job.r#ref.attempt = attempt;
        result.binding.job = job.r#ref.clone();
        result.binding.resolved_agent_model = job.agent_model.clone();
        result.result_seq = Seq(facts.observed_seq.0 + u64::from(attempt));
        facts.jobs.push(job);
        facts.pending_results.push(result);
    }
    facts
}

fn assert_gate_reissued(step: &thala_domain::next_step::NextStep, attempt: u32) {
    let stage = StageId::from("unit-gate");
    assert!(!step.trace.reconciled.retry_counts.contains_key(&stage));
    assert!(
        step.actions().iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(ready) if ready.stage == stage && ready.attempt == attempt
        )),
        "{:?}",
        step.actions()
    );
}

#[test]
fn m7_baseline_first_failure_reissues_without_retry_and_success_breaks_the_streak() {
    for measured in [&[false][..], &[false, true, false]] {
        let facts = gate_measurements(measured);
        let derivation = assert_both_paths(&facts, &DeterministicFallback);
        let step = continue_step(&derivation);
        let job = facts.jobs.last().unwrap();
        assert!(step
            .trace
            .reconciled
            .history_only
            .contains(&(job.r#ref.clone(), vec![BindingMismatch::BuildId],)));
        assert_gate_reissued(step, job.r#ref.attempt + 1);
    }
}

#[test]
fn m7_baseline_second_failure_waits_until_authorization_revision() {
    let mut facts = gate_measurements(&[false, false]);
    facts.blocked_deadline_passed = true;
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let step = continue_step(&derivation);
    let stage = StageId::from("unit-gate");
    assert!(!step.trace.reconciled.retry_counts.contains_key(&stage));
    assert!(!step.actions().iter().any(|action| matches!(
        action, NextAction::ReadyJob(ready) if ready.stage == stage
    )));
    let view = thala_domain::projection::derived_view_for(step, &facts, &facts.workflow, 0);
    let text = view
        .rendered
        .actions
        .iter()
        .find(|label| label.contains("BuildId"))
        .unwrap();
    for term in ["baseline.json", "BuildId", "連續", "revise-authorization"] {
        assert!(text.contains(term), "{text}");
    }
    assert!(!view
        .rendered
        .actions
        .iter()
        .any(|label| label.contains("請主 agent 處理阻塞")));
    assert!(!view
        .questions
        .iter()
        .any(|q| matches!(q, Question::ResolveBlocked(_))));

    // 授權內容與 retry_limit 都不變。新版生效後只計算新的結果。
    let second = facts.pending_results.last().unwrap().result_seq;
    for (mut facts, attempt) in [(facts, 3), (gate_measurements(&[false, false, false]), 4)] {
        let mut revised = facts.authorization.clone();
        revised.version += 1;
        facts.authorization_latest_version = revised.version;
        facts.latest_authorization = Some(revised);
        facts.authorization_latest_seq = Some(Seq(second.0 + 1));
        if attempt == 4 {
            facts.pending_results.last_mut().unwrap().result_seq = Seq(second.0 + 2);
        }
        let derivation = thala_domain::next_step::derive_next_step(
            &facts,
            &facts_git_for_test(&facts),
            &DeterministicFallback,
        );
        assert_gate_reissued(continue_step(&derivation), attempt);
    }
}

#[test]
fn c4_1302_actual_missing_rejected() {
    let mut facts = development_facts();
    ensure_claim_budget(&mut facts);
    let expected_build = BuildId::of_candidate(&candidate(&facts).identity);
    let expected = Some(expected_build);
    let (mut job, mut result) = gate_job_result(
        &facts,
        "unit-gate",
        "c4-1302-missing-build",
        expected,
        None,
        JobOutcome::Completed {
            payload: serde_json::json!({"target":expected_build.0.to_string()}),
        },
        Some(0),
    );
    job.agent_model = AgentModel::local_gate();
    result.binding.resolved_agent_model = job.agent_model.clone();
    assert_eq!(
        accept_job_result(&job, &result),
        ResultAcceptance::HistoryOnly(vec![BindingMismatch::BuildId])
    );
    let failed_attempt = job.r#ref.clone();
    let pending_evidence = gate_evidence(
        &facts,
        &gate(&facts, "unit"),
        "AC-1",
        &failed_attempt,
        surfaces_for_candidate(&facts),
        EvidenceVerdict::Pass,
    );
    assert!(!pending_evidence.accepted);
    facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-1"))
    });
    facts.jobs.push(job);
    facts.pending_results.push(result);
    facts.evidence.push(pending_evidence);
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let step = continue_step(&derivation);
    assert!(step.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-1")
            && matches!(
                criterion.verdict,
                thala_domain::next_step::CriterionVerdict::Missing
            )
    }));
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::ReadyJob(job) if job.stage == StageId::from("unit-gate")
    )));
    let failed_job = facts
        .jobs
        .iter()
        .find(|job| job.r#ref == failed_attempt)
        .unwrap();
    assert!(step.trace.producers.iter().any(|producer| matches!(
        producer,
        Producer::Stage {
            stage,
            input: thala_domain::plan::StageInput::CurrentCandidate,
            reason: thala_domain::next_step::ProduceReason::SemanticRepair { failed_attempt: actual },
        } if stage == &StageId::from("unit-gate") && actual == &failed_attempt
    )), "missing actual build must be attributed as a contract violation: {step:?}");
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::ReadyJob(retry)
            if retry.stage == StageId::from("unit-gate") && retry.agent_model == failed_job.agent_model
    )), "missing actual build repair must retain the failed attempt's model: {step:?}");
}

#[test]
fn c4_1302_same_work_diff_different_tree_rejected() {
    let mut facts = development_facts();
    ensure_claim_budget(&mut facts);
    let CandidateOrigin::JobOutput(_) = candidate(&facts).lineage.origin else {
        unreachable!()
    };
    let thala_domain::candidate::CandidateIdentity::Git {
        tree: source_tree,
        base,
        work_diff,
    } = &candidate(&facts).identity
    else {
        unreachable!("WP6 candidate has a Git identity")
    };
    let mut git = SimGit::new();
    git.seed_branch_history(
        &facts.claim.repo,
        &facts.claim.target_branch,
        std::slice::from_ref(base),
    );
    let source_commit = git.commit_with_work_diff(
        std::slice::from_ref(base),
        source_tree.clone(),
        work_diff.clone(),
    );
    let counterfeit_commit = git.commit_with_work_diff(
        std::slice::from_ref(base),
        TreeId::from("different-tree-same-diff"),
        work_diff.clone(),
    );
    assert_eq!(git.tree_of(&source_commit), Some(source_tree.clone()));
    assert_eq!(git.patch_id(&source_commit), Some(work_diff.clone()));
    assert_eq!(git.patch_id(&counterfeit_commit), Some(work_diff.clone()));
    assert_ne!(
        git.tree_of(&source_commit),
        git.tree_of(&counterfeit_commit)
    );

    let identity = thala_domain::candidate::CandidateIdentity::Git {
        tree: git.tree_of(&counterfeit_commit).unwrap(),
        base: base.clone(),
        work_diff: git.patch_id(&counterfeit_commit).unwrap(),
    };
    let expected = BuildId::of_candidate(&candidate(&facts).identity);
    let different_tree = BuildId::of_candidate(&identity);
    assert_ne!(expected, different_tree);
    let (job, result) = gate_job_result(
        &facts,
        "unit-gate",
        "c4-1302-same-diff-other-tree",
        Some(expected),
        Some(different_tree),
        JobOutcome::Completed {
            payload: serde_json::json!({"tree":"different"}),
        },
        Some(0),
    );
    assert_eq!(
        accept_job_result(&job, &result),
        ResultAcceptance::HistoryOnly(vec![BindingMismatch::BuildId])
    );
    facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-1"))
    });
    facts.jobs.push(job);
    facts.pending_results.push(result);
    let derivation = assert_both_paths_with_git(&facts, &git, &DeterministicFallback);
    let step = continue_step(&derivation);
    assert!(step
        .trace
        .reconciled
        .history_only
        .iter()
        .any(|(_, mismatches)| { mismatches.contains(&BindingMismatch::BuildId) }));
    assert!(step.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-1")
            && matches!(
                criterion.verdict,
                thala_domain::next_step::CriterionVerdict::Missing
            )
    }));
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::ReadyJob(job) if job.stage == StageId::from("unit-gate")
    )));
}

#[test]
fn c4_1302_ship_candidate_target_is_integration_tree() {
    let mut facts = development_facts();
    ensure_claim_budget(&mut facts);
    facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-3"))
    });
    let source = candidate(&facts).clone();
    let ship = ShipCandidate::new(
        facts.claim.id.clone(),
        source.id.clone(),
        TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: CommitId::from("T0"),
        },
        MergeStrategy::MergeCommit,
        TreeId::from("merged-integration-tree"),
        None,
        Seq(200),
    );
    facts.ship_candidates.push(ship.clone());
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let step = continue_step(&derivation);
    let ready = step.actions().iter().find_map(|action| match action {
        NextAction::ReadyJob(job) if job.stage == StageId::from("integration-gate") => Some(job),
        _ => None,
    });
    let ready =
        ready.unwrap_or_else(|| panic!("integration gate dispatch is derived from SC1: {step:?}"));
    let expected = BuildId::of_integration_tree(&ship.result_tree);
    assert_eq!(ready.input.ship_candidate_input, Some(ship.id.clone()));
    assert_eq!(ready.input.expected_build, Some(expected));
    assert_eq!(ready.input.candidate_input, Some(source.id.clone()));
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("integration-gate"))
        .unwrap();
    let job_ref = JobRef {
        job: JobId::from("c4-1302-integration-job"),
        attempt: ready.attempt,
    };
    let intent = thala_domain::worktree::worktree_intent_for(
        &job_ref,
        stage,
        &facts.claim.id,
        Some(&ship.id),
        "tmp/c4",
    );
    assert_eq!(
        intent.temp_ref,
        Some(format!("refs/thala/ship/{}/{}", facts.claim.id, ship.id))
    );
    let runtime = RuntimeEnvelope {
        runtime_instance_id: "c4-1302-integration-runtime".into(),
        pid: 1302,
        process_start_time: 1303,
        process_group_id: 1304,
        nonce: "c4-1302-integration-nonce".into(),
    };
    let job = Job {
        r#ref: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: ready.stage.clone(),
        persona: ready.persona,
        agent_model: ready.agent_model.clone(),
        shell: Shell::Bash,
        stage_contract_digest: ready.stage_contract_digest,
        input: ready.input.clone(),
        reservation: ReservationId::from("c4-1302-integration-reservation"),
        generation: 1,
        state: JobState::Terminal { collected: true },
        last_runtime_envelope: Some(runtime.clone()),
        current: false,
    };
    let result = JobResult {
        binding: JobResultBinding {
            job: job_ref,
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            runtime_instance_id: runtime.runtime_instance_id,
            resolved_agent_model: job.agent_model.clone(),
            actual_build: Some(expected),
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::json!({"tree":"merged"}),
        },
        used_skills: Vec::new(),
        result_seq: Seq(facts.observed_seq.0 + 1),
        terminal_exit: Some(0),
    };
    assert_eq!(accept_job_result(&job, &result), ResultAcceptance::Applied);

    let integration = gate(&facts, "integration");
    let evidence_id = EvidenceId::from("c4-1302-integration-tree-evidence");
    let evidence = Evidence {
        id: evidence_id.clone(),
        claim: facts.claim.id.clone(),
        subject: EvidenceSubject::ShipCandidate(ship.id.clone()),
        producer: EvidenceProducer::Gate {
            identity: integration.identity(),
        },
        criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-3")]),
        required_surfaces: ship.surfaces(&source, facts.spec.content_digest()).surfaces,
        verdict: EvidenceVerdict::Pass,
        origin: job.r#ref.clone(),
        provenance: Provenance {
            agent_model: job.agent_model.clone(),
            persona: job.persona,
            workflow_kind: facts.workflow.kind,
            candidate_origin: Some(source.lineage.origin.clone()),
        },
        freshness: None,
        accepted: true,
    };

    let mut integration_facts = facts.clone();
    integration_facts.jobs.push(job.clone());
    integration_facts.pending_results.push(result.clone());
    integration_facts.evidence.push(evidence.clone());
    let integration_derivation = assert_both_paths(&integration_facts, &DeterministicFallback);
    let integration_step = continue_step(&integration_derivation);
    assert!(integration_step
        .trace
        .reconciled
        .applied_results
        .contains(&result));
    assert!(integration_step
        .trace
        .criteria
        .iter()
        .any(|criterion| {
            criterion.id == AcceptanceCriterionId::from("AC-3")
                && matches!(&criterion.verdict, thala_domain::next_step::CriterionVerdict::Satisfied { evidence } if evidence == &evidence_id)
        }));

    let source_build = BuildId::of_candidate(&source.identity);
    let mut wrong_source_result = result;
    wrong_source_result.binding.actual_build = Some(source_build);
    assert_eq!(
        accept_job_result(&job, &wrong_source_result),
        ResultAcceptance::HistoryOnly(vec![BindingMismatch::BuildId])
    );

    let mut source_tree_facts = facts;
    source_tree_facts.jobs.push(job);
    source_tree_facts
        .pending_results
        .push(wrong_source_result.clone());
    source_tree_facts.evidence.push(evidence);
    let source_tree_derivation = assert_both_paths(&source_tree_facts, &DeterministicFallback);
    let source_tree_step = continue_step(&source_tree_derivation);
    assert!(source_tree_step
        .trace
        .reconciled
        .history_only
        .iter()
        .any(|(job, mismatches)| job == &wrong_source_result.binding.job
            && mismatches.contains(&BindingMismatch::BuildId)));
    assert!(source_tree_step.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-3")
            && matches!(
                criterion.verdict,
                thala_domain::next_step::CriterionVerdict::Missing
            )
    }));
    assert!(source_tree_step.actions().iter().any(|action| matches!(
        action,
        NextAction::ReadyJob(job) if job.stage == StageId::from("integration-gate")
    )));
}

#[test]
fn c4_1302_payload_claimed_target_ignored() {
    let mut facts = development_facts();
    ensure_claim_budget(&mut facts);
    let expected_build = BuildId::of_candidate(&candidate(&facts).identity);
    let expected = Some(expected_build);
    let (job, result) = gate_job_result(
        &facts,
        "unit-gate",
        "c4-1302-payload-target",
        expected,
        None,
        JobOutcome::Completed {
            payload: serde_json::json!({"target":expected_build.0.to_string()}),
        },
        Some(0),
    );
    assert_eq!(result.binding.actual_build, None);
    assert_eq!(
        accept_job_result(&job, &result),
        ResultAcceptance::HistoryOnly(vec![BindingMismatch::BuildId])
    );
    let mut evidence = gate_evidence(
        &facts,
        &gate(&facts, "unit"),
        "AC-1",
        &job.r#ref,
        surfaces_for_candidate(&facts),
        EvidenceVerdict::Pass,
    );
    evidence.id = EvidenceId::from("c4-1302-payload-claimed-expected-target");
    facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-1"))
    });
    facts.jobs.push(job);
    facts.pending_results.push(result);
    facts.evidence.push(evidence);
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let step = continue_step(&derivation);
    assert!(step.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-1")
            && matches!(
                criterion.verdict,
                thala_domain::next_step::CriterionVerdict::Missing
            )
    }));
}

#[test]
fn c4_1302_planner_job_without_target_not_checked() {
    let mut candidate_facts = development_facts();
    ensure_claim_budget(&mut candidate_facts);
    candidate_facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-1"))
    });
    let candidate_derivation = assert_both_paths(&candidate_facts, &DeterministicFallback);
    let candidate_step = continue_step(&candidate_derivation);
    let candidate_job = candidate_step
        .actions()
        .iter()
        .find_map(|action| match action {
            NextAction::ReadyJob(job) if job.stage == StageId::from("unit-gate") => Some(job),
            _ => None,
        })
        .expect("CurrentCandidate gate stage is dispatched");
    assert_eq!(
        candidate_job.input.candidate_input,
        Some(candidate_facts.candidates[0].id.clone())
    );
    assert_eq!(
        candidate_job.input.expected_build,
        Some(BuildId::of_candidate(
            &candidate_facts.candidates[0].identity
        ))
    );

    // Keep the accepted candidate facts, then trigger the existing SpecStale -> planner route.
    // The testkit both-paths writer requires a plan, so this uses its existing stale-definition
    // planner path while exercising the manifest generated by the real next step.
    let mut planner_facts = development_facts();
    ensure_claim_budget(&mut planner_facts);
    let original_candidates = planner_facts.candidates.clone();
    let mut latest_spec = planner_facts.spec.clone();
    latest_spec.version += 1;
    planner_facts.spec_latest_version = latest_spec.version;
    planner_facts.latest_spec = Some(latest_spec);
    let derivation = assert_both_paths(&planner_facts, &DeterministicFallback);
    let step = continue_step(&derivation);
    assert!(step
        .trace
        .definitions
        .problems
        .contains(&DefinitionProblem::SpecStale));
    assert_eq!(planner_facts.candidates, original_candidates);
    let planner_ready = step
        .actions()
        .iter()
        .find_map(|action| match action {
            NextAction::ReadyJob(job) if job.stage == StageId::from(StageId::PLANNING) => {
                Some(job.clone())
            }
            _ => None,
        })
        .expect("SpecStale dispatches a planner ReadyJob");
    assert_eq!(planner_ready.input.candidate_input, None);
    assert_eq!(planner_ready.input.ship_candidate_input, None);
    assert_eq!(planner_ready.input.expected_build, None);

    let job_ref = JobRef {
        job: JobId::from("c4-1302-plan-missing-planner"),
        attempt: planner_ready.attempt,
    };
    let runtime = RuntimeEnvelope {
        runtime_instance_id: "c4-1302-planner-runtime".into(),
        pid: 1302,
        process_start_time: 1303,
        process_group_id: 1304,
        nonce: "c4-1302-planner-nonce".into(),
    };
    let planner_job = Job {
        r#ref: job_ref.clone(),
        claim: planner_facts.claim.id.clone(),
        stage: planner_ready.stage.clone(),
        persona: planner_ready.persona,
        agent_model: planner_ready.agent_model.clone(),
        shell: Shell::Bash,
        stage_contract_digest: planner_ready.stage_contract_digest,
        input: planner_ready.input.clone(),
        reservation: ReservationId::from("c4-1302-planner-reservation"),
        generation: 1,
        state: JobState::Terminal { collected: true },
        last_runtime_envelope: Some(runtime.clone()),
        current: true,
    };
    let planner_result = JobResult {
        binding: JobResultBinding {
            job: job_ref.clone(),
            stage_contract_digest: planner_job.stage_contract_digest,
            input_manifest_digest: planner_ready.input.digest(),
            runtime_instance_id: runtime.runtime_instance_id,
            resolved_agent_model: planner_ready.agent_model.clone(),
            actual_build: None,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::json!({"plan":"produced"}),
        },
        used_skills: Vec::new(),
        result_seq: Seq(planner_facts.observed_seq.0 + 1),
        terminal_exit: Some(0),
    };
    assert_eq!(planner_ready.input.expected_build, None);
    assert_eq!(planner_result.binding.actual_build, None);
    assert_eq!(
        accept_job_result(&planner_job, &planner_result),
        ResultAcceptance::Applied
    );
    let result_facts = {
        let mut facts = planner_facts.clone();
        facts.jobs.push(planner_job);
        facts.pending_results.push(planner_result.clone());
        facts
    };
    let result_derivation = assert_both_paths(&result_facts, &DeterministicFallback);
    let result_step = continue_step(&result_derivation);
    assert!(result_step
        .trace
        .reconciled
        .applied_results
        .contains(&planner_result));
    assert!(!result_step
        .trace
        .reconciled
        .history_only
        .iter()
        .any(|(job, _)| job == &job_ref));
}
