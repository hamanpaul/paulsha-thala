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
    AcceptanceCriterionId, CandidateId, CommitId, DecisionId, EvidenceId, GateId, JobId, Seq,
    SpecVersionRef, StageId, TreeId,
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
use thala_testkit::builders::{builder_model, reviewer_model};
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
    conflict_fixture_with_hunks(
        resolution,
        reviewer_verdict,
        vec![ConflictHunk {
            file: "src/lib.rs".into(),
            start: 1,
            end: 10,
        }],
    )
}

fn conflict_fixture_with_hunks(
    resolution: ResolutionDiff,
    reviewer_verdict: EvidenceVerdict,
    hunks: Vec<ConflictHunk>,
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
        Some(ConflictInfo { hunks }),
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
            producer: EvidenceProducer::Reviewer {
                round: if matches!(&reviewer_verdict, EvidenceVerdict::Fail { .. }) {
                    2
                } else {
                    1
                },
            },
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
            ship_candidate_id: None,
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

fn refresh_candidate_evidence(
    facts: &mut thala_domain::facts::ClaimFacts,
    from: &Candidate,
    to: &Candidate,
) {
    let prior = facts
        .evidence
        .iter()
        .filter(|evidence| evidence.subject == EvidenceSubject::Candidate(from.id.clone()))
        .cloned()
        .collect::<Vec<_>>();
    facts
        .evidence
        .retain(|evidence| !matches!(&evidence.subject, EvidenceSubject::Candidate(_)));
    for (index, mut evidence) in prior.into_iter().enumerate() {
        evidence.id = EvidenceId::from(format!("s12-current-{}-{index}", to.id));
        evidence.subject = EvidenceSubject::Candidate(to.id.clone());
        evidence.required_surfaces = to.surfaces(facts.spec.content_digest()).surfaces;
        facts.evidence.push(evidence);
    }
}

fn add_current_ship_and_integration_pass(facts: &mut thala_domain::facts::ClaimFacts) {
    facts.ship_candidates.clear();
    facts
        .evidence
        .retain(|evidence| !matches!(&evidence.subject, EvidenceSubject::ShipCandidate(_)));
    let source = facts.candidates.last().unwrap().clone();
    let ship = ShipCandidate::new(
        facts.claim.id.clone(),
        source.id.clone(),
        TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: facts.merge_queue.current_tip.clone(),
        },
        MergeStrategy::MergeCommit,
        TreeId::from(format!("s12-integration-{}", facts.merge_queue.current_tip)),
        None,
        Seq(facts.observed_seq.0 + 1),
    );
    let gate = facts
        .gates
        .iter()
        .find(|gate| gate.id == GateId::from("integration"))
        .expect("integration gate exists");
    facts.evidence.push(Evidence {
        id: EvidenceId::from(format!("s12-integration-{}", ship.id)),
        claim: facts.claim.id.clone(),
        subject: EvidenceSubject::ShipCandidate(ship.id.clone()),
        producer: EvidenceProducer::Gate {
            identity: gate.identity(),
        },
        criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-3")]),
        required_surfaces: ship.surfaces(&source, facts.spec.content_digest()).surfaces,
        verdict: EvidenceVerdict::Pass,
        origin: JobRef {
            job: JobId::from(format!("s12-integration-job-{}", ship.id)),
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
    facts.ship_candidates.push(ship);
}

fn update_target_tip(facts: &mut thala_domain::facts::ClaimFacts, tip: CommitId) {
    facts.merge_queue.current_tip = tip.clone();
    facts.observed_seq = Seq(facts.observed_seq.0 + 1);
    facts.snapshots.insert(
        thala_domain::snapshot::SnapshotKind::GitTargetTip,
        thala_domain::snapshot::Snapshot::new(
            thala_domain::snapshot::SnapshotKind::GitTargetTip,
            facts.observed_seq,
            thala_domain::snapshot::SnapshotBody::GitTargetTip(TargetTip {
                repo: facts.claim.repo.clone(),
                branch: facts.claim.target_branch.clone(),
                commit: tip,
            }),
        )
        .expect("target-tip snapshot is valid"),
    );
}

fn approval_fixture() -> common::Fixture {
    let mut fixture = fixture();
    ensure_claim_budget(&mut fixture.facts);
    fixture.facts.merge_queue.position = Some(0);
    fixture.facts.merge_queue.is_head = true;
    let original = fixture.facts.candidates[0].clone();
    let prior_evidence = fixture
        .facts
        .evidence
        .iter()
        .filter(|evidence| evidence.subject == EvidenceSubject::Candidate(original.id.clone()))
        .cloned()
        .collect::<Vec<_>>();
    let base = fixture.facts.merge_queue.current_tip.clone();
    let tree = TreeId::from("s12-source-tree");
    let source_commit = fixture
        .git
        .commit(std::slice::from_ref(&base), tree.clone());
    let work_diff = fixture.git.patch_id(&source_commit).unwrap();
    let source = Candidate::new(
        fixture.facts.claim.id.clone(),
        CandidateIdentity::Git {
            tree,
            base,
            work_diff,
        },
        fixture.facts.spec.version,
        original.lineage.clone(),
        original.accepted.clone(),
    );
    fixture.facts.candidates = vec![source.clone()];
    fixture
        .facts
        .evidence
        .retain(|evidence| !matches!(&evidence.subject, EvidenceSubject::Candidate(_)));
    for (index, mut evidence) in prior_evidence.into_iter().enumerate() {
        evidence.id = EvidenceId::from(format!("s12-source-evidence-{index}"));
        evidence.subject = EvidenceSubject::Candidate(source.id.clone());
        evidence.required_surfaces = source
            .surfaces(fixture.facts.spec.content_digest())
            .surfaces;
        fixture.facts.evidence.push(evidence);
    }
    let CandidateIdentity::Git { work_diff, .. } = source.identity.clone() else {
        unreachable!()
    };
    fixture.facts.decisions.push(Decision {
        id: DecisionId::from("s12-original-approval"),
        claim: Some(fixture.facts.claim.id.clone()),
        kind: DecisionKind::FinalApproval(FinalApproval {
            work_diff,
            spec_version: fixture.facts.spec.version,
            source_candidate: source.id,
            ship_candidate_id: None,
        }),
        seq: Seq(fixture.facts.observed_seq.0 + 1),
    });
    add_current_ship_and_integration_pass(&mut fixture.facts);
    fixture
}

fn replace_source(
    fixture: &mut common::Fixture,
    origin: CandidateOrigin,
    base: CommitId,
    tree: TreeId,
) -> Candidate {
    let old = fixture.facts.candidates[0].clone();
    let commit = fixture
        .git
        .commit(std::slice::from_ref(&base), tree.clone());
    let work_diff = fixture.git.patch_id(&commit).unwrap();
    let mut accepted = old.accepted.clone().unwrap();
    accepted.seq = Seq(accepted.seq.0 + 1);
    if let CandidateOrigin::JobOutput(job_ref) = &origin {
        let stage = fixture
            .facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id == StageId::from("build"))
            .unwrap()
            .clone();
        let mut job = fixture
            .facts
            .jobs
            .iter()
            .find(|job| job.stage == stage.id)
            .unwrap()
            .clone();
        job.r#ref = job_ref.clone();
        job.stage = stage.id.clone();
        job.persona = Persona::Builder;
        job.agent_model = builder_model();
        job.stage_contract_digest = stage.contract_digest();
        job.reservation = thala_domain::ids::ReservationId::from(format!(
            "s12-builder-reservation-{}",
            job_ref.job
        ));
        job.state = thala_domain::job::JobState::Terminal { collected: true };
        job.last_runtime_envelope = None;
        job.current = false;
        fixture.facts.jobs.push(job);
        accepted.by_job = Some(job_ref.clone());
    }
    let candidate = Candidate::new(
        old.claim.clone(),
        CandidateIdentity::Git {
            tree,
            base,
            work_diff,
        },
        old.spec_version,
        Lineage {
            parent: match &origin {
                CandidateOrigin::Resync { .. } => Some(old.id.clone()),
                _ => None,
            },
            origin,
        },
        Some(accepted),
    );
    fixture.facts.candidates.push(candidate.clone());
    refresh_candidate_evidence(&mut fixture.facts, &old, &candidate);
    candidate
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
        NextAction::AskMainAgent(Question::ConflictScopeNeedsApproval { .. })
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
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::AskMainAgent(Question::ConflictScopeNeedsApproval { .. })
    )));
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
    let conflict = conflict_fixture_with_hunks(
        resolution.clone(),
        EvidenceVerdict::Pass,
        vec![hunk.clone()],
    );
    let derivation = assert_paths(&conflict.facts, &conflict.git, &JudgmentStub::unavailable());
    assert_eq!(
        thala_domain::ship_candidate::resolution_within_hunks(&resolution, &[hunk]),
        ResolutionSurface::OutsideHunks {
            first_violation: resolution.regions[0].clone()
        }
    );
    let step = continue_step(&derivation);
    assert!(matches!(
        thala_domain::ship_candidate::resolution_within_hunks(
            &resolution,
            &conflict.facts.ship_candidates[0].conflict.as_ref().unwrap().hunks,
        ),
        ResolutionSurface::OutsideHunks { first_violation }
            if first_violation == resolution.regions[0]
    ));
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::AskMainAgent(Question::ConflictScopeNeedsApproval { .. })
    )));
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
    assert_eq!(
        thala_domain::ship_candidate::resolution_within_hunks(
            &resolution,
            &conflict.facts.ship_candidates[0]
                .conflict
                .as_ref()
                .unwrap()
                .hunks,
        ),
        ResolutionSurface::OutsideHunks {
            first_violation: resolution.regions[0].clone()
        }
    );
    let step = continue_step(&derivation);
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::AskMainAgent(Question::ConflictScopeNeedsApproval {
            ship_candidate_id: ship,
            ..
        })
            if ship == &conflict.facts.ship_candidates[0].id
    )));
    assert!(step.trace.judgments.is_empty());
}

