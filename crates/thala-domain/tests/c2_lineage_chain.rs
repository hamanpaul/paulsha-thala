#[allow(dead_code)]
mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::{continue_step, ensure_claim_budget};
use proptest::prelude::*;
use thala_domain::candidate::{
    AcceptanceRecord, Candidate, CandidateIdentity, CandidateOrigin, CandidateRefRecord, Lineage,
    Surface,
};
use thala_domain::decision::{Decision, DecisionKind, FinalApproval};
use thala_domain::digest::Digest;
use thala_domain::evidence::{
    evidence_applicability, Applicability, Evidence, EvidenceProducer, EvidenceSubject,
    EvidenceVerdict, NotApplicableReason, Provenance,
};
use thala_domain::facts::ClaimFacts;
use thala_domain::gate::{Gate, GateIdentity};
use thala_domain::git_operation::{
    ExpectedResult, GitOperation, GitOperationKind, GitOperationResult, ResyncReceipt,
};
use thala_domain::ids::{
    AcceptanceCriterionId, CandidateId, CommitId, DecisionId, EvidenceId, GateId, GateRevision,
    JobId, OperationId, ReservationId, Seq, StageId, TreeId,
};
use thala_domain::job::{
    FailureClass, InputManifest, Job, JobOutcome, JobRef, JobResult, JobResultBinding, JobState,
    RuntimeEnvelope, Shell,
};
use thala_domain::next_step::{
    BlockedReason, CriterionVerdict, DefinitionProblem, GitOperationIntent, NextAction,
    ProduceReason,
};
use thala_domain::persona::Persona;
use thala_domain::plan::{AcceptanceProducer, GatePin, StageInput, StageOutput};
use thala_domain::ports::{DeterministicFallback, GitHistoryPort};
use thala_domain::ship_candidate::{
    approval_applicability, ApprovalApplicability, MergeStrategy, ShipCandidate, TargetTip,
};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_domain::spec::{AcceptanceCriterion, VerificationKind};
use thala_testkit::builders::{
    admit_with_store_decision_rows, assert_both_paths, assert_both_paths_with_git, builder_model,
    reviewer_model, ClaimFactsBuilder,
};
use thala_testkit::git_sim::SimGit;
use thala_testkit::strategies::arb_provenance;
fn development_facts() -> ClaimFacts {
    ClaimFactsBuilder::development_m2()
        .accepted_candidate("c2-s0-tree", "T0")
        .build()
}

fn simgit_with_source(facts: &ClaimFacts) -> (SimGit, CommitId) {
    let t0 = CommitId::from("T0");
    let mut git = SimGit::new();
    git.seed_branch_history(
        &facts.claim.repo,
        &facts.claim.target_branch,
        std::slice::from_ref(&t0),
    );
    let source = &facts.candidates[0];
    let CandidateIdentity::Git {
        tree,
        base,
        work_diff,
    } = &source.identity
    else {
        unreachable!("WP6 development candidate is Git-backed")
    };
    assert_eq!(base, &t0);
    let commit =
        git.commit_with_work_diff(std::slice::from_ref(&t0), tree.clone(), work_diff.clone());
    (git, commit)
}

fn advance_facts_and_git(facts: &mut ClaimFacts, git: &mut SimGit, tree: &str) -> CommitId {
    let tip = git.advance(&facts.claim.repo, &facts.claim.target_branch, tree);
    facts.merge_queue.current_tip = tip.clone();
    let previous = facts
        .snapshots
        .get(&SnapshotKind::GitTargetTip)
        .expect("development fixture has a target snapshot");
    let observed_seq = previous.observed_seq;
    let mut target = match previous.body.clone() {
        SnapshotBody::GitTargetTip(target) => target,
        _ => unreachable!("GitTargetTip snapshot carries its matching body"),
    };
    target.commit = tip.clone();
    facts.snapshots.insert(
        SnapshotKind::GitTargetTip,
        Snapshot::new(
            SnapshotKind::GitTargetTip,
            observed_seq,
            SnapshotBody::GitTargetTip(target),
        )
        .expect("advanced target snapshot is valid"),
    );
    tip
}

fn resync_enabled(mut facts: ClaimFacts) -> ClaimFacts {
    facts
        .authorization
        .allowed_git_operations
        .insert(GitOperationKind::Resync);
    facts
}

/// WP5 fixture_writer creates a successful Resync child from its operation receipt. Keep the
/// child out of the input rows so the testkit does not accept the same child before that write.
/// The returned two-path derivation still uses the store-created, operation-accepted child.
fn assert_resync_both_paths(
    facts: &ClaimFacts,
    git: &SimGit,
) -> thala_domain::next_step::Derivation {
    let mut fixture = facts.clone();
    let generated = fixture
        .candidates
        .iter()
        .filter(|candidate| {
            candidate
                .accepted
                .as_ref()
                .and_then(|acceptance| acceptance.by_operation.as_ref())
                .is_some_and(|operation_id| {
                    fixture.git_operations.iter().any(|operation| {
                        &operation.id == operation_id
                            && operation.kind == GitOperationKind::Resync
                            && matches!(
                                operation.result.as_ref(),
                                Some(GitOperationResult::Succeeded {
                                    resync: Some(_),
                                    ..
                                })
                            )
                    })
                })
        })
        .map(|candidate| candidate.id.clone())
        .collect::<BTreeSet<_>>();
    fixture
        .candidates
        .retain(|candidate| !generated.contains(&candidate.id));
    assert_both_paths_with_git(&fixture, git, &DeterministicFallback)
}

fn add_source_candidate_ref(facts: &mut ClaimFacts, source_commit: &CommitId) {
    let source = &facts.candidates[0];
    let candidate = source.id.clone();
    let CandidateIdentity::Git { tree, .. } = &source.identity else {
        panic!("source candidate is Git")
    };
    let operation_id = OperationId::from("c2-source-candidate-ref");
    facts.git_operations.push(GitOperation {
        id: operation_id.clone(),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: Some(source_commit.clone()),
        expected_target: None,
        strategy: None,
        expected_result: Some(ExpectedResult::ResultTree(tree.clone())),
        ship_candidate: None,
        candidate: Some(candidate.clone()),
        child_candidate: None,
        requested_seq: Seq(facts.observed_seq.0 + 1),
        result: Some(GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: None,
            archive: None,
            completed_seq: Seq(facts.observed_seq.0 + 2),
        }),
    });
    facts.candidate_refs.push(CandidateRefRecord {
        claim: facts.claim.id.clone(),
        candidate: candidate.clone(),
        ref_name: format!("refs/thala/candidates/{}/{}", facts.claim.id, candidate),
        created_by: operation_id,
        recycled_by: None,
        retain_until_unix: None,
    });
}

