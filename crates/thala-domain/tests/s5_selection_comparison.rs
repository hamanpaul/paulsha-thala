use std::collections::{BTreeMap, BTreeSet};

use thala_domain::authorization::{AgentModel, IndependenceRequirement};
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::candidate::{Candidate, CandidateIdentity, Surface};
use thala_domain::decision::{Decision, DecisionKind};
use thala_domain::digest::Digest;
use thala_domain::evidence::{
    evidence_admissible, evidence_applicability, Evidence, EvidenceProducer, EvidenceSubject,
    EvidenceVerdict, NotApplicableReason, Provenance,
};
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{
    AcceptanceCriterionId, BranchName, BudgetId, BuildId, CandidateId, ChildName, ClaimId,
    DecisionId, DomainError, EvidenceId, JobId, RepoId, Seq, StageId,
};
use thala_domain::job::{
    JobOutcome, JobRef, JobResult, JobResultBinding, JobState, ResultAcceptance, RuntimeEnvelope,
};
use thala_domain::next_step::{
    CriterionVerdict, Diagnostic, GitOperationIntent, NextAction, Question,
};
use thala_domain::persona::Persona;
use thala_domain::plan::{AcceptanceProducer, GatePin, Stage, StageInput, StageOutput};
use thala_domain::projection::{independent_review_count, workflow_progress, WorkflowProgress};
use thala_domain::ship_candidate::{
    ship_eligibility, MergeStrategy, ShipBlocker, ShipCandidate, ShipEligibility, TargetTip,
};
use thala_domain::spec::VerificationKind;
use thala_domain::workflow::{
    ArtifactEvidenceBinding, BindingSource, ComparisonSchedule, FanIn, FanInSet, KindParams,
    ProducerInput, ProducerOutput, ProducerRole, SelectionContract, Workflow, WorkflowKind,
};
use thala_testkit::builders::{assert_both_paths, ClaimFactsBuilder};
use thala_testkit::judgment_stub::JudgmentStub;

fn continue_step(
    derivation: &thala_domain::next_step::Derivation,
) -> &thala_domain::next_step::NextStep {
    match derivation {
        thala_domain::next_step::Derivation::Continue(step) => step,
        thala_domain::next_step::Derivation::Close(closure) => {
            panic!("expected an open claim, got {closure:?}")
        }
    }
}

fn criterion_verdict<'a>(
    derivation: &'a thala_domain::next_step::Derivation,
    id: &str,
) -> &'a CriterionVerdict {
    &continue_step(derivation)
        .trace
        .criteria
        .iter()
        .find(|evaluation| evaluation.id == AcceptanceCriterionId::from(id))
        .unwrap_or_else(|| panic!("derivation has no evaluation for {id}"))
        .verdict
}

fn workflow(kind: WorkflowKind) -> Workflow {
    let (params, fan_in) = match kind {
        WorkflowKind::GenerateSelect => (
            KindParams::GenerateSelect {
                generators: 3,
                selection: SelectionContract {
                    selector: "review".into(),
                    criteria: vec![AcceptanceCriterionId::from("AC-2")],
                },
            },
            FanIn::AllOf {
                of: BTreeSet::from([FanInSet::Producers]),
            },
        ),
        WorkflowKind::CompareTournament => (
            KindParams::CompareTournament {
                comparisons: ComparisonSchedule::RoundRobin,
            },
            FanIn::AllOf {
                of: BTreeSet::from([FanInSet::Reviews]),
            },
        ),
        WorkflowKind::CrossValidation => (
            KindParams::CrossValidation {
                required_independent_reviews: 2,
                independence: IndependenceRequirement::DifferentAgentModel,
            },
            FanIn::AllOf {
                of: BTreeSet::from([FanInSet::Reviews]),
            },
        ),
        _ => panic!("fixture requires a selection or cross-review workflow"),
    };
    Workflow {
        kind,
        version: 1,
        producers: vec![
            ProducerRole {
                name: "build".into(),
                persona: Persona::Builder,
                input: ProducerInput::Spec,
                output: ProducerOutput::Candidate,
            },
            ProducerRole {
                name: "review".into(),
                persona: Persona::Reviewer,
                input: ProducerInput::AllProducers,
                output: ProducerOutput::Review,
            },
        ],
        children: Vec::new(),
        fan_in,
        params,
        bindings: vec![ArtifactEvidenceBinding {
            from: BindingSource::Producer("review".into()),
            satisfies: vec![AcceptanceCriterionId::from("AC-2")],
        }],
    }
}

