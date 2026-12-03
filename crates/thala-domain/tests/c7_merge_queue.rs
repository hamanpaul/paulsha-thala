//! §13.4 WP13: s12a_queue_order_fifo is a pure queue property and has no ClaimFacts path, so
//! assert_both_paths is not applicable to that fixture.

use std::collections::{BTreeMap, BTreeSet};

use proptest::prelude::*;
use thala_domain::authorization::AgentModel;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::candidate::{
    AcceptanceRecord, Candidate, CandidateChecks, CandidateIdentity, CandidateOrigin,
    CandidateRefRecord, Lineage, Surface,
};
use thala_domain::closure::Closure;
use thala_domain::decision::{Decision, DecisionKind, FinalApproval};
use thala_domain::evidence::{
    evidence_applicability, Applicability, Evidence, EvidenceProducer, EvidenceSubject,
    EvidenceVerdict, Finding, FindingDisposition, NotApplicableReason, Provenance,
};
use thala_domain::facts::ClaimFacts;
use thala_domain::git_operation::{
    reconcile_merge, ExpectedResult, GitOperation, GitOperationFailure, GitOperationKind,
    GitOperationResult, MergeReconciliation,
};
use thala_domain::ids::{
    AcceptanceCriterionId, BranchName, BudgetId, ClaimId, CommitId, DecisionId, EvidenceId, JobId,
    OperationId, RepoId, ReservationId, Seq, StageId, TreeId, WorkDiffId,
};
use thala_domain::job::{
    InputManifest, Job, JobOutcome, JobRef, JobResult, JobResultBinding, JobState, Shell,
};
use thala_domain::merge_queue::{
    merge_queue_apply as merge_queue_reduce, MergeQueue, MergeQueueEvent, MergeQueueKey,
};
use thala_domain::next_step::{
    Derivation, GitOperationIntent, NextAction, Question, WaitingCondition,
};
use thala_domain::persona::Persona;
use thala_domain::plan::StageInput;
use thala_domain::ports::{
    DeterministicFallback, GitHistoryPort, GitOperationPort, MergePreview, Relation,
};
use thala_domain::ship_candidate::{
    approval_applicability, ship_eligibility, ApprovalApplicability, ApprovalRenewalReason,
    MergeStrategy, ResolutionDiff, ShipBlocker, ShipCandidate, ShipEligibility, TargetTip,
};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_testkit::builders::{
    admit_with_store_decision_rows, assert_both_paths, assert_both_paths_with_git,
    ClaimFactsBuilder,
};
use thala_testkit::git_sim::SimGit;

const T0: &str = "T0";
const T1: &str = "T1";
const T2: &str = "T2";

struct HistoryLookup<'a> {
    git: &'a SimGit,
    result_visible: bool,
}

impl GitHistoryPort for HistoryLookup<'_> {
    fn tip(&self, repo: &RepoId, branch: &BranchName) -> CommitId {
        self.git.tip(repo, branch)
    }

    fn contains(&self, repo: &RepoId, branch: &BranchName, commit: &CommitId) -> bool {
        self.git.contains(repo, branch, commit)
    }

    fn tree_of(&self, commit: &CommitId) -> Option<TreeId> {
        self.git.tree_of(commit)
    }

    fn parents(&self, commit: &CommitId) -> Option<Vec<CommitId>> {
        self.git.parents(commit)
    }

    fn relation_to_tip(&self, repo: &RepoId, branch: &BranchName, commit: &CommitId) -> Relation {
        self.git.relation_to_tip(repo, branch, commit)
    }

    fn merge_preview(
        &self,
        target: &TargetTip,
        source: &CommitId,
        strategy: MergeStrategy,
    ) -> MergePreview {
        self.git.merge_preview(target, source, strategy)
    }

    fn find_by_expected_result(
        &self,
        repo: &RepoId,
        branch: &BranchName,
        expected_target: &CommitId,
        expected_source: Option<&CommitId>,
        strategy: MergeStrategy,
        expected: &ExpectedResult,
    ) -> Option<CommitId> {
        self.result_visible
            .then(|| {
                self.git.find_by_expected_result(
                    repo,
                    branch,
                    expected_target,
                    expected_source,
                    strategy,
                    expected,
                )
            })
            .flatten()
    }

    fn commit_of_candidate(&self, candidate: &CandidateIdentity) -> Option<CommitId> {
        self.git.commit_of_candidate(candidate)
    }

    fn resolution_diff(&self, auto_merge: &TreeId, resolved: &TreeId) -> ResolutionDiff {
        self.git.resolution_diff(auto_merge, resolved)
    }
}

fn basic_facts(claim: &str, position: usize, ahead: &[&str]) -> ClaimFacts {
    ClaimFactsBuilder::new(claim)
        .accepted_candidate(&format!("tree-{claim}"), T0)
        .queue_position(position, ahead)
        .build()
}

fn set_queue_view(facts: &mut ClaimFacts, position: Option<usize>, ahead: &[&str], tip: &str) {
    set_queue_view_at(facts, position, ahead, CommitId::from(tip));
}

fn set_queue_view_at(
    facts: &mut ClaimFacts,
    position: Option<usize>,
    ahead: &[&str],
    tip: CommitId,
) {
    facts.merge_queue.position = position;
    facts.merge_queue.is_head = position == Some(0);
    facts.merge_queue.ahead = ahead.iter().map(|claim| ClaimId::from(*claim)).collect();
    facts.merge_queue.current_tip = tip.clone();
    let snapshot = Snapshot::new(
        SnapshotKind::GitTargetTip,
        facts.observed_seq,
        SnapshotBody::GitTargetTip(TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: tip,
        }),
    )
    .expect("target-tip snapshot matches its kind");
    facts.snapshots.insert(SnapshotKind::GitTargetTip, snapshot);
}

fn add_ship(
    facts: &mut ClaimFacts,
    target_commit: &str,
    result_tree: &str,
    created_seq: u64,
) -> ShipCandidate {
    let source = facts
        .candidates
        .iter()
        .find(|candidate| candidate.accepted.is_some())
        .expect("fixture has an accepted source candidate");
    let ship = ShipCandidate::new(
        facts.claim.id.clone(),
        source.id.clone(),
        TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: CommitId::from(target_commit),
        },
        MergeStrategy::MergeCommit,
        TreeId::from(result_tree),
        None,
        Seq(created_seq),
    );
    facts.ship_candidates.push(ship.clone());
    ship
}

fn add_final_approval(facts: &mut ClaimFacts) -> DecisionId {
    if let Some(decision) = facts
        .decisions
        .iter()
        .find(|decision| matches!(decision.kind, DecisionKind::FinalApproval(_)))
    {
        return decision.id.clone();
    }
    let source = facts
        .candidates
        .iter()
        .find(|candidate| candidate.accepted.is_some())
        .expect("fixture has an accepted source candidate");
    let work_diff = match &source.identity {
        CandidateIdentity::Git { work_diff, .. } => work_diff.clone(),
        CandidateIdentity::Blob { .. } => panic!("fixture source is a git candidate"),
    };
    let id = DecisionId::from("final-approval");
    facts.decisions.push(Decision {
        id: id.clone(),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::FinalApproval(FinalApproval {
            work_diff,
            spec_version: facts.spec.version,
            source_candidate: source.id.clone(),
            ship_candidate_id: None,
        }),
        seq: Seq(facts.observed_seq.0 + 1),
    });
    id
}