fn add_resync_result(
    facts: &mut ClaimFacts,
    git: &mut SimGit,
    source_commit: &CommitId,
    new_base: &CommitId,
    suffix: &str,
) -> CandidateId {
    let parent = facts.candidates[0].clone();
    let CandidateIdentity::Git { work_diff, .. } = &parent.identity else {
        unreachable!("Resync parent is Git-backed")
    };
    let tree = TreeId::from(format!("c2-resync-tree-{suffix}"));
    let commit = git.commit_with_work_diff(
        std::slice::from_ref(new_base),
        tree.clone(),
        work_diff.clone(),
    );
    let touched = BTreeSet::from(["src/resynced.rs".to_owned()]);
    git.set_changed_paths(new_base, &commit, touched.clone());
    let operation_id = OperationId::from(format!("c2-resync-operation-{suffix}"));
    let completed_seq = Seq(facts.observed_seq.0 + 10);
    let receipt = ResyncReceipt {
        commit,
        tree: tree.clone(),
        work_diff: work_diff.clone(),
        touched_paths: touched.clone(),
    };
    let operation = GitOperation {
        id: operation_id.clone(),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::Resync,
        expected_source: Some(source_commit.clone()),
        expected_target: Some(TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: new_base.clone(),
        }),
        strategy: None,
        expected_result: None,
        ship_candidate: None,
        candidate: None,
        child_candidate: None,
        requested_seq: Seq(facts.observed_seq.0 + 9),
        result: Some(GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: Some(receipt),
            archive: None,
            completed_seq,
        }),
    };
    let acceptance = AcceptanceRecord::new(
        None,
        Some(operation_id.clone()),
        completed_seq,
        parent
            .accepted
            .as_ref()
            .expect("source accepted")
            .checks
            .clone(),
    )
    .expect("Resync acceptance has exactly one operation source");
    let child = Candidate::new(
        facts.claim.id.clone(),
        CandidateIdentity::Git {
            tree,
            base: new_base.clone(),
            work_diff: work_diff.clone(),
        },
        parent.spec_version,
        Lineage {
            parent: Some(parent.id.clone()),
            origin: CandidateOrigin::Resync {
                from: parent.id.clone(),
                new_base: new_base.clone(),
            },
        },
        Some(acceptance),
    );
    let child_id = child.id.clone();
    facts.candidates.push(child);
    facts
        .candidate_touched_paths
        .insert(child_id.clone(), touched);
    facts.git_operations.push(operation);
    child_id
}

fn add_gate(
    facts: &mut ClaimFacts,
    id: &str,
    surfaces: BTreeSet<Surface>,
    paths: BTreeSet<String>,
) -> GateIdentity {
    let gate = Gate {
        id: GateId::from(id),
        revision: GateRevision(1),
        how_to_execute: format!("run {id}"),
        required_environment: String::new(),
        evidence_surfaces: surfaces,
        ship_required: false,
        implementation_paths: paths,
    };
    let identity = gate.identity();
    facts
        .gate_sources
        .insert(identity, facts.merge_queue.current_tip.clone());
    facts.gates.push(gate);
    facts
        .gates
        .sort_by(|left, right| (&left.id, left.revision).cmp(&(&right.id, right.revision)));
    identity
}

fn add_spec_only_lint(facts: &mut ClaimFacts, with_base: bool) -> GateIdentity {
    let mut surfaces = BTreeSet::from([Surface::Spec]);
    if with_base {
        surfaces.insert(Surface::Base);
    }
    let identity = add_gate(facts, "lint", surfaces.clone(), BTreeSet::new());
    let criterion = AcceptanceCriterionId::from("AC-lint");
    facts.spec.acceptance_criteria.push(AcceptanceCriterion {
        id: criterion.clone(),
        statement: "lint gate passes".to_owned(),
        verification: VerificationKind::MachineGate {
            gate: GateId::from("lint"),
        },
        gherkin: Vec::new(),
    });
    let plan = facts.plan.as_mut().expect("development fixture has a plan");
    plan.gate_pins.push(GatePin {
        gate: GateId::from("lint"),
        revision: GateRevision(1),
    });
    plan.gate_pins
        .sort_by(|left, right| left.gate.cmp(&right.gate));
    let mut lint_stage = plan
        .stages
        .iter_mut()
        .find(|stage| stage.id == StageId::from("unit-gate"))
        .expect("development fixture has a unit gate stage")
        .clone();
    lint_stage.id = StageId::from("lint-gate");
    lint_stage.outputs = vec![StageOutput::Evidence {
        gate: GateId::from("lint"),
    }];
    plan.stages.push(lint_stage);
    plan.acceptance_mapping.insert(
        criterion.clone(),
        AcceptanceProducer::Stage(StageId::from("lint-gate")),
    );
    let spec_digest = facts.spec.content_digest();
    for evidence in &mut facts.evidence {
        if let Some(spec_surface) = evidence.required_surfaces.get_mut(&Surface::Spec) {
            *spec_surface = spec_digest;
        }
    }
    let candidate = &facts.candidates[0];
    let mut required_surfaces = BTreeMap::from([(Surface::Spec, spec_digest)]);
    if with_base {
        required_surfaces.insert(Surface::Base, Digest::of("T0"));
    }
    facts.evidence.push(Evidence {
        id: EvidenceId::from("c2-lint-evidence-s0"),
        claim: facts.claim.id.clone(),
        subject: EvidenceSubject::Candidate(candidate.id.clone()),
        producer: EvidenceProducer::Gate { identity },
        criteria: BTreeSet::from([criterion]),
        required_surfaces,
        verdict: EvidenceVerdict::Pass,
        origin: JobRef {
            job: JobId::from("c2-lint-origin"),
            attempt: 1,
        },
        provenance: Provenance {
            agent_model: reviewer_model(),
            persona: Persona::Reviewer,
            workflow_kind: facts.workflow.kind,
            candidate_origin: None,
        },
        freshness: None,
        accepted: true,
    });
    identity
}

fn make_review_evidence_base_independent(facts: &mut ClaimFacts) {
    for evidence in &mut facts.evidence {
        if evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-2"))
        {
            evidence.required_surfaces.remove(&Surface::Base);
        }
    }
}

fn c2_resynced_fixture(
    add_lint: bool,
    lint_with_base: bool,
    suffix: &str,
) -> (ClaimFacts, SimGit, CandidateId) {
    let mut facts = resync_enabled(development_facts());
    make_review_evidence_base_independent(&mut facts);
    let source_id = facts.candidates[0].id.clone();
    facts
        .candidate_touched_paths
        .insert(source_id, BTreeSet::from(["src/app.rs".to_owned()]));
    if add_lint {
        add_spec_only_lint(&mut facts, lint_with_base);
    }
    let (mut git, source_commit) = simgit_with_source(&facts);
    add_source_candidate_ref(&mut facts, &source_commit);
    let target = advance_facts_and_git(&mut facts, &mut git, "c2-target-t1");
    let child = add_resync_result(&mut facts, &mut git, &source_commit, &target, suffix);
    ensure_claim_budget(&mut facts);
    (facts, git, child)
}

