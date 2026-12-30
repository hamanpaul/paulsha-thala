//! 合併完成後的 gate 定義過濾（dogfood-b1-gatecloseout）：合併後才進入受管分支的新 ship-required gate，
//! 或已釘選 gate 的新 revision，不得使本 claim 的 plan 失效；合併前的保護維持不變。
//! 所有案例以 `derive_next_step` 驅動；夾具輔助函式沿用 c7_merge_queue 的做法（該檔的輔助函式為私有）。

use std::collections::BTreeSet;

use thala_domain::authorization::AgentModel;
use thala_domain::candidate::{Candidate, CandidateIdentity, Surface};
use thala_domain::closure::Closure;
use thala_domain::decision::{Decision, DecisionKind, FinalApproval};
use thala_domain::evidence::{
    Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict, Provenance,
};
use thala_domain::facts::ClaimFacts;
use thala_domain::gate::Gate;
use thala_domain::git_operation::{
    GitOperation, GitOperationKind, GitOperationResult, MergeReconciliation,
};
use thala_domain::ids::{
    AcceptanceCriterionId, ClaimId, CommitId, DecisionId, EvidenceId, GateId, GateRevision, JobId,
    OperationId, Seq, TreeId,
};
use thala_domain::job::JobRef;
use thala_domain::next_step::{
    derive_next_step, BlockedReason, Derivation, GitOperationIntent, NextAction, Question,
};
use thala_domain::persona::Persona;
use thala_domain::ports::{DeterministicFallback, GitHistoryPort, GitOperationPort};
use thala_domain::ship_candidate::{MergeStrategy, ShipCandidate, TargetTip};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_testkit::builders::{
    assert_both_paths_with_git, normalize_placeholder_gate_sources, ClaimFactsBuilder,
};
use thala_testkit::git_sim::SimGit;

const T0: &str = "T0";

fn basic_facts(claim: &str, position: usize, ahead: &[&str]) -> ClaimFacts {
    ClaimFactsBuilder::new(claim)
        .accepted_candidate(&format!("tree-{claim}"), T0)
        .queue_position(position, ahead)
        .build()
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

fn derive(facts: &ClaimFacts, git: &SimGit) -> Derivation {
    let normalized = normalize_placeholder_gate_sources(facts, Some(git));
    derive_next_step(&normalized, git, &DeterministicFallback)
}

fn is_done(derivation: &Derivation) -> bool {
    matches!(derivation, Derivation::Close(Closure::Done(_)))
}

fn actions(derivation: &Derivation) -> Vec<NextAction> {
    match derivation {
        Derivation::Continue(step) => step.actions().to_vec(),
        Derivation::Close(closure) => panic!("unexpected close: {closure:?}"),
    }
}

fn has_merge_intent(derivation: &Derivation) -> bool {
    matches!(derivation, Derivation::Continue(step) if step.actions().iter().any(|action| {
        matches!(action, NextAction::GitOperation(GitOperationIntent::Merge(_)))
    }))
}

fn add_gate(facts: &mut ClaimFacts, id: &str, revision: u32, source: &CommitId) {
    let gate = Gate {
        id: GateId::from(id),
        revision: GateRevision(revision),
        how_to_execute: "cargo test".to_owned(),
        required_environment: "rust".to_owned(),
        evidence_surfaces: BTreeSet::from([Surface::IntegrationTree]),
        ship_required: true,
        implementation_paths: BTreeSet::new(),
    };
    facts.gate_sources.insert(gate.identity(), source.clone());
    facts.gates.push(gate);
}

/// 合併前的夾具：已形成 ship candidate、核准與整合證據，下一步是 merge。
fn before_merge() -> (ClaimFacts, SimGit, CommitId, CommitId) {
    let (mut facts, git, target, source) = ready_facts_with_sim_git("claim-gate-closeout");
    add_ready_ship(&mut facts, &git, &target, &source);
    (facts, git, target, source)
}

/// 合併完成後的夾具（merge 已成功並有收據）。
fn after_merge() -> (ClaimFacts, SimGit, CommitId) {
    let (mut facts, mut git, target, source) = before_merge();
    run_merge(&mut facts, &mut git, &target, &source, "merge-closeout");
    assert!(is_done(&derive(&facts, &git)), "合併後基準夾具應可結案");
    (facts, git, target)
}

fn archive_operation(facts: &ClaimFacts) -> GitOperation {
    GitOperation {
        id: OperationId::from("archive-closeout"),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::Archive,
        expected_source: None,
        expected_target: None,
        strategy: None,
        expected_result: None,
        ship_candidate: None,
        candidate: None,
        child_candidate: None,
        requested_seq: Seq(facts.observed_seq.0 + 20),
        result: Some(GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: None,
            archive: None,
            completed_seq: Seq(facts.observed_seq.0 + 21),
        }),
    }
}