fn facts_with_candidates(kind: WorkflowKind, count: usize) -> ClaimFacts {
    let mut builder = ClaimFactsBuilder::development_m2();
    for index in 0..count {
        builder = builder.accepted_candidate(&format!("tree-{index}"), "T0");
    }
    let mut facts = builder.build();
    let workflow = workflow(kind);
    facts.claim.workflow = workflow.identity();
    facts.workflow = workflow.clone();
    facts.plan.as_mut().unwrap().workflow = workflow.identity();
    if !facts
        .budgets
        .iter()
        .any(|budget| budget.scope == BudgetScope::Claim)
    {
        facts.budgets.push(
            Budget::new(
                BudgetId::from("selection-fixture-claim-budget"),
                BudgetScope::Claim,
                BudgetOwner::Claim(facts.claim.id.clone()),
                Units(100),
            )
            .unwrap(),
        );
    }
    facts
}

fn add_selector_job(facts: &mut ClaimFacts, evidence: &Evidence) {
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("review"))
        .unwrap();
    let mut job = facts.jobs[0].clone();
    job.r#ref = evidence.origin.clone();
    job.stage = stage.id.clone();
    job.persona = Persona::Reviewer;
    job.agent_model = evidence.provenance.agent_model.clone();
    job.stage_contract_digest = stage.contract_digest();
    job.state = JobState::Terminal { collected: true };
    facts.jobs.retain(|existing| existing.r#ref != job.r#ref);
    facts.jobs.push(job);
}

fn selection_evidence(facts: &ClaimFacts, candidate: &Candidate) -> Evidence {
    facts
        .evidence
        .iter()
        .find(|evidence| {
            evidence.subject == EvidenceSubject::Candidate(candidate.id.clone())
                && matches!(evidence.producer, EvidenceProducer::Reviewer { .. })
                && evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-2"))
        })
        .unwrap()
        .clone()
}

fn selection_decision(facts: &ClaimFacts, selected: &CandidateId) -> Decision {
    Decision {
        id: DecisionId::from("candidate-selection"),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::CandidateSelected {
            selected: selected.clone(),
            considered: facts
                .candidates
                .iter()
                .map(|candidate| candidate.id.clone())
                .collect(),
            selection_evidence: BTreeSet::new(),
            spec_version: facts.spec.version,
        },
        seq: Seq(500),
    }
}

fn pair_evidence(
    facts: &ClaimFacts,
    left: &Candidate,
    right: &Candidate,
    id: &str,
    winner: &Candidate,
) -> Evidence {
    let (left, right) = if left.id < right.id {
        (left, right)
    } else {
        (right, left)
    };
    let subject = EvidenceSubject::candidate_pair(left.id.clone(), right.id.clone()).unwrap();
    let left_diff = match &left.identity {
        CandidateIdentity::Git { work_diff, .. } => work_diff,
        CandidateIdentity::Blob { .. } => panic!("fixture candidates are git based"),
    };
    let right_diff = match &right.identity {
        CandidateIdentity::Git { work_diff, .. } => work_diff,
        CandidateIdentity::Blob { .. } => panic!("fixture candidates are git based"),
    };
    Evidence {
        id: EvidenceId::from(id),
        claim: facts.claim.id.clone(),
        subject,
        producer: EvidenceProducer::Reviewer { round: 1 },
        criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-2")]),
        required_surfaces: BTreeMap::from([
            (Surface::WorkDiff, Digest::of(&(left_diff, right_diff))),
            (Surface::Spec, facts.spec.content_digest()),
        ]),
        verdict: EvidenceVerdict::Preferred {
            winner: winner.id.clone(),
        },
        origin: JobRef {
            job: JobId::from(format!("job-{id}")),
            attempt: 1,
        },
        provenance: Provenance {
            agent_model: AgentModel {
                harness: "reviewer-harness".into(),
                model: "reviewer-model".into(),
            },
            persona: Persona::Reviewer,
            workflow_kind: facts.workflow.kind,
            candidate_origin: None,
        },
        freshness: None,
        accepted: true,
    }
}

fn add_review_job(facts: &mut ClaimFacts, evidence: &Evidence, model: AgentModel) {
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("review"))
        .unwrap();
    let mut job = facts.jobs[0].clone();
    job.r#ref = evidence.origin.clone();
    job.stage = stage.id.clone();
    job.persona = Persona::Reviewer;
    job.agent_model = model;
    job.stage_contract_digest = stage.contract_digest();
    job.state = JobState::Terminal { collected: true };
    facts.jobs.retain(|existing| existing.r#ref != job.r#ref);
    facts.jobs.push(job);
}

fn review_evidence(facts: &ClaimFacts, id: &str, model: AgentModel) -> Evidence {
    let candidate = &facts.candidates[0];
    let mut evidence = selection_evidence(facts, candidate);
    evidence.id = EvidenceId::from(id);
    evidence.origin = JobRef {
        job: JobId::from(format!("job-{id}")),
        attempt: 1,
    };
    evidence.provenance.agent_model = model;
    evidence
}