#[test]
fn c2_1311_target_advance_reruns_only_base_gates() {
    let mut facts = resync_enabled(development_facts());
    make_review_evidence_base_independent(&mut facts);
    facts.candidate_touched_paths.insert(
        facts.candidates[0].id.clone(),
        BTreeSet::from(["src/app.rs".into()]),
    );
    let (mut git, source_commit) = simgit_with_source(&facts);
    add_source_candidate_ref(&mut facts, &source_commit);
    let t1 = advance_facts_and_git(&mut facts, &mut git, "c2-target-t1");
    let before = assert_both_paths_with_git(&facts, &git, &DeterministicFallback);
    let step = continue_step(&before);
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::GitOperation(GitOperationIntent::Resync { source, source_commit: actual, new_base })
            if source == &facts.candidates[0].id && actual == &source_commit && new_base.commit == t1
    )));

    let resynced_id = add_resync_result(&mut facts, &mut git, &source_commit, &t1, "1311");
    let after = assert_resync_both_paths(&facts, &git);
    let step = continue_step(&after);
    assert!(step.trace.producers.iter().any(|producer| matches!(
        producer,
        thala_domain::next_step::Producer::Stage {
            stage,
            input: StageInput::CurrentCandidate,
            reason: ProduceReason::Resync { from, to },
        } if stage == &StageId::from("unit-gate")
            && from == &facts.candidates[0].id
            && to == &resynced_id
    )));
    assert!(!step.trace.producers.iter().any(|producer| matches!(
        producer,
        thala_domain::next_step::Producer::Stage { stage, .. }
            if stage == &StageId::from("review") || stage == &StageId::from("build")
    )));
    assert!(facts.candidates[0]
        .accepted
        .as_ref()
        .unwrap()
        .by_job
        .is_some());
    assert!(facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == resynced_id)
        .unwrap()
        .accepted
        .as_ref()
        .unwrap()
        .by_operation
        .is_some());

    let mut conflict_facts = resync_enabled(development_facts());
    make_review_evidence_base_independent(&mut conflict_facts);
    let (mut conflict_git, conflict_source) = simgit_with_source(&conflict_facts);
    add_source_candidate_ref(&mut conflict_facts, &conflict_source);
    advance_facts_and_git(&mut conflict_facts, &mut conflict_git, "c2-target-conflict");
    conflict_git.set_conflicts(
        &conflict_source,
        vec![thala_domain::ship_candidate::ConflictHunk {
            file: "src/app.rs".into(),
            start: 1,
            end: 2,
        }],
    );
    let conflict_derivation =
        assert_both_paths_with_git(&conflict_facts, &conflict_git, &DeterministicFallback);
    let conflict_step = continue_step(&conflict_derivation);
    assert!(!conflict_step.actions().iter().any(|action| matches!(
        action,
        NextAction::GitOperation(GitOperationIntent::Resync { .. })
    )));
    assert!(
        conflict_step.actions().iter().any(|action| matches!(
            action,
            NextAction::GitOperation(GitOperationIntent::FormShipCandidate { .. })
        )),
        "conflicting target advance follows the P4 path: {conflict_step:?}"
    );

    // This control proves the successful fixture above did not hide Base-sensitive review
    // evidence by removing its Base surface: retaining Base makes the review stale and dispatchable.
    let mut base_sensitive = resync_enabled(development_facts());
    let (mut base_git, base_source) = simgit_with_source(&base_sensitive);
    add_source_candidate_ref(&mut base_sensitive, &base_source);
    let base_tip =
        advance_facts_and_git(&mut base_sensitive, &mut base_git, "c2-target-review-base");
    add_resync_result(
        &mut base_sensitive,
        &mut base_git,
        &base_source,
        &base_tip,
        "review-base-counter",
    );
    let base_derivation = assert_resync_both_paths(&base_sensitive, &base_git);
    let base_step = continue_step(&base_derivation);
    assert!(base_step.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-2")
            && matches!(criterion.verdict, CriterionVerdict::Missing)
    }));
    assert!(base_step.trace.producers.iter().any(|producer| matches!(
        producer,
        thala_domain::next_step::Producer::Stage { stage, .. }
            if stage == &StageId::from("review")
    )));
}

#[test]
fn c2_1311_spec_only_gate_not_rerun_after_resync() {
    let (facts, git, child) = c2_resynced_fixture(true, false, "spec-only");
    let derivation = assert_resync_both_paths(&facts, &git);
    let step = continue_step(&derivation);
    assert!(step.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-lint")
            && matches!(criterion.verdict, CriterionVerdict::Satisfied { .. })
    }));
    assert!(!step.trace.producers.iter().any(|producer| matches!(
        producer,
        thala_domain::next_step::Producer::Stage { stage, .. }
            if stage == &StageId::from("lint-gate")
    )));

    let (counter, counter_git, _) = c2_resynced_fixture(true, true, "spec-and-base");
    let counter_derivation = assert_resync_both_paths(&counter, &counter_git);
    let counter_step = continue_step(&counter_derivation);
    assert!(counter_step.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-lint")
            && matches!(criterion.verdict, CriterionVerdict::Missing)
    }));
    assert!(counter_step.trace.producers.iter().any(|producer| matches!(
        producer,
        thala_domain::next_step::Producer::Stage { stage, .. }
            if stage == &StageId::from("lint-gate")
    )));
    assert!(facts
        .candidates
        .iter()
        .any(|candidate| candidate.id == child));
}

#[test]
fn c2_1336_verify_on_resync_candidate_is_dispatchable() {
    let (facts, git, child_id) = c2_resynced_fixture(false, false, "1336");
    let derivation = assert_resync_both_paths(&facts, &git);
    let step = continue_step(&derivation);
    let ready = step.actions().iter().find_map(|action| match action {
        NextAction::ReadyJob(job) if job.stage == StageId::from("unit-gate") => Some(job),
        _ => None,
    });
    let ready = ready.unwrap_or_else(|| {
        panic!("base-sensitive verify stage is dispatchable after Resync: {step:?}")
    });
    let child = facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == child_id)
        .unwrap();
    assert_eq!(ready.input.candidate_input, Some(child_id.clone()));
    assert_eq!(
        ready.input.expected_build,
        Some(thala_domain::ids::BuildId::of_candidate(&child.identity))
    );
    assert!(!step.actions().iter().any(|action| matches!(
        action,
        NextAction::Blocked {
            reason: thala_domain::next_step::BlockedReason::AuthorizationInsufficient(
                GitOperationKind::Resync
            )
        }
    )));
}

#[test]
fn m2_adv_08_resync_child_candidate_ref_uses_simgit_commit() {
    let (mut facts, git, child_id) = c2_resynced_fixture(false, false, "adv08-ref");
    facts
        .plan
        .as_mut()
        .unwrap()
        .required_closing_operations
        .insert(GitOperationKind::CreateCandidateRef);
    facts
        .authorization
        .allowed_git_operations
        .insert(GitOperationKind::CreateCandidateRef);
    let child = facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == child_id)
        .unwrap();
    let expected_commit = git
        .commit_of_candidate(&child.identity)
        .expect("SimGit records the accepted Resync child commit");

    let derivation = assert_resync_both_paths(&facts, &git);
    let step = continue_step(&derivation);
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::GitOperation(GitOperationIntent::CreateCandidateRef {
            candidate,
            source_commit,
        }) if candidate == &child_id && source_commit == &expected_commit
    )));
}

#[test]
fn c2_1345_repair_base_is_resync_candidate() {
    let (facts, git, child_id) = c2_1345_failed_resync_facts();
    let derivation = assert_both_paths_with_git(&facts, &git, &DeterministicFallback);
    let step = continue_step(&derivation);
    assert!(step.trace.producers.iter().any(|producer| matches!(
        producer,
        thala_domain::next_step::Producer::Stage {
            stage,
            input: StageInput::CurrentCandidate,
            reason: ProduceReason::SemanticRepair { .. },
        } if stage == &StageId::from("build")
    )));
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::ReadyJob(job)
            if job.stage == StageId::from("build")
                && job.input.candidate_input == Some(child_id.clone())
    )));
}

fn c2_1345_failed_resync_facts() -> (ClaimFacts, SimGit, CandidateId) {
    let (mut facts, git, child_id) = c2_resynced_fixture(false, false, "1345");
    add_unit_gate_evidence(
        &mut facts,
        &child_id,
        "c2-unit-fail-s1",
        EvidenceVerdict::Fail {
            findings: vec![thala_domain::evidence::Finding {
                id: "unit-failed".to_owned(),
                disposition: thala_domain::evidence::FindingDisposition::Repair,
            }],
        },
        true,
    );
    add_failed_builder_attempt(&mut facts, &child_id);
    (facts, git, child_id)
}