fn add_integration_evidence(
    facts: &mut ClaimFacts,
    ship: &ShipCandidate,
    id: &str,
    verdict: EvidenceVerdict,
) -> EvidenceId {
    let source = facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == ship.source)
        .expect("ship candidate has a source");
    let surfaces = ship.surfaces(source, facts.spec.content_digest()).surfaces;
    let gate = facts
        .gates
        .iter()
        .find(|gate| gate.id.as_ref() == "integration")
        .expect("fixture has the integration gate");
    let required_surfaces = [Surface::Base, Surface::IntegrationTree]
        .into_iter()
        .map(|surface| (surface, surfaces[&surface]))
        .collect();
    let evidence_id = EvidenceId::from(id);
    facts.evidence.push(
        Evidence::new(
            Evidence {
                id: evidence_id.clone(),
                claim: facts.claim.id.clone(),
                subject: EvidenceSubject::ShipCandidate(ship.id.clone()),
                producer: EvidenceProducer::Gate {
                    identity: gate.identity(),
                },
                criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-3")]),
                required_surfaces,
                verdict,
                origin: JobRef {
                    job: JobId::from(format!("origin-{id}")),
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
            },
            Persona::Reviewer,
        )
        .expect("reviewer-origin integration evidence is valid"),
    );
    evidence_id
}

#[test]
fn m2_adv_27_ship_eligibility_excludes_pending_rejected_evidence() {
    let (mut facts, git, target, source_commit) = ready_facts_with_sim_git("claim-m2-adv-27");
    add_ready_ship(&mut facts, &git, &target, &source_commit);
    let ship = facts.ship_candidates.last().unwrap().clone();
    let integration_evidence = facts
        .evidence
        .iter()
        .find(|evidence| evidence.subject == EvidenceSubject::ShipCandidate(ship.id.clone()))
        .expect("ready ship has integration evidence")
        .clone();
    let invalid_input_ship = thala_domain::ids::ShipCandidateId::from("different-ship");
    let stage_id = match facts
        .plan
        .as_ref()
        .unwrap()
        .acceptance_mapping
        .get(&AcceptanceCriterionId::from("AC-3"))
    {
        Some(thala_domain::plan::AcceptanceProducer::Stage(stage)) => stage.clone(),
        other => panic!("AC-3 is an integration stage criterion: {other:?}"),
    };
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == stage_id)
        .expect("integration stage");
    let mut origin = facts.jobs[0].clone();
    origin.r#ref = integration_evidence.origin.clone();
    origin.stage = stage_id;
    origin.persona = Persona::Reviewer;
    origin.agent_model = reviewer_model();
    origin.stage_contract_digest = stage.contract_digest();
    origin.input.candidate_input = None;
    origin.input.ship_candidate_input = Some(invalid_input_ship);
    origin.input.expected_build = None;
    origin.input.seed_inputs.clear();
    let runtime = thala_domain::job::RuntimeEnvelope {
        runtime_instance_id: "m2-adv-27-runtime".into(),
        pid: 27,
        process_start_time: 27,
        process_group_id: 27,
        nonce: "m2-adv-27-nonce".into(),
    };
    origin.state = JobState::Launched(runtime.clone());
    origin.last_runtime_envelope = Some(runtime.clone());
    let result = JobResult {
        binding: JobResultBinding {
            job: origin.r#ref.clone(),
            stage_contract_digest: origin.stage_contract_digest,
            input_manifest_digest: origin.input.digest(),
            runtime_instance_id: runtime.runtime_instance_id,
            resolved_agent_model: origin.agent_model.clone(),
            actual_build: None,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::Value::Null,
        },
        used_skills: Vec::new(),
        result_seq: Seq(640),
        terminal_exit: Some(0),
    };
    facts.jobs.push(origin);
    facts.pending_results.push(result);

    let rejected = assert_both_paths_with_git(&facts, &git, &DeterministicFallback);
    let Derivation::Continue(rejected_step) = rejected else {
        panic!("pending admission denial keeps the claim open: {rejected:?}");
    };
    assert!(
        matches!(
            rejected_step
                .trace
                .criteria
                .iter()
                .find(|evaluation| evaluation.id == AcceptanceCriterionId::from("AC-3"))
                .map(|evaluation| &evaluation.verdict),
            Some(thala_domain::next_step::CriterionVerdict::Missing)
        ),
        "criteria: {:#?}",
        rejected_step.trace.criteria
    );
    let rejected_eligibility = ship_eligibility(
        &facts,
        &ship,
        source_commit.clone(),
        &rejected_step.trace.criteria,
    );
    assert!(matches!(
        rejected_eligibility,
        ShipEligibility::NotEligible(blockers)
            if blockers.contains(&ShipBlocker::IntegrationEvidenceMissing(
                facts.gates.iter().find(|gate| gate.id.as_ref() == "integration").unwrap().identity()
            )) && blockers.contains(&ShipBlocker::ApprovalNeedsRenewal(
                ApprovalRenewalReason::GateNotPassed(
                    facts.gates.iter().find(|gate| gate.id.as_ref() == "integration").unwrap().identity()
                )
            ))
    ));
    assert!(!rejected_step.actions().iter().any(|action| matches!(
        action,
        NextAction::GitOperation(GitOperationIntent::Merge(_))
    )));

    let mut accepted = facts.clone();
    let origin = accepted
        .jobs
        .iter_mut()
        .find(|job| job.r#ref == integration_evidence.origin)
        .unwrap();
    origin.input.ship_candidate_input = Some(ship.id.clone());
    let result = accepted
        .pending_results
        .iter_mut()
        .find(|result| result.binding.job == integration_evidence.origin)
        .unwrap();
    result.binding.input_manifest_digest = origin.input.digest();
    let accepted_derivation = assert_both_paths_with_git(&accepted, &git, &DeterministicFallback);
    let Derivation::Continue(accepted_step) = accepted_derivation else {
        panic!("admissible positive control remains open: {accepted_derivation:?}");
    };
    assert!(matches!(
        accepted_step
            .trace
            .criteria
            .iter()
            .find(|evaluation| evaluation.id == AcceptanceCriterionId::from("AC-3"))
            .map(|evaluation| &evaluation.verdict),
        Some(thala_domain::next_step::CriterionVerdict::Satisfied { .. })
    ));
    assert!(!matches!(
        ship_eligibility(&accepted, &ship, source_commit, &accepted_step.trace.criteria),
        ShipEligibility::NotEligible(ref blockers)
            if blockers.contains(&ShipBlocker::IntegrationEvidenceMissing(
                accepted.gates.iter().find(|gate| gate.id.as_ref() == "integration").unwrap().identity()
            ))
    ));
}

