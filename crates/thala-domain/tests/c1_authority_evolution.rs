mod common;

use common::{assert_paths, continue_step, ensure_claim_budget, fixture};
use std::collections::BTreeSet;
use thala_domain::candidate::{SubjectSurfaces, Surface};
use thala_domain::evidence::{
    evidence_applicability, Applicability, Evidence, EvidenceProducer, EvidenceSubject,
    EvidenceVerdict, Provenance,
};
use thala_domain::ids::{AcceptanceCriterionId, EvidenceId, GateId, JobId, Seq};
use thala_domain::job::JobRef;
use thala_domain::persona::Persona;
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
fn c1_1259_archive_tree_change_preserves_authority() {
    use thala_domain::candidate::{
        AcceptanceRecord, Candidate, CandidateChecks, CandidateIdentity, CandidateOrigin, Lineage,
    };
    use thala_domain::git_operation::{
        ArchiveReceipt, GitOperation, GitOperationKind, GitOperationResult,
    };
    use thala_domain::ids::{CommitId, OperationId, TreeId, WorkDiffId};

    let mut fixture = fixture();
    let authority = thala_domain::claim::Claim::authority_digest(
        &fixture.facts.spec,
        &fixture.facts.authorization,
    );
    let source = fixture.facts.candidates[0].clone();
    let operation_id = OperationId::from("c1-1259-archive-operation");
    let receipt = ArchiveReceipt {
        commit: CommitId::from("c1-1259-archive-commit"),
        tree: TreeId::from("c1-1259-archive-tree"),
        work_diff: WorkDiffId::from("c1-1259-archive-work-diff"),
        touched_paths: BTreeSet::from(["docs/renamed.md".to_owned()]),
    };
    let requested_seq = Seq(fixture.facts.observed_seq.0 + 1);
    fixture.facts.git_operations.push(GitOperation {
        id: operation_id.clone(),
        claim: fixture.facts.claim.id.clone(),
        kind: GitOperationKind::Archive,
        expected_source: None,
        expected_target: None,
        strategy: None,
        expected_result: None,
        ship_candidate: None,
        requested_seq,
        result: Some(GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            archive: Some(receipt.clone()),
            completed_seq: Seq(requested_seq.0 + 1),
            resync: None,
        }),
    });
    let accepted = AcceptanceRecord::new(
        None,
        Some(operation_id),
        Seq(source.accepted.as_ref().unwrap().seq.0 + 10),
        CandidateChecks {
            commit_exists: true,
            lineage_ok: true,
            within_allowed_scope: true,
            branch_rules_ok: true,
            terminal_collected: true,
        },
    )
    .expect("Archive candidate acceptance is attributed to the operation");
    let base = match &source.identity {
        CandidateIdentity::Git { base, .. } => base.clone(),
        CandidateIdentity::Blob { .. } => unreachable!("the fixture source is a Git candidate"),
    };
    let child = Candidate::new(
        source.claim.clone(),
        CandidateIdentity::Git {
            tree: receipt.tree,
            base,
            work_diff: receipt.work_diff,
        },
        source.spec_version,
        Lineage {
            parent: Some(source.id),
            origin: CandidateOrigin::Archive {
                from: fixture.facts.candidates[0].id.clone(),
            },
        },
        Some(accepted),
    );
    fixture.facts.candidates.push(child);

    assert_eq!(
        thala_domain::claim::Claim::authority_digest(
            &fixture.facts.spec,
            &fixture.facts.authorization,
        ),
        authority,
        "an Archive tree change does not change claim authority"
    );
}
