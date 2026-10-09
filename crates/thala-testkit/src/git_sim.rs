//! 記憶體 git 模擬：repo／branch／commit DAG／tree／patch-id。
//!
//! 實作 `GitHistoryPort` 與 `GitOperationPort`，並提供失敗注入（CAS 失敗、strategy 篡改、
//! receipt 遺失、`Err(OutcomeUnknown)`）與 `execute` 呼叫計數。純記憶體，不碰真 git、網路或檔案系統。

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use thala_domain::candidate::CandidateIdentity;
use thala_domain::git_operation::{
    ExpectedResult, GitOperation, GitOperationFailure, GitOperationKind, GitOperationResult,
    MergeReceipt, OutcomeUnknown,
};
use thala_domain::ids::{BranchName, CommitId, RepoId, Seq, TreeId, WorkDiffId};
use thala_domain::ports::{GitHistoryPort, GitOperationPort, MergePreview, Relation};
use thala_domain::ship_candidate::{ConflictHunk, MergeStrategy, ResolutionDiff, TargetTip};

#[derive(Debug, Clone, PartialEq, Eq)]
struct SimCommit {
    parents: Vec<CommitId>,
    tree: TreeId,
}

/// 記憶體 git。所有 commit id 由內部計數器產生，同一組操作序列得到同一組 id。
#[derive(Debug, Clone, Default)]
pub struct SimGit {
    commits: BTreeMap<CommitId, SimCommit>,
    branches: BTreeMap<(RepoId, BranchName), CommitId>,
    next_commit: u64,
    /// 以 source commit 為鍵的模擬衝突 hunk（`merge_preview` 回傳）。
    conflicts: BTreeMap<CommitId, Vec<ConflictHunk>>,
    resolution_diffs: BTreeMap<(TreeId, TreeId), ResolutionDiff>,
    /// 以 source commit 為鍵覆寫合併結果 tree（未設定時由 target／source tree 決定）。
    merge_trees: BTreeMap<CommitId, TreeId>,
    forced_strategy: Option<MergeStrategy>,
    tampered_trees: VecDeque<TreeId>,
    receipts_to_drop: u32,
    outcome_unknown_pending: u32,
    rejections: VecDeque<(String, String)>,
    execute_calls: u32,
}

impl SimGit {
    /// 建立空的模擬 repo。
    pub fn new() -> Self {
        Self::default()
    }

    /// 在 `(repo, branch)` 建立根 commit（tree 為 `root_tree`）並把 tip 指向它；回傳根 commit。
    pub fn create_branch(
        &mut self,
        repo: &RepoId,
        branch: &BranchName,
        root_tree: &str,
    ) -> CommitId {
        let root = self.commit(&[], TreeId::from(root_tree));
        self.branches
            .insert((repo.clone(), branch.clone()), root.clone());
        root
    }

    /// 建立一個 commit（不移動任何 branch）。`parents` 必須已存在於模擬 DAG。
    pub fn commit(&mut self, parents: &[CommitId], tree: TreeId) -> CommitId {
        for parent in parents {
            assert!(
                self.commits.contains_key(parent),
                "SimGit: unknown parent commit {parent}"
            );
        }
        self.next_commit += 1;
        let id = CommitId::from(format!("sim-commit-{}", self.next_commit));
        self.commits.insert(
            id.clone(),
            SimCommit {
                parents: parents.to_vec(),
                tree,
            },
        );
        id
    }

    /// 模擬外部 writer：在目前 tip 之上合入一個新 tree，並把 tip 前進到它。回傳新 tip。
    pub fn advance(&mut self, repo: &RepoId, branch: &BranchName, tree: &str) -> CommitId {
        let tip = self.tip(repo, branch);
        let next = self.commit(&[tip], TreeId::from(tree));
        self.branches
            .insert((repo.clone(), branch.clone()), next.clone());
        next
    }