#[test]
fn closeout_new_unpinned_ship_gate_after_merge_still_closes() {
    let (mut facts, git, target) = after_merge();
    facts
        .plan
        .as_mut()
        .unwrap()
        .required_closing_operations
        .insert(GitOperationKind::Archive);
    facts
        .authorization
        .allowed_git_operations
        .insert(GitOperationKind::Archive);
    add_gate(&mut facts, "integration-slow", 1, &target);

    // 先補完 closing operation，不因新 gate 變 PlanInvalid。
    let derivation = derive(&facts, &git);
    assert!(
        actions(&derivation).iter().any(|action| matches!(
            action,
            NextAction::GitOperation(GitOperationIntent::Archive)
        )),
        "應補完 closing operation：{:?}",
        actions(&derivation)
    );

    facts.git_operations.push(archive_operation(&facts));
    assert!(is_done(&derive(&facts, &git)));
}

#[test]
fn closeout_higher_revision_of_pinned_gate_after_merge_still_closes() {
    for modifies_gate_infrastructure in [false, true] {
        let (mut facts, git, target) = after_merge();
        facts
            .plan
            .as_mut()
            .unwrap()
            .planning_risk
            .modifies_gate_infrastructure = modifies_gate_infrastructure;
        add_gate(&mut facts, "integration", 2, &target);
        assert!(
            is_done(&derive(&facts, &git)),
            "modifies_gate_infrastructure={modifies_gate_infrastructure}"
        );
    }
}

#[test]
fn closeout_filter_does_not_apply_before_merge() {
    let (mut facts, git, target, _source) = before_merge();
    assert!(has_merge_intent(&derive(&facts, &git)));
    add_gate(&mut facts, "integration-slow", 1, &target);
    let derivation = derive(&facts, &git);
    assert!(!is_done(&derivation));
    assert!(!has_merge_intent(&derivation), "新 gate 未涵蓋時不得合併");
}

#[test]
fn closeout_higher_revision_before_merge_still_blocks_unflagged_downgrade() {
    let (mut facts, git, target, _source) = before_merge();
    add_gate(&mut facts, "integration", 2, &target);
    facts
        .gates
        .iter_mut()
        .for_each(|gate| gate.ship_required = true);
    let derivation = derive(&facts, &git);
    assert!(!is_done(&derivation));
    assert!(!has_merge_intent(&derivation));
}

#[test]
fn closeout_requires_acceptance_after_merge() {
    let (mut facts, git, target) = after_merge();
    add_gate(&mut facts, "integration-slow", 1, &target);
    facts
        .evidence
        .retain(|evidence| !evidence.id.as_ref().starts_with("integration-"));
    assert!(!is_done(&derive(&facts, &git)));
}

#[test]
fn closeout_receipt_missing_recovered_is_treated_like_done() {
    let (mut facts, mut git, target, source) = before_merge();
    git.drop_receipt();
    let operation = run_merge(&mut facts, &mut git, &target, &source, "merge-recovered");
    assert!(matches!(
        thala_domain::git_operation::reconcile_merge(
            &operation,
            facts.ship_candidates.last().unwrap(),
            &git
        ),
        MergeReconciliation::ReceiptMissingRecovered { .. }
    ));
    add_gate(&mut facts, "integration-slow", 1, &target);
    assert!(is_done(&derive(&facts, &git)));
}