#[test]
fn s5_4_kind4_without_selection_asks_main_agent() {
    let mut facts = facts_with_candidates(WorkflowKind::GenerateSelect, 3);
    let considered = facts
        .candidates
        .iter()
        .map(|candidate| candidate.id.clone())
        .collect::<BTreeSet<_>>();
    assert_eq!(considered.len(), 3);
    let selector_evidence = selection_evidence(&facts, &facts.candidates[0]);
    facts.evidence.retain(|evidence| {
        !(matches!(evidence.producer, EvidenceProducer::Reviewer { .. })
            && evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-2")))
    });
    let before = assert_both_paths(&facts, &JudgmentStub::unavailable());
    assert!(
        continue_step(&before).actions().iter().any(|action| {
            matches!(action, NextAction::ReadyJob(job) if job.stage == StageId::from("review"))
        }),
        "selector stage is dispatched before a selection decision: {:?}",
        continue_step(&before).actions()
    );

    let source = &facts.candidates[0];
    let source_tree = match &source.identity {
        CandidateIdentity::Git { tree, .. } => tree.clone(),
        CandidateIdentity::Blob { .. } => panic!("selection fixture candidates are Git"),
    };
    let ship = ShipCandidate::new(
        facts.claim.id.clone(),
        source.id.clone(),
        TargetTip {
            repo: RepoId::from(facts.claim.repo.as_ref()),
            branch: BranchName::from(facts.claim.target_branch.as_ref()),
            commit: facts.merge_queue.current_tip.clone(),
        },
        MergeStrategy::Squash,
        source_tree,
        None,
        Seq(700),
    );
    assert!(matches!(
        ship_eligibility(&facts, &ship, facts.merge_queue.current_tip.clone(), &[]),
        ShipEligibility::NotEligible(blockers)
            if blockers.contains(&ShipBlocker::SelectionMissing)
    ));

    add_selector_job(&mut facts, &selector_evidence);
    facts.evidence.push(selector_evidence);
    let after = assert_both_paths(&facts, &JudgmentStub::unavailable());
    assert!(continue_step(&after).actions().iter().any(|action| {
        matches!(action, NextAction::AskMainAgent(Question::SelectCandidate { considered: asked }) if asked == &considered)
    }), "accepted selector evidence leads to an explicit main-agent choice");
}

#[test]
fn m2_adv_01_generate_select_ready_job_admits_only_seeded_candidates() {
    let mut facts = facts_with_candidates(WorkflowKind::GenerateSelect, 3);
    let evidence_template = selection_evidence(&facts, &facts.candidates[0]);
    facts.evidence.retain(|evidence| {
        !(matches!(evidence.producer, EvidenceProducer::Reviewer { .. })
            && evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-2")))
    });
    let review_stage = facts
        .plan
        .as_mut()
        .unwrap()
        .stages
        .iter_mut()
        .find(|stage| stage.id == StageId::from("review"))
        .unwrap();
    review_stage.inputs = vec![StageInput::Spec];
    let thala_domain::next_step::Derivation::Continue(before) =
        thala_domain::next_step::derive_next_step(
            &facts,
            &thala_testkit::builders::facts_git_for_test(&facts),
            &JudgmentStub::unavailable(),
        )
    else {
        panic!("selector job must be dispatched");
    };
    let ready = before
        .actions()
        .iter()
        .find_map(|action| match action {
            NextAction::ReadyJob(job) if job.stage == StageId::from("review") => Some(job.clone()),
            _ => None,
        })
        .expect("selector stage must produce a ReadyJob");
    assert_eq!(ready.input.candidate_input, None);
    assert_eq!(ready.input.ship_candidate_input, None);
    assert_eq!(ready.input.seed_inputs.len(), facts.candidates.len());
    for candidate in &facts.candidates {
        assert_eq!(
            ready.input.seed_inputs.get(candidate.id.as_ref()),
            Some(&BuildId::of_candidate(&candidate.identity).0)
        );
    }

    let selector_ref = JobRef {
        job: JobId::from("m2-adv-01-selector-job"),
        attempt: ready.attempt,
    };
    let runtime = RuntimeEnvelope {
        runtime_instance_id: "m2-adv-01-selector-runtime".into(),
        pid: 41,
        process_start_time: 42,
        process_group_id: 43,
        nonce: "m2-adv-01-selector-nonce".into(),
    };
    let mut selector = facts.jobs[0].clone();
    selector.r#ref = selector_ref.clone();
    selector.stage = ready.stage.clone();
    selector.persona = ready.persona;
    selector.agent_model = ready.agent_model.clone();
    selector.input = ready.input.clone();
    selector.stage_contract_digest = ready.stage_contract_digest;
    selector.state = JobState::Launched(runtime.clone());
    selector.last_runtime_envelope = Some(runtime.clone());
    let result = JobResult {
        binding: JobResultBinding {
            job: selector_ref.clone(),
            stage_contract_digest: selector.stage_contract_digest,
            input_manifest_digest: selector.input.digest(),
            runtime_instance_id: runtime.runtime_instance_id,
            resolved_agent_model: selector.agent_model.clone(),
            actual_build: None,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::json!({"recommended": facts.candidates[0].id}),
        },
        used_skills: Vec::new(),
        result_seq: Seq(700),
        terminal_exit: Some(0),
    };
    let acceptance = thala_domain::job::accept_job_result(&selector, &result);
    assert_eq!(acceptance, ResultAcceptance::Applied);

    let mut evidence = evidence_template;
    evidence.id = EvidenceId::from("m2-adv-01-selector-recommendation");
    evidence.origin = selector_ref.clone();
    evidence.provenance.agent_model = selector.agent_model.clone();
    evidence.provenance.persona = Persona::Reviewer;
    evidence.accepted = true;
    assert_eq!(
        evidence_admissible(
            &evidence,
            &selector,
            &[(result.clone(), acceptance.clone())],
            &facts.gates,
            &facts.candidates,
        ),
        Ok(()),
        "§6.4 selector input binds candidate recommendations through seed_inputs"
    );

    let mut outside = evidence.clone();
    outside.id = EvidenceId::from("m2-adv-01-selector-outside-candidate-set");
    outside.subject =
        EvidenceSubject::Candidate(CandidateId::from("candidate-outside-selector-input"));
    assert_eq!(
        evidence_admissible(
            &outside,
            &selector,
            &[(result.clone(), acceptance)],
            &facts.gates,
            &facts.candidates,
        ),
        Err(DomainError::EvidenceSubjectNotJobInput)
    );

    facts.jobs.push(selector);
    facts.evidence.push(evidence);
    facts.pending_results.push(result);
    let after = assert_both_paths(&facts, &JudgmentStub::unavailable());
    let considered = facts
        .candidates
        .iter()
        .map(|candidate| candidate.id.clone())
        .collect::<BTreeSet<_>>();
    assert!(continue_step(&after)
        .actions()
        .iter()
        .any(|action| matches!(
            action,
            NextAction::AskMainAgent(Question::SelectCandidate { considered: asked })
                if asked == &considered
        )));
}

#[test]
fn m2_adv_26_selector_seed_admits_reviewer_but_not_gate_evidence() {
    let mut facts = facts_with_candidates(WorkflowKind::GenerateSelect, 3);
    let candidate = facts.candidates[0].clone();
    let review_stage = facts
        .plan
        .as_mut()
        .unwrap()
        .stages
        .iter_mut()
        .find(|stage| stage.id == StageId::from("review"))
        .unwrap();
    review_stage.inputs = vec![StageInput::Spec];
    let stage = review_stage.clone();

    let mut origin = facts.jobs[0].clone();
    origin.r#ref = JobRef {
        job: JobId::from("m2-adv-26-selector"),
        attempt: 1,
    };
    origin.stage = stage.id.clone();
    origin.persona = Persona::Reviewer;
    origin.stage_contract_digest = stage.contract_digest();
    origin.input.candidate_input = None;
    origin.input.ship_candidate_input = None;
    origin.input.seed_inputs = BTreeMap::from([(
        candidate.id.to_string(),
        BuildId::of_candidate(&candidate.identity).0,
    )]);
    origin.state = JobState::Terminal { collected: true };
    let result = JobResult {
        binding: JobResultBinding {
            job: origin.r#ref.clone(),
            stage_contract_digest: origin.stage_contract_digest,
            input_manifest_digest: origin.input.digest(),
            runtime_instance_id: "m2-adv-26-runtime".into(),
            resolved_agent_model: origin.agent_model.clone(),
            actual_build: None,
        },
        outcome: thala_domain::job::JobOutcome::Completed {
            payload: serde_json::Value::Null,
        },
        used_skills: Vec::new(),
        result_seq: Seq(700),
        terminal_exit: Some(0),
    };
    let admission = [(result, ResultAcceptance::Applied)];
    let reviewer = Evidence {
        id: EvidenceId::from("m2-adv-26-selector-reviewer-pass"),
        claim: facts.claim.id.clone(),
        subject: EvidenceSubject::Candidate(candidate.id.clone()),
        producer: EvidenceProducer::Reviewer { round: 1 },
        criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-2")]),
        required_surfaces: candidate.surfaces(facts.spec.content_digest()).surfaces,
        verdict: EvidenceVerdict::Pass,
        origin: origin.r#ref.clone(),
        provenance: Provenance {
            agent_model: origin.agent_model.clone(),
            persona: Persona::Reviewer,
            workflow_kind: facts.workflow.kind,
            candidate_origin: None,
        },
        freshness: None,
        accepted: true,
    };
    assert_eq!(
        evidence_admissible(
            &reviewer,
            &origin,
            &admission,
            &facts.gates,
            &facts.candidates
        ),
        Ok(()),
        "selector Reviewer evidence keeps the candidate seed route"
    );

    let gate = facts.gates.first().expect("fixture has a gate");
    let mut forged_gate = reviewer;
    forged_gate.id = EvidenceId::from("m2-adv-26-selector-forged-gate-pass");
    forged_gate.producer = EvidenceProducer::Gate {
        identity: gate.identity(),
    };
    forged_gate.criteria.clear();
    forged_gate.required_surfaces = gate
        .evidence_surfaces
        .iter()
        .map(|surface| (*surface, Digest::of("m2-adv-26-gate-surface")))
        .collect();
    assert_eq!(
        evidence_admissible(
            &forged_gate,
            &origin,
            &admission,
            &facts.gates,
            &facts.candidates,
        ),
        Err(DomainError::EvidenceSubjectNotJobInput),
        "Gate evidence must bind candidate_input directly"
    );
}

#[test]
fn s5_4_selection_decision_sets_progress_selected() {
    let mut facts = facts_with_candidates(WorkflowKind::GenerateSelect, 3);
    let selected = facts.candidates[1].id.clone();
    let considered = facts
        .candidates
        .iter()
        .map(|candidate| candidate.id.clone())
        .collect::<BTreeSet<_>>();
    facts.decisions.push(selection_decision(&facts, &selected));
    let derivation = assert_both_paths(&facts, &JudgmentStub::unavailable());
    assert_eq!(
        continue_step(&derivation).trace.reconciled.current_source,
        Some(selected.clone())
    );
    assert_eq!(
        workflow_progress(&facts.workflow, &facts),
        WorkflowProgress::Candidates {
            count: 3,
            selected: Some(selected.clone()),
        }
    );
    assert_eq!(considered.len(), 3);
    assert!(!continue_step(&derivation).actions().iter().any(|action| {
        matches!(
            action,
            NextAction::AskMainAgent(Question::SelectCandidate { .. })
        )
    }));
    assert!(
        continue_step(&derivation).actions().iter().any(|action| {
            matches!(
                action,
                NextAction::GitOperation(GitOperationIntent::FormShipCandidate { source, .. })
                    if source == &selected
            )
        }),
        "the next ship candidate uses the selected source"
    );
    // Selection edges are covered by thala-store::write_transitions::candidate_selected_writes_selection_edges.
}

#[test]
fn s5_4_selection_does_not_change_evidence_validity() {
    let mut facts = facts_with_candidates(WorkflowKind::GenerateSelect, 3);
    let initial_derivation = assert_both_paths(&facts, &JudgmentStub::unavailable());
    let original_source = continue_step(&initial_derivation)
        .trace
        .reconciled
        .current_source
        .clone()
        .expect("one accepted candidate is the current source before selection");
    let selected = facts
        .candidates
        .iter()
        .find(|candidate| candidate.id != original_source)
        .expect("selection fixture has a candidate distinct from the current source")
        .id
        .clone();
    assert_ne!(
        selected, original_source,
        "this case must exercise an actual source switch"
    );
    let current_candidate = facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == original_source)
        .expect("the pre-selection source is an accepted candidate")
        .clone();
    let mut stale_evidence = selection_evidence(&facts, &current_candidate);
    stale_evidence.id = EvidenceId::from("selection-stale-review");
    stale_evidence.origin = JobRef {
        job: JobId::from("job-selection-stale-review"),
        attempt: 1,
    };
    stale_evidence.provenance.agent_model = AgentModel {
        harness: "reviewer-harness".into(),
        model: "stale-reviewer-model".into(),
    };
    stale_evidence
        .required_surfaces
        .insert(Surface::WorkDiff, Digest::of("stale-work-diff"));
    let stale_evidence_id = stale_evidence.id.clone();
    add_selector_job(&mut facts, &stale_evidence);
    facts.evidence.push(stale_evidence);
    let pins = facts
        .plan
        .as_ref()
        .unwrap()
        .gate_pins
        .iter()
        .map(GatePin::identity)
        .collect::<Vec<_>>();
    let applicability = |facts: &ClaimFacts| {
        facts
            .evidence
            .iter()
            .map(|evidence| {
                let candidate = facts
                    .candidates
                    .iter()
                    .find(|candidate| {
                        evidence.subject == EvidenceSubject::Candidate(candidate.id.clone())
                    })
                    .unwrap();
                let surfaces = thala_domain::candidate::SubjectSurfaces::new(
                    candidate.surfaces(facts.spec.content_digest()).surfaces,
                    facts.observed_seq,
                );
                (
                    evidence.id.clone(),
                    evidence_applicability(evidence, &evidence.subject, &surfaces, &pins),
                )
            })
            .collect::<BTreeMap<_, _>>()
    };
    let before = applicability(&facts);
    let before_derivation = assert_both_paths(&facts, &JudgmentStub::unavailable());
    let stale_diagnostics = |derivation: &thala_domain::next_step::Derivation| {
        continue_step(derivation)
            .diagnostics
            .iter()
            .filter_map(|diagnostic| match diagnostic {
                Diagnostic::NonApplicableEvidence { evidence, .. }
                    if evidence == &stale_evidence_id =>
                {
                    Some(diagnostic.clone())
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let expected_stale_diagnostic = vec![Diagnostic::NonApplicableEvidence {
        evidence: stale_evidence_id.clone(),
        reason: NotApplicableReason::SurfaceChanged(Surface::WorkDiff),
    }];
    assert_eq!(
        stale_diagnostics(&before_derivation),
        expected_stale_diagnostic
    );
    assert!(matches!(
        criterion_verdict(&before_derivation, "AC-2"),
        CriterionVerdict::Satisfied { .. }
    ));
    facts.decisions.push(selection_decision(&facts, &selected));
    let after_derivation = assert_both_paths(&facts, &JudgmentStub::unavailable());
    assert_eq!(
        stale_diagnostics(&after_derivation),
        vec![Diagnostic::NonApplicableEvidence {
            evidence: stale_evidence_id.clone(),
            reason: NotApplicableReason::SubjectMismatch,
        }],
        "after selection the old candidate is no longer the current derivation subject"
    );
    assert!(matches!(
        criterion_verdict(&after_derivation, "AC-2"),
        CriterionVerdict::Satisfied { .. }
    ));
    assert_eq!(
        continue_step(&after_derivation)
            .trace
            .reconciled
            .current_source,
        Some(selected.clone()),
        "the decision changes the current source"
    );
    assert_ne!(
        continue_step(&after_derivation)
            .trace
            .reconciled
            .current_source,
        Some(original_source),
        "the post-selection source differs from the original source"
    );
    assert_eq!(
        matches!(
            criterion_verdict(&after_derivation, "AC-2"),
            CriterionVerdict::Satisfied { .. }
        ),
        matches!(
            criterion_verdict(&before_derivation, "AC-2"),
            CriterionVerdict::Satisfied { .. }
        ),
        "selection preserves AC-2's criterion status across both derivations"
    );
    let after = applicability(&facts);
    assert_eq!(
        after[&stale_evidence_id], before[&stale_evidence_id],
        "selection does not change this evidence's applicability to its own candidate"
    );
}

#[test]
fn s5_5_round_robin_done_counts_only_scheduled_pairs() {
    let mut facts = facts_with_candidates(WorkflowKind::CompareTournament, 3);
    let accepted = facts.candidates.iter().take(2).cloned().collect::<Vec<_>>();
    let unscheduled = facts.candidates[2].clone();
    facts.candidates[2].accepted = None;
    let first = &accepted[0];
    let second = &accepted[1];
    let preferred = pair_evidence(&facts, first, second, "preferred-scheduled", first);
    facts.evidence.push(preferred.clone());
    let duplicate = Evidence {
        id: EvidenceId::from("preferred-scheduled-duplicate"),
        origin: JobRef {
            job: JobId::from("job-preferred-scheduled-duplicate"),
            attempt: 1,
        },
        ..preferred
    };
    facts.evidence.push(duplicate);
    let off_schedule = pair_evidence(&facts, first, &unscheduled, "preferred-unscheduled", first);
    facts.evidence.push(off_schedule);

    assert_both_paths(&facts, &JudgmentStub::unavailable());
    assert_eq!(
        workflow_progress(&facts.workflow, &facts),
        WorkflowProgress::Comparisons {
            done: 1,
            required: 1
        }
    );
}

#[test]
fn s5_5_single_elimination_winner_derived_then_asked() {
    let mut facts = facts_with_candidates(WorkflowKind::CompareTournament, 3);
    if let KindParams::CompareTournament { comparisons } = &mut facts.workflow.params {
        *comparisons = ComparisonSchedule::SingleElimination;
    }
    facts.claim.workflow = facts.workflow.identity();
    facts.plan.as_mut().unwrap().workflow = facts.workflow.identity();
    let mut candidates = facts.candidates.clone();
    candidates.sort_by(|left, right| left.id.cmp(&right.id));
    let first_winner = candidates[0].clone();
    let second = candidates[1].clone();
    let bye = candidates[2].clone();
    facts.evidence.push(pair_evidence(
        &facts,
        &candidates[0],
        &candidates[1],
        "round-one",
        &first_winner,
    ));
    let incomplete = assert_both_paths(&facts, &JudgmentStub::unavailable());
    assert!(
        !continue_step(&incomplete).actions().iter().any(|action| {
            matches!(
                action,
                NextAction::AskMainAgent(Question::SelectCandidate { .. })
            )
        }),
        "selection is not asked while the final comparison is outstanding"
    );

    facts.evidence.push(pair_evidence(
        &facts,
        &first_winner,
        &bye,
        "round-two",
        &bye,
    ));

    let derivation = assert_both_paths(&facts, &JudgmentStub::unavailable());
    assert!(continue_step(&derivation).actions().iter().any(|action| {
        matches!(action, NextAction::AskMainAgent(Question::SelectCandidate { considered }) if considered == &BTreeSet::from([bye.id.clone()]))
    }), "the bracket winner is derived before the main agent is asked to select it");
    assert_ne!(
        bye.id, candidates[0].id,
        "the champion is not the lexical first candidate"
    );
    assert_ne!(first_winner.id, second.id);
}

#[test]
fn s5_5_preferred_on_non_pair_subject_rejected() {
    let mut facts = facts_with_candidates(WorkflowKind::CompareTournament, 2);
    let left = &facts.candidates[0];
    let right = &facts.candidates[1];
    let pair = pair_evidence(&facts, left, right, "preferred-valid-pair", left);
    let valid_wire = serde_json::to_value(&pair).unwrap();
    assert!(serde_json::from_value::<Evidence>(valid_wire).is_ok());
    assert!(Evidence::new(pair.clone(), Persona::Reviewer).is_ok());

    let mut non_pair = pair;
    non_pair.id = EvidenceId::from("preferred-invalid-subject");
    non_pair.subject = EvidenceSubject::Candidate(left.id.clone());
    let wire = serde_json::to_value(&non_pair).unwrap();
    assert!(serde_json::from_value::<Evidence>(wire).is_err());
    // M1's constructor only rejects Builder origins. The admission boundary still
    // rejects a Preferred verdict on a non-pair subject before evidence is accepted.
    assert!(Evidence::new(non_pair.clone(), Persona::Reviewer).is_ok());
    add_review_job(
        &mut facts,
        &non_pair,
        non_pair.provenance.agent_model.clone(),
    );
    let origin = facts
        .jobs
        .iter()
        .find(|job| job.r#ref == non_pair.origin)
        .unwrap()
        .clone();
    let result = JobResult {
        binding: JobResultBinding {
            job: origin.r#ref.clone(),
            stage_contract_digest: origin.stage_contract_digest,
            input_manifest_digest: origin.input.digest(),
            runtime_instance_id: "review-runtime".into(),
            resolved_agent_model: origin.agent_model.clone(),
            actual_build: None,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::json!({}),
        },
        used_skills: Vec::new(),
        result_seq: Seq(600),
        terminal_exit: Some(0),
    };
    assert_eq!(
        evidence_admissible(
            &non_pair,
            &origin,
            &[(result, ResultAcceptance::Applied)],
            &facts.gates,
            &facts.candidates,
        ),
        Err(DomainError::EvidenceVerdictSubjectMismatch)
    );
    // WP9 must resolve the spec mismatch: §9.6 asks constructor rejection while
    // §4.3/§11 A specify wire validation; this WP8 evidence is not constructor-rejected.
}

#[test]
fn s5_3_cross_validation_requires_n_independent_reviews() {
    let mut facts = facts_with_candidates(WorkflowKind::CrossValidation, 1);
    let one_review = assert_both_paths(&facts, &JudgmentStub::unavailable());
    assert_eq!(
        criterion_verdict(&one_review, "AC-2"),
        &CriterionVerdict::Missing
    );
    assert_eq!(
        workflow_progress(&facts.workflow, &facts),
        WorkflowProgress::Reviews {
            satisfied: 1,
            required: 2
        }
    );

    let second = review_evidence(
        &facts,
        "second-independent-review",
        AgentModel {
            harness: "claude".into(),
            model: "sonnet".into(),
        },
    );
    add_review_job(&mut facts, &second, second.provenance.agent_model.clone());
    facts.evidence.push(second);
    let two_reviews = assert_both_paths(&facts, &JudgmentStub::unavailable());
    assert!(matches!(
        criterion_verdict(&two_reviews, "AC-2"),
        CriterionVerdict::Satisfied { .. }
    ));
    assert_eq!(
        workflow_progress(&facts.workflow, &facts),
        WorkflowProgress::Reviews {
            satisfied: 2,
            required: 2
        }
    );
}

#[test]
fn s5_3_same_agent_model_counts_once() {
    let mut facts = facts_with_candidates(WorkflowKind::CrossValidation, 1);
    let first = review_evidence(
        &facts,
        "same-model-a",
        AgentModel {
            harness: "claude".into(),
            model: "sonnet".into(),
        },
    );
    let second = review_evidence(
        &facts,
        "same-model-b",
        AgentModel {
            harness: "claude".into(),
            model: "sonnet".into(),
        },
    );
    facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-2"))
    });
    add_review_job(&mut facts, &first, first.provenance.agent_model.clone());
    add_review_job(&mut facts, &second, second.provenance.agent_model.clone());
    facts.evidence.extend([first.clone(), second.clone()]);
    let derivation = assert_both_paths(&facts, &JudgmentStub::unavailable());
    assert_eq!(
        criterion_verdict(&derivation, "AC-2"),
        &CriterionVerdict::Missing
    );
    assert!(
        continue_step(&derivation).actions().iter().any(|action| {
            matches!(action, NextAction::ReadyJob(job) if job.stage == StageId::from("review"))
        }),
        "a duplicate model must leave a review to request"
    );
    assert_eq!(
        independent_review_count(
            &[first, second],
            IndependenceRequirement::DifferentAgentModel
        ),
        1
    );
    assert_eq!(
        workflow_progress(&facts.workflow, &facts),
        WorkflowProgress::Reviews {
            satisfied: 1,
            required: 2
        }
    );
}

#[test]
fn s5_3_different_harness_same_harness_counts_once() {
    let mut facts = facts_with_candidates(WorkflowKind::CrossValidation, 1);
    if let KindParams::CrossValidation { independence, .. } = &mut facts.workflow.params {
        *independence = IndependenceRequirement::DifferentHarness;
    }
    facts.authorization.allowed_agent_models.push(AgentModel {
        harness: "openai".into(),
        model: "reviewer-independent-harness".into(),
    });
    facts.claim.workflow = facts.workflow.identity();
    facts.plan.as_mut().unwrap().workflow = facts.workflow.identity();
    let first = review_evidence(
        &facts,
        "same-harness-a",
        AgentModel {
            harness: "claude".into(),
            model: "sonnet".into(),
        },
    );
    let second = review_evidence(
        &facts,
        "same-harness-b",
        AgentModel {
            harness: "claude".into(),
            model: "opus".into(),
        },
    );
    facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-2"))
    });
    add_review_job(&mut facts, &first, first.provenance.agent_model.clone());
    add_review_job(&mut facts, &second, second.provenance.agent_model.clone());
    facts.evidence.extend([first.clone(), second.clone()]);
    let derivation = assert_both_paths(&facts, &JudgmentStub::unavailable());
    assert_eq!(
        criterion_verdict(&derivation, "AC-2"),
        &CriterionVerdict::Missing
    );
    assert!(
        continue_step(&derivation).actions().iter().any(|action| {
            matches!(action, NextAction::ReadyJob(job)
            if job.stage == StageId::from("review")
                && job.agent_model.harness == "openai")
        }),
        "the duplicate same-harness reviews leave a review job for an independent harness"
    );
    assert_eq!(
        independent_review_count(&[first, second], IndependenceRequirement::DifferentHarness),
        1
    );
    assert_eq!(
        workflow_progress(&facts.workflow, &facts),
        WorkflowProgress::Reviews {
            satisfied: 1,
            required: 2
        }
    );
}

#[test]
fn s5_1_classifier_output_is_not_child_claim_until_authorized() {
    let child_name = ChildName::from("child_a");
    let mut facts = ClaimFactsBuilder::new("classifier-contract")
        .queue_position(0, &[])
        .build();
    let workflow: Workflow =
        serde_json::from_str(include_str!("fixtures/workflow/classify_children.json")).unwrap();
    facts.workflow = workflow.clone();
    facts.claim.workflow = workflow.identity();
    facts
        .spec
        .acceptance_criteria
        .iter_mut()
        .find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-1"))
        .unwrap()
        .verification = VerificationKind::Review {
        independence: IndependenceRequirement::DifferentAgentModel,
    };
    let plan = facts.plan.as_mut().unwrap();
    plan.workflow = workflow.identity();
    plan.stages.push(Stage {
        id: StageId::from("classifier"),
        persona: Persona::Planner,
        inputs: vec![StageInput::Spec],
        outputs: vec![StageOutput::Plan],
        required_skill_digests: BTreeSet::new(),
        required_skill_names: BTreeSet::new(),
    });
    plan.acceptance_mapping.insert(
        AcceptanceCriterionId::from("AC-1"),
        AcceptanceProducer::ChildClaim(child_name.clone()),
    );
    facts.budgets.push(
        Budget::new(
            BudgetId::from("classifier-claim-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
    );

    let before_authorization = assert_both_paths(&facts, &JudgmentStub::unavailable());
    assert!(continue_step(&before_authorization).actions().iter().any(|action| {
        matches!(action, NextAction::AskMainAgent(Question::ApproveChildClaim(name)) if name == &child_name)
    }), "actions: {:?}", continue_step(&before_authorization).actions());
    assert!(
        facts.children.is_empty(),
        "classification is only a proposal"
    );

    facts.decisions.push(Decision {
        id: DecisionId::from("authorize-child"),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::ChildClaimAuthorized {
            child: ClaimId::from(child_name.as_ref()),
            name: child_name,
        },
        seq: Seq(500),
    });
    let after_authorization = assert_both_paths(&facts, &JudgmentStub::unavailable());
    assert!(!continue_step(&after_authorization)
        .actions()
        .iter()
        .any(|action| {
            matches!(
                action,
                NextAction::AskMainAgent(Question::ApproveChildClaim(_))
            )
        }));
    assert!(
        facts.children.is_empty(),
        "authorization permits creation but does not create the child claim"
    );
}
