mod common;

use common::{assert_paths, continue_step, ensure_claim_budget, fixture};
use std::collections::{BTreeMap, BTreeSet};
use thala_domain::candidate::{SubjectSurfaces, Surface};
use thala_domain::evidence::{
    evidence_applicability, Applicability, Evidence, EvidenceProducer, EvidenceSubject,
    EvidenceVerdict, Provenance,
};
use thala_domain::ids::{
    AcceptanceCriterionId, EvidenceId, GateId, GateRevision, JobId, Seq, StageId,
};
use thala_domain::job::JobRef;
use thala_domain::persona::Persona;
use thala_domain::plan::{AcceptanceProducer, GatePin, Stage, StageInput, StageOutput};
use thala_domain::ship_candidate::{MergeStrategy, ShipCandidate, TargetTip};
use thala_domain::snapshot::SnapshotKind;
use thala_domain::workflow::WorkflowKind;
use thala_testkit::builders::reviewer_model;
use thala_testkit::judgment_stub::JudgmentStub;
use thala_testkit::strategies::{
    archived, plan_revision_same_pins, pr_created, pr_snapshot_updated,
};

fn assert_accepted_evidence_applicable(facts: &thala_domain::facts::ClaimFacts) {
    let accepted = facts
        .evidence
        .iter()
        .filter(|evidence| evidence.accepted)
        .collect::<Vec<_>>();
    assert!(!accepted.is_empty(), "fixture has accepted evidence");
    let pins = facts
        .plan
        .as_ref()
        .unwrap()
        .gate_pins
        .iter()
        .map(|pin| pin.identity())
        .collect::<Vec<_>>();
    for evidence in accepted {
        let current = match &evidence.subject {
            EvidenceSubject::Candidate(id) => {
                let candidate = facts
                    .candidates
                    .iter()
                    .find(|candidate| &candidate.id == id)
                    .unwrap();
                candidate.surfaces(facts.spec.content_digest())
            }
            EvidenceSubject::ShipCandidate(id) => {
                let ship = facts
                    .ship_candidates
                    .iter()
                    .find(|ship| &ship.id == id)
                    .unwrap();
                let source = facts
                    .candidates
                    .iter()
                    .find(|candidate| candidate.id == ship.source)
                    .unwrap();
                ship.surfaces(source, facts.spec.content_digest())
            }
            EvidenceSubject::Spec(_) => SubjectSurfaces::new(
                std::collections::BTreeMap::from([(Surface::Spec, facts.spec.content_digest())]),
                facts.observed_seq,
            ),
            EvidenceSubject::CandidatePair { .. } | EvidenceSubject::Plan { .. } => {
                SubjectSurfaces::new(std::collections::BTreeMap::new(), facts.observed_seq)
            }
        };
        assert_eq!(
            evidence_applicability(evidence, &evidence.subject, &current, &pins),
            Applicability::Applicable,
            "accepted evidence {} remains applicable",
            evidence.id
        );
    }
}

#[test]
fn c1_296_task_checkbox_is_plan_revision_not_drift() {
    let mut fixture = fixture();
    let authority = thala_domain::claim::Claim::authority_digest(
        &fixture.facts.spec,
        &fixture.facts.authorization,
    );
    fixture.facts = plan_revision_same_pins(fixture.facts);
    assert_eq!(fixture.facts.plan.as_ref().unwrap().revision, 2);
    assert_eq!(
        thala_domain::claim::Claim::authority_digest(
            &fixture.facts.spec,
            &fixture.facts.authorization,
        ),
        authority
    );

    let derivation = assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
    let step = continue_step(&derivation);
    assert_accepted_evidence_applicable(&fixture.facts);
    assert!(step.trace.definitions.ok);
    assert!(step
        .actions()
        .iter()
        .all(|action| !matches!(action, thala_domain::next_step::NextAction::Blocked { .. })));
    assert!(step.diagnostics.iter().all(|diagnostic| !matches!(
        diagnostic,
        thala_domain::next_step::Diagnostic::NonApplicableEvidence { .. }
    )));
}

