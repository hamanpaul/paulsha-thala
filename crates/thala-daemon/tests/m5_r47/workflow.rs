//! Domain derivation regressions driven by the actual planner output.
use super::*;
use thala_domain::{
    authorization::AgentModel,
    candidate::{Candidate, CandidateOrigin, Lineage},
    closure::Closure,
    decision::{Decision, DecisionKind},
    evidence::{Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict, Provenance},
    ids::{JobId, Seq},
    job::{Job, JobRef, JobState},
    next_step::{derive_next_step, CriterionVerdict, Derivation, NextAction, NextStep, Question},
    ports::DeterministicFallback,
};
use thala_testkit::builders::{facts_git_for_test, reviewer_model};

fn step(facts: &ClaimFacts) -> NextStep {
    match derive_next_step(facts, &facts_git_for_test(facts), &DeterministicFallback) {
        Derivation::Continue(step) => {
            assert!(step.trace.definitions.ok, "{:#?}", step.trace.definitions);
            step
        }
        other => panic!("expected open claim: {other:#?}"),
    }
}

fn candidate(facts: &mut ClaimFacts, stage: &str, index: u64) -> Candidate {
    let sample = ClaimFactsBuilder::development_m3()
        .accepted_candidate(&format!("r47-{index}"), "T0")
        .build();
    let mut job = sample
        .jobs
        .iter()
        .find(|job| job.persona == Persona::Builder)
        .unwrap()
        .clone();
    job.r#ref.job = JobId::from(format!("r47-build-{index}"));
    job.stage = stage.into();
    job.stage_contract_digest = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|s| s.id == job.stage)
        .unwrap()
        .contract_digest();
    let c = Candidate::new(
        facts.claim.id.clone(),
        sample.candidates[0].identity.clone(),
        facts.spec.version,
        Lineage {
            parent: None,
            origin: CandidateOrigin::JobOutput(job.r#ref.clone()),
        },
        sample.candidates[0].accepted.clone(),
    );
    facts.jobs.push(job);
    facts.candidates.push(c.clone());
    facts
        .candidate_refs
        .push(thala_domain::candidate::CandidateRefRecord {
            claim: facts.claim.id.clone(),
            candidate: c.id.clone(),
            ref_name: format!("refs/thala/candidates/r50-{index}"),
            created_by: format!("r50-ref-{index}").into(),
            recycled_by: None,
            retain_until_unix: None,
        });
    // Mirror Core's successful candidate-ref operation before checkout-dependent jobs.
    facts
        .git_operations
        .push(thala_domain::git_operation::GitOperation {
            id: format!("r50-ref-{index}").into(),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::CreateCandidateRef,
            expected_source: Some(
                format!(
                    "candidate-{}",
                    thala_domain::digest::Digest::of(&c.identity)
                )
                .into(),
            ),
            expected_target: None,
            strategy: None,
            expected_result: None,
            ship_candidate: None,
            candidate: Some(c.id.clone()),
            child_candidate: None,
            requested_seq: Seq(index),
            result: Some(thala_domain::git_operation::GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: None,
                pr_number: None,
                archive: None,
                completed_seq: Seq(index + 1),
                resync: None,
            }),
        });
    c
}

fn review(
    facts: &mut ClaimFacts,
    candidate: &Candidate,
    stage: &str,
    model: AgentModel,
    index: u64,
) {
    let template = facts
        .jobs
        .iter()
        .find(|job| job.persona == Persona::Builder)
        .unwrap()
        .clone();
    let job = Job {
        r#ref: JobRef {
            job: JobId::from(format!("r47-review-{index}")),
            attempt: 1,
        },
        stage: stage.into(),
        persona: Persona::Reviewer,
        agent_model: model.clone(),
        state: JobState::Terminal { collected: true },
        ..template
    };
    let evidence = Evidence {
        id: format!("r47-evidence-{index}").into(),
        claim: facts.claim.id.clone(),
        subject: EvidenceSubject::Candidate(candidate.id.clone()),
        producer: EvidenceProducer::Reviewer { round: 1 },
        criteria: BTreeSet::from(["AC-1".into()]),
        required_surfaces: candidate.surfaces(facts.spec.content_digest()).surfaces,
        verdict: EvidenceVerdict::Pass,
        origin: job.r#ref.clone(),
        provenance: Provenance {
            agent_model: model,
            persona: Persona::Reviewer,
            workflow_kind: facts.workflow.kind,
            candidate_origin: Some(candidate.lineage.origin.clone()),
        },
        freshness: None,
        accepted: true,
    };
    facts.jobs.push(job);
    facts.evidence.push(evidence);
}