    /// 直接把 tip 移到既有 commit（用來製造 CAS 失敗）。
    pub fn move_tip(&mut self, repo: &RepoId, branch: &BranchName, commit: &CommitId) {
        assert!(
            self.commits.contains_key(commit),
            "SimGit: move_tip to unknown commit {commit}"
        );
        self.branches
            .insert((repo.clone(), branch.clone()), commit.clone());
    }

    /// 為以 `source` 為來源的合併登記模擬衝突 hunk。
    pub fn set_conflicts(&mut self, source: &CommitId, hunks: Vec<ConflictHunk>) {
        self.conflicts.insert(source.clone(), hunks);
    }

    /// 設定指定 auto-merge tree 到 resolved tree 的差異區域。
    pub fn set_resolution_diff(
        &mut self,
        auto_merge: &TreeId,
        resolved: &TreeId,
        diff: ResolutionDiff,
    ) {
        self.resolution_diffs
            .insert((auto_merge.clone(), resolved.clone()), diff);
    }

    /// 覆寫以 `source` 為來源的合併結果 tree（`merge_preview` 與實際合入一致）。
    pub fn set_merge_tree(&mut self, source: &CommitId, tree: TreeId) {
        self.merge_trees.insert(source.clone(), tree);
    }

    /// 之後所有合併都以 `strategy` 實際執行並在 receipt 回報（用來製造 strategy 不符）。
    pub fn force_strategy(&mut self, strategy: MergeStrategy) {
        self.forced_strategy = Some(strategy);
    }

    /// 下一次合併的結果 tree 被篡改為 `tree`。
    pub fn tamper_next_merge_tree(&mut self, tree: TreeId) {
        self.tampered_trees.push_back(tree);
    }

    /// 下一次成功合併的 receipt 遺失（合入已發生，但回傳 `receipt: None`）。
    pub fn drop_receipt(&mut self) {
        self.receipts_to_drop += 1;
    }

    /// 下一次「實際完成合入」的 `execute` 會完成合入，但回傳 `Err(OutcomeUnknown)`（回應遺失）。
    /// 定義失敗（CAS 不符、source 缺失）未合入，不是結果不明，因此不消耗此注入，留待下一次成功合入。
    pub fn inject_outcome_unknown(&mut self) {
        self.outcome_unknown_pending += 1;
    }

    /// 下一次 `execute` 回傳 provider 明確拒絕（definitive failure），且不改變任何狀態。
    pub fn reject_next(&mut self, code: &str, message: &str) {
        self.rejections
            .push_back((code.to_owned(), message.to_owned()));
    }

    /// `GitOperationPort::execute` 被呼叫的次數（含失敗與 `OutcomeUnknown`）。
    pub fn execute_calls(&self) -> u32 {
        self.execute_calls
    }

    /// commit 相對第一個 parent 的 patch-id；根 commit 相對空 tree。
    pub fn patch_id(&self, commit: &CommitId) -> Option<WorkDiffId> {
        let current = self.commits.get(commit)?;
        let base_tree = current
            .parents
            .first()
            .and_then(|parent| self.commits.get(parent))
            .map_or_else(|| "empty".to_owned(), |parent| parent.tree.to_string());
        Some(WorkDiffId::from(format!(
            "patch:{base_tree}->{}",
            current.tree
        )))
    }

    fn ancestors_inclusive(&self, from: &CommitId) -> Vec<CommitId> {
        let mut seen = BTreeSet::new();
        let mut order = Vec::new();
        let mut queue = VecDeque::from([from.clone()]);
        while let Some(current) = queue.pop_front() {
            if !seen.insert(current.clone()) {
                continue;
            }
            if let Some(commit) = self.commits.get(&current) {
                queue.extend(commit.parents.iter().cloned());
            }
            order.push(current);
        }
        order
    }

    /// 取得 commit 的 tree 標籤；未知 commit 直接 panic，不產生假 tree（測試替身不得 silent）。
    fn tree_label(&self, commit: &CommitId) -> String {
        self.commits
            .get(commit)
            .map(|c| c.tree.to_string())
            .unwrap_or_else(|| panic!("SimGit: unknown commit {commit}"))
    }