#[test]
fn closeout_tree_mismatch_still_asks_main_agent() {
    let (mut facts, mut git, target, source) = before_merge();
    git.tamper_next_merge_tree(TreeId::from("tampered-tree"));
    let binding = merge_action(&facts, &git);
    let mut operation = GitOperation::merge(
        OperationId::from("merge-tampered"),
        facts.claim.id.clone(),
        &binding,
        Seq(facts.observed_seq.0 + 10),
    );
    operation.result = Some(git.execute(&operation).expect("merge produced a receipt"));
    facts.git_operations.push(operation);
    let _ = source;
    add_gate(&mut facts, "integration-slow", 1, &target);
    let derivation = derive(&facts, &git);
    assert!(!is_done(&derivation));
    assert!(actions(&derivation).iter().any(|action| matches!(
        action,
        NextAction::AskMainAgent(Question::ResolveBlocked(
            BlockedReason::MergeResultMismatch(MergeReconciliation::TreeMismatch { .. })
        ))
    )));
}

#[test]
fn closeout_other_claims_merge_operation_does_not_filter() {
    let (mut facts, git, target) = after_merge();
    for operation in &mut facts.git_operations {
        if operation.kind == GitOperationKind::Merge {
            operation.claim = ClaimId::from("other-claim");
        }
    }
    add_gate(&mut facts, "integration-slow", 1, &target);
    assert!(!is_done(&derive(&facts, &git)));
}

#[test]
fn closeout_facts_only_path_agrees_with_git_path() {
    // 帶 git 的推導在合併前與合併後的結果由 assert_both_paths_with_git 逐一比對；
    // facts-only 的終局投影另見 closeout_facts_only_projection_ignores_post_merge_gates。
    let (facts, git, _target) = after_merge();
    let normalized = normalize_placeholder_gate_sources(&facts, Some(&git));
    assert!(is_done(&assert_both_paths_with_git(
        &normalized,
        &git,
        &DeterministicFallback
    )));
}

#[test]
fn done_progress_keeps_integration_and_review_after_target_advances() {
    use thala_domain::projection::{
        workflow_progress, workflow_progress_with_trace, WorkflowProgress,
    };

    // 只保留獨立審查與整合 gate，兩者的 evidence 分別綁定 candidate 和 ship candidate。
    let (mut facts, mut git, target, source) = ready_facts_with_sim_git("progress");
    let unit = AcceptanceCriterionId::from("AC-1");
    facts
        .spec
        .acceptance_criteria
        .retain(|criterion| criterion.id != unit);
    for binding in &mut facts.workflow.bindings {
        binding.satisfies.retain(|id| id != &unit);
    }
    facts.claim.workflow = facts.workflow.identity();
    let plan = facts.plan.as_mut().unwrap();
    plan.workflow = facts.claim.workflow.clone();
    plan.acceptance_mapping.remove(&unit);
    facts.evidence.retain(|item| !item.criteria.contains(&unit));
    for item in &mut facts.evidence {
        if let Some(digest) = item.required_surfaces.get_mut(&Surface::Spec) {
            *digest = facts.spec.content_digest();
        }
    }
    let Derivation::Continue(before_gate) = derive(&facts, &git) else {
        panic!("整合 gate 尚未通過");
    };
    let partial = WorkflowProgress::Criteria {
        satisfied: 1,
        total: 2,
    };
    assert_eq!(
        workflow_progress_with_trace(&facts.workflow, &facts, &before_gate.trace),
        partial
    );
    let mut rejected = facts.clone();
    rejected.claim.closure = Some(Closure::Reject {
        reason: thala_domain::ids::NonEmptyString::new("退回").unwrap(),
        decided_by: DecisionId::from("reject"),
    });
    assert_eq!(workflow_progress(&rejected.workflow, &rejected), partial);

    add_ready_ship(&mut facts, &git, &target, &source);
    let complete = WorkflowProgress::Criteria {
        satisfied: 2,
        total: 2,
    };
    assert_eq!(workflow_progress(&facts.workflow, &facts), complete);
    run_merge(&mut facts, &mut git, &target, &source, "merge-progress");
    facts.merge_queue.current_tip = git.tip(&facts.claim.repo, &facts.claim.target_branch);
    assert_ne!(facts.merge_queue.current_tip, target);
    let Derivation::Close(closure @ Closure::Done(_)) = derive(&facts, &git) else {
        panic!("合併後應能正常結案");
    };
    facts.claim.closure = Some(closure);
    assert_eq!(workflow_progress(&facts.workflow, &facts), complete);
    assert_eq!(
        workflow_progress_with_trace(&facts.workflow, &facts, &before_gate.trace),
        complete
    );
}

