use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::process::Command;

use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::candidate::{
    AcceptanceRecord, Candidate, CandidateIdentity, CandidateOrigin, CandidateRefRecord, Lineage,
    Surface,
};
use thala_domain::decision::FinalApproval;
use thala_domain::digest::Digest;
use thala_domain::evidence::{
    evidence_applicability, Applicability, Evidence, EvidenceProducer, EvidenceSubject,
    EvidenceVerdict, NotApplicableReason, Provenance,
};
use thala_domain::facts::ClaimFacts;
use thala_domain::git_operation::{
    ArchiveReceipt, GitOperation, GitOperationKind, GitOperationResult,
};
use thala_domain::ids::{
    AcceptanceCriterionId, BranchName, BudgetId, BuildId, CandidateId, ClaimId, CommitId,
    EvidenceId, JobId, OperationId, RepoId, ReservationId, Seq, ShipCandidateId, StageId,
};
use thala_domain::job::JobRef;
use thala_domain::job::JobState;
use thala_domain::next_step::{CriterionVerdict, Derivation, Diagnostic, NextAction};
use thala_domain::persona::Persona;
use thala_domain::plan::{validate_plan, PlanValidation};
use thala_domain::ports::DeterministicFallback;
use thala_domain::ports::{GitHistoryPort, GitOperationPort};
use thala_domain::ship_candidate::{
    approval_applicability, ApprovalApplicability, ApprovalRenewalReason, MergeStrategy,
    ShipCandidate, TargetTip,
};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_domain::workflow::{BindingSource, ProducerInput, WorkflowKind};
use thala_git::fixture::RepoFixture;
use thala_testkit::builders::{assert_both_paths_with_git, ClaimFactsBuilder};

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

fn reset_fixture_to(fixture: &RepoFixture, commit: &CommitId) {
    reset_fixture_to_with_inherited_env(fixture, commit, &[]);
}