#[test]
fn m2_adv_31_close_waits_for_other_accepted_candidate_ref() {
    let (mut facts, mut git, target, source_commit) = ready_facts_with_sim_git("claim-m2-adv-31");
    let source = facts.candidates[0].clone();
    let build_stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("build"))
        .expect("builder stage")
        .clone();
    let mut builder = facts
        .jobs
        .iter()
        .find(|job| job.persona == Persona::Builder)
        .expect("ready fixture builder")
        .clone();
    let other_job = JobRef {
        job: JobId::from("m2-adv-31-other-builder"),
        attempt: 1,
    };
    builder.r#ref = other_job.clone();
    builder.stage = build_stage.id.clone();
    builder.stage_contract_digest = build_stage.contract_digest();
    builder.reservation = ReservationId::from("m2-adv-31-other-reservation");
    builder.input.candidate_input = None;
    builder.input.ship_candidate_input = None;
    builder.input.expected_build = None;
    builder.input.seed_inputs.clear();
    builder.current = false;
    builder.state = JobState::Terminal { collected: true };
    facts.jobs.push(builder);

    let other_tree = TreeId::from("m2-adv-31-other-tree");
    let other_commit = git.commit(std::slice::from_ref(&target), other_tree.clone());
    let other_work_diff = git
        .patch_id(&other_commit)
        .expect("second accepted candidate has a Git patch id");
    let mut other_acceptance = source.accepted.clone().expect("accepted source");
    other_acceptance.by_job = Some(other_job.clone());
    other_acceptance.by_operation = None;
    other_acceptance.seq = Seq(source.accepted.as_ref().unwrap().seq.0.saturating_sub(1));
    let other = Candidate::new(
        facts.claim.id.clone(),
        CandidateIdentity::Git {
            tree: other_tree.clone(),
            base: target.clone(),
            work_diff: other_work_diff,
        },
        facts.spec.version,
        thala_domain::candidate::Lineage {
            parent: None,
            origin: CandidateOrigin::JobOutput(other_job),
        },
        Some(other_acceptance),
    );
    facts.candidates.push(other.clone());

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
    let CandidateIdentity::Git {
        tree: source_tree, ..
    } = &source.identity
    else {
        unreachable!("ready source is Git")
    };
    let source_ref_operation = OperationId::from("m2-adv-31-source-ref");
    facts.git_operations.push(GitOperation {
        id: source_ref_operation.clone(),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: Some(source_commit.clone()),
        expected_target: None,
        strategy: None,
        expected_result: Some(ExpectedResult::ResultTree(source_tree.clone())),
        ship_candidate: None,
        candidate: Some(source.id.clone()),
        child_candidate: None,
        requested_seq: Seq(facts.observed_seq.0 + 2),
        result: Some(GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: None,
            archive: None,
            completed_seq: Seq(facts.observed_seq.0 + 3),
        }),
    });
    facts.candidate_refs.push(CandidateRefRecord {
        claim: facts.claim.id.clone(),
        candidate: source.id.clone(),
        ref_name: format!("refs/thala/candidates/{}/{}", facts.claim.id, source.id),
        created_by: source_ref_operation,
        recycled_by: None,
        retain_until_unix: None,
    });

    add_ready_ship(&mut facts, &git, &target, &source_commit);
    run_merge(
        &mut facts,
        &mut git,
        &target,
        &source_commit,
        "m2-adv-31-merge",
    );
    let before = assert_both_paths_with_git(&facts, &git, &DeterministicFallback);
    let Derivation::Continue(step) = before else {
        panic!("remaining accepted candidate ref must run before close: {before:?}");
    };
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::GitOperation(GitOperationIntent::CreateCandidateRef { candidate, .. })
            if candidate == &other.id
    )));

    let other_ref_operation = OperationId::from("m2-adv-31-other-ref");
    facts.git_operations.push(GitOperation {
        id: other_ref_operation.clone(),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: Some(other_commit.clone()),
        expected_target: None,
        strategy: None,
        expected_result: Some(ExpectedResult::ResultTree(other_tree.clone())),
        ship_candidate: None,
        candidate: Some(other.id.clone()),
        child_candidate: None,
        requested_seq: Seq(facts.observed_seq.0 + 30),
        result: None,
    });
    let pending = assert_both_paths_with_git(&facts, &git, &DeterministicFallback);
    let Derivation::Continue(pending_step) = pending else {
        panic!("pending candidate ref must keep the claim open: {pending:?}");
    };
    assert!(pending_step.actions().iter().any(|action| matches!(
        action,
        NextAction::Waiting(WaitingCondition::GitOperationPending(operation))
            if operation == &other_ref_operation
    )));
    assert!(
        !pending_step.actions().iter().any(|action| matches!(
            action,
            NextAction::GitOperation(GitOperationIntent::CreateCandidateRef { candidate, .. })
                if candidate == &other.id
        )),
        "a pending operation must not be submitted twice"
    );

    facts
        .git_operations
        .iter_mut()
        .find(|operation| operation.id == other_ref_operation)
        .unwrap()
        .result = Some(GitOperationResult::Succeeded {
        receipt: None,
        ship_candidate: None,
        pr_number: None,
        resync: None,
        archive: None,
        completed_seq: Seq(facts.observed_seq.0 + 31),
    });
    facts.candidate_refs.push(CandidateRefRecord {
        claim: facts.claim.id.clone(),
        candidate: other.id.clone(),
        ref_name: format!("refs/thala/candidates/{}/{}", facts.claim.id, other.id),
        created_by: other_ref_operation,
        recycled_by: None,
        retain_until_unix: None,
    });
    facts
        .candidate_refs
        .sort_by(|left, right| left.candidate.cmp(&right.candidate));
    assert!(matches!(
        assert_both_paths_with_git(&facts, &git, &DeterministicFallback),
        Derivation::Close(Closure::Done(_))
    ));
}

fn add_claim_budget(facts: &mut ClaimFacts) {
    let budget = Budget::new(
        BudgetId::from(format!("budget-{}", facts.claim.id)),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(50),
    )
    .expect("claim budget has matching owner");
    facts.budgets.push(budget);
}

fn reviewer_model() -> AgentModel {
    AgentModel {
        harness: "claude".into(),
        model: "sonnet".into(),
    }
}

fn ready_facts_with_sim_git(claim: &str) -> (ClaimFacts, SimGit, CommitId, CommitId) {
    let mut facts = basic_facts(claim, 0, &[]);
    let repo = facts.claim.repo.clone();
    let branch = facts.claim.target_branch.clone();
    let mut git = SimGit::new();
    let base = git.create_branch(&repo, &branch, "target-base");
    let source_tree = match &facts.candidates[0].identity {
        CandidateIdentity::Git { tree, .. } => tree.clone(),
        CandidateIdentity::Blob { .. } => unreachable!(),
    };
    let source_commit = git.commit(std::slice::from_ref(&base), source_tree.clone());
    let work_diff = git
        .patch_id(&source_commit)
        .expect("simulated source has a patch id");
    let old = facts.candidates[0].clone();
    let replacement = Candidate::new(
        old.claim.clone(),
        CandidateIdentity::Git {
            tree: source_tree,
            base: base.clone(),
            work_diff,
        },
        old.spec_version,
        old.lineage.clone(),
        old.accepted.clone(),
    );
    let old_surfaces = old.surfaces(facts.spec.content_digest()).surfaces;
    let new_surfaces = replacement.surfaces(facts.spec.content_digest()).surfaces;
    for evidence in &mut facts.evidence {
        if evidence.subject == EvidenceSubject::Candidate(old.id.clone()) {
            evidence.subject = EvidenceSubject::Candidate(replacement.id.clone());
            for (surface, old_digest) in &old_surfaces {
                if evidence.required_surfaces.get(surface) == Some(old_digest) {
                    evidence
                        .required_surfaces
                        .insert(*surface, new_surfaces[surface]);
                }
            }
        }
    }
    facts.candidates[0] = replacement;
    facts.merge_queue.current_tip = base.clone();
    let target_snapshot = Snapshot::new(
        SnapshotKind::GitTargetTip,
        facts.observed_seq,
        SnapshotBody::GitTargetTip(TargetTip {
            repo,
            branch,
            commit: base.clone(),
        }),
    )
    .expect("target-tip snapshot matches its kind");
    facts
        .snapshots
        .insert(SnapshotKind::GitTargetTip, target_snapshot);
    (facts, git, base, source_commit)
}

fn add_ready_ship(facts: &mut ClaimFacts, git: &SimGit, target: &CommitId, source: &CommitId) {
    let target_tip = TargetTip {
        repo: facts.claim.repo.clone(),
        branch: facts.claim.target_branch.clone(),
        commit: target.clone(),
    };
    let preview = git.merge_preview(&target_tip, source, MergeStrategy::MergeCommit);
    let ship = ShipCandidate::new(
        facts.claim.id.clone(),
        facts.candidates[0].id.clone(),
        target_tip,
        MergeStrategy::MergeCommit,
        preview.result_tree,
        None,
        Seq(facts.observed_seq.0 + 2),
    );
    facts.ship_candidates.push(ship.clone());
    add_integration_evidence(
        facts,
        &ship,
        &format!("integration-{}", ship.id),
        EvidenceVerdict::Pass,
    );
    add_final_approval(facts);
}

fn update_live_tip(facts: &mut ClaimFacts, tip: CommitId) {
    facts.merge_queue.current_tip = tip.clone();
    let snapshot = Snapshot::new(
        SnapshotKind::GitTargetTip,
        facts.observed_seq,
        SnapshotBody::GitTargetTip(TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: tip,
        }),
    )
    .expect("target-tip snapshot matches its kind");
    facts.snapshots.insert(SnapshotKind::GitTargetTip, snapshot);
}