fn add_failed_builder_attempt(facts: &mut ClaimFacts, candidate_id: &CandidateId) {
    let candidate = facts
        .candidates
        .iter()
        .find(|candidate| &candidate.id == candidate_id)
        .expect("builder attempt targets the Resync candidate");
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("build"))
        .unwrap()
        .clone();
    let job_ref = JobRef {
        job: JobId::from("c2-1345-builder-failed-attempt"),
        attempt: 1,
    };
    let runtime = RuntimeEnvelope {
        runtime_instance_id: "c2-1345-builder-runtime".into(),
        pid: 645,
        process_start_time: 646,
        process_group_id: 647,
        nonce: "c2-1345-builder-nonce".into(),
    };
    let input = InputManifest {
        skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
        required_skill_digests: stage.required_skill_digests.clone(),
        seed_inputs: BTreeMap::new(),
        candidate_input: Some(candidate_id.clone()),
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: Some(thala_domain::ids::BuildId::of_candidate(
            &candidate.identity,
        )),
        child_inputs: BTreeMap::new(),
    };
    let stage_contract_digest = stage.contract_digest();
    let job = Job {
        r#ref: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: stage.id,
        persona: Persona::Builder,
        agent_model: builder_model(),
        shell: Shell::Bash,
        stage_contract_digest,
        input: input.clone(),
        reservation: ReservationId::from("c2-1345-builder-reservation"),
        generation: 1,
        state: JobState::Terminal { collected: true },
        last_runtime_envelope: Some(runtime.clone()),
        current: false,
    };
    facts.jobs.push(job.clone());
    facts.pending_results.push(JobResult {
        binding: JobResultBinding {
            job: job_ref,
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: input.digest(),
            runtime_instance_id: runtime.runtime_instance_id,
            resolved_agent_model: job.agent_model,
            actual_build: input.expected_build,
        },
        outcome: JobOutcome::Failed(FailureClass::OutputInvalid),
        used_skills: Vec::new(),
        result_seq: Seq(facts.observed_seq.0 + 2),
        terminal_exit: Some(1),
    });
}

#[test]
fn c2_1356_review_reused_by_lineage_integration_not() {
    // §13.8 wp6-dev-02: this fixture pins the currently selected true branch.
    const LINEAGE_REUSE: bool = true;
    let (mut facts, git, child_id) = c2_resynced_fixture(false, false, "1356");
    let parent_id = facts.candidates[0].id.clone();
    let old_ship_seq = facts.observed_seq.0 + 21;
    let old_ship_target = CommitId::from("T0");
    let old_ship = add_integration_ship_candidate(
        &mut facts,
        &parent_id,
        &old_ship_target,
        "c2-1356-ship-s0-tree",
        old_ship_seq,
    );
    let old_integration_evidence =
        add_integration_gate_evidence(&mut facts, &old_ship, "c2-1356-integration-s0");
    // This round-trips the operation-created child and the old ship candidate. WP5's writer
    // cannot insert a new ship candidate that references a Resync child before creating it.
    assert_resync_both_paths(&facts, &git);
    let new_ship_seq = facts.observed_seq.0 + 22;
    let new_ship_target = facts.merge_queue.current_tip.clone();
    let new_ship = add_integration_ship_candidate(
        &mut facts,
        &child_id,
        &new_ship_target,
        "c2-1356-ship-s1-tree",
        new_ship_seq,
    );
    let parent_work_diff = match &facts.candidates[0].identity {
        CandidateIdentity::Git { work_diff, .. } => work_diff.clone(),
        CandidateIdentity::Blob { .. } => unreachable!(),
    };
    let approval = FinalApproval {
        work_diff: parent_work_diff,
        spec_version: facts.spec.version,
        source_candidate: parent_id.clone(),
        ship_candidate_id: None,
    };
    facts.decisions.push(Decision {
        id: DecisionId::from("c2-1356-final-approval"),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::FinalApproval(approval.clone()),
        seq: Seq(facts.observed_seq.0 + 20),
    });

    let mut initial_facts = development_facts();
    let initial_source = initial_facts.candidates[0].id.clone();
    let initial_ship_seq = initial_facts.observed_seq.0 + 21;
    let initial_ship_target = CommitId::from("T0");
    let initial_ship = add_integration_ship_candidate(
        &mut initial_facts,
        &initial_source,
        &initial_ship_target,
        "c2-1356-initial-ship-tree",
        initial_ship_seq,
    );
    let initial_integration_evidence = add_integration_gate_evidence(
        &mut initial_facts,
        &initial_ship,
        "c2-1356-initial-integration",
    );
    let initial_derivation = assert_both_paths(&initial_facts, &DeterministicFallback);
    assert!(continue_step(&initial_derivation).trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-3")
            && matches!(&criterion.verdict, CriterionVerdict::Satisfied { evidence } if evidence == &initial_integration_evidence)
    }));

    assert!(facts
        .evidence
        .iter()
        .any(|evidence| evidence.id == old_integration_evidence && evidence.accepted));
    let old_evidence = facts
        .evidence
        .iter()
        .find(|evidence| evidence.id == old_integration_evidence)
        .unwrap();
    let new_ship_surfaces = new_ship.surfaces(
        facts
            .candidates
            .iter()
            .find(|candidate| candidate.id == child_id)
            .unwrap(),
        facts.spec.content_digest(),
    );
    let pinned_gates = facts
        .plan
        .as_ref()
        .unwrap()
        .gate_pins
        .iter()
        .map(GatePin::identity)
        .collect::<Vec<_>>();
    assert_eq!(
        evidence_applicability(
            old_evidence,
            &EvidenceSubject::ShipCandidate(new_ship.id.clone()),
            &new_ship_surfaces,
            &pinned_gates,
        ),
        Applicability::NotApplicable(NotApplicableReason::SubjectMismatch)
    );

    let child = facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == child_id)
        .unwrap();
    let approval_result = approval_applicability(
        &approval,
        child,
        &facts.candidates,
        facts.spec.version,
        Ok(()),
    );
    assert!(
        LINEAGE_REUSE
            && matches!(
                &approval_result,
                ApprovalApplicability::ReusableByLineage { via }
                    if via.as_slice() == std::slice::from_ref(&child_id)
            ),
        "if changed to false after the §13.1 decision, expect ApprovalNeedsRenewal(SourceCandidateChanged) and AskMainAgent(FinalApproval)"
    );

    // The final projection includes a ship candidate sourced from operation-created S1.
    let derivation = assert_both_paths_with_git(&facts, &git, &DeterministicFallback);
    let step = continue_step(&derivation);
    let review_satisfied = step.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-2")
            && matches!(criterion.verdict, CriterionVerdict::Satisfied { .. })
    });
    assert!(review_satisfied);
    assert!(step.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-3")
            && matches!(criterion.verdict, CriterionVerdict::Missing)
    }));
    let integration_job = step
        .actions()
        .iter()
        .find(|action| matches!(action, NextAction::ReadyJob(job) if job.stage == StageId::from("integration-gate")))
        .expect("missing integration criterion dispatches its gate stage");
    let (decisions_before, decisions_after) =
        admit_with_store_decision_rows(&facts, step, integration_job)
            .expect("admitting an integration gate job does not need a new decision");
    assert_eq!(decisions_after, decisions_before);
    let current_integration_evidence =
        add_integration_gate_evidence(&mut facts, &new_ship, "c2-1356-integration-s1");
    let refreshed = assert_both_paths_with_git(&facts, &git, &DeterministicFallback);
    let refreshed = continue_step(&refreshed);
    assert!(refreshed.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-3")
            && matches!(&criterion.verdict, CriterionVerdict::Satisfied { evidence } if evidence == &current_integration_evidence)
    }));
}

