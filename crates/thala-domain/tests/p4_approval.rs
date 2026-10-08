mod common;

use common::{assert_paths, continue_step, ensure_claim_budget, fixture};
use std::collections::BTreeSet;
use thala_domain::candidate::{Candidate, CandidateIdentity, CandidateOrigin, Lineage, Surface};
use thala_domain::decision::{Decision, DecisionKind, FinalApproval};
use thala_domain::digest::Digest;
use thala_domain::evidence::{
    Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict, Finding, FindingDisposition,
    Provenance,
};
use thala_domain::ids::{
    AcceptanceCriterionId, CandidateId, DecisionId, EvidenceId, JobId, Seq, TreeId, WorkDiffId,
};
use thala_domain::job::JobRef;
use thala_domain::judgment::{
    AskReason, Judgment, JudgmentInput, JudgmentOutcome, JudgmentPoint, JudgmentReply,
    JudgmentRequest, QualificationKey,
};
use thala_domain::next_step::{NextAction, Question};
use thala_domain::persona::Persona;
use thala_domain::ship_candidate::{
    approval_applicability, ApprovalApplicability, ApprovalRenewalReason, ConflictHunk,
    ConflictInfo, DiffRegion, MergeStrategy, ResolutionDiff, ResolutionSurface, ShipCandidate,
    TargetTip,
};
use thala_domain::workflow::WorkflowKind;
use thala_testkit::builders::reviewer_model;
use thala_testkit::judgment_stub::JudgmentStub;

fn qualification_key() -> QualificationKey {
    QualificationKey {
        model_rev: "model-r1".into(),
        criteria_rev: "criteria-r1".into(),
        schema_rev: "schema-r1".into(),
        domain: "repo".into(),
        dataset_rev: "dataset-r1".into(),
    }
}