#[test]
fn m5_r50_cross_domain_two_independent_reviews_ship_merge_to_done() {
    let mut facts = coverage("cross_validation");
    facts.merge_queue.position = Some(0);
    facts.merge_queue.is_head = true;
    let initial = step(&facts);
    assert!(initial
        .actions()
        .iter()
        .any(|a| matches!(a, NextAction::ReadyJob(j) if j.stage.as_ref() == "build")));
    let c = candidate(&mut facts, "build", 1);
    let first = step(&facts);
    assert!(
        first
            .actions()
            .iter()
            .any(|a| matches!(a, NextAction::ReadyJob(j) if j.stage.as_ref() == "review")),
        "{first:#?}"
    );
    review(&mut facts, &c, "review", reviewer_model(), 1);
    // Reuse a real available subscription under a different model for the second reviewer.
    let mut model = reviewer_model();
    model.model = "r47-independent".into();
    facts.authorization.allowed_agent_models.push(model.clone());
    let second = step(&facts);
    assert!(second
        .trace
        .criteria
        .iter()
        .all(|c| matches!(c.verdict, CriterionVerdict::Missing)));
    assert!(second.actions().iter().any(|a| matches!(a, NextAction::ReadyJob(j) if j.stage.as_ref() == "review-2" && j.agent_model == model)), "{second:#?}");
    review(&mut facts, &c, "review-2", model, 2);
    let completed = step(&facts);
    assert!(
        completed
            .trace
            .criteria
            .iter()
            .filter(|c| c.id.as_ref() == "AC-1")
            .all(|c| matches!(c.verdict, CriterionVerdict::Satisfied { .. })),
        "{completed:#?}"
    );
    ship_merge_to_done(facts, c);
}

#[test]
fn m5_r50_generate_domain_three_generators_ship_selected_only_to_done() {
    let mut facts = coverage("generate_select");
    facts.merge_queue.position = Some(0);
    facts.merge_queue.is_head = true;
    for (index, stage) in ["gen", "gen-2", "gen-3"].into_iter().enumerate() {
        let next = step(&facts);
        assert!(
            next.actions()
                .iter()
                .any(|a| matches!(a, NextAction::ReadyJob(j) if j.stage.as_ref() == stage)),
            "{next:#?}"
        );
        candidate(&mut facts, stage, index as u64 + 1);
    }
    let next = step(&facts);
    assert!(next.actions().iter().any(|a| matches!(a, NextAction::ReadyJob(j) if j.stage.as_ref() == "select" && j.input.seed_inputs.len() == 3)), "{next:#?}");
    let selected = facts.candidates[1].clone();
    review(&mut facts, &selected, "select", reviewer_model(), 1);
    let selection = step(&facts);
    assert!(selection.actions().iter().any(|a| matches!(a, NextAction::AskMainAgent(Question::SelectCandidate { considered, .. }) if considered.len() == 3)), "{selection:#?}");
    facts.decisions.push(Decision {
        id: "r47-selection".into(),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::CandidateSelected {
            selected: selected.id.clone(),
            considered: facts.candidates.iter().map(|c| c.id.clone()).collect(),
            selection_evidence: BTreeSet::from([facts.evidence[0].id.clone()]),
            spec_version: facts.spec.version,
        },
        seq: Seq(150),
    });
    let completed = step(&facts);
    assert!(
        completed
            .trace
            .criteria
            .iter()
            .filter(|c| c.id.as_ref() == "AC-1")
            .all(|c| matches!(c.verdict, CriterionVerdict::Satisfied { .. })),
        "{completed:#?}"
    );
    ship_merge_to_done(facts, selected);
}

#[test]
fn m5_r47_satisfy_domain_plan_gate_approval_merge_to_done_is_unchanged() {
    let mut facts = ClaimFactsBuilder::new("r47-satisfy")
        .accepted_candidate("r47-source", "T0")
        .queue_position(0, &[])
        .build();
    facts.budgets.push(
        thala_domain::budget::Budget::new(
            "r47-budget".into(),
            thala_domain::budget::BudgetScope::Claim,
            thala_domain::budget::BudgetOwner::Claim(facts.claim.id.clone()),
            thala_domain::budget::Units(1000),
        )
        .unwrap(),
    );
    let gate = facts
        .gates
        .iter_mut()
        .find(|gate| gate.id.as_ref() == "integration")
        .unwrap();
    gate.ship_required = true;
    gate.implementation_paths
        .insert(".thala/gates/integration.json".into());
    let plan = planner_skeleton(&facts);
    assert!(plan
        .gate_pins
        .iter()
        .any(|pin| pin.gate.as_ref() == "integration"));
    assert_eq!(
        plan.stages
            .iter()
            .filter(|s| s.outputs.contains(&StageOutput::Candidate))
            .count(),
        1
    );
    assert_eq!(
        plan.stages
            .iter()
            .filter(|s| s.outputs.contains(&StageOutput::Review))
            .count(),
        1
    );
    facts.plan = Some(plan);
    let source = facts.candidates[0].clone();
    ship_merge_to_done(facts, source);
}