#[test]
fn c2_1356_imported_false_claim_rejected_on_both_paths() {
    let mut imported_facts = development_facts();
    let original = imported_facts.candidates[0].clone();
    let CandidateIdentity::Git {
        base, work_diff, ..
    } = &original.identity
    else {
        unreachable!("#1356 Imported counterexample is Git-backed")
    };
    let origin_job = original
        .accepted
        .as_ref()
        .and_then(|acceptance| acceptance.by_job.clone())
        .expect("development candidate is accepted by its builder job");
    let imported_acceptance = AcceptanceRecord::new(
        Some(origin_job),
        None,
        Seq(imported_facts.observed_seq.0 + 1),
        original.accepted.as_ref().unwrap().checks.clone(),
    )
    .expect("Imported counterexample has a valid acceptance source");
    let imported = Candidate::new(
        imported_facts.claim.id.clone(),
        CandidateIdentity::Git {
            tree: TreeId::from("c2-1356-imported-false-claim-tree"),
            base: base.clone(),
            work_diff: thala_domain::ids::WorkDiffId::from("different-imported-work-diff"),
        },
        imported_facts.spec.version,
        Lineage {
            parent: None,
            origin: CandidateOrigin::Imported,
        },
        Some(imported_acceptance),
    );
    imported_facts.candidates.push(imported.clone());
    let imported_approval = FinalApproval {
        work_diff: work_diff.clone(),
        spec_version: imported_facts.spec.version,
        source_candidate: original.id.clone(),
        ship_candidate_id: None,
    };
    imported_facts.decisions.push(Decision {
        id: DecisionId::from("c2-1356-imported-final-approval"),
        claim: Some(imported_facts.claim.id.clone()),
        kind: DecisionKind::FinalApproval(imported_approval.clone()),
        seq: Seq(imported_facts.observed_seq.0 + 2),
    });
    let imported_derivation = assert_both_paths(&imported_facts, &DeterministicFallback);
    let imported_step = continue_step(&imported_derivation);
    assert!(imported_step.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-2")
            && matches!(criterion.verdict, CriterionVerdict::Missing)
    }));
    assert!(imported_step.diagnostics.iter().any(|diagnostic| matches!(
        diagnostic,
        thala_domain::next_step::Diagnostic::NonApplicableEvidence {
            reason: NotApplicableReason::SubjectMismatch,
            ..
        }
    )));
    assert_eq!(
        approval_applicability(
            &imported_approval,
            &imported,
            &imported_facts.candidates,
            imported_facts.spec.version,
            Ok(()),
        ),
        ApprovalApplicability::NeedsRenewal(
            thala_domain::ship_candidate::ApprovalRenewalReason::WorkDiffChanged
        )
    );
}

fn add_unit_gate_evidence(
    facts: &mut ClaimFacts,
    candidate_id: &CandidateId,
    evidence_id: &str,
    verdict: EvidenceVerdict,
    accepted: bool,
) -> EvidenceId {
    let candidate = facts
        .candidates
        .iter()
        .find(|candidate| &candidate.id == candidate_id)
        .expect("evidence candidate exists")
        .clone();
    let plan = facts.plan.as_ref().unwrap();
    let stage = plan
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("unit-gate"))
        .unwrap()
        .clone();
    let unit_pin = plan
        .gate_pins
        .iter()
        .find(|pin| pin.gate == GateId::from("unit"))
        .unwrap();
    let job_ref = JobRef {
        job: JobId::from(format!("origin-{evidence_id}")),
        attempt: 1,
    };
    let runtime = RuntimeEnvelope {
        runtime_instance_id: format!("runtime-{evidence_id}"),
        pid: 500,
        process_start_time: 501,
        process_group_id: 502,
        nonce: format!("nonce-{evidence_id}"),
    };
    let expected_build = thala_domain::ids::BuildId::of_candidate(&candidate.identity);
    let input = InputManifest {
        skill_list_digest: plan.skill_list_digest,
        required_skill_digests: stage.required_skill_digests.clone(),
        seed_inputs: BTreeMap::new(),
        candidate_input: Some(candidate_id.clone()),
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: Some(expected_build),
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
        reservation: ReservationId::from(format!("reservation-{evidence_id}")),
        generation: 1,
        state: JobState::Terminal { collected: true },
        last_runtime_envelope: Some(runtime.clone()),
        current: false,
    };
    facts.jobs.push(job);
    let evidence = Evidence {
        id: EvidenceId::from(evidence_id),
        claim: facts.claim.id.clone(),
        subject: EvidenceSubject::Candidate(candidate_id.clone()),
        producer: EvidenceProducer::Gate {
            identity: unit_pin.identity(),
        },
        criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-1")]),
        required_surfaces: candidate.surfaces(facts.spec.content_digest()).surfaces,
        verdict,
        origin: job_ref.clone(),
        provenance: Provenance {
            agent_model: reviewer_model(),
            persona: Persona::Reviewer,
            workflow_kind: facts.workflow.kind,
            candidate_origin: Some(candidate.lineage.origin.clone()),
        },
        freshness: None,
        accepted,
    };
    let evidence = Evidence::new(evidence, Persona::Reviewer).expect("reviewer evidence origin");
    facts.evidence.push(evidence.clone());
    evidence.id
}

fn add_integration_ship_candidate(
    facts: &mut ClaimFacts,
    source: &CandidateId,
    target: &CommitId,
    result_tree: &str,
    created_seq: u64,
) -> ShipCandidate {
    let ship = ShipCandidate::new(
        facts.claim.id.clone(),
        source.clone(),
        TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: target.clone(),
        },
        MergeStrategy::MergeCommit,
        TreeId::from(result_tree),
        None,
        Seq(created_seq),
    );
    facts.ship_candidates.push(ship.clone());
    ship
}

fn add_integration_gate_evidence(
    facts: &mut ClaimFacts,
    ship: &ShipCandidate,
    evidence_id: &str,
) -> EvidenceId {
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("integration-gate"))
        .unwrap()
        .clone();
    let integration = facts
        .gates
        .iter()
        .find(|gate| gate.id == GateId::from("integration"))
        .unwrap();
    let job_ref = JobRef {
        job: JobId::from(format!("origin-{evidence_id}")),
        attempt: 1,
    };
    let expected_build = thala_domain::ids::BuildId::of_integration_tree(&ship.result_tree);
    let runtime = RuntimeEnvelope {
        runtime_instance_id: format!("runtime-{evidence_id}"),
        pid: 710,
        process_start_time: 711,
        process_group_id: 712,
        nonce: format!("nonce-{evidence_id}"),
    };
    let input = InputManifest {
        skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
        required_skill_digests: stage.required_skill_digests.clone(),
        seed_inputs: BTreeMap::new(),
        candidate_input: None,
        ship_candidate_input: Some(ship.id.clone()),
        memory_bundle: None,
        expected_build: Some(expected_build),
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
        reservation: ReservationId::from(format!("reservation-{evidence_id}")),
        generation: 1,
        state: JobState::Terminal { collected: true },
        last_runtime_envelope: Some(runtime.clone()),
        current: false,
    };
    facts.jobs.push(job.clone());
    facts.pending_results.push(JobResult {
        binding: JobResultBinding {
            job: job_ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: input.digest(),
            runtime_instance_id: runtime.runtime_instance_id,
            resolved_agent_model: job.agent_model.clone(),
            actual_build: Some(expected_build),
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::json!({"fixture":true}),
        },
        used_skills: Vec::new(),
        result_seq: Seq(facts.observed_seq.0 + 30),
        terminal_exit: Some(0),
    });
    let source = facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == ship.source)
        .unwrap();
    let evidence = Evidence {
        id: EvidenceId::from(evidence_id),
        claim: facts.claim.id.clone(),
        subject: EvidenceSubject::ShipCandidate(ship.id.clone()),
        producer: EvidenceProducer::Gate {
            identity: integration.identity(),
        },
        criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-3")]),
        required_surfaces: ship.surfaces(source, facts.spec.content_digest()).surfaces,
        verdict: EvidenceVerdict::Pass,
        origin: job_ref,
        provenance: Provenance {
            agent_model: reviewer_model(),
            persona: Persona::Reviewer,
            workflow_kind: facts.workflow.kind,
            candidate_origin: Some(source.lineage.origin.clone()),
        },
        freshness: None,
        accepted: true,
    };
    facts.evidence.push(evidence.clone());
    evidence.id
}