    fn merged_tree(&self, target: &CommitId, source: &CommitId) -> TreeId {
        self.merge_trees.get(source).cloned().unwrap_or_else(|| {
            TreeId::from(format!(
                "merge:{}+{}",
                self.tree_label(target),
                self.tree_label(source)
            ))
        })
    }

    fn apply_merge(&mut self, operation: &GitOperation, seq: Seq) -> GitOperationResult {
        let completed_seq = Seq(seq.0 + 1);
        let Some(target) = operation.expected_target.clone() else {
            return reject_result(
                "missing_target",
                "merge without expected target",
                completed_seq,
            );
        };
        let actual = self.tip(&target.repo, &target.branch);
        if actual != target.commit {
            return GitOperationResult::Failed {
                failure: GitOperationFailure::ExpectedTargetMismatch { actual },
                completed_seq,
            };
        }
        let Some(source) = operation
            .expected_source
            .clone()
            .filter(|commit| self.commits.contains_key(commit))
        else {
            return GitOperationResult::Failed {
                failure: GitOperationFailure::ExpectedSourceMissing,
                completed_seq,
            };
        };
        let strategy = self
            .forced_strategy
            .or(operation.strategy)
            .unwrap_or(MergeStrategy::MergeCommit);
        let tree = self
            .tampered_trees
            .pop_front()
            .unwrap_or_else(|| self.merged_tree(&actual, &source));
        let parents = match strategy {
            MergeStrategy::MergeCommit => vec![actual.clone(), source],
            MergeStrategy::Squash | MergeStrategy::Rebase => vec![actual.clone()],
        };
        let merge_commit = self.commit(&parents, tree.clone());
        self.branches.insert(
            (target.repo.clone(), target.branch.clone()),
            merge_commit.clone(),
        );
        let receipt = MergeReceipt {
            commit: merge_commit,
            tree,
            strategy_used: strategy,
        };
        let receipt = if self.receipts_to_drop > 0 {
            self.receipts_to_drop -= 1;
            None
        } else {
            Some(receipt)
        };
        GitOperationResult::Succeeded {
            receipt,
            ship_candidate: operation.ship_candidate.clone(),
            pr_number: None,
            completed_seq,

            resync: None,
        }
    }
}

fn reject_result(code: &str, message: &str, completed_seq: Seq) -> GitOperationResult {
    GitOperationResult::Failed {
        failure: GitOperationFailure::ProviderRejected {
            code: code.to_owned(),
            message: message.to_owned(),
        },
        completed_seq,
    }
}

impl GitHistoryPort for SimGit {
    /// `GitHistoryPort::tip` 的回傳型別不是 `Result`，因此未知 branch 以帶訊息的 panic 處理，
    /// 不靜默回傳假 commit。測試替身的呼叫端必須先 `create_branch`；WP12 若需要「branch 不存在」情境，
    /// 須改由 port 契約表達，不在此處吞掉。
    fn tip(&self, repo: &RepoId, branch: &BranchName) -> CommitId {
        self.branches
            .get(&(repo.clone(), branch.clone()))
            .cloned()
            .unwrap_or_else(|| panic!("SimGit: unknown branch {repo}/{branch}"))
    }

    fn contains(&self, repo: &RepoId, branch: &BranchName, commit: &CommitId) -> bool {
        let tip = self.tip(repo, branch);
        self.ancestors_inclusive(&tip).contains(commit)
    }

    fn tree_of(&self, commit: &CommitId) -> Option<TreeId> {
        self.commits.get(commit).map(|c| c.tree.clone())
    }

    fn parents(&self, commit: &CommitId) -> Option<Vec<CommitId>> {
        self.commits.get(commit).map(|value| value.parents.clone())
    }