#[test]
fn dismissed_conflict_review_asks_instead_of_retrying_the_builder() {
    let mut fixture = conflict_fixture(
        ResolutionDiff {
            regions: vec![DiffRegion {
                file: "src/lib.rs".into(),
                start: 2,
                end: 5,
            }],
        },
        EvidenceVerdict::Fail {
            findings: vec![Finding {
                id: "scope".into(),
                disposition: FindingDisposition::Dismissed {
                    reason: thala_domain::ids::NonEmptyString::new("交主 agent 確認").unwrap(),
                },
            }],
        },
    );
    let derivation = assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
    assert_eq!(
        continue_step(&derivation).actions(),
        &[NextAction::AskMainAgent(Question::FindingDisposition {
            evidence: EvidenceId::from("conflict-review-evidence"),
            finding: "scope".into(),
        })]
    );
    fixture.facts.decisions.push(Decision {
        id: DecisionId::from("confirm-scope"),
        claim: Some(fixture.facts.claim.id.clone()),
        kind: DecisionKind::FindingDispositionOverride {
            evidence: EvidenceId::from("conflict-review-evidence"),
            finding: "scope".into(),
            disposition: FindingDisposition::Dismissed {
                reason: thala_domain::ids::NonEmptyString::new("已確認範圍").unwrap(),
            },
        },
        seq: Seq(105),
    });
    let derivation = assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
    let resolution = fixture
        .facts
        .candidates
        .iter()
        .find(|candidate| {
            matches!(
                candidate.lineage.origin,
                CandidateOrigin::ConflictResolution { .. }
            )
        })
        .unwrap();
    let confirmed = thala_domain::next_step::confirmed_dismissals(&fixture.facts, &resolution.id);
    assert_eq!(
        confirmed[&EvidenceId::from("conflict-review-evidence")][0].id,
        "scope"
    );
    assert!(
        matches!(
            continue_step(&derivation).actions(),
            [NextAction::ReadyJob(job)] if job.stage == StageId::from("review")
                && job.input.candidate_input.as_ref() == Some(&resolution.id)
        ),
        "{derivation:#?}"
    );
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
    let adopted_trace = continue_step(&derivation);
    let source = adopted
        .facts
        .candidates
        .iter()
        .find(|candidate| {
            matches!(
                candidate.lineage.origin,
                CandidateOrigin::ConflictResolution { .. }
            )
        })
        .unwrap();
    let DecisionKind::DerivedApproval {
        original,
        new_source,
        resolution_diff,
        reviewer_evidence,
        judgment,
        authorization_version,
    } = adopted_trace.trace.derived_approval.as_ref().unwrap()
    else {
        panic!("the adopted branch derives a fully bound approval")
    };
    assert_eq!(original, &DecisionId::from("fixture-final-approval"));
    assert_eq!(new_source, &source.id);
    assert_eq!(resolution_diff, &Digest::of(&resolution));
    assert_eq!(
        reviewer_evidence,
        &EvidenceId::from("conflict-review-evidence")
    );
    assert_eq!(judgment, &adopted_trace.trace.judgments[0].id);
    assert_eq!(*authorization_version, adopted.facts.authorization.version);

    let unavailable = conflict_fixture(resolution.clone(), EvidenceVerdict::Pass);
    let derivation = assert_paths(
        &unavailable.facts,
        &unavailable.git,
        &JudgmentStub::unavailable(),
    );
    let failed_step = continue_step(&derivation);
    assert!(failed_step.actions().iter().any(|action| matches!(
        action,
        NextAction::AskMainAgent(Question::ConflictScopeNeedsApproval { .. })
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
    let baseline = conflict_fixture(resolution.clone(), EvidenceVerdict::Pass);
    let baseline_derivation =
        assert_paths(&baseline.facts, &baseline.git, &JudgmentStub::unavailable());
    let failed_step = continue_step(&derivation);
    assert_eq!(
        failed_step.trace.reconciled.adversarial_rounds,
        continue_step(&baseline_derivation)
            .trace
            .reconciled
            .adversarial_rounds
            + 1
    );
    assert!(failed_step.actions().iter().any(|action| matches!(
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
            NextAction::AskMainAgent(Question::ConflictScopeNeedsApproval { .. })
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
        NextAction::AskMainAgent(Question::ConflictScopeNeedsApproval { .. })
    )));
    match &step.trace.judgments[0].outcome {
        JudgmentOutcome::AskMainAgent(AskReason::KeyMismatch {
            authorized: actual_authorized,
            replied: actual_replied,
        }) => {
            assert_eq!(actual_authorized, &authorized);
            assert_eq!(actual_replied, &replied);
        }
        outcome => panic!("expected the authorized/replied key mismatch, got {outcome:?}"),
    }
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
    let resolution = ResolutionDiff {
        regions: vec![DiffRegion {
            file: "src/lib.rs".into(),
            start: 2,
            end: 5,
        }],
    };
    let key = qualification_key();
    let mut fixture = conflict_fixture(resolution.clone(), EvidenceVerdict::Pass);
    add_scope_authorization(&mut fixture.facts, key.clone());
    let derivation = assert_paths(
        &fixture.facts,
        &fixture.git,
        &JudgmentStub::answer(
            JudgmentPoint::ConflictResolutionScope,
            serde_json::json!({"scope_unchanged": true}),
            key,
        ),
    );
    let step = continue_step(&derivation);
    let DecisionKind::DerivedApproval {
        original,
        new_source,
        resolution_diff,
        reviewer_evidence,
        judgment,
        authorization_version,
    } = step.trace.derived_approval.as_ref().unwrap()
    else {
        panic!("fixture derives an approval with all six bindings")
    };
    assert_eq!(original, &DecisionId::from("fixture-final-approval"));
    assert!(fixture
        .facts
        .candidates
        .iter()
        .any(|candidate| &candidate.id == new_source));
    assert_eq!(resolution_diff, &Digest::of(&resolution));
    assert_eq!(
        reviewer_evidence,
        &EvidenceId::from("conflict-review-evidence")
    );
    assert_eq!(judgment, &step.trace.judgments[0].id);
    assert_eq!(*authorization_version, fixture.facts.authorization.version);

    let value = serde_json::to_value(derived_approval_kind(new_source.clone())).unwrap();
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
    let mut work_diff_changed = approval_fixture();
    let old = work_diff_changed.facts.candidates[0].clone();
    let target = work_diff_changed.facts.merge_queue.current_tip.clone();
    let changed = replace_source(
        &mut work_diff_changed,
        CandidateOrigin::JobOutput(JobRef {
            job: JobId::from("s12-workdiff-builder"),
            attempt: 1,
        }),
        target,
        TreeId::from("s12-changed-source-tree"),
    );
    add_current_ship_and_integration_pass(&mut work_diff_changed.facts);
    let derivation = assert_paths(
        &work_diff_changed.facts,
        &work_diff_changed.git,
        &JudgmentStub::unavailable(),
    );
    assert_final_approval_asked(&derivation, &work_diff_changed.facts.ship_candidates[0].id);
    let approval_record = final_approval(&work_diff_changed.facts);
    assert_eq!(
        approval_applicability(
            &approval_record,
            &changed,
            &work_diff_changed.facts.candidates,
            work_diff_changed.facts.spec.version,
            Ok(()),
        ),
        ApprovalApplicability::NeedsRenewal(ApprovalRenewalReason::WorkDiffChanged)
    );
    assert_ne!(old.id, changed.id);

    let mut spec_changed = approval_fixture();
    let old = spec_changed.facts.candidates[0].clone();
    let mut updated = old.clone();
    updated.spec_version += 1;
    spec_changed.facts.spec.version += 1;
    spec_changed.facts.spec_latest_version = spec_changed.facts.spec.version;
    spec_changed.facts.claim.spec = SpecVersionRef {
        spec_id: spec_changed.facts.spec.id.clone(),
        version: spec_changed.facts.spec.version,
    };
    spec_changed.facts.plan.as_mut().unwrap().spec_version = spec_changed.facts.spec.version;
    spec_changed.facts.candidates[0] = updated.clone();
    refresh_candidate_evidence(&mut spec_changed.facts, &old, &updated);
    add_current_ship_and_integration_pass(&mut spec_changed.facts);
    let derivation = assert_paths(
        &spec_changed.facts,
        &spec_changed.git,
        &JudgmentStub::unavailable(),
    );
    assert_final_approval_asked(&derivation, &spec_changed.facts.ship_candidates[0].id);
    assert_eq!(
        approval_applicability(
            &final_approval(&spec_changed.facts),
            &updated,
            &spec_changed.facts.candidates,
            spec_changed.facts.spec.version,
            Ok(()),
        ),
        ApprovalApplicability::NeedsRenewal(ApprovalRenewalReason::SpecChanged)
    );

    let mut resynced = approval_fixture();
    let original_id = resynced.facts.candidates[0].id.clone();
    let original_decision_count = resynced.facts.decisions.len();
    let target = resynced.git.advance(
        &resynced.facts.claim.repo,
        &resynced.facts.claim.target_branch,
        "fixture-target",
    );
    update_target_tip(&mut resynced.facts, target.clone());
    let original_tree = match &resynced.facts.candidates[0].identity {
        CandidateIdentity::Git { tree, .. } => tree.clone(),
        CandidateIdentity::Blob { .. } => unreachable!(),
    };
    let resync_base = resynced.facts.merge_queue.current_tip.clone();
    let resync = replace_source(
        &mut resynced,
        CandidateOrigin::Resync {
            from: original_id.clone(),
            new_base: resync_base.clone(),
        },
        resync_base,
        original_tree,
    );
    add_current_ship_and_integration_pass(&mut resynced.facts);
    let derivation = assert_paths(&resynced.facts, &resynced.git, &JudgmentStub::unavailable());
    let binding = merge_binding(&derivation);
    assert_eq!(
        binding.approval(),
        &DecisionId::from("s12-original-approval")
    );
    assert_eq!(
        binding.approval_applicability(),
        &ApprovalApplicability::ReusableByLineage {
            via: vec![resync.id.clone()]
        }
    );
    assert_eq!(resynced.facts.decisions.len(), original_decision_count);
    assert!(continue_step(&derivation).trace.derived_approval.is_none());

    let mut target_only = approval_fixture();
    let original_decision_count = target_only.facts.decisions.len();
    let original_target = target_only.facts.merge_queue.current_tip.clone();
    let target = target_only.git.advance(
        &target_only.facts.claim.repo,
        &target_only.facts.claim.target_branch,
        "fixture-target",
    );
    update_target_tip(&mut target_only.facts, target);
    add_current_ship_and_integration_pass(&mut target_only.facts);
    let rerun_evidence = target_only.facts.evidence.last().unwrap().id.clone();
    assert_ne!(
        target_only.facts.ship_candidates[0].expected_target.commit,
        original_target
    );
    let derivation = assert_paths(
        &target_only.facts,
        &target_only.git,
        &JudgmentStub::unavailable(),
    );
    let binding = merge_binding(&derivation);
    assert_eq!(
        binding.approval(),
        &DecisionId::from("s12-original-approval")
    );
    assert_eq!(
        binding.approval_applicability(),
        &ApprovalApplicability::Reusable
    );
    assert!(binding.integration_evidence().contains(&rerun_evidence));
    assert_eq!(target_only.facts.decisions.len(), original_decision_count);

    let mut unrelated = approval_fixture();
    let old = unrelated.facts.candidates[0].clone();
    let unrelated_base = unrelated.git.commit(&[], TreeId::from("fixture-target"));
    let tree = match &old.identity {
        CandidateIdentity::Git { tree, .. } => tree.clone(),
        CandidateIdentity::Blob { .. } => unreachable!(),
    };
    let candidate = replace_source(
        &mut unrelated,
        CandidateOrigin::JobOutput(JobRef {
            job: JobId::from("s12-unrelated-builder"),
            attempt: 1,
        }),
        unrelated_base,
        tree,
    );
    add_current_ship_and_integration_pass(&mut unrelated.facts);
    let derivation = assert_paths(
        &unrelated.facts,
        &unrelated.git,
        &JudgmentStub::unavailable(),
    );
    assert_final_approval_asked(&derivation, &unrelated.facts.ship_candidates[0].id);
    assert!(matches!(
        approval_applicability(
            &final_approval(&unrelated.facts),
            &candidate,
            &unrelated.facts.candidates,
            unrelated.facts.spec.version,
            Ok(()),
        ),
        ApprovalApplicability::NeedsRenewal(ApprovalRenewalReason::SourceCandidateChanged {
            lineage: thala_domain::ship_candidate::LineageRelation::Unrelated
        })
    ));
}

fn final_approval(facts: &thala_domain::facts::ClaimFacts) -> FinalApproval {
    facts
        .decisions
        .iter()
        .find_map(|decision| match &decision.kind {
            DecisionKind::FinalApproval(approval) => Some(approval.clone()),
            _ => None,
        })
        .unwrap()
}

fn assert_final_approval_asked(
    derivation: &thala_domain::next_step::Derivation,
    ship: &thala_domain::ids::ShipCandidateId,
) {
    let step = continue_step(derivation);
    assert!(
        step.actions().iter().any(|action| matches!(
                action,
                NextAction::AskMainAgent(Question::FinalApproval(id)) if id == ship
        )),
        "expected FinalApproval for {ship}, got actions={:?}, trace={:?}",
        step.actions(),
        step.trace
    );
}

fn merge_binding(
    derivation: &thala_domain::next_step::Derivation,
) -> &thala_domain::ship_candidate::ShipBinding {
    continue_step(derivation)
        .actions()
        .iter()
        .find_map(|action| match action {
            NextAction::GitOperation(thala_domain::next_step::GitOperationIntent::Merge(
                binding,
            )) => Some(binding),
            _ => None,
        })
        .expect("applicable final approval produces a merge binding")
}

#[test]
fn m2_adv_33_derivation_requires_admissible_reviewer_evidence_for_derived_approval() {
    // §13.8 m2-adv-33：推導挑選衝突修正的 reviewer evidence 時，與驗收標準評估共用可採過濾——
    // 未接受、或被本輪 pending result 的接受檢查否決者，都不得形成 DerivedApproval。
    let resolution = ResolutionDiff {
        regions: vec![DiffRegion {
            file: "src/lib.rs".into(),
            start: 2,
            end: 5,
        }],
    };
    let key = qualification_key();
    let stub = || {
        JudgmentStub::answer(
            JudgmentPoint::ConflictResolutionScope,
            serde_json::json!({"scope_unchanged": true}),
            key.clone(),
        )
    };
    let mut base = conflict_fixture(resolution, EvidenceVerdict::Pass);
    add_scope_authorization(&mut base.facts, key.clone());

    // 正例：既有 fixture（已接受、無 pending result）→ 形成 DerivedApproval（兩路）。
    let derivation = assert_paths(&base.facts, &base.git, &stub());
    assert!(continue_step(&derivation).trace.derived_approval.is_some());

    // 反例一：reviewer evidence 未接受 → 不形成（兩路）。
    let mut unaccepted = base.facts.clone();
    unaccepted
        .evidence
        .iter_mut()
        .find(|evidence| evidence.id == EvidenceId::from("conflict-review-evidence"))
        .unwrap()
        .accepted = false;
    let derivation = assert_paths(&unaccepted, &base.git, &stub());
    assert!(continue_step(&derivation).trace.derived_approval.is_none());

    // 反例二：reviewer job 的結果可套用（無 HistoryOnly），但它測的是另一個 candidate（subject 不是輸入）
    // → 本輪接受檢查否決 → 不形成；同一設定改測 resolution candidate → 形成（確認 fixture 有效）。
    let resolution_candidate = base
        .facts
        .candidates
        .iter()
        .find(|candidate| {
            matches!(
                candidate.lineage.origin,
                CandidateOrigin::ConflictResolution { .. }
            )
        })
        .unwrap()
        .clone();
    let parent = resolution_candidate.lineage.parent.clone().unwrap();
    let with_reviewer_job = |candidate_input: CandidateId| {
        let mut facts = base.facts.clone();
        let origin_ref = JobRef {
            job: JobId::from("conflict-reviewer"),
            attempt: 1,
        };
        let mut origin = facts.jobs[0].clone();
        origin.r#ref = origin_ref.clone();
        origin.persona = Persona::Reviewer;
        origin.agent_model = reviewer_model();
        origin.input.candidate_input = Some(candidate_input);
        origin.input.ship_candidate_input = None;
        origin.input.expected_build = None;
        origin.input.seed_inputs.clear();
        let runtime = thala_domain::job::RuntimeEnvelope {
            runtime_instance_id: "m2-adv-33-conflict-runtime".into(),
            pid: 33,
            process_start_time: 33,
            process_group_id: 33,
            nonce: "m2-adv-33-conflict-nonce".into(),
        };
        origin.state = thala_domain::job::JobState::Launched(runtime.clone());
        origin.last_runtime_envelope = Some(runtime.clone());
        let result = thala_domain::job::JobResult {
            binding: thala_domain::job::JobResultBinding {
                job: origin_ref,
                stage_contract_digest: origin.stage_contract_digest,
                input_manifest_digest: origin.input.digest(),
                runtime_instance_id: runtime.runtime_instance_id,
                resolved_agent_model: origin.agent_model.clone(),
                actual_build: None,
            },
            outcome: thala_domain::job::JobOutcome::Completed {
                payload: serde_json::Value::Null,
            },
            used_skills: Vec::new(),
            result_seq: Seq(facts.observed_seq.0 + 1),
            terminal_exit: Some(0),
        };
        facts.jobs.push(origin);
        facts.pending_results.push(result);
        facts
    };
    let admissible = with_reviewer_job(resolution_candidate.id.clone());
    let derivation = thala_domain::next_step::derive_next_step(&admissible, &base.git, &stub());
    assert!(
        continue_step(&derivation).trace.derived_approval.is_some(),
        "a reviewer job that tested the resolution candidate keeps the derived approval"
    );
    let subject_mismatch = with_reviewer_job(parent);
    let derivation =
        thala_domain::next_step::derive_next_step(&subject_mismatch, &base.git, &stub());
    assert!(
        continue_step(&derivation).trace.derived_approval.is_none(),
        "evidence denied by this round's admission must not form a derived approval"
    );
}
