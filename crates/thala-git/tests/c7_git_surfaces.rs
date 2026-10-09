use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::candidate::{
    AcceptanceRecord, Candidate, CandidateChecks, CandidateIdentity, CandidateOrigin,
    CandidateRefRecord, Lineage, Surface,
};
use thala_domain::digest::Digest;
use thala_domain::evidence::{
    evidence_applicability, Applicability, Evidence, EvidenceProducer, EvidenceSubject,
    EvidenceVerdict, NotApplicableReason, Provenance,
};
use thala_domain::git_operation::{
    ArchiveReceipt, GitOperation, GitOperationKind, GitOperationResult,
};
use thala_domain::ids::{
    AcceptanceCriterionId, BranchName, BudgetId, CandidateId, ClaimId, CommitId, EvidenceId, JobId,
    OperationId, RepoId, Seq, ShipCandidateId, TreeId, WorkDiffId,
};
use thala_domain::job::JobRef;
use thala_domain::job::JobState;
use thala_domain::next_step::{Derivation, NextAction};
use thala_domain::persona::Persona;
use thala_domain::ports::DeterministicFallback;
use thala_domain::ports::{GitHistoryPort, GitOperationPort};
use thala_domain::ship_candidate::{MergeStrategy, ShipCandidate, TargetTip};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_domain::workflow::WorkflowKind;
use thala_git::fixture::RepoFixture;
use thala_testkit::builders::ClaimFactsBuilder;

fn git(fixture: &RepoFixture, args: &[&str]) -> std::process::Output {
    let global_dir = tempfile::tempdir().unwrap();
    let global = global_dir.path().join("empty-global-config");
    std::fs::write(&global, []).unwrap();
    let mut command = Command::new(&fixture.cli.git_bin);
    command
        .current_dir(fixture.dir.path())
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", &global)
        .env("HOME", fixture.dir.path())
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0");
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_PREFIX",
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_PARAMETERS",
    ] {
        command.env_remove(key);
    }
    command.output().unwrap()
}