fn conflict_fixture(
    resolution: ResolutionDiff,
    reviewer_verdict: EvidenceVerdict,
) -> common::Fixture {
    let mut fixture = fixture();
    ensure_claim_budget(&mut fixture.facts);
    fixture.facts.merge_queue.position = Some(0);
    fixture.facts.merge_queue.is_head = true;
    let source = fixture.facts.candidates[0].clone();
    let ship = ShipCandidate::new(
        fixture.facts.claim.id.clone(),
        source.id.clone(),
        TargetTip {
            repo: fixture.facts.claim.repo.clone(),
            branch: fixture.facts.claim.target_branch.clone(),
            commit: fixture.facts.merge_queue.current_tip.clone(),
        },
        MergeStrategy::MergeCommit,
        TreeId::from("auto-merge-tree"),
        Some(ConflictInfo {
            hunks: vec![ConflictHunk {
                file: "src/lib.rs".into(),
                start: 1,
                end: 10,
            }],
        }),
        Seq(101),
    );
    let resolved_tree = TreeId::from("resolved-tree");
    let resolution_commit = fixture.git.commit(
        &[fixture.facts.merge_queue.current_tip.clone()],
        resolved_tree.clone(),
    );
    let resolution_work_diff = fixture
        .git
        .patch_id(&resolution_commit)
        .expect("resolution commit has a patch id");
    let candidate = Candidate::new(
        fixture.facts.claim.id.clone(),
        CandidateIdentity::Git {
            tree: resolved_tree.clone(),
            base: fixture.facts.merge_queue.current_tip.clone(),
            work_diff: resolution_work_diff,
        },
        fixture.facts.spec.version,
        Lineage {
            parent: Some(source.id.clone()),
            origin: CandidateOrigin::ConflictResolution {
                from: source.id.clone(),
                ship_candidate: ship.id.clone(),
            },
        },
        None,
    );
    let surfaces = candidate
        .surfaces(fixture.facts.spec.content_digest())
        .surfaces;
    let reviewer = Evidence::new(
        Evidence {
            id: EvidenceId::from("conflict-review-evidence"),
            claim: fixture.facts.claim.id.clone(),
            subject: EvidenceSubject::Candidate(candidate.id.clone()),
            producer: EvidenceProducer::Reviewer { round: 1 },
            criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-2")]),
            required_surfaces: surfaces,
            verdict: reviewer_verdict,
            origin: JobRef {
                job: JobId::from("conflict-reviewer"),
                attempt: 1,
            },
            provenance: Provenance {
                agent_model: reviewer_model(),
                persona: Persona::Reviewer,
                workflow_kind: WorkflowKind::SatisfyUntilDone,
                candidate_origin: Some(CandidateOrigin::ConflictResolution {
                    from: source.id.clone(),
                    ship_candidate: ship.id.clone(),
                }),
            },
            freshness: None,
            accepted: true,
        },
        Persona::Reviewer,
    )
    .unwrap();
    let request = JudgmentRequest {
        point: JudgmentPoint::ConflictResolutionScope,
        claim: Some(fixture.facts.claim.id.clone()),
        input: JudgmentInput::ConflictScope {
            ship_candidate: ship.id.clone(),
            resolution: resolution.clone(),
            hunks: ship.conflict.as_ref().unwrap().hunks.clone(),
        },
    };
    fixture.facts.judgments.push(Judgment {
        id: thala_domain::ids::JudgmentId::from("fixture-conflict-judgment"),
        request,
        reply: JudgmentReply::Unavailable,
        outcome: JudgmentOutcome::Fallback,
        seq: Seq(103),
    });
    fixture.facts.decisions.push(Decision {
        id: DecisionId::from("fixture-final-approval"),
        claim: Some(fixture.facts.claim.id.clone()),
        kind: DecisionKind::FinalApproval(FinalApproval {
            work_diff: match &source.identity {
                CandidateIdentity::Git { work_diff, .. } => work_diff.clone(),
                CandidateIdentity::Blob { .. } => unreachable!(),
            },
            spec_version: fixture.facts.spec.version,
            source_candidate: source.id,
        }),
        seq: Seq(104),
    });
    fixture.facts.candidates.push(candidate);
    fixture.facts.ship_candidates.push(ship.clone());
    let source = fixture.facts.candidates[0].clone();
    let integration_gate = fixture
        .facts
        .gates
        .iter()
        .find(|gate| gate.evidence_surfaces.contains(&Surface::IntegrationTree))
        .expect("fixture has an integration gate");
    fixture.facts.evidence.push(Evidence {
        id: EvidenceId::from("conflict-integration-pass"),
        claim: fixture.facts.claim.id.clone(),
        subject: EvidenceSubject::ShipCandidate(ship.id.clone()),
        producer: EvidenceProducer::Gate {
            identity: integration_gate.identity(),
        },
        criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-3")]),
        required_surfaces: ship
            .surfaces(&source, fixture.facts.spec.content_digest())
            .surfaces,
        verdict: EvidenceVerdict::Pass,
        origin: JobRef {
            job: JobId::from("conflict-integration-job"),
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
    });
    fixture.facts.evidence.push(reviewer);
    fixture
        .git
        .set_resolution_diff(&ship.result_tree, &resolved_tree, resolution);
    fixture
}

fn add_scope_authorization(facts: &mut thala_domain::facts::ClaimFacts, key: QualificationKey) {
    facts
        .authorization
        .auto_adopt_judgment
        .insert(JudgmentPoint::ConflictResolutionScope, key);
}

#[test]
fn p4_resolution_surface_within_hunks() {
    let resolution = ResolutionDiff {
        regions: vec![DiffRegion {
            file: "src/lib.rs".into(),
            start: 2,
            end: 5,
        }],
    };
    let conflict = conflict_fixture(resolution.clone(), EvidenceVerdict::Pass);
    let derivation = assert_paths(&conflict.facts, &conflict.git, &JudgmentStub::unavailable());
    assert_eq!(
        thala_domain::ship_candidate::resolution_within_hunks(
            &resolution,
            &conflict.facts.ship_candidates[0]
                .conflict
                .as_ref()
                .unwrap()
                .hunks
        ),
        ResolutionSurface::WithinHunks
    );
    let step = continue_step(&derivation);
    assert!(step
        .trace
        .judgments
        .iter()
        .any(|judgment| judgment.request.point == JudgmentPoint::ConflictResolutionScope));
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::AskMainAgent(Question::ConflictScopeNeedsApproval(_))
    )));
}