fn merge_action(
    facts: &ClaimFacts,
    git: &dyn GitHistoryPort,
) -> thala_domain::ship_candidate::ShipBinding {
    let derivation = assert_both_paths_with_git(facts, git, &DeterministicFallback);
    let Derivation::Continue(step) = derivation else {
        panic!("ready fixture closed before merge");
    };
    step.actions()
        .iter()
        .find_map(|action| match action {
            NextAction::GitOperation(GitOperationIntent::Merge(binding)) => Some(binding.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("expected merge intent; actions: {:?}", step.actions()))
}

fn run_merge(
    facts: &mut ClaimFacts,
    git: &mut SimGit,
    target: &CommitId,
    source: &CommitId,
    operation_id: &str,
) -> GitOperation {
    let binding = merge_action(facts, git);
    assert_eq!(binding.expected_target().commit, *target);
    assert_eq!(binding.source_commit(), source);
    let mut operation = GitOperation::merge(
        OperationId::from(operation_id),
        facts.claim.id.clone(),
        &binding,
        Seq(facts.observed_seq.0 + 10),
    );
    operation.result = Some(
        git.execute(&operation)
            .expect("merge has a definitive receipt"),
    );
    facts.git_operations.push(operation.clone());
    operation
}

#[test]
fn c7_base_abc_only_head_ships() {
    let key = MergeQueueKey {
        repo: RepoId::from("repo"),
        branch: BranchName::from("main"),
    };
    let mut queue = MergeQueue {
        key,
        entries: Vec::new(),
    };
    for (claim, seq) in [("claim-a", 1), ("claim-b", 2), ("claim-c", 3)] {
        queue = merge_queue_apply(
            &queue,
            &MergeQueueEvent::ClaimReady {
                claim: ClaimId::from(claim),
                seq: Seq(seq),
            },
        );
    }
    assert_eq!(queue.entries[0].claim, ClaimId::from("claim-a"));
    assert!(
        queue
            .view_for(&ClaimId::from("claim-a"), CommitId::from(T0))
            .is_head
    );

    let (mut a, mut a_git, a_target, a_source) = ready_facts_with_sim_git("claim-a");
    add_ready_ship(&mut a, &a_git, &a_target, &a_source);
    let a_merge = run_merge(&mut a, &mut a_git, &a_target, &a_source, "merge-claim-a");
    let a_tip = match a_merge.result.as_ref().unwrap() {
        GitOperationResult::Succeeded {
            receipt: Some(receipt),
            ..
        } => receipt.commit.clone(),
        other => panic!("A must merge with a receipt, got {other:?}"),
    };
    assert_eq!(a_git.tip(&a.claim.repo, &a.claim.target_branch), a_tip);

    let mut b = ClaimFactsBuilder::scenario_b();
    let old_b_ship = add_ship(&mut b, T0, "result-b-t0", 106);
    add_integration_evidence(
        &mut b,
        &old_b_ship,
        "integration-b-t0",
        EvidenceVerdict::Pass,
    );
    add_final_approval(&mut b);
    let b_step = assert_both_paths(&b, &DeterministicFallback);
    let Derivation::Continue(b_step) = b_step else {
        unreachable!()
    };
    assert!(b_step.actions().iter().any(|action| matches!(
        action,
        NextAction::Waiting(WaitingCondition::MergeQueueTurn { ahead })
            if ahead == &[ClaimId::from("claim-a")]
    )));
    assert_eq!(
        b_step.trace.reconciled.active_ship,
        Some(old_b_ship.clone())
    );
    assert!(!b_step.actions().iter().any(|action| matches!(
        action,
        NextAction::GitOperation(
            GitOperationIntent::FormShipCandidate { .. } | GitOperationIntent::Merge(_)
        )
    )));

    let c = ClaimFactsBuilder::scenario_c();
    let c_step = assert_both_paths(&c, &DeterministicFallback);
    let Derivation::Continue(c_step) = c_step else {
        unreachable!()
    };
    assert!(c_step.actions().iter().any(|action| matches!(
        action,
        NextAction::Waiting(WaitingCondition::MergeQueueTurn { ahead })
            if ahead == &[ClaimId::from("claim-a"), ClaimId::from("claim-b")]
    )));

    queue = merge_queue_apply(
        &queue,
        &MergeQueueEvent::HeadMerged {
            claim: ClaimId::from("claim-a"),
            ready_seq: Seq(1),
        },
    );
    let mut b_after_a = b;
    set_queue_view_at(&mut b_after_a, Some(1), &["claim-a"], a_tip.clone());
    b_after_a.merge_queue = queue.view_for(&b_after_a.claim.id, a_tip.clone());
    assert!(b_after_a.merge_queue.is_head);
    let b_after_a_step = assert_both_paths(&b_after_a, &DeterministicFallback);
    let Derivation::Continue(b_after_a_step) = b_after_a_step else {
        unreachable!()
    };
    assert_eq!(b_after_a_step.trace.reconciled.active_ship, None);
    assert_eq!(b_after_a_step.trace.reconciled.current_tip, a_tip);
    assert!(b_after_a_step.actions().iter().any(|action| matches!(
        action,
        NextAction::GitOperation(GitOperationIntent::FormShipCandidate { target, .. })
            if target.commit == a_tip
    )));

    let mut c_after_a = ClaimFactsBuilder::scenario_c();
    set_queue_view_at(
        &mut c_after_a,
        Some(2),
        &["claim-a", "claim-b"],
        a_tip.clone(),
    );
    c_after_a.merge_queue = queue.view_for(&c_after_a.claim.id, a_tip.clone());
    assert_eq!(c_after_a.merge_queue.ahead, vec![ClaimId::from("claim-b")]);
    let c_after_a_step = assert_both_paths(&c_after_a, &DeterministicFallback);
    let Derivation::Continue(c_after_a_step) = c_after_a_step else {
        unreachable!()
    };
    assert!(c_after_a_step.actions().iter().any(|action| matches!(
        action,
        NextAction::Waiting(WaitingCondition::MergeQueueTurn { ahead })
            if ahead == &[ClaimId::from("claim-b")]
    )));
    assert!(queue.view_for(&ClaimId::from("claim-b"), a_tip).is_head);
}

#[test]
fn c7_a_integration_fail_blocks_merge_review_reused() {
    let mut facts = ClaimFactsBuilder::scenario_b();
    set_queue_view(&mut facts, Some(0), &[], T1);
    let stale = add_ship(&mut facts, T0, "result-t0", 101);
    let stale_evidence =
        add_integration_evidence(&mut facts, &stale, "integration-t0", EvidenceVerdict::Pass);
    let d1 = add_ship(&mut facts, T1, "result-d1", 102);
    let failed_evidence = add_integration_evidence(
        &mut facts,
        &d1,
        "integration-d1-fail",
        EvidenceVerdict::Fail {
            findings: vec![Finding {
                id: "integration-failed".into(),
                disposition: FindingDisposition::Repair,
            }],
        },
    );
    add_final_approval(&mut facts);
    add_claim_budget(&mut facts);

    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let Derivation::Continue(step) = derivation else {
        panic!("integration failure is not done")
    };
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::ReadyJob(job)
            if job.stage == StageId::from("build")
                && job.input.ship_candidate_input == Some(d1.id.clone())
    )));
    assert!(step.trace.producers.iter().any(|producer| matches!(
        producer,
        thala_domain::next_step::Producer::Stage {
            stage,
            input: StageInput::ShipCandidate,
            reason: thala_domain::next_step::ProduceReason::IntegrationRepair { evidence },
        } if stage == &StageId::from("build") && evidence == &failed_evidence
    )));
    assert_eq!(
        step.trace.queue_event,
        Some(MergeQueueEvent::ClaimNotReady(facts.claim.id.clone()))
    );
    assert!(!step.actions().iter().any(|action| matches!(
        action,
        NextAction::GitOperation(GitOperationIntent::Merge(_))
    )));

    let source = facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == d1.source)
        .unwrap();
    let surfaces = source.surfaces(facts.spec.content_digest());
    let pins = facts
        .plan
        .as_ref()
        .unwrap()
        .gate_pins
        .iter()
        .map(|pin| pin.identity())
        .collect::<Vec<_>>();
    let review = facts
        .evidence
        .iter()
        .find(|evidence| {
            matches!(evidence.producer, EvidenceProducer::Reviewer { .. })
                && evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-2"))
        })
        .unwrap();
    assert_eq!(
        evidence_applicability(
            review,
            &EvidenceSubject::Candidate(source.id.clone()),
            &surfaces,
            &pins,
        ),
        Applicability::Applicable
    );
    let stale = facts
        .evidence
        .iter()
        .find(|evidence| evidence.id == stale_evidence)
        .unwrap();
    let d1_surfaces = d1.surfaces(source, facts.spec.content_digest());
    assert_eq!(
        evidence_applicability(
            stale,
            &EvidenceSubject::ShipCandidate(d1.id.clone()),
            &d1_surfaces,
            &pins,
        ),
        Applicability::NotApplicable(NotApplicableReason::SubjectMismatch)
    );
    assert_eq!(
        ship_eligibility(
            &facts,
            &d1,
            CommitId::from("source-b"),
            &step.trace.criteria,
        ),
        ShipEligibility::NotEligible(vec![ShipBlocker::IntegrationEvidenceFailed(
            failed_evidence.clone(),
        )])
    );

    let mut queue = queue_abc();
    queue = merge_queue_apply(
        &queue,
        &MergeQueueEvent::HeadMerged {
            claim: ClaimId::from("claim-a"),
            ready_seq: Seq(1),
        },
    );
    queue = merge_queue_apply(
        &queue,
        &MergeQueueEvent::ClaimNotReady(ClaimId::from("claim-b")),
    );
    assert!(
        queue
            .view_for(&ClaimId::from("claim-c"), CommitId::from(T1))
            .is_head
    );
    let mut c = basic_facts("claim-c", 2, &["claim-a", "claim-b"]);
    set_queue_view(&mut c, Some(2), &["claim-a", "claim-b"], T1);
    c.merge_queue = queue.view_for(&c.claim.id, CommitId::from(T1));
    assert!(c.merge_queue.is_head);
    let c_step = assert_both_paths(&c, &DeterministicFallback);
    let Derivation::Continue(c_step) = c_step else {
        unreachable!()
    };
    assert!(c_step.actions().iter().any(|action| matches!(
        action,
        NextAction::GitOperation(GitOperationIntent::FormShipCandidate { target, .. })
            if target.commit == CommitId::from(T1)
    )));

    add_repaired_candidate(&mut facts, "tree-b-repaired", T1);
    set_queue_view(&mut facts, None, &[], T1);
    let reentry = assert_both_paths(&facts, &DeterministicFallback);
    let Derivation::Continue(reentry) = reentry else {
        unreachable!()
    };
    let Some(MergeQueueEvent::ClaimReady { claim, seq }) = reentry.trace.queue_event.clone() else {
        panic!("repaired claim must re-enter the queue")
    };
    assert_eq!(claim, ClaimId::from("claim-b"));
    queue = merge_queue_apply(&queue, &MergeQueueEvent::ClaimReady { claim, seq });
    assert_eq!(
        queue
            .entries
            .iter()
            .map(|entry| entry.claim.clone())
            .collect::<Vec<_>>(),
        [ClaimId::from("claim-c"), ClaimId::from("claim-b")]
    );
}