    fn relation_to_tip(&self, repo: &RepoId, branch: &BranchName, commit: &CommitId) -> Relation {
        let tip = self.tip(repo, branch);
        if &tip == commit {
            Relation::IsTip
        } else if self.ancestors_inclusive(&tip).contains(commit) {
            Relation::Ancestor
        } else {
            Relation::NotInHistory
        }
    }

    fn merge_preview(
        &self,
        target: &TargetTip,
        source: &CommitId,
        _strategy: MergeStrategy,
    ) -> MergePreview {
        MergePreview {
            result_tree: self.merged_tree(&target.commit, source),
            conflicts: self.conflicts.get(source).cloned().unwrap_or_default(),
        }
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
        let tip = self.tip(repo, branch);
        self.ancestors_inclusive(&tip).into_iter().find(|commit| {
            let matches_expected = match expected {
                ExpectedResult::MergeCommit(wanted) => commit == wanted,
                ExpectedResult::ResultTree(wanted) => self
                    .commits
                    .get(commit)
                    .is_some_and(|value| &value.tree == wanted),
            };
            let Some(value) = self.commits.get(commit) else {
                return false;
            };
            let target_is_parent = value.parents.contains(expected_target);
            let source_is_parent =
                expected_source.is_some_and(|source| value.parents.contains(source));
            let topology_matches = match strategy {
                MergeStrategy::MergeCommit => target_is_parent && source_is_parent,
                MergeStrategy::Squash => value.parents.as_slice() == [expected_target.clone()],
                MergeStrategy::Rebase => target_is_parent,
            };
            matches_expected && topology_matches
        })
    }

    fn commit_of_candidate(&self, candidate: &CandidateIdentity) -> Option<CommitId> {
        let CandidateIdentity::Git {
            tree,
            base,
            work_diff,
        } = candidate
        else {
            return None;
        };
        self.commits
            .iter()
            .find(|(id, commit)| {
                &commit.tree == tree
                    && commit.parents.first() == Some(base)
                    && self.patch_id(id).as_ref() == Some(work_diff)
            })
            .map(|(id, _)| id.clone())
    }

    fn resolution_diff(&self, auto_merge: &TreeId, resolved: &TreeId) -> ResolutionDiff {
        self.resolution_diffs
            .get(&(auto_merge.clone(), resolved.clone()))
            .cloned()
            .unwrap_or_else(|| panic!("SimGit: resolution diff was not injected"))
    }
}