fn ship_merge_to_done(mut facts: ClaimFacts, source: Candidate) {
    use thala_domain::{
        candidate::CandidateIdentity,
        decision::FinalApproval,
        git_operation::{ExpectedResult, GitOperation, GitOperationResult, MergeReceipt},
        ship_candidate::{ShipCandidate, TargetTip},
        snapshot::Snapshot,
    };
    facts
        .candidate_touched_paths
        .insert(source.id.clone(), BTreeSet::from(["src/lib.rs".into()]));
    let target = TargetTip {
        repo: facts.claim.repo.clone(),
        branch: facts.claim.target_branch.clone(),
        commit: "T0".into(),
    };
    let ship = ShipCandidate::new(
        facts.claim.id.clone(),
        source.id.clone(),
        target.clone(),
        MergeStrategy::MergeCommit,
        "r47-result".into(),
        None,
        Seq(110),
    );
    let before_ship = step(&facts);
    assert!(
        before_ship.actions().iter().any(|a| matches!(
            a,
            NextAction::GitOperation(
                thala_domain::next_step::GitOperationIntent::FormShipCandidate { source: selected, .. }
            ) if selected == &source.id
        )),
        "{before_ship:#?}"
    );
    facts.ship_candidates.push(ship.clone());
    let integration = step(&facts);
    assert!(integration.actions().iter().any(|a| matches!(a, NextAction::ReadyJob(j) if j.input.ship_candidate_input.as_ref() == Some(&ship.id))), "{integration:#?}");
    let sample = ClaimFactsBuilder::development_m3()
        .accepted_candidate("gate-sample", "T0")
        .build();
    let mut evidence = sample
        .evidence
        .iter()
        .find(|e| matches!(e.producer, EvidenceProducer::Gate { .. }))
        .unwrap()
        .clone();
    evidence.claim = facts.claim.id.clone();
    evidence.id = "r47-integration-pass".into();
    evidence.subject = EvidenceSubject::ShipCandidate(ship.id.clone());
    evidence.producer = EvidenceProducer::Gate {
        identity: facts
            .gates
            .iter()
            .find(|g| g.id.as_ref() == "integration")
            .unwrap()
            .identity(),
    };
    evidence.criteria = BTreeSet::from(["AC-3".into()]);
    evidence.required_surfaces = ship.surfaces(&source, facts.spec.content_digest()).surfaces;
    evidence.origin.job = "r47-integration-job".into();
    facts.evidence.push(evidence);
    let approval = step(&facts);
    assert!(
        approval
            .actions()
            .iter()
            .any(|a| matches!(a, NextAction::AskMainAgent(Question::FinalApproval { .. }))),
        "{approval:#?}"
    );
    let CandidateIdentity::Git { work_diff, .. } = &source.identity else {
        unreachable!()
    };
    facts.decisions.push(Decision {
        id: "r47-approval".into(),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::FinalApproval(FinalApproval {
            work_diff: work_diff.clone(),
            spec_version: facts.spec.version,
            source_candidate: source.id.clone(),
            ship_candidate_id: None,
        }),
        seq: Seq(120),
    });
    let merge = step(&facts);
    assert!(
        merge.actions().iter().any(|a| matches!(
            a,
            NextAction::GitOperation(thala_domain::next_step::GitOperationIntent::Merge(binding)) if binding.source() == &source.id
        )),
        "{merge:#?}"
    );
    let commit = thala_domain::ids::CommitId::from("r47-merge-commit");
    let mut operation = GitOperation {
        id: "r47-form-ship".into(),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::FormShipCandidate,
        expected_source: Some(
            format!(
                "candidate-{}",
                thala_domain::digest::Digest::of(&source.identity)
            )
            .into(),
        ),
        expected_target: Some(target),
        strategy: Some(MergeStrategy::MergeCommit),
        expected_result: Some(ExpectedResult::ResultTree(ship.result_tree.clone())),
        ship_candidate: Some(ship.id.clone()),
        candidate: Some(source.id.clone()),
        child_candidate: None,
        requested_seq: Seq(111),
        result: Some(GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: Some(ship.id.clone()),
            pr_number: None,
            archive: None,
            completed_seq: Seq(112),
            resync: None,
        }),
    };
    facts.git_operations.push(operation.clone());
    operation.id = "r47-merge".into();
    operation.kind = GitOperationKind::Merge;
    operation.result = Some(GitOperationResult::Succeeded {
        receipt: Some(MergeReceipt {
            commit: commit.clone(),
            tree: ship.result_tree.clone(),
            strategy_used: MergeStrategy::MergeCommit,
        }),
        ship_candidate: Some(ship.id.clone()),
        pr_number: None,
        archive: None,
        completed_seq: Seq(130),
        resync: None,
    });
    facts.git_operations.push(operation);
    facts.merge_queue.current_tip = commit.clone();
    let mut hint = match facts.snapshots[&SnapshotKind::GitTargetTip].body.clone() {
        SnapshotBody::GitTargetTip(hint) => hint,
        _ => unreachable!(),
    };
    hint.commit = commit;
    facts.snapshots.insert(
        SnapshotKind::GitTargetTip,
        Snapshot::new(
            SnapshotKind::GitTargetTip,
            Seq(131),
            SnapshotBody::GitTargetTip(hint),
        )
        .unwrap(),
    );
    let done = derive_next_step(&facts, &facts_git_for_test(&facts), &DeterministicFallback);
    assert!(
        matches!(done, Derivation::Close(Closure::Done(ref record)) if record.ship_candidate == ship.id),
        "{done:#?}"
    );
}