#[test]
fn c7_a_missing_integration_keeps_head() {
    let mut facts = ClaimFactsBuilder::scenario_b();
    set_queue_view(&mut facts, Some(0), &[], T1);
    let d1 = add_ship(&mut facts, T1, "result-d1-missing", 102);
    add_final_approval(&mut facts);
    add_claim_budget(&mut facts);
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let Derivation::Continue(step) = derivation else {
        panic!("missing evidence is not done")
    };
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::ReadyJob(job)
            if job.stage == StageId::from("integration-gate")
                && job.input.ship_candidate_input == Some(d1.id.clone())
    )));
    assert_eq!(step.trace.queue_event, None);
    let mut queue = queue_abc();
    queue = merge_queue_apply(
        &queue,
        &MergeQueueEvent::HeadMerged {
            claim: ClaimId::from("claim-a"),
            ready_seq: Seq(1),
        },
    );
    assert!(
        queue
            .view_for(&ClaimId::from("claim-b"), CommitId::from(T1))
            .is_head
    );
    assert!(
        !queue
            .view_for(&ClaimId::from("claim-c"), CommitId::from(T1))
            .is_head
    );
    let mut c = ClaimFactsBuilder::scenario_c();
    set_queue_view(&mut c, Some(1), &["claim-b"], T1);
    let c_step = assert_both_paths(&c, &DeterministicFallback);
    let Derivation::Continue(c_step) = c_step else {
        unreachable!()
    };
    assert!(c_step.actions().iter().any(|action| matches!(
        action,
        NextAction::Waiting(WaitingCondition::MergeQueueTurn { ahead })
            if ahead == &[ClaimId::from("claim-b")]
    )));
}