fn reset_fixture_to_with_inherited_env(
    fixture: &RepoFixture,
    commit: &CommitId,
    inherited_env: &[(&str, &OsStr)],
) {
    let (mut command, _empty_global_config) = isolated_fixture_git_command(fixture);
    command.args(["reset", "--hard"]).arg(commit.as_ref());
    for (key, value) in inherited_env {
        command.env(key, value);
    }
    // The test injects these values to prove this destructive operation
    // discards inherited Git routing state before it is spawned.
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
    let output = command
        .output()
        .expect("reset the isolated RepoFixture worktree");
    assert!(
        output.status.success(),
        "git reset failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn isolated_fixture_git_command(fixture: &RepoFixture) -> (Command, tempfile::NamedTempFile) {
    let empty_global_config =
        tempfile::NamedTempFile::new().expect("create an isolated empty git global config");
    let mut command = Command::new(&fixture.cli.git_bin);
    command
        .current_dir(&fixture.cli.repo_dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", empty_global_config.path())
        .env("HOME", &fixture.cli.repo_dir)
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
    (command, empty_global_config)
}

fn set_core_eol(fixture: &RepoFixture, value: &str) {
    let (mut command, _empty_global_config) = isolated_fixture_git_command(fixture);
    let output = command
        .args(["config", "--local", "core.eol", value])
        .output()
        .expect("set isolated fixture core.eol");
    assert!(
        output.status.success(),
        "git config core.eol failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn git_blob_at(fixture: &RepoFixture, commit: &CommitId, path: &str) -> Vec<u8> {
    let (mut command, _empty_global_config) = isolated_fixture_git_command(fixture);
    let object = format!("{}:{path}", commit.as_ref());
    let output = command
        .args(["cat-file", "blob", object.as_str()])
        .output()
        .expect("read fixture blob object");
    assert!(
        output.status.success(),
        "git cat-file failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn normalize_checkout_text(bytes: &[u8]) -> Vec<u8> {
    String::from_utf8(bytes.to_vec())
        .expect("fixture text checkout is UTF-8")
        .replace("\r\n", "\n")
        .into_bytes()
}

#[test]
fn c7_reset_ignores_inherited_worktree_and_index() {
    let fixture = RepoFixture::init(false);
    set_core_eol(&fixture, "crlf");
    let base = fixture.commit_file("tracked.txt", b"base\n", "reset base");
    fixture.commit_file("tracked.txt", b"later\n", "later commit");
    let outside = tempfile::tempdir().expect("create an external worktree directory");
    let outside_marker = outside.path().join("keep.txt");
    std::fs::write(&outside_marker, b"outside state\n").unwrap();
    let outside_index = outside.path().join("external.index");

    reset_fixture_to_with_inherited_env(
        &fixture,
        &base,
        &[
            ("GIT_WORK_TREE", outside.path().as_os_str()),
            ("GIT_INDEX_FILE", outside_index.as_os_str()),
        ],
    );

    assert_eq!(std::fs::read(&outside_marker).unwrap(), b"outside state\n");
    assert!(!outside.path().join("tracked.txt").exists());
    assert!(
        !outside_index.exists(),
        "the injected index path stays untouched"
    );
    assert_eq!(
        normalize_checkout_text(&std::fs::read(fixture.cli.repo_dir.join("tracked.txt")).unwrap()),
        b"base\n"
    );
    assert_eq!(git_blob_at(&fixture, &base, "tracked.txt"), b"base\n");
}

fn set_source_stage_variant(
    facts: &mut ClaimFacts,
    source_job: &JobRef,
    new_stage_id: StageId,
    new_persona: Persona,
) {
    let plan = facts.plan.as_mut().expect("fixture has an adopted plan");
    let old_stage_id = facts
        .jobs
        .iter()
        .find(|job| &job.r#ref == source_job)
        .expect("source job is present")
        .stage
        .clone();
    let old_name = old_stage_id.as_ref().to_owned();
    let new_name = new_stage_id.as_ref().to_owned();
    let stage = plan
        .stages
        .iter_mut()
        .find(|stage| stage.id == old_stage_id)
        .expect("source stage is present in the plan");
    stage.id = new_stage_id.clone();
    stage.persona = new_persona;
    let new_contract_digest = stage.contract_digest();

    let producer = facts
        .workflow
        .producers
        .iter_mut()
        .find(|producer| producer.name == old_name)
        .expect("source stage has a matching workflow producer");
    producer.name = new_name.clone();
    producer.persona = new_persona;
    for producer in &mut facts.workflow.producers {
        if let ProducerInput::CandidateOf(source) = &mut producer.input {
            if source == &old_name {
                *source = new_name.clone();
            }
        }
    }
    for binding in &mut facts.workflow.bindings {
        if let BindingSource::Producer(source) = &mut binding.from {
            if source == &old_name {
                *source = new_name.clone();
            }
        }
    }
    let workflow_identity = facts.workflow.identity();
    facts.claim.workflow = workflow_identity.clone();
    let plan = facts.plan.as_mut().unwrap();
    plan.workflow = workflow_identity;
    for job in facts.jobs.iter_mut().filter(|job| &job.r#ref == source_job) {
        job.stage = new_stage_id.clone();
        job.persona = new_persona;
        job.stage_contract_digest = new_contract_digest;
    }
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

fn source_history(
    autocrlf: bool,
    crlf_checkout: bool,
) -> (RepoFixture, CommitId, CommitId, CommitId, ShipCandidate) {
    let mut fixture = RepoFixture::init(autocrlf);
    if crlf_checkout {
        set_core_eol(&fixture, "crlf");
    }
    let base = fixture.commit_file(
        "src.txt",
        b"one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nten\n",
        "target T0",
    );
    let source = fixture.commit_file(
        "src.txt",
        b"one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nTEN\n",
        "candidate S0",
    );
    fixture.branch("candidate", &source);
    // Reset the checked-out target branch to T0 so the target advance is independent of S0.
    fixture.branch("main", &base);
    let t0_ship = execute_ship(
        &mut fixture,
        &ClaimId::from("c7-git-surfaces"),
        &source,
        &base,
        "D0",
        2,
    );
    let target_advance = fixture.commit_file(
        "src.txt",
        b"one\ntwo\nthree\nfour\nfive\nsix\nSEVEN\neight\nnine\nten\n",
        "non-conflicting target T1",
    );
    fixture.branch("target", &target_advance);
    (fixture, base, source, target_advance, t0_ship)
}

fn replace_placeholder_candidate(facts: &mut ClaimFacts, identity: CandidateIdentity) -> Candidate {
    let placeholder = facts.candidates.remove(0);
    let candidate = Candidate::new(
        facts.claim.id.clone(),
        identity,
        facts.spec.version,
        placeholder.lineage.clone(),
        placeholder.accepted.clone(),
    );
    let surfaces = candidate.surfaces(facts.spec.content_digest()).surfaces;
    for evidence in &mut facts.evidence {
        if evidence.subject == EvidenceSubject::Candidate(placeholder.id.clone()) {
            evidence.subject = EvidenceSubject::Candidate(candidate.id.clone());
            evidence.required_surfaces = if evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-2"))
            {
                BTreeMap::from([
                    (Surface::WorkDiff, surfaces[&Surface::WorkDiff]),
                    (Surface::Spec, surfaces[&Surface::Spec]),
                ])
            } else {
                surfaces.clone()
            };
        }
    }
    facts.candidates.push(candidate.clone());
    candidate
}

fn run_target_advance(autocrlf: bool, crlf_checkout: bool) -> (String, String, String, String) {
    let (mut fixture, t0, source, t1, d0) = source_history(autocrlf, crlf_checkout);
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
    let resync_result = fixture.cli.execute(&resync).unwrap();
    let GitOperationResult::Succeeded {
        resync: Some(receipt),
        ..
    } = &resync_result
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
    reset_fixture_to(&fixture, &receipt.commit);
    assert_eq!(
        normalize_checkout_text(&std::fs::read(fixture.cli.repo_dir.join("src.txt")).unwrap()),
        git_blob_at(&fixture, &receipt.commit, "src.txt"),
        "checkout text normalizes to the canonical Git blob contents"
    );
    assert_eq!(
        git_blob_at(&fixture, &receipt.commit, "src.txt"),
        b"one\ntwo\nthree\nfour\nfive\nsix\nSEVEN\neight\nnine\nTEN\n",
        "Git stores canonical LF bytes even when the checkout uses CRLF"
    );
    assert_eq!(
        fixture.cli.tree_of(&receipt.commit),
        Some(receipt.tree.clone())
    );
    // Reset checks out S1 for the byte comparison. Restore the target ref so the
    // following live-history derivation still observes T1 as the target tip.
    fixture.branch("main", &t1);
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
        receipt,
        &s0,
        &s1,
        &d0,
        &d1,
        &candidate_ref_operation,
        &candidate_ref_result,
        &resync,
        &resync_result,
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
    s0: &Candidate,
    s1: &Candidate,
    d0: &ShipCandidate,
    d1: &ShipCandidate,
    candidate_ref_operation: &GitOperation,
    candidate_ref_result: &GitOperationResult,
    resync_operation: &GitOperation,
    resync_result: &GitOperationResult,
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
    let s0 = replace_placeholder_candidate(&mut facts, s0.identity.clone());
    assert_eq!(s0.id, d0.source);
    // The two-path fixture keeps its historical builder acceptance. The testkit
    // bulk writer cannot persist a Resync result alongside an explicit child
    // candidate because it accepts supplied candidates before writing operations.
    // Exercise the real by_operation result through a separate pure derivation below.
    let s1_job = JobRef {
        job: JobId::from("job-resynced-candidate"),
        attempt: 1,
    };
    let mut s1 = s1.clone();
    s1.accepted = Some(
        AcceptanceRecord::new(
            Some(s1_job.clone()),
            None,
            Seq(112),
            facts.candidates[0]
                .accepted
                .as_ref()
                .unwrap()
                .checks
                .clone(),
        )
        .unwrap(),
    );
    let mut resynced_job = facts.jobs[0].clone();
    resynced_job.r#ref = s1_job;
    resynced_job.reservation = ReservationId::from("reservation-resynced-candidate");
    resynced_job.generation = 2;
    resynced_job.current = true;
    facts.jobs[0].current = false;
    facts.jobs.push(resynced_job);
    facts.candidates.push(s1.clone());
    // The two-path facts start from the post-resync state, using identity and touched paths from this RepoFixture receipt.
    facts
        .candidate_touched_paths
        .insert(s1.id.clone(), receipt.touched_paths.clone());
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
    facts.git_operations.push(GitOperation {
        result: Some(candidate_ref_result.clone()),
        ..candidate_ref_operation.clone()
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

    let derivation = assert_both_paths_with_git(&facts, &fixture.cli, &DeterministicFallback);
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
    assert_c7_rerun_target_inputs(&step, &s0, &s1, &d0, &d1);
    assert!(
        !ready_stages.contains("review"),
        "review evidence remains reusable across the unchanged WorkDiff"
    );

    // The pure derivation also consumes the real Resync receipt with by_operation
    // acceptance and no synthetic builder job. WP4's named store transition test
    // covers persistence; its bulk writer cannot combine this child with the
    // two-path fixture until it writes the operation result before candidate acceptance.
    let mut operation_facts = facts.clone();
    operation_facts
        .authorization
        .allowed_git_operations
        .insert(GitOperationKind::Resync);
    let operation_acceptance = AcceptanceRecord::new(
        None,
        Some(resync_operation.id.clone()),
        Seq(112),
        facts.candidates[0]
            .accepted
            .as_ref()
            .unwrap()
            .checks
            .clone(),
    )
    .unwrap();
    operation_facts
        .candidates
        .iter_mut()
        .find(|candidate| candidate.id == s1.id)
        .expect("two-path fixture has the expected S1 identity")
        .accepted = Some(operation_acceptance.clone());
    operation_facts
        .jobs
        .retain(|job| job.r#ref.job.as_ref() != "job-resynced-candidate");
    operation_facts.git_operations.push(GitOperation {
        result: Some(resync_result.clone()),
        ..resync_operation.clone()
    });
    let operation_derivation = thala_domain::next_step::derive_next_step(
        &operation_facts,
        &fixture.cli,
        &DeterministicFallback,
    );
    let Derivation::Continue(operation_step) = operation_derivation else {
        panic!("operation-accepted S1 remains open for the required gate reruns")
    };
    assert_eq!(
        operation_step.trace.reconciled.current_source,
        Some(s1.id.clone())
    );
    let operation_ready_stages = operation_step
        .actions()
        .iter()
        .filter_map(|action| match action {
            NextAction::ReadyJob(job) => Some(job.stage.as_ref().to_owned()),
            _ => None,
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(operation_ready_stages, ready_stages);
    assert_c7_rerun_target_inputs(&operation_step, &s0, &s1, &d0, &d1);
    assert!(!operation_ready_stages.contains("review"));
    assert!(matches!(
        (operation_acceptance.by_job.as_ref(), operation_acceptance.by_operation.as_ref()),
        (None, Some(operation)) if operation == &resync_operation.id
    ));
    assert_ne!(source_commit, &receipt.commit);
}

#[test]
fn c7_git_identity_target_advance_reruns_integration_only() {
    let autocrlf_false = run_target_advance(false, false);
    let autocrlf_true = run_target_advance(true, false);
    let core_eol_crlf = run_target_advance(false, true);
    assert_eq!(autocrlf_false, autocrlf_true);
    assert_eq!(autocrlf_false, core_eol_crlf);
    assert_eq!(
        autocrlf_false,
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
    let (mut fixture, t0, source, t1, _d0) = source_history(false, false);
    let claim = ClaimId::from("c7-git-surfaces");
    let s0_identity = fixture
        .cli
        .candidate_identity_of(&claim, &source, &t0)
        .unwrap();
    let mut facts = ClaimFactsBuilder::new("c7-git-surfaces")
        .accepted_candidate("placeholder", "T0")
        .queue_position(0, &[])
        .build();
    let claim = facts.claim.id.clone();
    facts.budgets.push(
        Budget::new(
            BudgetId::from("c7-git-surfaces-counterexample-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(claim.clone()),
            Units(100),
        )
        .unwrap(),
    );
    let s0 = replace_placeholder_candidate(&mut facts, s0_identity);

    let candidate_ref_operation = GitOperation {
        id: OperationId::from("counterexample-candidate-ref-S0"),
        claim: claim.clone(),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: Some(source.clone()),
        expected_target: Some(target(&t0)),
        strategy: None,
        expected_result: None,
        ship_candidate: None,
        requested_seq: Seq(5),
        result: None,
    };
    let candidate_ref_result = fixture.cli.execute(&candidate_ref_operation).unwrap();
    assert!(matches!(
        candidate_ref_result,
        GitOperationResult::Succeeded { .. }
    ));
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
    let operation_result = fixture.cli.execute(&operation).unwrap();
    let GitOperationResult::Succeeded {
        resync: Some(receipt),
        ..
    } = &operation_result
    else {
        panic!("first resync must succeed")
    };
    let resynced_identity = fixture
        .cli
        .candidate_identity_of(&claim, &receipt.commit, &t1)
        .unwrap();
    let resynced_ref = JobRef {
        job: JobId::from("job-resynced-candidate"),
        attempt: 1,
    };
    let resynced_candidate = Candidate::new(
        claim.clone(),
        resynced_identity,
        facts.spec.version,
        Lineage {
            parent: Some(s0.id.clone()),
            origin: CandidateOrigin::Resync {
                from: s0.id.clone(),
                new_base: t1.clone(),
            },
        },
        Some(
            AcceptanceRecord::new(
                Some(resynced_ref.clone()),
                None,
                Seq(110),
                s0.accepted.as_ref().unwrap().checks.clone(),
            )
            .unwrap(),
        ),
    );
    assert_eq!(
        resynced_candidate.lineage.parent.as_ref(),
        Some(&s0.id),
        "S1 remains a descendant of the original S0 candidate"
    );
    fixture.branch("target", &t1);
    fixture.branch("main", &receipt.commit);
    // RepoFixture::branch only moves a ref. Synchronize HEAD's index and worktree
    // to S1 before making the extra commit, so that it preserves S1's contents.
    reset_fixture_to(&fixture, &receipt.commit);
    assert_eq!(
        normalize_checkout_text(&std::fs::read(fixture.cli.repo_dir.join("src.txt")).unwrap()),
        b"one\ntwo\nthree\nfour\nfive\nsix\nSEVEN\neight\nnine\nTEN\n",
        "S1 retains both the target advance and S0's source change"
    );
    let extra_commit =
        fixture.commit_file("extra.txt", b"new work\n", "counterexample extra change");
    assert_eq!(
        fixture
            .cli
            .touched_paths(&extra_commit, &receipt.commit)
            .unwrap(),
        BTreeSet::from(["extra.txt".to_owned()]),
        "the extra commit adds only extra.txt on top of S1"
    );
    facts.candidates.push(resynced_candidate.clone());
    facts
        .candidate_touched_paths
        .insert(resynced_candidate.id.clone(), receipt.touched_paths.clone());
    let mut resynced_job = facts.jobs[0].clone();
    resynced_job.r#ref = resynced_ref;
    resynced_job.reservation = ReservationId::from("reservation-resynced-candidate");
    resynced_job.generation = 2;
    resynced_job.current = false;
    facts.jobs.push(resynced_job);
    let extra_identity = fixture
        .cli
        .candidate_identity_of(&claim, &extra_commit, &t1)
        .unwrap();
    let extra_ref = JobRef {
        job: JobId::from("job-extra-change"),
        attempt: 2,
    };
    let build_stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("build"))
        .unwrap()
        .clone();
    let mut extra_job = facts
        .jobs
        .iter()
        .find(|job| job.stage == build_stage.id)
        .unwrap()
        .clone();
    extra_job.r#ref = extra_ref.clone();
    extra_job.reservation = ReservationId::from("reservation-extra-change");
    extra_job.generation = 2;
    extra_job.current = true;
    for job in &mut facts.jobs {
        if job.stage == build_stage.id {
            job.current = false;
        }
    }
    facts.jobs.push(extra_job);
    let checks = s0.accepted.as_ref().unwrap().checks.clone();
    let extra = Candidate::new(
        claim.clone(),
        extra_identity,
        facts.spec.version,
        Lineage {
            parent: Some(resynced_candidate.id.clone()),
            origin: CandidateOrigin::JobOutput(extra_ref.clone()),
        },
        Some(AcceptanceRecord::new(Some(extra_ref.clone()), None, Seq(125), checks).unwrap()),
    );
    assert_eq!(
        extra.lineage.parent.as_ref(),
        Some(&resynced_candidate.id),
        "the extra candidate remains a descendant of S1"
    );
    assert_ne!(
        identity_work_diff(&resynced_candidate.identity),
        identity_work_diff(&extra.identity),
        "only the added patch changes WorkDiff between S1 and its descendant"
    );
    facts.candidates.push(extra.clone());
    facts.candidate_touched_paths.insert(
        extra.id.clone(),
        fixture.cli.touched_paths(&extra_commit, &t1).unwrap(),
    );
    facts.claim.target_branch = BranchName::from("target");
    facts.merge_queue.current_tip = t1.clone();
    let mut target_snapshot = match facts.snapshots[&SnapshotKind::GitTargetTip].body.clone() {
        SnapshotBody::GitTargetTip(target) => target,
        _ => unreachable!("the target snapshot has its matching body"),
    };
    target_snapshot.branch = BranchName::from("target");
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
    facts.observed_seq = Seq(140);
    facts.git_operations.extend([GitOperation {
        result: Some(candidate_ref_result),
        ..candidate_ref_operation.clone()
    }]);
    facts.candidate_refs.push(CandidateRefRecord {
        claim: claim.clone(),
        candidate: s0.id.clone(),
        ref_name: format!("refs/thala/candidates/{}/{}", claim, s0.id),
        created_by: candidate_ref_operation.id,
        recycled_by: None,
        retain_until_unix: None,
    });
    let surfaces = s0.surfaces(facts.spec.content_digest());
    let review = evidence(
        "review-before-extra-change",
        EvidenceSubject::Candidate(s0.id.clone()),
        BTreeMap::from([
            (Surface::WorkDiff, surfaces.surfaces[&Surface::WorkDiff]),
            (Surface::Spec, surfaces.surfaces[&Surface::Spec]),
        ]),
    );
    assert_ne!(
        identity_work_diff(&s0.identity),
        identity_work_diff(&extra.identity),
        "the extra patch must change candidate work identity"
    );
    let prior_approval = FinalApproval {
        work_diff: identity_work_diff(&s0.identity).clone(),
        spec_version: facts.spec.version,
        source_candidate: s0.id.clone(),
    };
    assert_eq!(
        approval_applicability(
            &prior_approval,
            &extra,
            std::slice::from_ref(&s0),
            facts.spec.version,
            Ok(()),
        ),
        ApprovalApplicability::NeedsRenewal(ApprovalRenewalReason::WorkDiffChanged)
    );
    facts.evidence.push(review.clone());
    let review_stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("review"))
        .unwrap()
        .clone();
    let mut review_job = facts.jobs[0].clone();
    review_job.r#ref = review.origin.clone();
    review_job.stage = review_stage.id.clone();
    review_job.persona = Persona::Reviewer;
    review_job.agent_model = review.provenance.agent_model.clone();
    review_job.stage_contract_digest = review_stage.contract_digest();
    review_job.state = JobState::Terminal { collected: true };
    facts.jobs.push(review_job);

    // First establish that the full S0→S1 lineage preserves AC-2 while WorkDiff
    // is unchanged. Then compare the descendant with the extra commit below.
    let mut before_extra_facts = facts.clone();
    before_extra_facts
        .candidates
        .retain(|candidate| candidate.id != extra.id);
    before_extra_facts.candidate_touched_paths.remove(&extra.id);
    before_extra_facts.jobs.retain(|job| job.r#ref != extra_ref);
    let original_builder_ref = s0.accepted.as_ref().unwrap().by_job.clone().unwrap();
    for job in &mut before_extra_facts.jobs {
        if job.r#ref == original_builder_ref {
            job.current = true;
        }
    }
    let before_extra =
        assert_both_paths_with_git(&before_extra_facts, &fixture.cli, &DeterministicFallback);
    let Derivation::Continue(before_extra_step) = before_extra else {
        panic!("resynced candidate remains open for integration work")
    };
    assert_eq!(
        before_extra_step.trace.reconciled.current_source.as_ref(),
        Some(&resynced_candidate.id)
    );
    assert!(matches!(
        before_extra_step
            .trace
            .criteria
            .iter()
            .find(|evaluation| evaluation.id == AcceptanceCriterionId::from("AC-2"))
            .unwrap()
            .verdict,
        CriterionVerdict::Satisfied { .. }
    ));
    assert!(!before_extra_step.actions().iter().any(
        |action| matches!(action, NextAction::ReadyJob(job) if job.stage == StageId::from("review"))
    ));

    let derivation = assert_both_paths_with_git(&facts, &fixture.cli, &DeterministicFallback);
    let Derivation::Continue(step) = derivation else {
        panic!("the descendant with an extra change remains open for review")
    };
    assert_eq!(
        step.trace.reconciled.current_source.as_ref(),
        Some(&extra.id),
        "the derived candidate is the current source whose WorkDiff changed"
    );
    assert!(step.trace.criteria.iter().any(|evaluation| {
        evaluation.id == AcceptanceCriterionId::from("AC-2")
            && matches!(evaluation.verdict, CriterionVerdict::Missing)
    }));
    assert!(step.diagnostics.iter().any(|diagnostic| {
        matches!(
            diagnostic,
            Diagnostic::NonApplicableEvidence { evidence, reason: NotApplicableReason::SurfaceChanged(Surface::WorkDiff) }
                if evidence == &review.id
        )
    }), "the old review is invalidated because the descendant changed WorkDiff");
    assert!(
        step.actions().iter().any(|action| {
            matches!(action, NextAction::ReadyJob(job) if job.stage == StageId::from("review"))
        }),
        "the candidate with the extra change is sent for review again: {:?}",
        step.actions()
    );
    assert_eq!(
        evidence_applicability(
            &review,
            &EvidenceSubject::Candidate(s0.id.clone()),
            &extra.surfaces(facts.spec.content_digest()),
            &[],
        ),
        Applicability::NotApplicable(NotApplicableReason::SurfaceChanged(Surface::WorkDiff))
    );
    // §9.4 says the retained-lineage review case as SubjectMismatch, but this
    // fixture observes SurfaceChanged(WorkDiff) after the descendant's patch changes.
    // The unrelated candidate below covers SubjectMismatch independently; WP9 should
    // align the spec wording to distinguish these two invalidation paths.
    let unrelated = candidate(
        &claim,
        CandidateIdentity::Git {
            tree: "unrelated-tree".into(),
            base: t1,
            work_diff: "unrelated-work-diff".into(),
        },
        None,
        CandidateOrigin::Imported,
    );
    assert_ne!(unrelated.id, s0.id);
    assert_eq!(
        evidence_applicability(
            &review,
            &EvidenceSubject::Candidate(unrelated.id.clone()),
            &unrelated.surfaces(facts.spec.content_digest()),
            &[],
        ),
        Applicability::NotApplicable(NotApplicableReason::SubjectMismatch),
        "an unrelated candidate remains a distinct SubjectMismatch case"
    );
}

fn identity_work_diff(identity: &CandidateIdentity) -> &thala_domain::ids::WorkDiffId {
    match identity {
        CandidateIdentity::Git { work_diff, .. } => work_diff,
        CandidateIdentity::Blob { .. } => panic!("fixture candidate is git based"),
    }
}

fn assert_c7_rerun_target_inputs(
    step: &thala_domain::next_step::NextStep,
    s0: &Candidate,
    s1: &Candidate,
    d0: &ShipCandidate,
    d1: &ShipCandidate,
) {
    let ready_jobs = step
        .actions()
        .iter()
        .filter_map(|action| match action {
            NextAction::ReadyJob(job) => Some(job),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(ready_jobs.len(), 2, "ready jobs: {ready_jobs:#?}");

    let unit = ready_jobs
        .iter()
        .find(|job| job.stage == StageId::from("unit-gate"))
        .expect("the unit gate reruns");
    assert_eq!(unit.input.candidate_input.as_ref(), Some(&s1.id));
    assert_eq!(unit.input.ship_candidate_input, None);
    assert_eq!(
        unit.input.expected_build,
        Some(BuildId::of_candidate(&s1.identity))
    );
    assert_ne!(unit.input.candidate_input.as_ref(), Some(&s0.id));

    let integration = ready_jobs
        .iter()
        .find(|job| job.stage == StageId::from("integration-gate"))
        .expect("the integration gate reruns");
    assert_eq!(
        integration.input.ship_candidate_input.as_ref(),
        Some(&d1.id)
    );
    assert_eq!(
        integration.input.expected_build,
        Some(BuildId::of_integration_tree(&d1.result_tree))
    );
    assert_ne!(
        integration.input.ship_candidate_input.as_ref(),
        Some(&d0.id),
        "integration evidence must rerun against D1, not the previous D0"
    );
}

#[test]
fn c1_1259_archive_surface_rerun_is_mechanical() {
    // §11 names c1_authority_evolution.rs, while WP8's §12 file allowlist names
    // only c7_git_surfaces.rs; WP9 must reconcile that placement. GitCli does not
    // implement Archive, so this fixture derives the receipt surfaces from a real
    // RepoFixture commit. The separate WP4 store test covers ArchiveReceipt
    // materialization and by_operation acceptance. This domain fixture uses the
    // source builder projection because the WP4 bulk writer cannot yet order an
    // Archive result after the source candidate-ref row.
    let fixture = RepoFixture::init(false);
    let base = fixture.commit_file("src/archive.rs", b"base\n", "archive target base");
    fixture.branch("archive-target", &base);
    let source_commit = fixture.commit_file("src/archive.rs", b"candidate\n", "source candidate");
    // Git patch-id ignores whitespace changes, so this commit changes the tree
    // while preserving the candidate WorkDiff surface.
    let archive_commit = fixture.commit_file(
        "src/archive.rs",
        b"candidate \n",
        "archive whitespace rewrite",
    );
    fixture.branch("candidate", &archive_commit);

    let mut facts = ClaimFactsBuilder::new("archive-surface")
        .accepted_candidate("placeholder", "T0")
        .queue_position(0, &[])
        .build();
    let claim = facts.claim.id.clone();
    facts.budgets.push(
        Budget::new(
            BudgetId::from("archive-surface-claim-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(claim.clone()),
            Units(100),
        )
        .unwrap(),
    );
    facts.claim.target_branch = BranchName::from("archive-target");
    facts.merge_queue.current_tip = base.clone();
    for source in facts.gate_sources.values_mut() {
        *source = base.clone();
    }
    let mut target_snapshot = facts
        .snapshots
        .get(&SnapshotKind::GitTargetTip)
        .expect("builder provides target snapshot")
        .clone();
    let SnapshotBody::GitTargetTip(target) = &mut target_snapshot.body else {
        panic!("target snapshot has a GitTargetTip body")
    };
    target.branch = BranchName::from("archive-target");
    target.commit = base.clone();
    facts.snapshots.insert(
        SnapshotKind::GitTargetTip,
        Snapshot::new(
            SnapshotKind::GitTargetTip,
            target_snapshot.observed_seq,
            target_snapshot.body,
        )
        .unwrap(),
    );
    facts.observed_seq = Seq(130);

    let source_identity = fixture
        .cli
        .candidate_identity_of(&claim, &source_commit, &base)
        .unwrap();
    let source = replace_placeholder_candidate(&mut facts, source_identity);
    let archive_identity = fixture
        .cli
        .candidate_identity_of(&claim, &archive_commit, &base)
        .unwrap();
    let CandidateIdentity::Git {
        tree, work_diff, ..
    } = &archive_identity
    else {
        panic!("RepoFixture archive candidate has a Git identity")
    };
    let touched_paths = fixture
        .cli
        .touched_paths(&archive_commit, &source_commit)
        .unwrap();
    assert_eq!(touched_paths, BTreeSet::from(["src/archive.rs".to_owned()]));
    let receipt = ArchiveReceipt {
        commit: archive_commit.clone(),
        tree: tree.clone(),
        work_diff: work_diff.clone(),
        touched_paths: touched_paths.clone(),
    };
    assert_eq!(receipt.commit, archive_commit);
    assert_eq!(
        fixture.cli.parents(&receipt.commit),
        Some(vec![source_commit.clone()]),
        "the archive commit is a real child of the source commit"
    );
    let CandidateIdentity::Git {
        tree: source_tree, ..
    } = &source.identity
    else {
        panic!("RepoFixture source candidate has a Git identity")
    };
    assert_ne!(&receipt.tree, source_tree);
    assert_eq!(
        &receipt.work_diff,
        identity_work_diff(&source.identity),
        "Archive changes the tree while leaving WorkDiff unchanged"
    );
    let source_builder = match &source.lineage.origin {
        CandidateOrigin::JobOutput(job) => job.clone(),
        _ => panic!("source candidate comes from its builder job"),
    };
    let archive_candidate = Candidate::new(
        claim.clone(),
        CandidateIdentity::Git {
            tree: receipt.tree.clone(),
            base: base.clone(),
            work_diff: receipt.work_diff.clone(),
        },
        facts.spec.version,
        Lineage {
            parent: Some(source.id.clone()),
            origin: CandidateOrigin::Archive {
                from: source.id.clone(),
            },
        },
        // This candidate is a domain-only lineage fixture. ArchiveReceipt storage
        // and by_operation acceptance are covered by the WP4 store transition test.
        Some(
            AcceptanceRecord::new(
                Some(source_builder.clone()),
                None,
                Seq(121),
                source.accepted.as_ref().unwrap().checks.clone(),
            )
            .unwrap(),
        ),
    );
    facts
        .candidate_touched_paths
        .insert(archive_candidate.id.clone(), receipt.touched_paths.clone());
    facts.candidates.push(archive_candidate.clone());
    let authority_digest =
        thala_domain::claim::Claim::authority_digest(&facts.spec, &facts.authorization);

    // `assert_both_paths_with_git` exercises lineage applicability for this surface fixture;
    // it does not stand in for WP4's ArchiveReceipt store transition test.
    let derivation = assert_both_paths_with_git(&facts, &fixture.cli, &DeterministicFallback);
    let Derivation::Continue(step) = &derivation else {
        panic!("Archive child with changed WorkDiff remains open for review")
    };
    assert_eq!(
        step.trace.reconciled.current_source.as_ref(),
        Some(&archive_candidate.id),
        "the Archive-derived candidate is current source"
    );
    assert!(matches!(
        &archive_candidate.lineage.origin,
        CandidateOrigin::Archive { from } if from == &source.id
    ));
    assert!(step.trace.criteria.iter().any(|evaluation| {
        evaluation.id == AcceptanceCriterionId::from("AC-2")
            && matches!(evaluation.verdict, CriterionVerdict::Satisfied { .. })
    }));
    assert!(!step.diagnostics.iter().any(|diagnostic| {
        matches!(
            diagnostic,
            Diagnostic::NonApplicableEvidence {
                reason: NotApplicableReason::SurfaceChanged(Surface::WorkDiff),
                ..
            }
        )
    }));
    assert!(!step.actions().iter().any(|action| {
        matches!(action, NextAction::ReadyJob(job) if job.stage == StageId::from("review"))
    }));

    let variants = [
        CandidateOrigin::Archive {
            from: source.id.clone(),
        },
        CandidateOrigin::Resync {
            from: source.id.clone(),
            new_base: base.clone(),
        },
        CandidateOrigin::ConflictResolution {
            from: source.id.clone(),
            ship_candidate: ShipCandidateId::from("archive-origin-variant"),
        },
        CandidateOrigin::JobOutput(source_builder.clone()),
    ];
    let manual_facts = facts.clone();
    for origin in variants {
        let mut variant_facts = manual_facts.clone();
        {
            let candidate = variant_facts
                .candidates
                .iter_mut()
                .find(|candidate| candidate.id == archive_candidate.id)
                .unwrap();
            candidate.lineage.origin = origin;
        }
        let variant =
            assert_both_paths_with_git(&variant_facts, &fixture.cli, &DeterministicFallback);
        let Derivation::Continue(variant_step) = variant else {
            panic!("candidate-origin variation preserves the open derivation")
        };
        assert_eq!(
            variant_step.trace.reconciled.current_source,
            step.trace.reconciled.current_source
        );
        assert_eq!(variant_step.trace.criteria, step.trace.criteria);
        assert_eq!(variant_step.actions(), step.actions());
        assert_eq!(
            thala_domain::claim::Claim::authority_digest(
                &variant_facts.spec,
                &variant_facts.authorization,
            ),
            authority_digest,
            "archive lineage origin does not change authority digest"
        );
    }

    let original_source_job = manual_facts
        .jobs
        .iter()
        .find(|job| job.r#ref == source_builder)
        .unwrap();
    let mut source_stage_variant = manual_facts.clone();
    set_source_stage_variant(
        &mut source_stage_variant,
        &source_builder,
        StageId::from("archive-source-build"),
        Persona::Builder,
    );
    let changed_stage_job = source_stage_variant
        .jobs
        .iter()
        .find(|job| job.r#ref == source_builder)
        .unwrap();
    assert_ne!(changed_stage_job.stage, original_source_job.stage);
    assert_ne!(
        changed_stage_job.stage_contract_digest,
        original_source_job.stage_contract_digest
    );
    assert!(source_stage_variant.workflow.validate().is_ok());
    assert!(matches!(
        validate_plan(
            source_stage_variant.plan.as_ref().unwrap(),
            &source_stage_variant.spec,
            &source_stage_variant.workflow,
        ),
        PlanValidation::Valid | PlanValidation::ValidLowConfidence { .. }
    ));
    let stage_variant =
        assert_both_paths_with_git(&source_stage_variant, &fixture.cli, &DeterministicFallback);
    let Derivation::Continue(stage_variant_step) = stage_variant else {
        panic!("renaming a valid source stage preserves the open derivation")
    };
    assert_eq!(stage_variant_step.trace.criteria, step.trace.criteria);
    assert_eq!(stage_variant_step.actions(), step.actions());
    assert_eq!(
        thala_domain::claim::Claim::authority_digest(
            &source_stage_variant.spec,
            &source_stage_variant.authorization,
        ),
        authority_digest
    );

    let mut source_persona_variant = manual_facts.clone();
    set_source_stage_variant(
        &mut source_persona_variant,
        &source_builder,
        original_source_job.stage.clone(),
        Persona::Planner,
    );
    let changed_persona_job = source_persona_variant
        .jobs
        .iter()
        .find(|job| job.r#ref == source_builder)
        .unwrap();
    assert_ne!(changed_persona_job.persona, original_source_job.persona);
    assert!(source_persona_variant.workflow.validate().is_ok());
    assert!(matches!(
        validate_plan(
            source_persona_variant.plan.as_ref().unwrap(),
            &source_persona_variant.spec,
            &source_persona_variant.workflow,
        ),
        PlanValidation::Valid | PlanValidation::ValidLowConfidence { .. }
    ));
    let persona_variant = assert_both_paths_with_git(
        &source_persona_variant,
        &fixture.cli,
        &DeterministicFallback,
    );
    let Derivation::Continue(persona_variant_step) = persona_variant else {
        panic!("a valid source-persona variation preserves the open derivation")
    };
    assert_eq!(persona_variant_step.trace.criteria, step.trace.criteria);
    assert_eq!(persona_variant_step.actions(), step.actions());
    assert_eq!(
        thala_domain::claim::Claim::authority_digest(
            &source_persona_variant.spec,
            &source_persona_variant.authorization,
        ),
        authority_digest
    );
}