/// facts-only 的終局投影（workflow_progress，不帶 git）：合併收據已記錄後，新 ship-required gate
/// 與已釘選 gate 的新 revision 都不得讓驗收顯示變少；合併前則維持原行為。
#[test]
fn closeout_facts_only_projection_ignores_post_merge_gates() {
    use thala_domain::projection::workflow_progress;
    let (facts, git, target) = after_merge();
    let baseline = workflow_progress(&facts.workflow, &facts);
    for (id, revision) in [("integration-slow", 1), ("integration", 2)] {
        let mut changed = facts.clone();
        add_gate(&mut changed, id, revision, &target);
        assert_eq!(
            workflow_progress(&changed.workflow, &changed),
            baseline,
            "合併後 {id} r{revision} 不得影響投影"
        );
    }

    // 合併前同樣的新 gate 仍使 plan 無效，投影的驗收數下降。
    let (mut before, _git, target, _source) = before_merge();
    let before_baseline = workflow_progress(&before.workflow, &before);
    add_gate(&mut before, "integration-slow", 1, &target);
    assert_ne!(
        workflow_progress(&before.workflow, &before),
        before_baseline
    );
    let _ = git;
}

/// facts-only 投影也涵蓋收據遺失（ReceiptMissingRecovered）：結果已記錄成功即套用釘選過濾，
/// 與 derive_next_step 的結案一致；合併前（結果尚未記錄）不過濾。
#[test]
fn closeout_facts_only_projection_covers_receipt_missing_recovered() {
    use thala_domain::projection::workflow_progress;
    let (mut facts, mut git, target, source) = before_merge();
    git.drop_receipt();
    run_merge(&mut facts, &mut git, &target, &source, "merge-recovered");
    let baseline = workflow_progress(&facts.workflow, &facts);
    let mut changed = facts.clone();
    add_gate(&mut changed, "integration-slow", 1, &target);
    assert_eq!(workflow_progress(&changed.workflow, &changed), baseline);
}

/// facts-only 投影不得對「收據的 tree／strategy 與 ship candidate 不符」的合併套用完成後的過濾：
/// 主推導此時為 TreeMismatch／StrategyMismatch 而保留新 gate，投影須一致（驗收數隨新 gate 下降）。
#[test]
fn closeout_facts_only_projection_does_not_filter_result_mismatch() {
    use thala_domain::projection::workflow_progress;
    for strategy_case in [false, true] {
        let (mut facts, mut git, target, source) = before_merge();
        if !strategy_case {
            git.tamper_next_merge_tree(TreeId::from("tampered-tree"));
        }
        run_merge(&mut facts, &mut git, &target, &source, "merge-mismatch");
        if strategy_case {
            let operation = facts.git_operations.last_mut().unwrap();
            let Some(GitOperationResult::Succeeded {
                receipt: Some(receipt),
                ..
            }) = operation.result.as_mut()
            else {
                panic!("merge must have a receipt");
            };
            receipt.strategy_used = match receipt.strategy_used {
                MergeStrategy::Squash => MergeStrategy::MergeCommit,
                _ => MergeStrategy::Squash,
            };
        }
        let baseline = workflow_progress(&facts.workflow, &facts);
        let mut changed = facts.clone();
        add_gate(&mut changed, "integration-slow", 1, &target);
        assert_ne!(
            workflow_progress(&changed.workflow, &changed),
            baseline,
            "結果不符（strategy_case={strategy_case}）時不得套用合併完成後的過濾"
        );
    }
}