#[test]
fn c7_b_cas_mismatch_rebuilds_d2_and_rebinds() {
    let (mut facts, mut git, _t0, source) = ready_facts_with_sim_git("claim-c7-b");
    let t1 = git.advance(&facts.claim.repo, &facts.claim.target_branch, T1);
    update_live_tip(&mut facts, t1.clone());
    let d1_seq = facts.observed_seq.0 + 2;
    let d1 = add_ship(&mut facts, t1.as_ref(), "result-d1", d1_seq);
    add_integration_evidence(&mut facts, &d1, "integration-d1", EvidenceVerdict::Pass);
    let approval = add_final_approval(&mut facts);
    let d1_binding = merge_action(&facts, &git);
    assert_eq!(d1_binding.expected_target().commit, t1);
    assert_eq!(d1_binding.approval(), &approval);
    let stale_op = GitOperation::merge(
        OperationId::from("merge-d1"),
        facts.claim.id.clone(),
        &d1_binding,
        Seq(facts.observed_seq.0 + 10),
    );
    let t2 = git.advance(&facts.claim.repo, &facts.claim.target_branch, T2);
    assert_eq!(git.tip(&facts.claim.repo, &facts.claim.target_branch), t2);
    let stale_expected_result = stale_op.expected_result.clone().unwrap();
    let cas = git.execute(&stale_op).expect("CAS mismatch is definitive");
    assert!(matches!(
        &cas,
        GitOperationResult::Failed {
            failure: GitOperationFailure::ExpectedTargetMismatch { actual },
            ..
        } if actual == &t2
    ));
    assert_eq!(git.tip(&facts.claim.repo, &facts.claim.target_branch), t2);
    assert_eq!(
        git.find_by_expected_result(
            &facts.claim.repo,
            &facts.claim.target_branch,
            &stale_op.expected_target.as_ref().unwrap().commit,
            stale_op.expected_source.as_ref(),
            stale_op.strategy.unwrap(),
            &stale_expected_result,
        ),
        None,
        "CAS failure leaves the expected merge result out of history"
    );
    facts.git_operations.push(GitOperation {
        result: Some(cas),
        ..stale_op
    });
    update_live_tip(&mut facts, t2.clone());

    let rebuild = assert_both_paths_with_git(&facts, &git, &DeterministicFallback);
    let Derivation::Continue(rebuild) = rebuild else {
        unreachable!()
    };
    assert!(rebuild.actions().iter().any(|action| matches!(
        action,
        NextAction::GitOperation(GitOperationIntent::FormShipCandidate { target, .. })
            if target.commit == t2
    )));
    let old_integration = facts
        .evidence
        .iter()
        .find(|evidence| evidence.id == EvidenceId::from("integration-d1"))
        .unwrap()
        .clone();
    let d2_target = TargetTip {
        repo: facts.claim.repo.clone(),
        branch: facts.claim.target_branch.clone(),
        commit: t2.clone(),
    };
    let preview = git.merge_preview(&d2_target, &source, MergeStrategy::MergeCommit);
    let d2 = ShipCandidate::new(
        facts.claim.id.clone(),
        facts.candidates[0].id.clone(),
        d2_target,
        MergeStrategy::MergeCommit,
        preview.result_tree,
        None,
        Seq(facts.observed_seq.0 + 20),
    );
    facts.ship_candidates.push(d2.clone());
    add_integration_evidence(&mut facts, &d2, "integration-d2", EvidenceVerdict::Pass);
    let source_candidate = facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == d2.source)
        .unwrap();
    assert_eq!(
        evidence_applicability(
            &old_integration,
            &EvidenceSubject::ShipCandidate(d2.id.clone()),
            &d2.surfaces(source_candidate, facts.spec.content_digest()),
            &facts
                .plan
                .as_ref()
                .unwrap()
                .gate_pins
                .iter()
                .map(|pin| pin.identity())
                .collect::<Vec<_>>(),
        ),
        Applicability::NotApplicable(NotApplicableReason::SubjectMismatch)
    );
    let d2_derivation = assert_both_paths_with_git(&facts, &git, &DeterministicFallback);
    let Derivation::Continue(d2_step) = d2_derivation else {
        unreachable!()
    };
    let d2_merge_action = d2_step
        .actions()
        .iter()
        .find(|action| {
            matches!(
                action,
                NextAction::GitOperation(GitOperationIntent::Merge(_))
            )
        })
        .expect("D2 is ready to merge");
    let (decisions_before, decisions_after) =
        admit_with_store_decision_rows(&facts, &d2_step, d2_merge_action)
            .expect("admit D2 Merge through SQLite");
    assert_eq!(decisions_before.len(), 1, "one final approval is persisted");
    assert_eq!(decisions_before[0].id, approval);
    assert!(matches!(
        &decisions_before[0].kind,
        DecisionKind::FinalApproval(_)
    ));
    assert_eq!(
        decisions_after.len(),
        1,
        "admitting the non-conflict D2 Merge creates no decision row"
    );
    assert_eq!(
        decisions_after, decisions_before,
        "the persisted row remains the original FinalApproval"
    );
    let d2_binding = match d2_merge_action {
        NextAction::GitOperation(GitOperationIntent::Merge(binding)) => binding,
        _ => unreachable!(),
    };
    assert_eq!(d2_binding.expected_target().commit, t2);
    assert_eq!(d2_binding.approval(), &approval);
    assert_eq!(
        d2_binding.approval_applicability(),
        &ApprovalApplicability::Reusable
    );
    let final_approval = facts
        .decisions
        .iter()
        .find_map(|decision| match &decision.kind {
            DecisionKind::FinalApproval(approval) => Some(approval),
            _ => None,
        })
        .expect("fixture retains its original final approval");
    assert_eq!(
        &decisions_after[0].kind,
        &DecisionKind::FinalApproval(final_approval.clone()),
        "the SQLite row is the original approval payload"
    );
    let d2_source = facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == d2.source)
        .unwrap();
    assert_eq!(
        approval_applicability(
            final_approval,
            d2_source,
            &facts.candidates,
            facts.spec.version,
            Ok(()),
        ),
        ApprovalApplicability::Reusable
    );
    assert_eq!(d2_step.trace.derived_approval, None);
    assert_eq!(
        facts
            .decisions
            .iter()
            .filter(|decision| matches!(decision.kind, DecisionKind::DerivedApproval { .. }))
            .count(),
        0
    );
}

#[test]
fn c7_c_strategy_or_tree_mismatch_not_done() {
    for mismatch in ["strategy", "tree"] {
        let (mut facts, mut git, target, source) =
            ready_facts_with_sim_git(&format!("claim-c7-c-{mismatch}"));
        add_ready_ship(&mut facts, &git, &target, &source);
        if mismatch == "strategy" {
            git.force_strategy(MergeStrategy::Squash);
        } else {
            git.tamper_next_merge_tree(TreeId::from("tampered-tree"));
        }
        let binding = merge_action(&facts, &git);
        let mut operation = GitOperation::merge(
            OperationId::from(format!("merge-{mismatch}")),
            facts.claim.id.clone(),
            &binding,
            Seq(facts.observed_seq.0 + 10),
        );
        operation.result = Some(git.execute(&operation).expect("merge produced a receipt"));
        let reconciliation =
            reconcile_merge(&operation, facts.ship_candidates.last().unwrap(), &git);
        let expected_reconciliation = if mismatch == "strategy" {
            MergeReconciliation::StrategyMismatch {
                expected: MergeStrategy::MergeCommit,
                actual: MergeStrategy::Squash,
            }
        } else {
            MergeReconciliation::TreeMismatch {
                expected: facts.ship_candidates.last().unwrap().result_tree.clone(),
                actual: TreeId::from("tampered-tree"),
            }
        };
        assert_eq!(reconciliation, expected_reconciliation);
        facts.git_operations.push(operation);
        let derivation = assert_both_paths_with_git(&facts, &git, &DeterministicFallback);
        let Derivation::Continue(step) = derivation else {
            panic!("mismatched merge must not close")
        };
        assert!(step.actions().iter().any(|action| {
            action
                == &NextAction::AskMainAgent(Question::ResolveBlocked(
                    thala_domain::next_step::BlockedReason::MergeResultMismatch(
                        expected_reconciliation.clone(),
                    ),
                ))
        }));
        assert!(!matches!(facts.claim.closure, Some(Closure::Done(_))));
        assert!(!step.actions().iter().any(|action| matches!(
            action,
            NextAction::GitOperation(GitOperationIntent::Merge(_))
        )));
    }
}

#[test]
fn v8_r1_external_advance_after_merge_still_done() {
    let (mut facts, mut git, target, source) = ready_facts_with_sim_git("claim-v8-r1");
    add_ready_ship(&mut facts, &git, &target, &source);
    let operation = run_merge(&mut facts, &mut git, &target, &source, "merge-v8-r1");
    let merge_commit = match operation.result.as_ref().unwrap() {
        GitOperationResult::Succeeded {
            receipt: Some(receipt),
            ..
        } => receipt.commit.clone(),
        other => panic!("expected merge receipt, got {other:?}"),
    };
    let later_tip = git.advance(
        &facts.claim.repo,
        &facts.claim.target_branch,
        "external-claim",
    );
    update_live_tip(&mut facts, later_tip);
    assert_eq!(
        reconcile_merge(&operation, facts.ship_candidates.last().unwrap(), &git,),
        MergeReconciliation::Done { merge_commit }
    );
    assert!(matches!(
        assert_both_paths_with_git(&facts, &git, &DeterministicFallback),
        Derivation::Close(Closure::Done(_))
    ));
}

#[test]
fn v8_r2_receipt_lost_recovered_without_remerge() {
    let (mut facts, mut git, target, source) = ready_facts_with_sim_git("claim-v8-r2-receipt");
    add_ready_ship(&mut facts, &git, &target, &source);
    git.drop_receipt();
    let operation = run_merge(
        &mut facts,
        &mut git,
        &target,
        &source,
        "merge-v8-r2-receipt",
    );
    let reconciliation = reconcile_merge(&operation, facts.ship_candidates.last().unwrap(), &git);
    assert!(matches!(
        reconciliation,
        MergeReconciliation::ReceiptMissingRecovered { .. }
    ));
    assert_eq!(git.execute_calls(), 1);
    assert!(matches!(
        assert_both_paths_with_git(&facts, &git, &DeterministicFallback),
        Derivation::Close(Closure::Done(_))
    ));
    assert_eq!(git.execute_calls(), 1);
}