#[test]
fn c2_501_contract_identity_never_overwritten_by_evidence() {
    let mut facts = development_facts();
    facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-1"))
    });
    let candidate = facts.candidates[0].id.clone();
    let evidence_id = add_unit_gate_evidence(
        &mut facts,
        &candidate,
        "c2-501-unit-pass",
        EvidenceVerdict::Pass,
        false,
    );
    let evidence_before_acceptance = facts
        .evidence
        .iter()
        .find(|evidence| evidence.id == evidence_id)
        .unwrap();
    assert!(!evidence_before_acceptance.accepted);
    let job = facts
        .jobs
        .iter()
        .find(|job| job.r#ref == evidence_before_acceptance.origin)
        .unwrap()
        .clone();
    let contract_before = job.stage_contract_digest;
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("unit-gate"))
        .unwrap();
    assert_eq!(contract_before, stage.contract_digest());
    facts
        .evidence
        .iter_mut()
        .find(|evidence| evidence.id == evidence_id)
        .unwrap()
        .accepted = true;
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let step = continue_step(&derivation);
    assert!(step.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-1")
            && matches!(&criterion.verdict, CriterionVerdict::Satisfied { evidence } if evidence == &evidence_id)
    }));
    let still_bound = facts
        .jobs
        .iter()
        .find(|value| value.r#ref == job.r#ref)
        .unwrap();
    assert_eq!(still_bound.stage_contract_digest, contract_before);
    assert!(
        facts
            .evidence
            .iter()
            .find(|evidence| evidence.id == evidence_id)
            .unwrap()
            .accepted
    );
    let evidence_key = evidence_id.to_string();
    assert!(facts.jobs.iter().all(|job| {
        job.stage_contract_digest.to_string() != evidence_key
            && job.input.digest().to_string() != evidence_key
            && job.input.skill_list_digest.to_string() != evidence_key
    }));

    let mut changed_pin = facts.clone();
    let plan = changed_pin.plan.as_mut().unwrap();
    let unit = plan
        .gate_pins
        .iter_mut()
        .find(|pin| pin.gate == GateId::from("unit"))
        .unwrap();
    unit.revision = GateRevision(2);
    let evidence = changed_pin
        .evidence
        .iter()
        .find(|evidence| evidence.id == evidence_id)
        .unwrap();
    let candidate = changed_pin.candidates[0].clone();
    assert!(matches!(
        evidence_applicability(
            evidence,
            &EvidenceSubject::Candidate(candidate.id.clone()),
            &candidate.surfaces(changed_pin.spec.content_digest()),
            &changed_pin
                .plan
                .as_ref()
                .unwrap()
                .gate_pins
                .iter()
                .map(GatePin::identity)
                .collect::<Vec<_>>(),
        ),
        Applicability::NotApplicable(NotApplicableReason::GateNotPinned(_))
    ));
    let changed = assert_both_paths(&changed_pin, &DeterministicFallback);
    assert!(!continue_step(&changed).trace.definitions.ok);

    let mut failed_facts = facts.clone();
    let failed = failed_facts
        .evidence
        .iter_mut()
        .find(|evidence| evidence.id == evidence_id)
        .unwrap();
    failed.verdict = EvidenceVerdict::Fail {
        findings: vec![thala_domain::evidence::Finding {
            id: "c2-501-failed-evidence".into(),
            disposition: thala_domain::evidence::FindingDisposition::Repair,
        }],
    };
    let failed_origin_job = failed_facts
        .jobs
        .iter()
        .find(|job| job.r#ref == failed.origin)
        .unwrap();
    assert_eq!(failed_origin_job.r#ref, job.r#ref);
    assert_eq!(failed_origin_job.stage_contract_digest, contract_before);
    let failed_derivation = assert_both_paths(&failed_facts, &DeterministicFallback);
    assert!(continue_step(&failed_derivation).trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-1")
            && matches!(&criterion.verdict, CriterionVerdict::Failed { evidence, .. } if evidence == &evidence_id)
    }));
}