#[test]
fn p4_resolution_surface_outside_hunks_reapproval_no_jev() {
    let resolution = ResolutionDiff {
        regions: vec![DiffRegion {
            file: "src/lib.rs".into(),
            start: 20,
            end: 22,
        }],
    };
    let conflict = conflict_fixture(resolution, EvidenceVerdict::Pass);
    let derivation = assert_paths(&conflict.facts, &conflict.git, &JudgmentStub::unavailable());
    let step = continue_step(&derivation);
    assert!(step
        .actions()
        .iter()
        .any(|action| matches!(action, NextAction::AskMainAgent(Question::FinalApproval(_)))));
    assert!(step.trace.judgments.is_empty());
}

#[test]
fn p4_resolution_surface_overlapping_region() {
    let resolution = ResolutionDiff {
        regions: vec![DiffRegion {
            file: "src/lib.rs".into(),
            start: 10,
            end: 30,
        }],
    };
    let hunk = ConflictHunk {
        file: "src/lib.rs".into(),
        start: 20,
        end: 40,
    };
    let conflict = conflict_fixture(resolution.clone(), EvidenceVerdict::Pass);
    let derivation = assert_paths(&conflict.facts, &conflict.git, &JudgmentStub::unavailable());
    assert_eq!(
        thala_domain::ship_candidate::resolution_within_hunks(&resolution, &[hunk]),
        ResolutionSurface::OutsideHunks {
            first_violation: resolution.regions[0].clone()
        }
    );
    let step = continue_step(&derivation);
    assert!(step
        .actions()
        .iter()
        .any(|action| matches!(action, NextAction::AskMainAgent(Question::FinalApproval(_)))));
    assert!(step.trace.judgments.is_empty());
}

#[test]
fn p4_resolution_surface_cross_file() {
    let resolution = ResolutionDiff {
        regions: vec![DiffRegion {
            file: "src/other.rs".into(),
            start: 2,
            end: 5,
        }],
    };
    let hunk = ConflictHunk {
        file: "src/lib.rs".into(),
        start: 1,
        end: 10,
    };
    let conflict = conflict_fixture(resolution.clone(), EvidenceVerdict::Pass);
    let derivation = assert_paths(&conflict.facts, &conflict.git, &JudgmentStub::unavailable());
    assert!(matches!(
        thala_domain::ship_candidate::resolution_within_hunks(&resolution, &[hunk]),
        ResolutionSurface::OutsideHunks { .. }
    ));
    assert!(continue_step(&derivation).trace.judgments.is_empty());
}