#[test]
fn v8_receipt_missing_same_tree_before_expected_target_stays_pending() {
    let repo = RepoId::from("astra/repo");
    let branch = BranchName::from("main");
    let mut git = SimGit::new();
    let t0 = git.create_branch(&repo, &branch, "tree-base");
    let earlier = git.commit(std::slice::from_ref(&t0), TreeId::from("tree-x"));
    let target = git.commit(std::slice::from_ref(&earlier), TreeId::from("tree-revert"));
    git.move_tip(&repo, &branch, &target);
    let source = git.commit(std::slice::from_ref(&t0), TreeId::from("tree-source"));
    let ship = ShipCandidate::new(
        ClaimId::from("astra-claim"),
        thala_domain::ids::CandidateId::from("astra-candidate"),
        TargetTip {
            repo: repo.clone(),
            branch: branch.clone(),
            commit: target.clone(),
        },
        MergeStrategy::Squash,
        TreeId::from("tree-x"),
        None,
        Seq(30),
    );
    let operation = GitOperation {
        id: OperationId::from("astra-merge"),
        claim: ClaimId::from("astra-claim"),
        kind: GitOperationKind::Merge,
        expected_source: Some(source),
        expected_target: Some(TargetTip {
            repo,
            branch,
            commit: target,
        }),
        strategy: Some(MergeStrategy::Squash),
        expected_result: Some(ExpectedResult::ResultTree(TreeId::from("tree-x"))),
        ship_candidate: Some(ship.id.clone()),
        candidate: None,
        child_candidate: None,
        requested_seq: Seq(31),
        result: None,
    };

    assert_eq!(git.tree_of(&earlier), Some(TreeId::from("tree-x")));
    let expected_target = operation.expected_target.as_ref().unwrap();
    assert_eq!(
        git.find_by_expected_result(
            &expected_target.repo,
            &expected_target.branch,
            &expected_target.commit,
            operation.expected_source.as_ref(),
            operation.strategy.unwrap(),
            operation.expected_result.as_ref().unwrap(),
        ),
        None,
        "same tree without the expected target parent is not a merge result"
    );
    assert_eq!(
        reconcile_merge(&operation, &ship, &git),
        MergeReconciliation::Pending,
        "an ancestor tree match whose parent is not the expected target is not this merge"
    );
}

#[test]
fn derive_uses_live_tip_when_snapshot_and_simulated_git_diverge() {
    let (mut facts, mut git, t0, source) = ready_facts_with_sim_git("astra-live-tip");
    add_ready_ship(&mut facts, &git, &t0, &source);
    let t1 = git.advance(&facts.claim.repo, &facts.claim.target_branch, "target-T1");
    assert_eq!(
        facts.merge_queue.current_tip, t0,
        "fixture keeps the stored T0 hint"
    );

    let derivation = assert_both_paths_with_git(&facts, &git, &DeterministicFallback);
    let Derivation::Continue(step) = derivation else {
        panic!("claim should remain open");
    };
    assert!(
        step.actions().iter().any(|action| matches!(
            action,
            NextAction::GitOperation(GitOperationIntent::FormShipCandidate { target, .. })
                if target.commit == t1
        )),
        "actions={:?}",
        step.actions()
    );
    assert!(step.diagnostics.iter().any(|diagnostic| matches!(
        diagnostic,
        thala_domain::next_step::Diagnostic::ResourcePolicy(message)
            if message.contains("tip")
    )));
}

#[test]
fn v8_r2_unknown_outcome_stays_pending_then_done_without_remerge() {
    let (mut facts, mut git, target, source) = ready_facts_with_sim_git("claim-v8-r2-unknown");
    add_ready_ship(&mut facts, &git, &target, &source);
    let binding = merge_action(&facts, &git);
    let operation = GitOperation::merge(
        OperationId::from("merge-v8-r2-unknown"),
        facts.claim.id.clone(),
        &binding,
        Seq(facts.observed_seq.0 + 10),
    );
    git.inject_outcome_unknown();
    assert_eq!(
        git.execute(&operation),
        Err(thala_domain::git_operation::OutcomeUnknown)
    );
    facts.git_operations.push(operation.clone());

    let hidden_history = HistoryLookup {
        git: &git,
        result_visible: false,
    };
    let pending = assert_both_paths_with_git(&facts, &hidden_history, &DeterministicFallback);
    let Derivation::Continue(pending) = pending else {
        panic!("unknown outcome remains pending")
    };
    assert!(pending.actions().contains(&NextAction::Waiting(
        WaitingCondition::GitOperationPending(operation.id.clone())
    )));
    assert!(!pending.actions().iter().any(|action| matches!(
        action,
        NextAction::GitOperation(GitOperationIntent::Merge(_))
    )));
    assert!(matches!(
        reconcile_merge(
            &operation,
            facts.ship_candidates.last().unwrap(),
            &hidden_history,
        ),
        MergeReconciliation::Pending
    ));
    let visible_history = HistoryLookup {
        git: &git,
        result_visible: true,
    };
    assert!(matches!(
        reconcile_merge(
            &operation,
            facts.ship_candidates.last().unwrap(),
            &visible_history,
        ),
        MergeReconciliation::ReceiptMissingRecovered { .. }
    ));
    assert!(matches!(
        assert_both_paths_with_git(&facts, &visible_history, &DeterministicFallback),
        Derivation::Close(Closure::Done(_))
    ));
    assert_eq!(git.execute_calls(), 1);

    let (mut rejected_facts, mut rejected_git, rejected_target, rejected_source) =
        ready_facts_with_sim_git("claim-v8-r2-provider-rejected");
    add_ready_ship(
        &mut rejected_facts,
        &rejected_git,
        &rejected_target,
        &rejected_source,
    );
    let rejected_binding = merge_action(&rejected_facts, &rejected_git);
    let mut rejected_operation = GitOperation::merge(
        OperationId::from("merge-v8-r2-provider-rejected"),
        rejected_facts.claim.id.clone(),
        &rejected_binding,
        Seq(rejected_facts.observed_seq.0 + 10),
    );
    rejected_git.reject_next("provider_rejected", "fixture rejection");
    rejected_operation.result = Some(
        rejected_git
            .execute(&rejected_operation)
            .expect("provider rejection is a definitive result"),
    );
    assert!(matches!(
        rejected_operation.result,
        Some(GitOperationResult::Failed {
            failure: GitOperationFailure::ProviderRejected { .. },
            ..
        })
    ));
    assert_eq!(
        reconcile_merge(
            &rejected_operation,
            rejected_facts.ship_candidates.last().unwrap(),
            &rejected_git,
        ),
        MergeReconciliation::NotInHistory
    );
    rejected_facts.git_operations.push(rejected_operation);
    let Derivation::Continue(rejected_step) =
        assert_both_paths_with_git(&rejected_facts, &rejected_git, &DeterministicFallback)
    else {
        panic!("definitive provider rejection returns claim to the queue")
    };
    assert_eq!(
        rejected_step.trace.queue_event,
        Some(MergeQueueEvent::ClaimNotReady(
            rejected_facts.claim.id.clone()
        ))
    );
    assert!(rejected_step.actions().iter().any(|action| matches!(
        action,
        NextAction::GitOperation(GitOperationIntent::FormShipCandidate { target, .. })
            if target.commit == rejected_target
    )));
}