#[test]
fn c1_1025_pr_created_keeps_identity_and_evidence() {
    let mut fixture = fixture();
    let authority = thala_domain::claim::Claim::authority_digest(
        &fixture.facts.spec,
        &fixture.facts.authorization,
    );
    let claim_id = fixture.facts.claim.id.clone();
    fixture.facts = pr_created(fixture.facts);

    let source = fixture
        .facts
        .candidates
        .iter()
        .find(|candidate| candidate.accepted.is_some())
        .expect("fixture contains the accepted source candidate")
        .clone();
    let ship = ShipCandidate::new(
        fixture.facts.claim.id.clone(),
        source.id.clone(),
        TargetTip {
            repo: fixture.facts.claim.repo.clone(),
            branch: fixture.facts.claim.target_branch.clone(),
            commit: fixture.facts.merge_queue.current_tip.clone(),
        },
        MergeStrategy::MergeCommit,
        "integration-tree".into(),
        None,
        Seq(fixture.facts.observed_seq.0 + 1),
    );
    let surfaces = ship
        .surfaces(&source, fixture.facts.spec.content_digest())
        .surfaces;
    let gate = fixture
        .facts
        .plan
        .as_ref()
        .unwrap()
        .gate_pins
        .iter()
        .find(|pin| pin.gate == GateId::from("integration"))
        .expect("integration gate is pinned");
    fixture.facts.evidence.push(
        Evidence::new(
            Evidence {
                id: EvidenceId::from("fixture-integration-pass"),
                claim: fixture.facts.claim.id.clone(),
                subject: EvidenceSubject::ShipCandidate(ship.id.clone()),
                producer: EvidenceProducer::Gate {
                    identity: gate.identity(),
                },
                criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-3")]),
                required_surfaces: surfaces,
                verdict: EvidenceVerdict::Pass,
                origin: JobRef {
                    job: JobId::from("fixture-integration-job"),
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
        .expect("gate evidence has a non-builder origin"),
    );
    fixture.facts.ship_candidates.push(ship);

    let derivation = assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
    assert_eq!(fixture.facts.claim.id, claim_id);
    assert_eq!(
        thala_domain::claim::Claim::authority_digest(
            &fixture.facts.spec,
            &fixture.facts.authorization,
        ),
        authority
    );
    let step = continue_step(&derivation);
    assert_accepted_evidence_applicable(&fixture.facts);
    assert!(step.diagnostics.iter().all(|diagnostic| !matches!(
        diagnostic,
        thala_domain::next_step::Diagnostic::NonApplicableEvidence { .. }
    )));
    assert!(step.trace.criteria.iter().all(|criterion| !matches!(
        criterion.verdict,
        thala_domain::next_step::CriterionVerdict::Missing
    )));
}

#[test]
fn c1_1259_archive_keeps_authority_and_repair_path() {
    let mut fixture = fixture();
    let authority = thala_domain::claim::Claim::authority_digest(
        &fixture.facts.spec,
        &fixture.facts.authorization,
    );
    fixture.facts = archived(fixture.facts);
    let failing = fixture
        .facts
        .evidence
        .iter_mut()
        .find(|evidence| {
            evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-1"))
        })
        .expect("unit evidence exists");
    failing.verdict = EvidenceVerdict::Fail {
        findings: Vec::new(),
    };
    ensure_claim_budget(&mut fixture.facts);

    let derivation = assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
    let step = continue_step(&derivation);
    // wp7-dev-05: this no-tree-change Archive keeps candidate surfaces intact; applicability
    // stays driven by each evidence declaration, without an Archive-specific invalidation rule.
    assert_accepted_evidence_applicable(&fixture.facts);
    assert_eq!(
        thala_domain::claim::Claim::authority_digest(
            &fixture.facts.spec,
            &fixture.facts.authorization,
        ),
        authority
    );
    assert!(step.actions().iter().any(|action| matches!(
        action,
        thala_domain::next_step::NextAction::ReadyJob(job)
            if job.persona == Persona::Builder
    )));
    assert!(step
        .actions()
        .iter()
        .all(|action| !matches!(action, thala_domain::next_step::NextAction::Blocked { .. })));
}

#[test]
fn c1_1339_pr_snapshot_changes_no_mismatch() {
    let mut fixture = fixture();
    let authority = thala_domain::claim::Claim::authority_digest(
        &fixture.facts.spec,
        &fixture.facts.authorization,
    );
    for _ in 0..3 {
        fixture.facts = pr_snapshot_updated(fixture.facts);
    }
    let pull_request = &fixture.facts.snapshots[&SnapshotKind::PullRequest];
    assert_eq!(pull_request.observed_seq.0, 103);
    assert!(matches!(
        &pull_request.body,
        thala_domain::snapshot::SnapshotBody::PullRequest {
            number: 7,
            head,
            reviews,
            comments,
            state,
        } if head == &thala_domain::ids::CommitId::from("head-103")
            && reviews == &["review-103"]
            && comments == &["comment-103"]
            && state == "open"
    ));
    let derivation = assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
    let step = continue_step(&derivation);
    assert_accepted_evidence_applicable(&fixture.facts);
    assert_eq!(
        thala_domain::claim::Claim::authority_digest(
            &fixture.facts.spec,
            &fixture.facts.authorization,
        ),
        authority
    );
    assert!(step.diagnostics.iter().all(|diagnostic| !matches!(
        diagnostic,
        thala_domain::next_step::Diagnostic::NonApplicableEvidence { .. }
    )));
}

#[test]
fn c1_1259_archive_surface_rerun_is_mechanical() {
    use thala_domain::candidate::{
        AcceptanceRecord, Candidate, CandidateChecks, CandidateIdentity, CandidateOrigin, Lineage,
    };
    use thala_domain::git_operation::{
        ExpectedResult, GitOperation, GitOperationKind, GitOperationResult,
    };
    use thala_domain::ids::{OperationId, TreeId, WorkDiffId};
    use thala_domain::ports::{GitHistoryPort, GitOperationPort};

    let mut fixture = fixture();
    let source = fixture.facts.candidates[0].clone();
    let source_tree = match &source.identity {
        CandidateIdentity::Git { tree, .. } => tree.clone(),
        CandidateIdentity::Blob { .. } => unreachable!(),
    };
    let source_commit = fixture.git.commit(&[], source_tree.clone());
    let ref_operation_id = OperationId::from("c1-1259-source-ref");
    let ref_name = format!(
        "refs/thala/candidates/{}/{}",
        fixture.facts.claim.id, source.id
    );
    let mut ref_operation = GitOperation {
        id: ref_operation_id.clone(),
        claim: fixture.facts.claim.id.clone(),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: Some(source_commit.clone()),
        expected_target: None,
        strategy: None,
        expected_result: Some(ExpectedResult::ResultTree(source_tree.clone())),
        ship_candidate: None,
        candidate: Some(source.id.clone()),
        child_candidate: None,
        requested_seq: Seq(fixture.facts.observed_seq.0 + 1),
        result: None,
    };
    fixture.git.bind_operation_ref(&ref_operation_id, &ref_name);
    let ref_result = fixture.git.execute(&ref_operation).unwrap();
    assert!(matches!(ref_result, GitOperationResult::Succeeded { .. }));
    ref_operation.result = Some(ref_result);
    fixture.facts.git_operations.push(ref_operation);
    fixture
        .facts
        .candidate_refs
        .push(thala_domain::candidate::CandidateRefRecord {
            claim: fixture.facts.claim.id.clone(),
            candidate: source.id.clone(),
            ref_name,
            created_by: ref_operation_id,
            recycled_by: None,
            retain_until_unix: None,
        });

    let operation_id = OperationId::from("c1-1259-archive-operation");
    fixture.git.set_archive_tree_for_operation(
        &operation_id,
        TreeId::from("c1-1259-archive-tree"),
        WorkDiffId::from("c1-1259-archive-work-diff"),
        BTreeSet::from(["docs/renamed.md".to_owned()]),
    );
    let requested_seq = Seq(fixture.facts.observed_seq.0 + 2);
    let mut operation = GitOperation {
        id: operation_id.clone(),
        claim: fixture.facts.claim.id.clone(),
        kind: GitOperationKind::Archive,
        expected_source: Some(source_commit),
        expected_target: None,
        strategy: None,
        expected_result: None,
        ship_candidate: None,
        candidate: None,
        child_candidate: None,
        requested_seq,
        result: None,
    };
    let archive_result = fixture.git.execute(&operation).unwrap();
    let (receipt, completed_seq) = match &archive_result {
        GitOperationResult::Succeeded {
            archive: Some(receipt),
            completed_seq,
            ..
        } => (receipt.clone(), *completed_seq),
        other => panic!("SimGit Archive must return a changed-tree receipt: {other:?}"),
    };
    assert_eq!(
        fixture.git.tree_of(&receipt.commit),
        Some(receipt.tree.clone())
    );
    operation.result = Some(archive_result);
    fixture.facts.git_operations.push(operation);
    let accepted = AcceptanceRecord::new(
        None,
        Some(operation_id),
        completed_seq,
        CandidateChecks {
            commit_exists: true,
            lineage_ok: true,
            within_allowed_scope: true,
            branch_rules_ok: true,
            terminal_collected: true,
        },
    )
    .expect("Archive candidate acceptance is attributed to the operation");
    let child = Candidate::new(
        source.claim.clone(),
        CandidateIdentity::Git {
            tree: receipt.tree,
            base: match &source.identity {
                CandidateIdentity::Git { base, .. } => base.clone(),
                CandidateIdentity::Blob { .. } => unreachable!(),
            },
            work_diff: receipt.work_diff,
        },
        source.spec_version,
        Lineage {
            parent: Some(source.id.clone()),
            origin: CandidateOrigin::Archive {
                from: source.id.clone(),
            },
        },
        Some(accepted),
    );
    fixture
        .facts
        .candidate_touched_paths
        .insert(child.id.clone(), receipt.touched_paths);
    fixture.facts.candidates.push(child.clone());
    let lint_gate = thala_domain::gate::Gate {
        id: GateId::from("lint"),
        revision: GateRevision(1),
        how_to_execute: "run Spec-only lint gate".into(),
        required_environment: String::new(),
        evidence_surfaces: BTreeSet::from([Surface::Spec]),
        ship_required: false,
        implementation_paths: BTreeSet::new(),
    };
    fixture.facts.gate_sources.insert(
        lint_gate.identity(),
        fixture.facts.merge_queue.current_tip.clone(),
    );
    fixture.facts.gates.push(lint_gate.clone());
    let lint_criterion = AcceptanceCriterionId::from("AC-lint-archive");
    fixture
        .facts
        .spec
        .acceptance_criteria
        .push(thala_domain::spec::AcceptanceCriterion {
            id: lint_criterion.clone(),
            statement: "Spec-only lint gate passes".into(),
            verification: thala_domain::spec::VerificationKind::MachineGate {
                gate: lint_gate.id.clone(),
            },
            gherkin: Vec::new(),
        });
    // The test adds a Spec-only criterion to distinguish surface behavior. Pin authority after
    // that fixture setup so the assertion measures Archive, not this test's own Spec mutation.
    let authority_facts = (
        fixture.facts.spec.clone(),
        fixture.facts.authorization.clone(),
    );
    let authority =
        thala_domain::claim::Claim::authority_digest(&authority_facts.0, &authority_facts.1);
    let spec_digest = fixture.facts.spec.content_digest();
    for evidence in &mut fixture.facts.evidence {
        if evidence.required_surfaces.contains_key(&Surface::Spec) {
            evidence
                .required_surfaces
                .insert(Surface::Spec, spec_digest);
        }
    }
    let plan = fixture.facts.plan.as_mut().unwrap();
    plan.gate_pins.push(GatePin {
        gate: lint_gate.id.clone(),
        revision: lint_gate.revision,
    });
    plan.stages.push(Stage {
        id: StageId::from("lint-gate"),
        persona: Persona::Reviewer,
        inputs: vec![StageInput::CurrentCandidate],
        outputs: vec![StageOutput::Evidence {
            gate: lint_gate.id.clone(),
        }],
        required_skill_digests: BTreeSet::new(),
        required_skill_names: BTreeSet::new(),
    });
    plan.acceptance_mapping.insert(
        lint_criterion.clone(),
        AcceptanceProducer::Stage(StageId::from("lint-gate")),
    );
    plan.gate_pins
        .sort_by(|left, right| (&left.gate, left.revision).cmp(&(&right.gate, right.revision)));
    let lint_evidence = Evidence::new(
        Evidence {
            id: EvidenceId::from("c1-1259-lint-evidence"),
            claim: fixture.facts.claim.id.clone(),
            subject: EvidenceSubject::Candidate(source.id.clone()),
            producer: EvidenceProducer::Gate {
                identity: lint_gate.identity(),
            },
            criteria: BTreeSet::from([lint_criterion.clone()]),
            required_surfaces: BTreeMap::from([(Surface::Spec, spec_digest)]),
            verdict: EvidenceVerdict::Pass,
            origin: JobRef {
                job: JobId::from("c1-1259-lint-job"),
                attempt: 1,
            },
            provenance: Provenance {
                agent_model: reviewer_model(),
                persona: Persona::Reviewer,
                workflow_kind: fixture.facts.workflow.kind,
                candidate_origin: None,
            },
            freshness: None,
            accepted: true,
        },
        Persona::Reviewer,
    )
    .expect("Spec-only lint evidence is valid");
    fixture.facts.evidence.push(lint_evidence.clone());
    ensure_claim_budget(&mut fixture.facts);
    let normalized_facts = thala_testkit::builders::normalize_placeholder_gate_sources(
        &fixture.facts,
        Some(&fixture.git),
    );
    let pure_derivation = thala_domain::next_step::derive_next_step(
        &normalized_facts,
        &fixture.git,
        &JudgmentStub::unavailable(),
    );
    let pure_step = continue_step(&pure_derivation);
    assert!(matches!(
        pure_step
            .trace
            .criteria
            .iter()
            .find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-1"))
            .map(|criterion| &criterion.verdict),
        Some(thala_domain::next_step::CriterionVerdict::Missing)
    ));
    assert!(matches!(
        pure_step
            .trace
            .criteria
            .iter()
            .find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-2"))
            .map(|criterion| &criterion.verdict),
        Some(thala_domain::next_step::CriterionVerdict::Missing)
    ));
    assert!(matches!(
        pure_step
            .trace
            .criteria
            .iter()
            .find(|criterion| criterion.id == lint_criterion)
            .map(|criterion| &criterion.verdict),
        Some(thala_domain::next_step::CriterionVerdict::Satisfied { evidence })
            if evidence == &lint_evidence.id
    ));
    let mut changed_producer = normalized_facts.clone();
    let source_builder = source.accepted.as_ref().unwrap().by_job.as_ref().unwrap();
    let builder_job = changed_producer
        .jobs
        .iter_mut()
        .find(|job| &job.r#ref == source_builder)
        .expect("Archive source candidate builder job is present");
    builder_job.persona = Persona::Planner;
    builder_job.stage = StageId::from("c1-1259-alt-stage");
    let changed_producer = thala_testkit::builders::normalize_placeholder_gate_sources(
        &changed_producer,
        Some(&fixture.git),
    );
    let changed_pure = thala_domain::next_step::derive_next_step(
        &changed_producer,
        &fixture.git,
        &JudgmentStub::unavailable(),
    );
    let changed_pure_step = continue_step(&changed_pure);
    assert_eq!(
        (
            changed_pure_step.trace.reconciled.current_source.clone(),
            changed_pure_step.trace.criteria.clone(),
            changed_pure_step.diagnostics.clone(),
        ),
        (
            pure_step.trace.reconciled.current_source.clone(),
            pure_step.trace.criteria.clone(),
            pure_step.diagnostics.clone(),
        ),
        "Archive lineage result is independent of the source builder persona and stage"
    );
    let derivation = assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
    let step = continue_step(&derivation);
    assert_eq!(fixture.facts.spec, authority_facts.0);
    assert_eq!(fixture.facts.authorization, authority_facts.1);
    assert_eq!(
        thala_domain::claim::Claim::authority_digest(
            &fixture.facts.spec,
            &fixture.facts.authorization
        ),
        authority
    );
    let pins = fixture
        .facts
        .plan
        .as_ref()
        .unwrap()
        .gate_pins
        .iter()
        .map(|pin| pin.identity())
        .collect::<Vec<_>>();
    let child_surfaces = child.surfaces(fixture.facts.spec.content_digest());
    let ac1 = fixture
        .facts
        .evidence
        .iter()
        .find(|evidence| {
            evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-1"))
        })
        .unwrap();
    let ac2 = fixture
        .facts
        .evidence
        .iter()
        .find(|evidence| {
            evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-2"))
        })
        .unwrap();
    // wp7-dev-05: these candidate-level entries declare WorkDiff, so Archive applicability
    // follows those surfaces. ShipCandidate gate evidence is pinned to its own declared surfaces.
    assert_eq!(
        evidence_applicability(
            ac1,
            &EvidenceSubject::Candidate(source.id.clone()),
            &child_surfaces,
            &pins
        ),
        Applicability::NotApplicable(thala_domain::evidence::NotApplicableReason::SurfaceChanged(
            Surface::WorkDiff
        ))
    );
    assert_eq!(
        evidence_applicability(
            ac2,
            &EvidenceSubject::Candidate(source.id.clone()),
            &child_surfaces,
            &pins
        ),
        Applicability::NotApplicable(thala_domain::evidence::NotApplicableReason::SurfaceChanged(
            Surface::WorkDiff
        ))
    );
    assert_eq!(
        evidence_applicability(
            &lint_evidence,
            &EvidenceSubject::Candidate(source.id.clone()),
            &child_surfaces,
            &pins
        ),
        Applicability::Applicable
    );
    assert!(step.diagnostics.iter().any(|diagnostic| matches!(
        diagnostic,
        thala_domain::next_step::Diagnostic::NonApplicableEvidence { evidence, reason: thala_domain::evidence::NotApplicableReason::SurfaceChanged(Surface::WorkDiff) }
            if evidence == &ac1.id
    )));
    assert!(matches!(
        step.trace
            .criteria
            .iter()
            .find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-1"))
            .map(|criterion| &criterion.verdict),
        Some(thala_domain::next_step::CriterionVerdict::Missing)
    ));
    assert!(matches!(
        step.trace
            .criteria
            .iter()
            .find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-2"))
            .map(|criterion| &criterion.verdict),
        Some(thala_domain::next_step::CriterionVerdict::Missing)
    ));
    assert!(matches!(
        step.trace
            .criteria
            .iter()
            .find(|criterion| criterion.id == lint_criterion)
            .map(|criterion| &criterion.verdict),
        Some(thala_domain::next_step::CriterionVerdict::Satisfied { evidence })
            if evidence == &lint_evidence.id
    ));

    let mut changed_producer = fixture.facts.clone();
    let source_builder = source.accepted.as_ref().unwrap().by_job.as_ref().unwrap();
    let builder_job = changed_producer
        .jobs
        .iter_mut()
        .find(|job| &job.r#ref == source_builder)
        .expect("Archive source candidate builder job is present");
    builder_job.persona = Persona::Planner;
    builder_job.stage = StageId::from("c1-1259-alt-stage");
    let changed_derivation = assert_paths(
        &changed_producer,
        &fixture.git,
        &JudgmentStub::unavailable(),
    );
    let changed_step = continue_step(&changed_derivation);
    assert_eq!(
        (
            changed_step.trace.reconciled.current_source.clone(),
            changed_step.trace.criteria.clone(),
            changed_step.diagnostics.clone(),
        ),
        (
            step.trace.reconciled.current_source.clone(),
            step.trace.criteria.clone(),
            step.diagnostics.clone(),
        ),
        "Archive lineage result is independent of the source builder persona and stage"
    );

    let mut changed_origin = fixture.facts.clone();
    let archive_child = changed_origin
        .candidates
        .iter_mut()
        .find(|candidate| candidate.id == child.id)
        .expect("Archive child is present");
    archive_child.lineage.origin = CandidateOrigin::Resync {
        from: source.id.clone(),
        new_base: fixture.facts.merge_queue.current_tip.clone(),
    };
    let changed_origin_derivation = thala_domain::next_step::derive_next_step(
        &changed_origin,
        &fixture.git,
        &JudgmentStub::unavailable(),
    );
    let changed_origin_step = continue_step(&changed_origin_derivation);
    assert_eq!(
        (
            changed_origin_step.trace.reconciled.current_source.clone(),
            changed_origin_step.trace.criteria.clone(),
            changed_origin_step.diagnostics.clone(),
        ),
        (
            step.trace.reconciled.current_source.clone(),
            step.trace.criteria.clone(),
            step.diagnostics.clone(),
        ),
        "Archive surface evaluation is independent of a parent-bearing origin label"
    );

    assert_eq!(completed_seq, child.accepted.as_ref().unwrap().seq);
}