#[test]
fn p4_conflict_scope_judgment_branches() {
    let resolution = ResolutionDiff {
        regions: vec![DiffRegion {
            file: "src/lib.rs".into(),
            start: 2,
            end: 5,
        }],
    };
    let key = qualification_key();
    let mut adopted = conflict_fixture(resolution.clone(), EvidenceVerdict::Pass);
    add_scope_authorization(&mut adopted.facts, key.clone());
    let derivation = assert_paths(
        &adopted.facts,
        &adopted.git,
        &JudgmentStub::answer(
            JudgmentPoint::ConflictResolutionScope,
            serde_json::json!({"scope_unchanged": true}),
            key,
        ),
    );
    assert!(continue_step(&derivation).trace.derived_approval.is_some());

    let unavailable = conflict_fixture(resolution.clone(), EvidenceVerdict::Pass);
    let derivation = assert_paths(
        &unavailable.facts,
        &unavailable.git,
        &JudgmentStub::unavailable(),
    );
    assert!(continue_step(&derivation)
        .actions()
        .iter()
        .any(|action| matches!(
            action,
            NextAction::AskMainAgent(Question::ConflictScopeNeedsApproval(_))
        )));

    let failed_review = conflict_fixture(
        resolution.clone(),
        EvidenceVerdict::Fail {
            findings: vec![Finding {
                id: "conflict-review-failed".into(),
                disposition: FindingDisposition::Repair,
            }],
        },
    );
    let derivation = assert_paths(
        &failed_review.facts,
        &failed_review.git,
        &JudgmentStub::unavailable(),
    );
    assert!(continue_step(&derivation)
        .actions()
        .iter()
        .any(|action| matches!(
            action,
            NextAction::ReadyJob(job) if job.persona == Persona::Builder
        )));

    let mut changed_scope = conflict_fixture(resolution, EvidenceVerdict::Pass);
    let key = qualification_key();
    add_scope_authorization(&mut changed_scope.facts, key.clone());
    let derivation = assert_paths(
        &changed_scope.facts,
        &changed_scope.git,
        &JudgmentStub::answer(
            JudgmentPoint::ConflictResolutionScope,
            serde_json::json!({"scope_unchanged": false}),
            key,
        ),
    );
    assert!(continue_step(&derivation)
        .actions()
        .iter()
        .any(|action| matches!(
            action,
            NextAction::AskMainAgent(Question::ConflictScopeNeedsApproval(_))
        )));
}

#[test]
fn p4_conflict_scope_judgment_key_mismatch_asks_main_agent() {
    let resolution = ResolutionDiff {
        regions: vec![DiffRegion {
            file: "src/lib.rs".into(),
            start: 2,
            end: 5,
        }],
    };
    let authorized = qualification_key();
    let mut fixture = conflict_fixture(resolution, EvidenceVerdict::Pass);
    add_scope_authorization(&mut fixture.facts, authorized.clone());
    let replied = QualificationKey {
        model_rev: "model-r2".into(),
        ..authorized.clone()
    };
    let derivation = assert_paths(
        &fixture.facts,
        &fixture.git,
        &JudgmentStub::answer(
            JudgmentPoint::ConflictResolutionScope,
            serde_json::json!({"scope_unchanged": true}),
            replied.clone(),
        ),
    );
    let step = continue_step(&derivation);
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::AskMainAgent(Question::ConflictScopeNeedsApproval(_))
    )));
    assert!(matches!(
        step.trace.judgments[0].outcome,
        JudgmentOutcome::AskMainAgent(AskReason::KeyMismatch { .. })
    ));
    assert!(step.trace.derived_approval.is_none());

    let unauthorized = conflict_fixture(
        ResolutionDiff {
            regions: vec![DiffRegion {
                file: "src/lib.rs".into(),
                start: 2,
                end: 5,
            }],
        },
        EvidenceVerdict::Pass,
    );
    let derivation = assert_paths(
        &unauthorized.facts,
        &unauthorized.git,
        &JudgmentStub::answer(
            JudgmentPoint::ConflictResolutionScope,
            serde_json::json!({"scope_unchanged": true}),
            qualification_key(),
        ),
    );
    assert!(matches!(
        continue_step(&derivation).trace.judgments[0].outcome,
        JudgmentOutcome::AskMainAgent(AskReason::NotAuthorized)
    ));
}

fn derived_approval_kind(source: CandidateId) -> DecisionKind {
    DecisionKind::DerivedApproval {
        original: DecisionId::from("original-approval"),
        new_source: source,
        resolution_diff: Digest::of("resolution"),
        reviewer_evidence: EvidenceId::from("reviewer-evidence"),
        judgment: thala_domain::ids::JudgmentId::from("adopted-judgment"),
        authorization_version: 1,
    }
}

