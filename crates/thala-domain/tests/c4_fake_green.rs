#[allow(dead_code)]
mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::{continue_step, ensure_claim_budget};
use thala_domain::candidate::{CandidateOrigin, Surface};
use thala_domain::digest::Digest;
use thala_domain::evidence::{
    evidence_admissible, evidence_applicability, Applicability, Evidence, EvidenceProducer,
    EvidenceSubject, EvidenceVerdict, NotApplicableReason, Provenance,
};
use thala_domain::facts::ClaimFacts;
use thala_domain::gate::{gate_self_modification, Gate, GateIdentity};
use thala_domain::ids::{
    AcceptanceCriterionId, BuildId, CommitId, EvidenceId, GateId, GateRevision, JobId,
    ReservationId, Seq, StageId, TreeId, WorkDiffId,
};
use thala_domain::job::{
    accept_job_result, BindingMismatch, InputManifest, Job, JobOutcome, JobRef, JobResult,
    JobResultBinding, JobState, ResultAcceptance, RuntimeEnvelope, Shell,
};
use thala_domain::next_step::{DefinitionProblem, Diagnostic, NextAction, Producer, Question};
use thala_domain::persona::Persona;
use thala_domain::plan::{
    validate_plan, validate_plan_against_gates, GatePin, PlanValidation, PlanValidationError,
};
use thala_domain::ports::DeterministicFallback;
use thala_domain::ship_candidate::{
    ship_eligibility, MergeStrategy, ShipBlocker, ShipCandidate, ShipEligibility, TargetTip,
};
use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
use thala_domain::workflow::WorkflowKind;
use thala_testkit::builders::{
    assert_both_paths, assert_both_paths_with_git, facts_git_for_test, reviewer_model,
    ClaimFactsBuilder,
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
    let facts = development_facts();
    let unit = gate(&facts, "unit");
    let mut unpinned = facts.plan.clone().unwrap();
    unpinned
        .gate_pins
        .retain(|pin| pin.gate != GateId::from("unit"));
    assert!(matches!(
        validate_plan(&unpinned, &facts.spec, &facts.workflow),
        PlanValidation::Invalid(errors)
            if errors.contains(&PlanValidationError::AutomatedCriterionNotPinned(
                AcceptanceCriterionId::from("AC-1")
            ))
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
    assert!(
        validate_with_facts(&facts).is_ok(),
        "pinned unit gate is the positive control"
    );
}

#[test]
fn c4_379_builder_payload_green_is_not_evidence() {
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
    let facts = development_facts();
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
            &[(failed, ResultAcceptance::Applied)],
            &facts.gates
        ),
        Err(thala_domain::ids::DomainError::EvidenceOriginNotCompleted)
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
        &facts.gates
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
    let facts = development_facts();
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
                &facts.gates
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
        &[(result, ResultAcceptance::Applied)],
        &facts.gates
    )
    .is_ok());
}

#[test]
fn c4_379_payload_verdict_is_not_evidence_verdict() {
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
        EvidenceVerdict::Fail {
            findings: Vec::new(),
        },
    );
    assert!(matches!(evidence.verdict, EvidenceVerdict::Fail { .. }));
    assert!(evidence_admissible(
        &evidence,
        &job,
        &[(result, ResultAcceptance::Applied)],
        &facts.gates
    )
    .is_ok());
}

#[test]
fn c4_715_probe_gate_pass_does_not_satisfy_pinned_gate() {
    let mut facts = development_facts();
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
    let ev = gate_evidence(
        &facts,
        facts.gates.last().unwrap(),
        "AC-1",
        &JobRef {
            job: JobId::from("c4-probe"),
            attempt: 1,
        },
        BTreeMap::from([(Surface::Spec, facts.spec.content_digest())]),
        EvidenceVerdict::Pass,
    );
    let mut ev = ev;
    ev.accepted = true;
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
            &facts.gates
        ),
        Err(thala_domain::ids::DomainError::EvidenceGateUnknown(
            match unknown.producer {
                EvidenceProducer::Gate { identity } => identity,
                _ => unreachable!(),
            }
        ))
    );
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
        &known_gates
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
    let facts = development_facts();
    let integration = gate(&facts, "integration");
    let (job, result) = gate_job_result(
        &facts,
        "integration-gate",
        "c4-integration-surfaces",
        None,
        None,
        JobOutcome::Completed {
            payload: serde_json::json!({"integration":"pass"}),
        },
        Some(0),
    );
    let incomplete = gate_evidence(
        &facts,
        &integration,
        "AC-3",
        &job.r#ref,
        BTreeMap::from([(Surface::Spec, facts.spec.content_digest())]),
        EvidenceVerdict::Pass,
    );
    assert_eq!(
        evidence_admissible(
            &incomplete,
            &job,
            &[(result.clone(), ResultAcceptance::Applied)],
            &facts.gates
        ),
        Err(thala_domain::ids::DomainError::EvidenceSurfacesIncomplete(
            Surface::IntegrationTree
        ))
    );
    let mut complete = incomplete;
    complete.required_surfaces = BTreeMap::from([
        (Surface::IntegrationTree, Digest::of("merged-tree")),
        (Surface::Base, Digest::of("T0")),
        (Surface::Spec, facts.spec.content_digest()),
    ]);
    assert!(evidence_admissible(
        &complete,
        &job,
        &[(result, ResultAcceptance::Applied)],
        &facts.gates
    )
    .is_ok());
}