impl GitOperationPort for SimGit {
    fn execute(&mut self, operation: &GitOperation) -> Result<GitOperationResult, OutcomeUnknown> {
        self.execute_calls += 1;
        let seq = operation.requested_seq;
        if let Some((code, message)) = self.rejections.pop_front() {
            return Ok(reject_result(&code, &message, Seq(seq.0 + 1)));
        }
        let result = match operation.kind {
            GitOperationKind::Merge => self.apply_merge(operation, seq),
            GitOperationKind::CreatePullRequest => GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: operation.ship_candidate.clone(),
                pr_number: Some(1),
                completed_seq: Seq(seq.0 + 1),

                resync: None,
            },
            _ => GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: operation.ship_candidate.clone(),
                pr_number: None,
                completed_seq: Seq(seq.0 + 1),

                resync: None,
            },
        };
        let applied = matches!(result, GitOperationResult::Succeeded { .. });
        if applied && self.outcome_unknown_pending > 0 {
            self.outcome_unknown_pending -= 1;
            return Err(OutcomeUnknown);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::SimGit;
    use thala_domain::candidate::CandidateIdentity;
    use thala_domain::git_operation::{
        ExpectedResult, GitOperation, GitOperationFailure, GitOperationKind, GitOperationResult,
        MergeReconciliation, OutcomeUnknown,
    };
    use thala_domain::ids::{
        BranchName, ClaimId, CommitId, OperationId, RepoId, Seq, TreeId, WorkDiffId,
    };
    use thala_domain::ports::{GitHistoryPort, GitOperationPort, Relation};
    use thala_domain::ship_candidate::{ConflictHunk, MergeStrategy, TargetTip};

    struct Fixture {
        git: SimGit,
        repo: RepoId,
        branch: BranchName,
        t0: CommitId,
        source: CommitId,
    }

    fn fixture() -> Fixture {
        let mut git = SimGit::new();
        let repo = RepoId::from("repo");
        let branch = BranchName::from("main");
        let t0 = git.create_branch(&repo, &branch, "tree-t0");
        let source = git.commit(std::slice::from_ref(&t0), TreeId::from("tree-source"));
        Fixture {
            git,
            repo,
            branch,
            t0,
            source,
        }
    }

    fn merge_op(
        f: &Fixture,
        target: &CommitId,
        strategy: MergeStrategy,
        result_tree: &str,
    ) -> GitOperation {
        GitOperation {
            id: OperationId::from("op-merge"),
            claim: ClaimId::from("claim"),
            kind: GitOperationKind::Merge,
            expected_source: Some(f.source.clone()),
            expected_target: Some(TargetTip {
                repo: f.repo.clone(),
                branch: f.branch.clone(),
                commit: target.clone(),
            }),
            strategy: Some(strategy),
            expected_result: Some(ExpectedResult::ResultTree(TreeId::from(result_tree))),
            ship_candidate: None,
            requested_seq: Seq(10),
            result: None,
        }
    }

    fn expected_merge_tree(f: &Fixture) -> TreeId {
        f.git
            .merge_preview(
                &TargetTip {
                    repo: f.repo.clone(),
                    branch: f.branch.clone(),
                    commit: f.t0.clone(),
                },
                &f.source,
                MergeStrategy::MergeCommit,
            )
            .result_tree
    }

    #[test]
    fn cas_mismatch_reports_actual_tip_and_leaves_branch_untouched() {
        let mut f = fixture();
        let external = f.git.advance(&f.repo, &f.branch, "tree-external");
        let op = merge_op(&f, &f.t0, MergeStrategy::MergeCommit, "tree-any");

        let result = f.git.execute(&op).expect("definitive result");

        assert_eq!(
            result,
            GitOperationResult::Failed {
                failure: GitOperationFailure::ExpectedTargetMismatch {
                    actual: external.clone()
                },
                completed_seq: Seq(11),
            }
        );
        assert_eq!(f.git.tip(&f.repo, &f.branch), external);
        assert_eq!(f.git.execute_calls(), 1);
    }

    #[test]
    fn strategy_override_is_reported_in_receipt() {
        let mut f = fixture();
        f.git.force_strategy(MergeStrategy::Squash);
        let op = merge_op(&f, &f.t0, MergeStrategy::MergeCommit, "tree-any");

        let GitOperationResult::Succeeded {
            receipt: Some(receipt),
            ..
        } = f.git.execute(&op).expect("result")
        else {
            panic!("expected a receipt");
        };

        assert_eq!(receipt.strategy_used, MergeStrategy::Squash);
        assert_eq!(f.git.tip(&f.repo, &f.branch), receipt.commit);
    }

    #[test]
    fn tampered_tree_is_visible_in_receipt_and_reconcile_inputs() {
        let mut f = fixture();
        let honest = expected_merge_tree(&f);
        f.git.tamper_next_merge_tree(TreeId::from("tree-tampered"));
        let op = merge_op(&f, &f.t0, MergeStrategy::MergeCommit, honest.as_ref());

        let GitOperationResult::Succeeded {
            receipt: Some(receipt),
            ..
        } = f.git.execute(&op).expect("result")
        else {
            panic!("expected a receipt");
        };

        assert_eq!(receipt.tree, TreeId::from("tree-tampered"));
        assert_eq!(
            f.git.tree_of(&receipt.commit),
            Some(TreeId::from("tree-tampered"))
        );
    }

    #[test]
    fn dropped_receipt_keeps_merge_applied_and_findable_by_expected_result() {
        let mut f = fixture();
        let tree = expected_merge_tree(&f);
        f.git.drop_receipt();
        let op = merge_op(&f, &f.t0, MergeStrategy::MergeCommit, tree.as_ref());

        let result = f.git.execute(&op).expect("result");

        assert!(matches!(
            result,
            GitOperationResult::Succeeded { receipt: None, .. }
        ));
        let found = f
            .git
            .find_by_expected_result(
                &f.repo,
                &f.branch,
                &f.t0,
                op.expected_source.as_ref(),
                op.strategy.unwrap(),
                &ExpectedResult::ResultTree(tree.clone()),
            )
            .expect("merge result must be recoverable without a receipt");
        assert_eq!(f.git.tip(&f.repo, &f.branch), found);
        assert_eq!(f.git.tree_of(&found), Some(tree));
        assert_eq!(f.git.execute_calls(), 1);
    }

    #[test]
    fn outcome_unknown_applies_merge_but_returns_err() {
        let mut f = fixture();
        let before = f.git.tip(&f.repo, &f.branch);
        f.git.inject_outcome_unknown();
        let op = merge_op(&f, &f.t0, MergeStrategy::MergeCommit, "tree-any");

        assert_eq!(f.git.execute(&op), Err(OutcomeUnknown));
        assert_ne!(
            f.git.tip(&f.repo, &f.branch),
            before,
            "the merge did happen"
        );
        assert_eq!(f.git.execute_calls(), 1);
    }

    #[test]
    fn outcome_unknown_waits_for_an_applied_operation() {
        let mut f = fixture();
        f.git.inject_outcome_unknown();
        let moved = f
            .git
            .commit(std::slice::from_ref(&f.t0), TreeId::from("tree-moved"));
        f.git.move_tip(&f.repo, &f.branch, &moved);
        let stale = merge_op(&f, &f.t0, MergeStrategy::MergeCommit, "tree-any");

        assert!(
            matches!(f.git.execute(&stale), Ok(GitOperationResult::Failed { .. })),
            "CAS mismatch is a definitive failure, not an unknown outcome"
        );
        let before = f.git.tip(&f.repo, &f.branch);
        let current = merge_op(&f, &before, MergeStrategy::MergeCommit, "tree-any");
        assert_eq!(f.git.execute(&current), Err(OutcomeUnknown));
        assert_ne!(
            f.git.tip(&f.repo, &f.branch),
            before,
            "the merge did happen"
        );
        assert_eq!(f.git.execute_calls(), 2);
    }

    #[test]
    fn reject_next_is_definitive_and_changes_nothing() {
        let mut f = fixture();
        let before = f.git.tip(&f.repo, &f.branch);
        f.git.reject_next("403", "forbidden");
        let op = merge_op(&f, &f.t0, MergeStrategy::MergeCommit, "tree-any");

        let result = f.git.execute(&op).expect("definitive failure is Ok");

        assert!(matches!(
            result,
            GitOperationResult::Failed {
                failure: GitOperationFailure::ProviderRejected { .. },
                ..
            }
        ));
        assert_eq!(f.git.tip(&f.repo, &f.branch), before);
    }

    #[test]
    fn relation_to_tip_distinguishes_tip_ancestor_and_missing() {
        let mut f = fixture();
        let tip = f.git.advance(&f.repo, &f.branch, "tree-tip");
        let orphan = f.git.commit(&[], TreeId::from("orphan"));

        assert_eq!(
            f.git.relation_to_tip(&f.repo, &f.branch, &tip),
            Relation::IsTip
        );
        assert_eq!(
            f.git.relation_to_tip(&f.repo, &f.branch, &f.t0),
            Relation::Ancestor
        );
        assert_eq!(
            f.git.relation_to_tip(&f.repo, &f.branch, &f.source),
            Relation::NotInHistory
        );
        assert_eq!(
            f.git.relation_to_tip(&f.repo, &f.branch, &orphan),
            Relation::NotInHistory
        );
        assert!(f.git.contains(&f.repo, &f.branch, &f.t0));
        assert!(!f.git.contains(&f.repo, &f.branch, &orphan));
    }

    #[test]
    fn merge_preview_reports_registered_conflicts_and_is_deterministic() {
        let mut f = fixture();
        let hunks = vec![ConflictHunk {
            file: "src/lib.rs".into(),
            start: 10,
            end: 30,
        }];
        f.git.set_conflicts(&f.source, hunks.clone());
        let target = TargetTip {
            repo: f.repo.clone(),
            branch: f.branch.clone(),
            commit: f.t0.clone(),
        };

        let first = f
            .git
            .merge_preview(&target, &f.source, MergeStrategy::Squash);
        let second = f
            .git
            .merge_preview(&target, &f.source, MergeStrategy::Rebase);

        assert_eq!(first.conflicts, hunks);
        assert_eq!(first.result_tree, second.result_tree);
        let clean = f.git.commit(&[f.t0.clone()], TreeId::from("clean"));
        assert!(f
            .git
            .merge_preview(&target, &clean, MergeStrategy::MergeCommit)
            .conflicts
            .is_empty());
    }

    #[test]
    fn commit_of_candidate_matches_tree_base_and_patch_id() {
        let f = fixture();
        let identity = CandidateIdentity::Git {
            tree: TreeId::from("tree-source"),
            base: f.t0.clone(),
            work_diff: f.git.patch_id(&f.source).expect("source patch id"),
        };
        assert_eq!(f.git.commit_of_candidate(&identity), Some(f.source.clone()));

        let wrong_diff = CandidateIdentity::Git {
            tree: TreeId::from("tree-source"),
            base: f.t0.clone(),
            work_diff: WorkDiffId::from("other"),
        };
        assert_eq!(f.git.commit_of_candidate(&wrong_diff), None);
        let blob = CandidateIdentity::Blob {
            content_hash: thala_domain::digest::Digest([0; 32]),
            artifact_type: "report".into(),
        };
        assert_eq!(f.git.commit_of_candidate(&blob), None);
    }

    #[test]
    #[should_panic(expected = "no-such-branch")]
    fn tip_of_unknown_branch_panics_naming_the_branch() {
        let f = fixture();
        let _ = f.git.tip(&f.repo, &BranchName::from("no-such-branch"));
    }

    #[test]
    #[should_panic(expected = "unknown commit missing-target")]
    fn merge_preview_with_unknown_target_panics_instead_of_faking_a_tree() {
        let f = fixture();
        let target = TargetTip {
            repo: f.repo.clone(),
            branch: f.branch.clone(),
            commit: CommitId::from("missing-target"),
        };
        let _ = f
            .git
            .merge_preview(&target, &f.source, MergeStrategy::MergeCommit);
    }

    #[test]
    fn reconcile_sees_external_advance_after_merge_as_done() {
        use thala_domain::git_operation::reconcile_merge;
        use thala_domain::ids::CandidateId;
        use thala_domain::ship_candidate::ShipCandidate;

        let mut f = fixture();
        let tree = expected_merge_tree(&f);
        let sc = ShipCandidate::new(
            ClaimId::from("claim"),
            CandidateId::from("source"),
            TargetTip {
                repo: f.repo.clone(),
                branch: f.branch.clone(),
                commit: f.t0.clone(),
            },
            MergeStrategy::MergeCommit,
            tree.clone(),
            None,
            Seq(1),
        );
        let mut op = merge_op(&f, &f.t0, MergeStrategy::MergeCommit, tree.as_ref());
        op.result = f.git.execute(&op).ok();
        f.git.advance(&f.repo, &f.branch, "tree-unrelated-writer");

        assert!(matches!(
            reconcile_merge(&op, &sc, &f.git),
            MergeReconciliation::Done { .. }
        ));
    }
}