#[test]
fn p4_derived_approval_six_bindings() {
    let fixture = fixture();
    let derivation = assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
    assert!(!continue_step(&derivation).actions().is_empty());

    let candidate = fixture.facts.candidates[0].id.clone();
    let value = serde_json::to_value(derived_approval_kind(candidate)).unwrap();
    let fields = [
        "original",
        "new_source",
        "resolution_diff",
        "reviewer_evidence",
        "judgment",
        "authorization_version",
    ];
    for field in fields {
        let mut missing = value.clone();
        missing
            .get_mut("derived_approval")
            .and_then(serde_json::Value::as_object_mut)
            .unwrap()
            .remove(field);
        assert!(
            serde_json::from_value::<DecisionKind>(missing).is_err(),
            "{field}"
        );
    }
    assert!(matches!(
        serde_json::from_value::<DecisionKind>(value).unwrap(),
        DecisionKind::DerivedApproval { .. }
    ));
}

#[test]
fn s12_3_approval_applicability_four_cases() {
    let fixture = fixture();
    let derivation = assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
    assert!(!continue_step(&derivation).actions().is_empty());

    let source = fixture.facts.candidates[0].clone();
    let work_diff = match &source.identity {
        CandidateIdentity::Git { work_diff, .. } => work_diff.clone(),
        CandidateIdentity::Blob { .. } => unreachable!(),
    };
    let approval = FinalApproval {
        work_diff: work_diff.clone(),
        spec_version: fixture.facts.spec.version,
        source_candidate: source.id.clone(),
    };
    let lineage = fixture.facts.candidates.clone();
    let changed_diff = Candidate::new(
        source.claim.clone(),
        CandidateIdentity::Git {
            tree: "tree-t0".into(),
            base: "T0".into(),
            work_diff: WorkDiffId::from("changed-work-diff"),
        },
        source.spec_version,
        source.lineage.clone(),
        source.accepted.clone(),
    );
    assert_eq!(
        approval_applicability(
            &approval,
            &changed_diff,
            &lineage,
            fixture.facts.spec.version,
            Ok(()),
        ),
        ApprovalApplicability::NeedsRenewal(ApprovalRenewalReason::WorkDiffChanged)
    );

    assert_eq!(
        approval_applicability(
            &approval,
            &source,
            &lineage,
            fixture.facts.spec.version + 1,
            Ok(()),
        ),
        ApprovalApplicability::NeedsRenewal(ApprovalRenewalReason::SpecChanged)
    );

    let resync = Candidate::new(
        source.claim.clone(),
        CandidateIdentity::Git {
            tree: "tree-resync".into(),
            base: "T1".into(),
            work_diff: work_diff.clone(),
        },
        source.spec_version,
        Lineage {
            parent: Some(source.id.clone()),
            origin: CandidateOrigin::Resync {
                from: source.id.clone(),
                new_base: "T1".into(),
            },
        },
        source.accepted.clone(),
    );
    let mut resync_lineage = lineage.clone();
    resync_lineage.push(resync.clone());
    assert!(matches!(
        approval_applicability(
            &approval,
            &resync,
            &resync_lineage,
            fixture.facts.spec.version,
            Ok(()),
        ),
        ApprovalApplicability::ReusableByLineage { .. }
    ));

    assert_eq!(
        approval_applicability(
            &approval,
            &source,
            &lineage,
            fixture.facts.spec.version,
            Ok(()),
        ),
        ApprovalApplicability::Reusable
    );

    let unrelated = Candidate::new(
        source.claim.clone(),
        CandidateIdentity::Git {
            tree: "tree-unrelated".into(),
            base: "T0".into(),
            work_diff,
        },
        source.spec_version,
        Lineage {
            parent: None,
            origin: CandidateOrigin::Imported,
        },
        source.accepted.clone(),
    );
    assert!(matches!(
        approval_applicability(
            &approval,
            &unrelated,
            &lineage,
            fixture.facts.spec.version,
            Ok(()),
        ),
        ApprovalApplicability::NeedsRenewal(ApprovalRenewalReason::SourceCandidateChanged { .. })
    ));
}