#[test]
fn c4_gate_evidence_without_surfaces_not_admissible() {
    let facts = development_facts();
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
            &[(result, ResultAcceptance::Applied)],
            &facts.gates
        ),
        Err(thala_domain::ids::DomainError::EvidenceSurfacesIncomplete(
            _
        ))
    ));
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
    let mut no_criterion = facts.spec.clone();
    no_criterion
        .acceptance_criteria
        .retain(|criterion| criterion.id != AcceptanceCriterionId::from("AC-4"));
    assert!(matches!(
        validate_plan_against_gates(
            &facts.plan.clone().unwrap(), None, &facts.gates, &facts.gate_sources, &|_| true,
            facts.snapshots.get(&SnapshotKind::SkillList).and_then(|snapshot| match &snapshot.body { SnapshotBody::SkillList(skills) => Some(skills), _ => None }).unwrap(),
            &no_criterion, &facts.workflow,
        ),
        Err(errors) if errors.contains(&PlanValidationError::ShipGateWithoutCriterion(GateId::from("conventions")))
    ));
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

#[test]
fn c4_gate_self_modification_not_accepted() {
    let mut facts = development_facts();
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
    assert!(step.diagnostics.iter().any(|diagnostic| matches!(diagnostic, Diagnostic::GateImplementationTouched { gate, candidate, path } if gate == &GateId::from("unit") && candidate == &id && path == "src/gate.rs/")));
    assert!(step.trace.producers.iter().any(|producer| matches!(producer, Producer::Ask(Question::ApproveGateChange { gate, candidate }) if gate == &GateId::from("unit") && candidate == &id)));
    assert_eq!(
        gate_self_modification(
            &facts.gates[gate_index],
            facts.candidate_touched_paths.get(&id)
        ),
        Err("src/gate.rs/".into())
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
    assert!(empty_touched.diagnostics.iter().any(|diagnostic| matches!(diagnostic, Diagnostic::GateImplementationTouched { gate, candidate, .. } if gate == &GateId::from("unit") && candidate == &id)));
    assert!(empty_touched.actions().iter().any(|action| matches!(
        action,
        NextAction::AskMainAgent(Question::ApproveGateChange { .. })
    )));
}

#[test]
fn c4_gate_definition_from_candidate_tree_rejected() {
    let facts = development_facts();
    let mut git = SimGit::new();
    let t0 = CommitId::from("T0");
    git.seed_branch_history(
        &facts.claim.repo,
        &facts.claim.target_branch,
        std::slice::from_ref(&t0),
    );
    let CandidateOrigin::JobOutput(_) = candidate(&facts).lineage.origin else {
        unreachable!("development candidate is a job output")
    };
    let candidate_commit = git.commit_with_work_diff(
        std::slice::from_ref(&t0),
        TreeId::from("candidate-edited-gate-tree"),
        WorkDiffId::from("candidate-edited-gate-diff"),
    );
    let mut facts = facts;
    let unit = gate(&facts, "unit");
    facts.gate_sources.insert(unit.identity(), candidate_commit);
    let mut planner = facts.plan.as_ref().unwrap().stages[0].clone();
    planner.id = StageId::from("planner");
    planner.persona = Persona::Planner;
    planner.inputs = vec![thala_domain::plan::StageInput::Spec];
    planner.outputs = vec![thala_domain::plan::StageOutput::Plan];
    facts.plan.as_mut().unwrap().stages.push(planner);
    let derivation = assert_both_paths_with_git(&facts, &git, &DeterministicFallback);
    let step = continue_step(&derivation);
    assert!(!step.trace.definitions.ok);
    assert!(step
        .trace
        .definitions
        .problems
        .contains(&DefinitionProblem::PlanInvalid));
    let mut positive_facts = facts.clone();
    positive_facts
        .gate_sources
        .insert(unit.identity(), t0.clone());
    let positive_derivation =
        assert_both_paths_with_git(&positive_facts, &git, &DeterministicFallback);
    assert!(continue_step(&positive_derivation).trace.definitions.ok);
    assert!(step.trace.producers.iter().any(|producer| matches!(producer, Producer::Stage { stage, .. } if stage == &StageId::from("planner"))), "{step:?}");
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
        &facts.gates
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
fn c4_1302_actual_is_runtime_pin_rejected() {
    let facts = development_facts();
    let expected = BuildId::of_candidate(&candidate(&facts).identity);
    let wrong = BuildId::of_candidate(&thala_domain::candidate::CandidateIdentity::Git {
        tree: TreeId::from("runtime-pin-tree"),
        base: CommitId::from("T0"),
        work_diff: WorkDiffId::from("same-runtime-pin-diff"),
    });
    let (job, result) = gate_job_result(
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
            &facts.gates
        ),
        Err(thala_domain::ids::DomainError::EvidenceOriginNotCompleted)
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
}

#[test]
fn c4_1302_actual_missing_rejected() {
    let facts = development_facts();
    let expected_build = BuildId::of_candidate(&candidate(&facts).identity);
    let expected = Some(expected_build);
    let (job, result) = gate_job_result(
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
    assert_eq!(
        accept_job_result(&job, &result),
        ResultAcceptance::HistoryOnly(vec![BindingMismatch::BuildId])
    );
}

#[test]
fn c4_1302_same_work_diff_different_tree_rejected() {
    let facts = development_facts();
    let CandidateOrigin::JobOutput(_) = candidate(&facts).lineage.origin else {
        unreachable!()
    };
    let identity = thala_domain::candidate::CandidateIdentity::Git {
        tree: TreeId::from("different-tree-same-diff"),
        base: CommitId::from("T0"),
        work_diff: match &candidate(&facts).identity {
            thala_domain::candidate::CandidateIdentity::Git { work_diff, .. } => work_diff.clone(),
            _ => unreachable!(),
        },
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
}

#[test]
fn c4_1302_ship_candidate_target_is_integration_tree() {
    let facts = development_facts();
    let source = candidate(&facts);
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
        attempt: 1,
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
    let expected = BuildId::of_integration_tree(&ship.result_tree);
    let (mut job, mut result) = gate_job_result(
        &facts,
        "integration-gate",
        "c4-1302-integration-job",
        Some(expected),
        Some(expected),
        JobOutcome::Completed {
            payload: serde_json::json!({"tree":"merged"}),
        },
        Some(0),
    );
    job.input.candidate_input = None;
    job.input.ship_candidate_input = Some(ship.id.clone());
    result.binding.input_manifest_digest = job.input.digest();
    assert_eq!(accept_job_result(&job, &result), ResultAcceptance::Applied);
    let source_build = BuildId::of_candidate(&source.identity);
    let mut wrong_source_result = result;
    wrong_source_result.binding.actual_build = Some(source_build);
    assert_eq!(
        accept_job_result(&job, &wrong_source_result),
        ResultAcceptance::HistoryOnly(vec![BindingMismatch::BuildId])
    );
}

#[test]
fn c4_1302_payload_claimed_target_ignored() {
    let facts = development_facts();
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
    assert_eq!(
        accept_job_result(&job, &result),
        ResultAcceptance::HistoryOnly(vec![BindingMismatch::BuildId])
    );
}

#[test]
fn c4_1302_planner_job_without_target_not_checked() {
    let facts = development_facts();
    let (mut job, mut result) = gate_job_result(
        &facts,
        "build",
        "c4-1302-planner-no-target",
        None,
        None,
        JobOutcome::Completed {
            payload: serde_json::json!({"target":"untrusted-claim"}),
        },
        Some(0),
    );
    job.input.candidate_input = None;
    result.binding.input_manifest_digest = job.input.digest();
    assert_eq!(job.input.expected_build, None);
    assert_eq!(accept_job_result(&job, &result), ResultAcceptance::Applied);
}