fn switch(fixture: &RepoFixture, args: &[&str]) {
    let output = git(fixture, args);
    assert!(
        output.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn target(commit: &CommitId) -> TargetTip {
    TargetTip {
        repo: RepoId::from("repo"),
        branch: BranchName::from("main"),
        commit: commit.clone(),
    }
}

fn candidate(
    claim: &ClaimId,
    identity: CandidateIdentity,
    parent: Option<CandidateId>,
    origin: CandidateOrigin,
) -> Candidate {
    Candidate::new(claim.clone(), identity, 1, Lineage { parent, origin }, None)
}

fn execute_ship(
    fixture: &mut RepoFixture,
    claim: &ClaimId,
    source: &CommitId,
    target_commit: &CommitId,
    ship_id: &str,
    seq: u64,
) -> ShipCandidate {
    let target_tip = target(target_commit);
    let preview = fixture
        .cli
        .merge_preview(&target_tip, source, MergeStrategy::MergeCommit);
    assert!(preview.conflicts.is_empty());
    let source_identity = fixture
        .cli
        .candidate_identity_of(claim, source, target_commit)
        .unwrap();
    let source_candidate = candidate(
        claim,
        source_identity,
        None,
        CandidateOrigin::JobOutput(JobRef {
            job: JobId::from("builder"),
            attempt: 1,
        }),
    );
    let ship = ShipCandidate::new(
        claim.clone(),
        source_candidate.id,
        target_tip.clone(),
        MergeStrategy::MergeCommit,
        preview.result_tree,
        None,
        Seq(seq),
    );
    let operation = GitOperation {
        id: OperationId::from(format!("form-{ship_id}")),
        claim: claim.clone(),
        kind: GitOperationKind::FormShipCandidate,
        expected_source: Some(source.clone()),
        expected_target: Some(target_tip),
        strategy: Some(MergeStrategy::MergeCommit),
        expected_result: None,
        ship_candidate: Some(ship.id.clone()),
        requested_seq: Seq(seq),
        result: None,
    };
    assert!(matches!(
        fixture.cli.execute(&operation).unwrap(),
        GitOperationResult::Succeeded {
            ship_candidate: Some(id),
            ..
        } if id == ship.id
    ));
    ship
}

fn evidence(
    id: &str,
    subject: EvidenceSubject,
    required_surfaces: BTreeMap<Surface, Digest>,
) -> Evidence {
    Evidence {
        id: EvidenceId::from(id),
        claim: ClaimId::from("c7-git-surfaces"),
        subject,
        producer: EvidenceProducer::Reviewer { round: 1 },
        criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-2")]),
        required_surfaces,
        verdict: EvidenceVerdict::Pass,
        origin: JobRef {
            job: JobId::from(format!("job-{id}")),
            attempt: 1,
        },
        provenance: Provenance {
            agent_model: thala_domain::authorization::AgentModel {
                harness: "reviewer".into(),
                model: "model".into(),
            },
            persona: Persona::Reviewer,
            workflow_kind: WorkflowKind::MultiProducerIntegrate,
            candidate_origin: None,
        },
        freshness: None,
        accepted: true,
    }
}

fn source_history(autocrlf: bool) -> (RepoFixture, CommitId, CommitId, CommitId, ShipCandidate) {
    let mut fixture = RepoFixture::init(autocrlf);
    let base = fixture.commit_file(
        "src.txt",
        b"one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nten\n",
        "target T0",
    );
    switch(&fixture, &["switch", "-c", "candidate", base.as_ref()]);
    let source = fixture.commit_file(
        "src.txt",
        b"one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nTEN\n",
        "candidate S0",
    );
    let t0_ship = execute_ship(
        &mut fixture,
        &ClaimId::from("c7-git-surfaces"),
        &source,
        &base,
        "D0",
        2,
    );
    switch(&fixture, &["switch", "main"]);
    let target_advance = fixture.commit_file(
        "src.txt",
        b"one\ntwo\nthree\nfour\nfive\nsix\nSEVEN\neight\nnine\nten\n",
        "non-conflicting target T1",
    );
    (fixture, base, source, target_advance, t0_ship)
}

fn run_target_advance(autocrlf: bool) -> (String, String, String, String) {
    let (mut fixture, t0, source, t1, d0) = source_history(autocrlf);
    let claim = ClaimId::from("c7-git-surfaces");
    let s0_identity = fixture
        .cli
        .candidate_identity_of(&claim, &source, &t0)
        .unwrap();
    let CandidateIdentity::Git {
        tree: s0_tree,
        base: s0_base,
        work_diff: s0_work_diff,
    } = s0_identity.clone()
    else {
        panic!("real Git identity expected")
    };
    let s0 = candidate(
        &claim,
        s0_identity,
        None,
        CandidateOrigin::JobOutput(JobRef {
            job: JobId::from("builder"),
            attempt: 1,
        }),
    );

    let candidate_ref_operation = GitOperation {
        id: OperationId::from("candidate-ref-S0"),
        claim: claim.clone(),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: Some(source.clone()),
        expected_target: Some(target(&t0)),
        strategy: None,
        expected_result: None,
        ship_candidate: None,
        requested_seq: Seq(105),
        result: None,
    };
    let candidate_ref_result = fixture.cli.execute(&candidate_ref_operation).unwrap();
    assert!(matches!(
        candidate_ref_result,
        GitOperationResult::Succeeded { .. }
    ));

    let resync = GitOperation {
        id: OperationId::from("resync-S0-to-T1"),
        claim: claim.clone(),
        kind: GitOperationKind::Resync,
        expected_source: Some(source.clone()),
        expected_target: Some(target(&t1)),
        strategy: Some(MergeStrategy::Squash),
        expected_result: None,
        ship_candidate: None,
        requested_seq: Seq(110),
        result: None,
    };
    let GitOperationResult::Succeeded {
        resync: Some(receipt),
        ..
    } = fixture.cli.execute(&resync).unwrap()
    else {
        panic!("non-conflicting target advance must create a resync receipt")
    };
    let s1_identity = fixture
        .cli
        .candidate_identity_of(&claim, &receipt.commit, &t1)
        .unwrap();
    let CandidateIdentity::Git {
        tree: s1_tree,
        base: s1_base,
        work_diff: s1_work_diff,
    } = s1_identity.clone()
    else {
        panic!("resynced identity must remain Git")
    };
    let s1 = candidate(
        &claim,
        s1_identity,
        Some(s0.id.clone()),
        CandidateOrigin::Resync {
            from: s0.id.clone(),
            new_base: t1.clone(),
        },
    );
    let d1 = execute_ship(&mut fixture, &claim, &receipt.commit, &t1, "D1", 4);
    let spec = Digest::of("c7 spec v1");
    let s0_surfaces = s0.surfaces(spec);
    let s1_surfaces = s1.surfaces(spec);
    let review = evidence(
        "review-S0",
        EvidenceSubject::Candidate(s0.id.clone()),
        BTreeMap::from([
            (Surface::WorkDiff, s0_surfaces.surfaces[&Surface::WorkDiff]),
            (Surface::Spec, spec),
        ]),
    );
    assert_eq!(
        evidence_applicability(
            &review,
            &EvidenceSubject::Candidate(s0.id.clone()),
            &s1_surfaces,
            &[],
        ),
        Applicability::Applicable,
        "same WorkDiff and Spec allow ancestor review reuse after resync"
    );
    let base_gate = evidence(
        "base-sensitive-gate-S0",
        EvidenceSubject::Candidate(s0.id.clone()),
        BTreeMap::from([
            (Surface::WorkDiff, s0_surfaces.surfaces[&Surface::WorkDiff]),
            (Surface::Base, s0_surfaces.surfaces[&Surface::Base]),
            (Surface::Spec, spec),
        ]),
    );
    assert_eq!(
        evidence_applicability(
            &base_gate,
            &EvidenceSubject::Candidate(s0.id.clone()),
            &s1_surfaces,
            &[],
        ),
        Applicability::NotApplicable(NotApplicableReason::SurfaceChanged(Surface::Base))
    );

    let integration = evidence(
        "integration-D0",
        EvidenceSubject::ShipCandidate(d0.id.clone()),
        d0.surfaces(&s0, spec).surfaces,
    );
    assert_eq!(
        evidence_applicability(
            &integration,
            &EvidenceSubject::ShipCandidate(d1.id.clone()),
            &d1.surfaces(&s1, spec),
            &[],
        ),
        Applicability::NotApplicable(NotApplicableReason::SubjectMismatch)
    );

    assert_eq!(s0_base, t0);
    assert_eq!(s1_base, t1);
    assert_eq!(s0_work_diff, s1_work_diff);
    assert_ne!(s0_tree, s1_tree);
    assert_only_required_gates_rerun(
        &fixture,
        &t0,
        &t1,
        &source,
        &receipt,
        &resync,
        &s0,
        &s1,
        &d0,
        &d1,
        &candidate_ref_operation,
        &candidate_ref_result,
    );
    (
        s0_work_diff.to_string(),
        s0_tree.to_string(),
        s1_tree.to_string(),
        s1_base.to_string(),
    )
}

#[allow(clippy::too_many_arguments)]
fn assert_only_required_gates_rerun(
    fixture: &RepoFixture,
    t0: &CommitId,
    t1: &CommitId,
    source_commit: &CommitId,
    receipt: &thala_domain::git_operation::ResyncReceipt,
    resync: &GitOperation,
    s0: &Candidate,
    s1: &Candidate,
    d0: &ShipCandidate,
    d1: &ShipCandidate,
    candidate_ref_operation: &GitOperation,
    candidate_ref_result: &GitOperationResult,
) {
    let mut facts = ClaimFactsBuilder::new("c7-git-surfaces")
        .accepted_candidate("temporary-placeholder", "T0")
        .queue_position(0, &[])
        .build();
    let claim = facts.claim.id.clone();
    facts.budgets.push(
        Budget::new(
            BudgetId::from("c7-git-surfaces-claim-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(claim.clone()),
            Units(100),
        )
        .unwrap(),
    );
    let old = facts.candidates.remove(0);
    let accepted = old.accepted.clone();
    let s0 = Candidate::new(
        claim.clone(),
        s0.identity.clone(),
        facts.spec.version,
        old.lineage.clone(),
        accepted,
    );
    assert_eq!(s0.id, d0.source);
    let mut s1 = s1.clone();
    s1.accepted = Some(
        AcceptanceRecord::new(
            None,
            Some(resync.id.clone()),
            Seq(112),
            CandidateChecks {
                commit_exists: true,
                lineage_ok: true,
                within_allowed_scope: true,
                branch_rules_ok: true,
                terminal_collected: true,
            },
        )
        .unwrap(),
    );
    facts.candidates.extend([s0.clone(), s1.clone()]);
    for evidence in &mut facts.evidence {
        if let EvidenceSubject::Candidate(old_id) = &evidence.subject {
            if old_id != &s0.id {
                evidence.subject = EvidenceSubject::Candidate(s0.id.clone());
            }
            let surfaces = s0.surfaces(facts.spec.content_digest()).surfaces;
            if evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-2"))
            {
                evidence.required_surfaces = BTreeMap::from([
                    (Surface::WorkDiff, surfaces[&Surface::WorkDiff]),
                    (Surface::Spec, surfaces[&Surface::Spec]),
                ]);
            } else {
                evidence.required_surfaces = surfaces;
            }
        }
    }
    let review = facts
        .evidence
        .iter()
        .find(|evidence| {
            evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-2"))
        })
        .unwrap()
        .clone();
    let review_stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id.as_ref() == "review")
        .unwrap();
    let mut review_job = facts.jobs[0].clone();
    review_job.r#ref = review.origin.clone();
    review_job.stage = review_stage.id.clone();
    review_job.persona = Persona::Reviewer;
    review_job.agent_model = review.provenance.agent_model.clone();
    review_job.stage_contract_digest = review_stage.contract_digest();
    review_job.state = JobState::Terminal { collected: true };
    facts.jobs.push(review_job);

    let mut target_snapshot = match facts.snapshots[&SnapshotKind::GitTargetTip].body.clone() {
        SnapshotBody::GitTargetTip(target) => target,
        _ => unreachable!("the target snapshot has its matching body"),
    };
    target_snapshot.commit = t1.clone();
    facts.snapshots.insert(
        SnapshotKind::GitTargetTip,
        Snapshot::new(
            SnapshotKind::GitTargetTip,
            Seq(120),
            SnapshotBody::GitTargetTip(target_snapshot),
        )
        .unwrap(),
    );
    facts.observed_seq = Seq(120);
    facts.merge_queue.current_tip = t1.clone();
    for source in facts.gate_sources.values_mut() {
        *source = t0.clone();
    }
    facts
        .authorization
        .allowed_git_operations
        .insert(GitOperationKind::Resync);
    facts.git_operations.push(GitOperation {
        result: Some(candidate_ref_result.clone()),
        ..candidate_ref_operation.clone()
    });
    facts.git_operations.push(GitOperation {
        result: Some(GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: Some(receipt.clone()),
            archive: None,
            completed_seq: resync.requested_seq,
        }),
        ..resync.clone()
    });
    facts.candidate_refs.push(CandidateRefRecord {
        claim: claim.clone(),
        candidate: s0.id.clone(),
        ref_name: format!("refs/thala/candidates/{}/{}", claim, s0.id),
        created_by: candidate_ref_operation.id.clone(),
        recycled_by: None,
        retain_until_unix: None,
    });

    let mut d0 = d0.clone();
    d0.created_seq = Seq(101);
    let mut d1 = d1.clone();
    d1.created_seq = Seq(113);
    facts.ship_candidates.extend([d0.clone(), d1.clone()]);
    let integration_gate = facts
        .gates
        .iter()
        .find(|gate| gate.id.as_ref() == "integration")
        .unwrap();
    let integration_surfaces = d0.surfaces(&s0, facts.spec.content_digest()).surfaces;
    let integration_evidence = Evidence {
        id: EvidenceId::from("integration-evidence-for-D0"),
        claim: claim.clone(),
        subject: EvidenceSubject::ShipCandidate(d0.id.clone()),
        producer: EvidenceProducer::Gate {
            identity: integration_gate.identity(),
        },
        criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-3")]),
        required_surfaces: integration_gate
            .evidence_surfaces
            .iter()
            .map(|surface| (*surface, integration_surfaces[surface]))
            .collect(),
        verdict: EvidenceVerdict::Pass,
        origin: JobRef {
            job: "integration-D0".into(),
            attempt: 1,
        },
        provenance: Provenance {
            agent_model: thala_domain::authorization::AgentModel {
                harness: "claude".into(),
                model: "haiku".into(),
            },
            persona: Persona::Reviewer,
            workflow_kind: facts.workflow.kind,
            candidate_origin: None,
        },
        freshness: None,
        accepted: true,
    };
    facts.evidence.push(integration_evidence.clone());
    let integration_stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id.as_ref() == "integration-gate")
        .unwrap();
    let mut integration_job = facts.jobs[0].clone();
    integration_job.r#ref = integration_evidence.origin.clone();
    integration_job.stage = integration_stage.id.clone();
    integration_job.persona = Persona::Reviewer;
    integration_job.agent_model = integration_evidence.provenance.agent_model.clone();
    integration_job.stage_contract_digest = integration_stage.contract_digest();
    integration_job.state = JobState::Terminal { collected: true };
    facts.jobs.push(integration_job);

    let derivation =
        thala_domain::next_step::derive_next_step(&facts, &fixture.cli, &DeterministicFallback);
    let Derivation::Continue(step) = derivation else {
        panic!("resynced candidate with two stale gates remains open")
    };
    let ready_stages = step
        .actions()
        .iter()
        .filter_map(|action| match action {
            NextAction::ReadyJob(job) => Some(job.stage.as_ref().to_owned()),
            _ => None,
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(
        ready_stages,
        BTreeSet::from(["integration-gate".to_owned(), "unit-gate".to_owned()]),
        "actions: {:?}",
        step.actions()
    );
    assert!(
        !ready_stages.contains("review"),
        "review evidence remains reusable across the unchanged WorkDiff"
    );
    assert_ne!(source_commit, &receipt.commit);
}

#[test]
fn c7_git_identity_target_advance_reruns_integration_only() {
    let linux_or_windows_false = run_target_advance(false);
    let linux_or_windows_true = run_target_advance(true);
    assert_eq!(linux_or_windows_false, linux_or_windows_true);
    assert_eq!(
        linux_or_windows_false,
        (
            "bf4f77d2f1e3ddcf87c8e2f32bfc0f0409acc458".to_owned(),
            "4f0bb2fb0720e0dbe22b940cc0506e862d645a3e".to_owned(),
            "cc88a9653c26a1c6243705bab9d3e711da82ca1b".to_owned(),
            "2daf1a8c50f37d66efee9b917947aadb821bd681".to_owned(),
        )
    );
}

#[test]
fn c7_git_identity_target_advance_extra_change_renews_review() {
    let (mut fixture, t0, source, t1, _d0) = source_history(false);
    let claim = ClaimId::from("c7-git-surfaces");
    let s0_identity = fixture
        .cli
        .candidate_identity_of(&claim, &source, &t0)
        .unwrap();
    let s0 = candidate(
        &claim,
        s0_identity.clone(),
        None,
        CandidateOrigin::JobOutput(JobRef {
            job: JobId::from("builder"),
            attempt: 1,
        }),
    );
    let operation = GitOperation {
        id: OperationId::from("resync-for-counterexample"),
        claim: claim.clone(),
        kind: GitOperationKind::Resync,
        expected_source: Some(source),
        expected_target: Some(target(&t1)),
        strategy: Some(MergeStrategy::Squash),
        expected_result: None,
        ship_candidate: None,
        requested_seq: Seq(3),
        result: None,
    };
    let GitOperationResult::Succeeded {
        resync: Some(receipt),
        ..
    } = fixture.cli.execute(&operation).unwrap()
    else {
        panic!("first resync must succeed")
    };
    switch(
        &fixture,
        &["switch", "-c", "extra", receipt.commit.as_ref()],
    );
    let extra_commit =
        fixture.commit_file("extra.txt", b"new work\n", "counterexample extra change");
    let extra_identity = fixture
        .cli
        .candidate_identity_of(&claim, &extra_commit, &t1)
        .unwrap();
    let resynced_identity = fixture
        .cli
        .candidate_identity_of(&claim, &receipt.commit, &t1)
        .unwrap();
    let s1 = candidate(
        &claim,
        resynced_identity,
        Some(s0.id.clone()),
        CandidateOrigin::Resync {
            from: s0.id.clone(),
            new_base: t1.clone(),
        },
    );
    let extra = candidate(
        &claim,
        extra_identity,
        Some(s1.id.clone()),
        CandidateOrigin::Resync {
            from: s1.id.clone(),
            new_base: t1,
        },
    );
    let surfaces = s0.surfaces(Digest::of("c7 spec v1"));
    let review = evidence(
        "review-before-extra-change",
        EvidenceSubject::Candidate(s0.id.clone()),
        BTreeMap::from([
            (Surface::WorkDiff, surfaces.surfaces[&Surface::WorkDiff]),
            (Surface::Spec, surfaces.surfaces[&Surface::Spec]),
        ]),
    );
    assert_ne!(
        identity_work_diff(&s1.identity),
        identity_work_diff(&extra.identity),
        "the extra patch must change candidate work identity"
    );
    assert_eq!(
        evidence_applicability(
            &review,
            &EvidenceSubject::Candidate(extra.id.clone()),
            &extra.surfaces(Digest::of("c7 spec v1")),
            &[],
        ),
        Applicability::NotApplicable(NotApplicableReason::SubjectMismatch)
    );
    assert_eq!(
        evidence_applicability(
            &review,
            &EvidenceSubject::Candidate(s0.id),
            &extra.surfaces(Digest::of("c7 spec v1")),
            &[],
        ),
        Applicability::NotApplicable(NotApplicableReason::SurfaceChanged(Surface::WorkDiff))
    );
}

fn identity_work_diff(identity: &CandidateIdentity) -> &thala_domain::ids::WorkDiffId {
    match identity {
        CandidateIdentity::Git { work_diff, .. } => work_diff,
        CandidateIdentity::Blob { .. } => panic!("fixture candidate is git based"),
    }
}

#[test]
fn c1_1259_archive_surface_rerun_is_mechanical() {
    let claim = ClaimId::from("archive-surface");
    let source = candidate(
        &claim,
        CandidateIdentity::Git {
            tree: TreeId::from("tree-before-archive"),
            base: CommitId::from("base"),
            work_diff: WorkDiffId::from("work-diff-before-archive"),
        },
        None,
        CandidateOrigin::JobOutput(JobRef {
            job: JobId::from("builder"),
            attempt: 1,
        }),
    );
    let operation_id = OperationId::from("archive-source");
    let result = GitOperationResult::Succeeded {
        receipt: None,
        ship_candidate: None,
        pr_number: None,
        resync: None,
        archive: Some(ArchiveReceipt {
            commit: CommitId::from("archive-commit"),
            tree: TreeId::from("tree-after-archive"),
            work_diff: WorkDiffId::from("work-diff-after-archive"),
            touched_paths: BTreeSet::from([
                "src/old-name.rs".to_owned(),
                "src/new-name.rs".to_owned(),
            ]),
        }),
        completed_seq: Seq(2),
    };
    let GitOperationResult::Succeeded {
        archive: Some(receipt),
        ..
    } = result
    else {
        panic!("changed archive must carry an ArchiveReceipt")
    };
    assert_eq!(receipt.commit, CommitId::from("archive-commit"));
    assert_eq!(
        receipt.touched_paths,
        BTreeSet::from(["src/old-name.rs".to_owned(), "src/new-name.rs".to_owned()])
    );
    let mut archived = candidate(
        &claim,
        CandidateIdentity::Git {
            tree: receipt.tree,
            base: match &source.identity {
                CandidateIdentity::Git { base, .. } => base.clone(),
                CandidateIdentity::Blob { .. } => panic!("archive source is git based"),
            },
            work_diff: receipt.work_diff,
        },
        Some(source.id.clone()),
        CandidateOrigin::Archive {
            from: source.id.clone(),
        },
    );
    archived.accepted = Some(
        AcceptanceRecord::new(
            None,
            Some(operation_id.clone()),
            Seq(2),
            CandidateChecks {
                commit_exists: true,
                lineage_ok: true,
                within_allowed_scope: true,
                branch_rules_ok: true,
                terminal_collected: true,
            },
        )
        .unwrap(),
    );
    assert!(
        matches!(archived.lineage.origin, CandidateOrigin::Archive { ref from } if from == &source.id)
    );
    assert_eq!(
        archived
            .accepted
            .as_ref()
            .and_then(|accepted| accepted.by_operation.clone()),
        Some(operation_id)
    );
    assert_ne!(
        identity_work_diff(&source.identity),
        identity_work_diff(&archived.identity)
    );

    let spec = Digest::of("spec");
    let source_surfaces = source.surfaces(spec);
    let archived_surfaces = archived.surfaces(spec);
    let target_subject = EvidenceSubject::Candidate(archived.id.clone());
    let mut review = evidence(
        "archive-review",
        EvidenceSubject::Candidate(source.id.clone()),
        BTreeMap::from([
            (
                Surface::WorkDiff,
                source_surfaces.surfaces[&Surface::WorkDiff],
            ),
            (Surface::Spec, spec),
        ]),
    );
    // Lineage evaluation substitutes the ancestor subject before checking surfaces.
    review.subject = target_subject.clone();
    let mut spec_only = review.clone();
    spec_only.id = EvidenceId::from("archive-spec-only");
    spec_only.required_surfaces = BTreeMap::from([(Surface::Spec, spec)]);

    let origin_variants = [
        CandidateOrigin::Archive {
            from: source.id.clone(),
        },
        CandidateOrigin::Resync {
            from: source.id.clone(),
            new_base: CommitId::from("base"),
        },
        CandidateOrigin::ConflictResolution {
            from: source.id.clone(),
            ship_candidate: ShipCandidateId::from("ship"),
        },
        CandidateOrigin::JobOutput(JobRef {
            job: JobId::from("alternate-stage"),
            attempt: 1,
        }),
    ];
    let personas = [Persona::Planner, Persona::Builder, Persona::Reviewer];
    for (origin_index, origin) in origin_variants.into_iter().enumerate() {
        let mut candidate = archived.clone();
        candidate.lineage.origin = origin;
        assert_eq!(candidate.id, archived.id);
        assert_eq!(candidate.surfaces(spec), archived_surfaces);
        for persona in personas.iter().copied() {
            review.origin.job = JobId::from(format!("stage-{origin_index}-{persona:?}"));
            spec_only.origin = review.origin.clone();
            review.provenance.persona = persona;
            spec_only.provenance.persona = persona;
            assert_eq!(
                evidence_applicability(&review, &target_subject, &candidate.surfaces(spec), &[],),
                Applicability::NotApplicable(NotApplicableReason::SurfaceChanged(
                    Surface::WorkDiff
                )),
                "origin={:?}, persona={persona:?}",
                candidate.lineage.origin
            );
            assert_eq!(
                evidence_applicability(&spec_only, &target_subject, &candidate.surfaces(spec), &[],),
                Applicability::Applicable,
                "origin={:?}, persona={persona:?}",
                candidate.lineage.origin
            );
        }
    }
}