#[test]
fn s7_4_done_requires_closing_operations() {
    let (mut facts, mut git, target, source) = ready_facts_with_sim_git("claim-s7-4");
    facts
        .plan
        .as_mut()
        .unwrap()
        .required_closing_operations
        .insert(GitOperationKind::CloseIssue);
    facts
        .authorization
        .allowed_git_operations
        .insert(GitOperationKind::CloseIssue);
    add_ready_ship(&mut facts, &git, &target, &source);
    let merge = run_merge(&mut facts, &mut git, &target, &source, "merge-s7-4");
    let waiting = assert_both_paths_with_git(&facts, &git, &DeterministicFallback);
    let Derivation::Continue(waiting) = waiting else {
        panic!("closing operation is required")
    };
    assert_eq!(
        waiting.actions(),
        &[NextAction::GitOperation(GitOperationIntent::CloseIssue)]
    );

    facts.git_operations.push(GitOperation {
        id: OperationId::from("close-issue-s7-4"),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::CloseIssue,
        expected_source: None,
        expected_target: None,
        strategy: None,
        expected_result: None,
        ship_candidate: None,
        candidate: None,
        child_candidate: None,
        requested_seq: Seq(merge.requested_seq.0 + 2),
        result: Some(GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            archive: None,
            completed_seq: Seq(merge.requested_seq.0 + 3),

            resync: None,
        }),
    });
    assert!(matches!(
        assert_both_paths_with_git(&facts, &git, &DeterministicFallback),
        Derivation::Close(Closure::Done(_))
    ));
}

proptest! {
    #[test]
    fn s12a_queue_order_fifo(
        ready_sequences in prop::collection::btree_set(1u64..10_000, 3),
        insertion_order in any::<[u8; 3]>(),
        sequence_assignment in any::<[u8; 3]>()
    ) {
        let ready_sequences = ready_sequences.into_iter().collect::<Vec<_>>();
        let mut claim_order = [0usize, 1, 2];
        claim_order.sort_by_key(|index| (insertion_order[*index], *index));
        let mut sequence_order = [0usize, 1, 2];
        sequence_order.sort_by_key(|index| (sequence_assignment[*index], *index));
        let claims = ["claim-a", "claim-b", "claim-c"];
        let mut assigned_sequences = [0u64; 3];
        for (claim_index, seq) in sequence_order.iter().copied().zip(ready_sequences.iter().copied()) {
            assigned_sequences[claim_index] = seq;
        }

        let mut queue = MergeQueue {
            key: MergeQueueKey {
                repo: RepoId::from("repo"),
                branch: BranchName::from("main"),
            },
            entries: Vec::new(),
        };
        for claim_index in claim_order {
            queue = merge_queue_apply(
                &queue,
                &MergeQueueEvent::ClaimReady {
                    claim: ClaimId::from(claims[claim_index]),
                    seq: Seq(assigned_sequences[claim_index]),
                },
            );
        }

        let minimum_claim = claims[
            assigned_sequences
                .iter()
                .enumerate()
                .min_by_key(|(_, seq)| *seq)
                .unwrap()
                .0
        ];
        for claim in claims {
            let view = queue.view_for(&ClaimId::from(claim), CommitId::from(T0));
            prop_assert_eq!(view.is_head, claim == minimum_claim);
        }
        prop_assert_eq!(
            queue.entries.first().map(|entry| entry.claim.clone()),
            Some(ClaimId::from(minimum_claim))
        );
    }
}

fn queue_abc() -> MergeQueue {
    let mut queue = MergeQueue {
        key: MergeQueueKey {
            repo: RepoId::from("repo"),
            branch: BranchName::from("main"),
        },
        entries: Vec::new(),
    };
    for (claim, seq) in [("claim-a", 1), ("claim-b", 2), ("claim-c", 3)] {
        queue = merge_queue_apply(
            &queue,
            &MergeQueueEvent::ClaimReady {
                claim: ClaimId::from(claim),
                seq: Seq(seq),
            },
        );
    }
    queue
}

fn merge_queue_apply(queue: &MergeQueue, event: &MergeQueueEvent) -> MergeQueue {
    let (next, _) = merge_queue_reduce(queue, event).expect("test event matches queue head");
    next
}

fn add_repaired_candidate(facts: &mut ClaimFacts, tree: &str, base: &str) {
    let old = facts.candidates[0].clone();
    let job_ref = JobRef {
        job: JobId::from("job-repair-b"),
        attempt: 1,
    };
    let candidate = Candidate::new(
        facts.claim.id.clone(),
        CandidateIdentity::Git {
            tree: TreeId::from(tree),
            base: CommitId::from(base),
            work_diff: WorkDiffId::from(format!("wd-{tree}")),
        },
        facts.spec.version,
        Lineage {
            parent: Some(old.id),
            origin: CandidateOrigin::JobOutput(job_ref.clone()),
        },
        Some(
            AcceptanceRecord::new(
                Some(job_ref.clone()),
                None,
                Seq(facts.observed_seq.0 + 20),
                CandidateChecks {
                    commit_exists: true,
                    lineage_ok: true,
                    within_allowed_scope: true,
                    branch_rules_ok: true,
                    terminal_collected: true,
                },
            )
            .expect("repair output passes candidate acceptance checks"),
        ),
    );
    let build_stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("build"))
        .unwrap();
    facts.jobs.push(Job {
        r#ref: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: build_stage.id.clone(),
        persona: Persona::Builder,
        agent_model: AgentModel {
            harness: "codex".into(),
            model: "gpt-6-luna".into(),
        },
        shell: Shell::Bash,
        stage_contract_digest: build_stage.contract_digest(),
        input: InputManifest {
            skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input: None,
            ship_candidate_input: None,
            memory_bundle: None,

            expected_build: None,
            child_inputs: BTreeMap::new(),
        },
        reservation: ReservationId::from("reservation-repair-b"),
        generation: 1,
        state: JobState::Terminal { collected: true },
        last_runtime_envelope: None,
        current: true,
    });
    // §13.8 wp5-dev-09：M2 C4（§9.2）不接受 builder job 產出的 gate／review evidence；修補後的驗證
    // evidence 來源改為 reviewer job（期望不變：修補後的 claim 立即重新排隊）。
    let review_stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("review"))
        .unwrap();
    let review_job_ref = JobRef {
        job: JobId::from("job-repair-review-b"),
        attempt: 1,
    };
    facts.jobs.push(Job {
        r#ref: review_job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: review_stage.id.clone(),
        persona: Persona::Reviewer,
        agent_model: reviewer_model(),
        shell: Shell::Bash,
        stage_contract_digest: review_stage.contract_digest(),
        input: InputManifest {
            skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input: Some(candidate.id.clone()),
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
            child_inputs: BTreeMap::new(),
        },
        reservation: ReservationId::from("reservation-repair-review-b"),
        generation: 1,
        state: JobState::Terminal { collected: true },
        last_runtime_envelope: None,
        current: true,
    });
    let surfaces = candidate.surfaces(facts.spec.content_digest()).surfaces;
    let unit_gate = facts
        .gates
        .iter()
        .find(|gate| gate.id.as_ref() == "unit")
        .unwrap();
    let review_model = reviewer_model();
    let evidence_values = [
        (
            "unit-repair-b",
            AcceptanceCriterionId::from("AC-1"),
            EvidenceProducer::Gate {
                identity: unit_gate.identity(),
            },
            review_model.clone(),
            Persona::Reviewer,
            surfaces.clone(),
        ),
        (
            "review-repair-b",
            AcceptanceCriterionId::from("AC-2"),
            EvidenceProducer::Reviewer { round: 2 },
            review_model,
            Persona::Reviewer,
            surfaces,
        ),
    ];
    for (id, criterion, producer, model, persona, required_surfaces) in evidence_values {
        facts.evidence.push(
            Evidence::new(
                Evidence {
                    id: EvidenceId::from(id),
                    claim: facts.claim.id.clone(),
                    subject: EvidenceSubject::Candidate(candidate.id.clone()),
                    producer,
                    criteria: BTreeSet::from([criterion]),
                    required_surfaces,
                    verdict: EvidenceVerdict::Pass,
                    origin: review_job_ref.clone(),
                    provenance: Provenance {
                        agent_model: model,
                        persona,
                        workflow_kind: facts.workflow.kind,
                        candidate_origin: Some(candidate.lineage.origin.clone()),
                    },
                    freshness: None,
                    accepted: true,
                },
                Persona::Reviewer,
            )
            .expect("non-builder evidence origin"),
        );
    }
    facts.candidates.push(candidate);
    facts.observed_seq = Seq(facts.observed_seq.0 + 20);
}