#[test]
fn c2_501_reviewer_launch_failure_causes_zero_churn() {
    let mut facts = development_facts();
    facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-1"))
            && !evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-2"))
    });
    let candidate = facts.candidates[0].id.clone();
    add_unit_gate_evidence(
        &mut facts,
        &candidate,
        "c2-501-successful-unit-evidence",
        EvidenceVerdict::Pass,
        true,
    );
    let plan = facts.plan.as_ref().unwrap();
    let review_stage = plan
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("review"))
        .unwrap();
    let review_job_ref = JobRef {
        job: JobId::from("c2-501-review-attempt"),
        attempt: 1,
    };
    let runtime = RuntimeEnvelope {
        runtime_instance_id: "c2-501-review-runtime".into(),
        pid: 601,
        process_start_time: 602,
        process_group_id: 603,
        nonce: "c2-501-review-nonce".into(),
    };
    let review_candidate = facts.candidates[0].clone();
    let expected = thala_domain::ids::BuildId::of_candidate(&review_candidate.identity);
    let input = InputManifest {
        skill_list_digest: plan.skill_list_digest,
        required_skill_digests: review_stage.required_skill_digests.clone(),
        seed_inputs: BTreeMap::new(),
        candidate_input: Some(candidate),
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: Some(expected),
        child_inputs: BTreeMap::new(),
    };
    let review_job = Job {
        r#ref: review_job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: review_stage.id.clone(),
        persona: Persona::Reviewer,
        agent_model: reviewer_model(),
        shell: Shell::Bash,
        stage_contract_digest: review_stage.contract_digest(),
        input: input.clone(),
        reservation: ReservationId::from("c2-501-review-reservation"),
        generation: 1,
        state: JobState::Terminal { collected: true },
        last_runtime_envelope: Some(runtime.clone()),
        current: true,
    };
    facts.jobs.push(review_job.clone());
    facts.pending_results.push(JobResult {
        binding: JobResultBinding {
            job: review_job_ref,
            stage_contract_digest: review_job.stage_contract_digest,
            input_manifest_digest: input.digest(),
            runtime_instance_id: runtime.runtime_instance_id,
            resolved_agent_model: review_job.agent_model,
            actual_build: Some(expected),
        },
        outcome: JobOutcome::Failed(FailureClass::ExecutorConfig),
        used_skills: Vec::new(),
        result_seq: Seq(facts.observed_seq.0 + 1),
        terminal_exit: Some(1),
    });

    let mut failed_evidence = facts.clone();
    let evidence = failed_evidence
        .evidence
        .iter_mut()
        .find(|evidence| {
            evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-1"))
        })
        .unwrap();
    evidence.verdict = EvidenceVerdict::Fail {
        findings: Vec::new(),
    };
    let before = facts
        .jobs
        .iter()
        .find(|job| job.r#ref == review_job.r#ref)
        .unwrap();
    let contract = (
        before.stage_contract_digest,
        before.input.digest(),
        before.input.skill_list_digest,
    );
    let failed_derivation = assert_both_paths(&failed_evidence, &DeterministicFallback);
    assert!(continue_step(&failed_derivation)
        .trace
        .criteria
        .iter()
        .any(|criterion| {
            criterion.id == AcceptanceCriterionId::from("AC-1")
                && matches!(criterion.verdict, CriterionVerdict::Failed { .. })
        }));
    let after = failed_evidence
        .jobs
        .iter()
        .find(|job| job.r#ref == review_job.r#ref)
        .unwrap();
    assert_eq!(
        (
            after.stage_contract_digest,
            after.input.digest(),
            after.input.skill_list_digest
        ),
        contract,
        "failed evidence must not overwrite immutable job contract fields"
    );

    let observed_seq_before = facts.observed_seq;
    for (zero_churn_facts, expect_satisfied) in [(&facts, true), (&failed_evidence, false)] {
        let expected_jobs_count = zero_churn_facts.jobs.len();
        let expected_evidence_count = zero_churn_facts.evidence.len();
        let mut diagnostic_count = None;
        let mut previous_derivation: Option<Vec<u8>> = None;
        for _ in 0..5 {
            let derivation = assert_both_paths(zero_churn_facts, &DeterministicFallback);
            let step = continue_step(&derivation);
            assert!(step.trace.definitions.ok);
            assert!(!step
                .trace
                .definitions
                .problems
                .iter()
                .any(|problem| matches!(
                    problem,
                    DefinitionProblem::GatePinUnresolved
                        | DefinitionProblem::PlanStale
                        | DefinitionProblem::SpecStale
                )));
            let criterion = step
                .trace
                .criteria
                .iter()
                .find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-1"))
                .expect("unit criterion is present");
            if expect_satisfied {
                assert!(matches!(
                    criterion.verdict,
                    CriterionVerdict::Satisfied { .. }
                ));
            } else {
                assert!(matches!(criterion.verdict, CriterionVerdict::Failed { .. }));
            }
            assert!(step.actions().iter().any(|action| matches!(
                action,
                NextAction::Blocked {
                    reason: BlockedReason::JobRecoveryBlocked(FailureClass::ExecutorConfig)
                }
            )));
            assert!(!step.actions().iter().any(|action| matches!(
                action,
                NextAction::ReadyJob(job) if job.stage == review_stage.id
            )));

            let unit_evidence = zero_churn_facts
                .evidence
                .iter()
                .find(|evidence| evidence.id == EvidenceId::from("c2-501-successful-unit-evidence"))
                .unwrap();
            let current_candidate = &zero_churn_facts.candidates[0];
            assert_eq!(
                evidence_applicability(
                    unit_evidence,
                    &EvidenceSubject::Candidate(current_candidate.id.clone()),
                    &current_candidate.surfaces(zero_churn_facts.spec.content_digest()),
                    &zero_churn_facts
                        .plan
                        .as_ref()
                        .unwrap()
                        .gate_pins
                        .iter()
                        .map(GatePin::identity)
                        .collect::<Vec<_>>(),
                ),
                Applicability::Applicable,
                "the original accepted gate evidence remains applicable"
            );

            let count = step.diagnostics.len();
            if let Some(previous) = diagnostic_count {
                assert_eq!(
                    count, previous,
                    "diagnostic count stays stable across rounds"
                );
            }
            diagnostic_count = Some(count);
            assert_eq!(zero_churn_facts.jobs.len(), expected_jobs_count);
            assert_eq!(zero_churn_facts.evidence.len(), expected_evidence_count);
            assert_eq!(zero_churn_facts.observed_seq, observed_seq_before);
            let current_contract = zero_churn_facts
                .jobs
                .iter()
                .find(|job| job.r#ref == review_job.r#ref)
                .map(|job| {
                    (
                        job.stage_contract_digest,
                        job.input.digest(),
                        job.input.skill_list_digest,
                    )
                })
                .expect("review job remains present");
            assert_eq!(current_contract, contract);

            let serialized = serde_json::to_vec(&derivation).unwrap();
            if let Some(previous) = &previous_derivation {
                assert_eq!(
                    &serialized, previous,
                    "five derives serialize byte-for-byte equally"
                );
            }
            previous_derivation = Some(serialized);
        }
    }
}

proptest! {
    #[test]
    fn c2_chain_ignores_persona_job_kind_and_stage(
    provenance in arb_provenance().prop_filter_map(
        "C2 evidence provenance stays non-builder and review-independent",
        |mut provenance| {
            if provenance.persona == Persona::Builder {
                return None;
            }
            // Review evidence must remain independent of the lineage builder. Keep a
            // second non-builder model in the generated set so model metadata still varies.
            if provenance.agent_model == builder_model() {
                provenance.agent_model.model = "gpt-6-astra".into();
            }
            Some(provenance)
        },
    ),
    stage_id in "[a-z][a-z0-9-]{0,20}"
    ) {
        assert_c2_chain_invariant(&provenance, &stage_id);
    }
}

#[test]
fn c2_chain_stage_mapping_uses_non_default_ids() {
    let facts = development_facts();
    let provenance = facts.evidence[0].provenance.clone();
    assert_c2_chain_invariant(&provenance, "custom-stage-name");
}

fn assert_c2_chain_invariant(provenance: &Provenance, stage_suffix: &str) {
    let (facts, git, child_id) = c2_resynced_fixture(true, false, "provenance-property");
    let baseline_derivation = assert_resync_both_paths(&facts, &git);
    let baseline = continue_step(&baseline_derivation);
    let baseline_bytes =
        serde_json::to_vec(&(&baseline.trace.criteria, &baseline.diagnostics)).unwrap();
    let child = facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == child_id)
        .unwrap();
    let surfaces = child.surfaces(facts.spec.content_digest());
    let source_id = child
        .lineage
        .parent
        .as_ref()
        .expect("Resync child has the S0 parent")
        .clone();
    let source_subject = EvidenceSubject::Candidate(source_id);
    let pinned_gates = facts
        .plan
        .as_ref()
        .unwrap()
        .gate_pins
        .iter()
        .map(GatePin::identity)
        .collect::<Vec<_>>();
    let relevant_criteria = BTreeSet::from([
        AcceptanceCriterionId::from("AC-1"),
        AcceptanceCriterionId::from("AC-2"),
        AcceptanceCriterionId::from("AC-lint"),
    ]);
    let applicability = |source: &ClaimFacts| {
        source
            .evidence
            .iter()
            .filter(|evidence| {
                evidence
                    .criteria
                    .iter()
                    .any(|criterion| relevant_criteria.contains(criterion))
            })
            .map(|evidence| {
                (
                    evidence.id.clone(),
                    evidence_applicability(evidence, &source_subject, &surfaces, &pinned_gates),
                )
            })
            .collect::<Vec<_>>()
    };
    let baseline_applicability_bytes = serde_json::to_vec(&applicability(&facts)).unwrap();
    let applicability_for = |facts: &ClaimFacts, criterion: &str| {
        facts
            .evidence
            .iter()
            .find(|evidence| {
                evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from(criterion))
            })
            .map(|evidence| {
                evidence_applicability(evidence, &source_subject, &surfaces, &pinned_gates)
            })
            .expect("the C2 lineage fixture contains the requested evidence")
    };
    assert_eq!(
        applicability_for(&facts, "AC-1"),
        Applicability::NotApplicable(NotApplicableReason::SurfaceChanged(Surface::Base))
    );
    assert_eq!(applicability_for(&facts, "AC-2"), Applicability::Applicable);
    assert_eq!(
        applicability_for(&facts, "AC-lint"),
        Applicability::Applicable
    );
    let review_evidence = facts
        .evidence
        .iter()
        .find(|evidence| {
            evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-2"))
        })
        .unwrap();
    assert_eq!(
        evidence_applicability(
            review_evidence,
            &EvidenceSubject::Candidate(CandidateId::from("c2-no-lineage-candidate")),
            &surfaces,
            &pinned_gates,
        ),
        Applicability::NotApplicable(NotApplicableReason::SubjectMismatch),
        "without lineage substitution, a different candidate remains a SubjectMismatch"
    );

    let mut varied_facts = facts.clone();
    for evidence in &mut varied_facts.evidence {
        evidence.provenance = provenance.clone();
    }

    let mut renamed_stages = BTreeMap::new();
    {
        let plan = varied_facts.plan.as_mut().unwrap();
        for (index, stage) in plan.stages.iter_mut().enumerate() {
            let old = stage.id.to_string();
            let renamed = format!("renamed-{stage_suffix}-{index}");
            renamed_stages.insert(old, renamed.clone());
            stage.id = StageId::from(renamed);
        }
        for producer in plan.acceptance_mapping.values_mut() {
            if let AcceptanceProducer::Stage(stage) = producer {
                stage.0 = renamed_stages
                    .get(&stage.to_string())
                    .expect("every mapped stage is renamed")
                    .clone();
            }
        }
    }

    let rename_producer = |name: &mut String| {
        if let Some(renamed) = renamed_stages.get(name) {
            *name = renamed.clone();
        }
    };
    for producer in &mut varied_facts.workflow.producers {
        rename_producer(&mut producer.name);
        if let thala_domain::workflow::ProducerInput::CandidateOf(source) = &mut producer.input {
            rename_producer(source);
        }
    }
    match &mut varied_facts.workflow.params {
        thala_domain::workflow::KindParams::ClassifyChildren { classifier } => {
            rename_producer(classifier)
        }
        thala_domain::workflow::KindParams::MultiProducerIntegrate { integrator } => {
            rename_producer(integrator)
        }
        thala_domain::workflow::KindParams::GenerateSelect { selection, .. } => {
            rename_producer(&mut selection.selector)
        }
        thala_domain::workflow::KindParams::CrossValidation { .. }
        | thala_domain::workflow::KindParams::CompareTournament { .. }
        | thala_domain::workflow::KindParams::SatisfyUntilDone {} => {}
    }
    for binding in &mut varied_facts.workflow.bindings {
        if let thala_domain::workflow::BindingSource::Producer(name) = &mut binding.from {
            rename_producer(name);
        }
    }
    let workflow_identity = varied_facts.workflow.identity();
    varied_facts.claim.workflow = workflow_identity.clone();
    varied_facts.plan.as_mut().unwrap().workflow = workflow_identity;

    let stage_contracts = varied_facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .map(|stage| (stage.id.clone(), stage.contract_digest()))
        .collect::<BTreeMap<_, _>>();
    let mut changed_stages = 0;
    for job in &mut varied_facts.jobs {
        if let Some(renamed) = renamed_stages.get(job.stage.as_ref()) {
            job.stage = StageId::from(renamed.clone());
            job.stage_contract_digest = stage_contracts[&job.stage];
            changed_stages += 1;
        }
    }
    assert!(changed_stages > 0, "fixture jobs use renamed plan stages");
    for result in &mut varied_facts.pending_results {
        let job = varied_facts
            .jobs
            .iter()
            .find(|job| job.r#ref == result.binding.job)
            .expect("every result binding references a fixture job");
        result.binding.stage_contract_digest = job.stage_contract_digest;
    }
    assert!(
        varied_facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .all(|stage| stage
                .id
                .as_ref()
                .starts_with(&format!("renamed-{stage_suffix}-"))),
        "the actual plan stage mapping must change to a non-default name"
    );

    let varied_derivation = assert_resync_both_paths(&varied_facts, &git);
    let varied = continue_step(&varied_derivation);
    let varied_bytes = serde_json::to_vec(&(&varied.trace.criteria, &varied.diagnostics)).unwrap();
    assert_eq!(varied_bytes, baseline_bytes);
    let varied_applicability_bytes = serde_json::to_vec(&applicability(&varied_facts)).unwrap();
    assert_eq!(varied_applicability_bytes, baseline_applicability_bytes);
}

#[test]
fn c2_no_phase_special_case() {
    let source = include_str!("../src/next_step.rs");
    assert!(
        c2_lineage_lint_violations(source).is_empty(),
        "C2 lineage selection must not special-case persona, stage, or review: {:?}",
        c2_lineage_lint_violations(source)
    );

    // Self-proof: this is the M1 L965 lineage branch that the lint must reject.
    let m1_lineage_special_case = r#"
fn evaluate_criteria() {}
pub(crate) fn evaluate_criteria_with_diagnostics() {
    let applicability_subject = if evidence.provenance.persona == Persona::Reviewer
        && !integration
        && matches!(criterion.verification, VerificationKind::Review { .. })
    { ancestor } else { subject };
}
"#;
    let violations = c2_lineage_lint_violations(m1_lineage_special_case);
    assert_eq!(
        violations,
        [
            "evaluate_criteria_with_diagnostics: forbidden provenance.persona",
            "evaluate_criteria_with_diagnostics: forbidden Persona::",
            "evaluate_criteria_with_diagnostics: unmarked VerificationKind::Review use",
        ],
        "the lint must diagnose each forbidden part of the former M1 persona/review special case"
    );

    let no_special_case = r#"
fn evaluate_criteria() { evaluate(criteria); }
pub(crate) fn evaluate_criteria_with_diagnostics() {
    let applicability_subject = subject;
}
"#;
    assert!(
        c2_lineage_lint_violations(no_special_case).is_empty(),
        "the M1-special-case counterexample must be clean once its conditions are removed"
    );
}

fn c2_lineage_lint_violations(source: &str) -> Vec<String> {
    let lines = source.lines().collect::<Vec<_>>();
    let mut violations = Vec::new();
    for name in ["evaluate_criteria", "evaluate_criteria_with_diagnostics"] {
        let start = lines
            .iter()
            .position(|line| line.contains(&format!("fn {name}(")) && !line.starts_with(' '));
        let Some(start) = start else {
            violations.push(format!("missing function {name}"));
            continue;
        };
        let end = lines[start + 1..]
            .iter()
            .position(|line| is_top_level_function(line))
            .map(|offset| start + 1 + offset)
            .unwrap_or(lines.len());
        let body = &lines[start..end];
        for (line_index, line) in body.iter().enumerate() {
            for token in ["provenance.persona", "Persona::", "StageId::"] {
                if line.contains(token) {
                    violations.push(format!("{name}: forbidden {token}"));
                }
            }
            if line.contains("VerificationKind::Review") {
                let marked_contract_match = line.trim_end().ends_with("// c2-lint: contract-match")
                    || line_index > 0
                        && body[line_index - 1].trim() == "// c2-lint: contract-match";
                if !marked_contract_match {
                    violations.push(format!("{name}: unmarked VerificationKind::Review use"));
                }
            }
        }
    }
    for token in ["resync_count", "max_sync"] {
        if source.contains(token) {
            violations.push(format!("file: forbidden {token}"));
        }
    }
    violations
}

fn is_top_level_function(line: &str) -> bool {
    let trimmed = line.trim_start();
    line.len() == trimmed.len()
        && [
            "fn ",
            "pub fn ",
            "pub(crate) fn ",
            "pub(super) fn ",
            "async fn ",
        ]
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
}
