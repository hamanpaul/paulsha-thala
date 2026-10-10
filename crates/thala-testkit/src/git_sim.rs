//! 記憶體 git 模擬：repo／branch／commit DAG／tree／patch-id。
//!
//! 實作 `GitHistoryPort` 與 `GitOperationPort`，並提供失敗注入（CAS 失敗、strategy 篡改、
//! receipt 遺失、`Err(OutcomeUnknown)`）與 `execute` 呼叫計數。純記憶體，不碰真 git、網路或檔案系統。

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use thala_domain::candidate::CandidateIdentity;
use thala_domain::digest::Digest;
use thala_domain::git_operation::{
    ArchiveReceipt, ExpectedResult, GitOperation, GitOperationFailure, GitOperationKind,
    GitOperationResult, MergeReceipt, OutcomeUnknown, ResyncReceipt,
};
use thala_domain::ids::{
    BranchName, CandidateId, CommitId, OperationId, RepoId, Seq, TreeId, WorkDiffId,
};
use thala_domain::ports::{GitHistoryPort, GitOperationPort, MergePreview, Relation};
use thala_domain::ship_candidate::{ConflictHunk, MergeStrategy, ResolutionDiff, TargetTip};

#[derive(Debug, Clone, PartialEq, Eq)]
struct SimCommit {
    parents: Vec<CommitId>,
    tree: TreeId,
    work_diff: Option<WorkDiffId>,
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
    merge_trees_by_strategy: BTreeMap<(CommitId, u8), TreeId>,
    refs: BTreeMap<String, CommitId>,
    operation_refs: BTreeMap<OperationId, String>,
    changed_paths: BTreeMap<(CommitId, CommitId), BTreeSet<String>>,
    resync_work_diff_overrides: BTreeMap<CommitId, WorkDiffId>,
    archive_tree_overrides: BTreeMap<OperationId, (TreeId, WorkDiffId, BTreeSet<String>)>,
    reachable_overrides: BTreeMap<CommitId, bool>,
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

    /// Seed a target branch with externally named commits in oldest-to-newest order.
    pub fn seed_branch_history(
        &mut self,
        repo: &RepoId,
        branch: &BranchName,
        commits: &[CommitId],
    ) {
        assert!(
            !commits.is_empty(),
            "SimGit: branch history cannot be empty"
        );
        let mut previous = Vec::new();
        for commit in commits {
            assert!(
                !self.commits.contains_key(commit),
                "SimGit: duplicate seeded commit {commit}"
            );
            self.commits.insert(
                commit.clone(),
                SimCommit {
                    parents: previous.clone(),
                    tree: TreeId::from(format!("fixture-tree-{commit}")),
                    work_diff: None,
                },
            );
            previous.clear();
            previous.push(commit.clone());
        }
        self.branches.insert(
            (repo.clone(), branch.clone()),
            commits.last().unwrap().clone(),
        );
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
                work_diff: None,
            },
        );
        id
    }

    /// 建立 patch-id 由 caller 固定的 commit（用於模擬 Resync 不改 work diff）。
    pub fn commit_with_work_diff(
        &mut self,
        parents: &[CommitId],
        tree: TreeId,
        work_diff: WorkDiffId,
    ) -> CommitId {
        let commit = self.commit(parents, tree);
        self.commits
            .get_mut(&commit)
            .expect("commit was inserted")
            .work_diff = Some(work_diff);
        commit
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

    /// 依 strategy 覆寫 merge result tree。
    pub fn set_merge_tree_for_strategy(
        &mut self,
        source: &CommitId,
        strategy: MergeStrategy,
        tree: TreeId,
    ) {
        self.merge_trees_by_strategy
            .insert((source.clone(), strategy_key(strategy)), tree);
    }

    /// 設定 `base..commit` 的變更路徑；未設定時 history port 回傳 None。
    pub fn set_changed_paths(
        &mut self,
        base: &CommitId,
        commit: &CommitId,
        paths: BTreeSet<String>,
    ) {
        self.changed_paths
            .insert((base.clone(), commit.clone()), paths);
    }

    /// Override the recomputed Resync patch id for one source to model adapter drift.
    pub fn set_resync_work_diff(&mut self, source: &CommitId, work_diff: WorkDiffId) {
        self.resync_work_diff_overrides
            .insert(source.clone(), work_diff);
    }

    /// 設定 Archive 操作的結果 tree；同 source tree 的設定按 adapter 契約回 `None`。
    pub fn set_archive_tree_for_operation(
        &mut self,
        operation: &OperationId,
        tree: TreeId,
        work_diff: WorkDiffId,
        touched_paths: BTreeSet<String>,
    ) {
        self.archive_tree_overrides
            .insert(operation.clone(), (tree, work_diff, touched_paths));
    }

    /// 設定指定 commit 的 reachable 覆寫，供 gc 邊界反例使用。
    pub fn set_reachable(&mut self, commit: &CommitId, reachable: bool) {
        self.reachable_overrides.insert(commit.clone(), reachable);
    }

    /// 綁定 CreateCandidateRef／RecycleCandidateRef 操作的精確 ref 名稱。
    pub fn bind_operation_ref(&mut self, operation: &OperationId, ref_name: &str) {
        self.operation_refs
            .insert(operation.clone(), ref_name.to_owned());
    }

    /// 直接建立一個 root，讓 GC fixture 可保留指定 commit。
    pub fn insert_ref(&mut self, name: &str, commit: &CommitId) {
        assert!(
            self.commits.contains_key(commit),
            "SimGit: ref target is unknown {commit}"
        );
        self.refs.insert(name.to_owned(), commit.clone());
    }

    pub fn refs(&self) -> &BTreeMap<String, CommitId> {
        &self.refs
    }

    /// 模擬 aggressive GC：刪除所有無法由 branch 或 ref 到達的 commit。
    pub fn gc(&mut self) {
        let roots = self
            .branches
            .values()
            .chain(self.refs.values())
            .cloned()
            .collect::<Vec<_>>();
        let mut reachable = BTreeSet::new();
        for root in roots {
            reachable.extend(self.ancestors_inclusive(&root));
        }
        self.commits.retain(|commit, _| reachable.contains(commit));
        self.reachable_overrides
            .retain(|commit, _| self.commits.contains_key(commit));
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
        if let Some(work_diff) = &current.work_diff {
            return Some(work_diff.clone());
        }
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

    fn merged_tree_for_strategy(
        &self,
        target: &CommitId,
        source: &CommitId,
        strategy: MergeStrategy,
    ) -> TreeId {
        self.merge_trees_by_strategy
            .get(&(source.clone(), strategy_key(strategy)))
            .cloned()
            .unwrap_or_else(|| self.merged_tree(target, source))
    }

    fn is_reachable(&self, commit: &CommitId) -> bool {
        if let Some(value) = self.reachable_overrides.get(commit) {
            return *value;
        }
        self.branches
            .values()
            .chain(self.refs.values())
            .any(|root| self.ancestors_inclusive(root).contains(commit))
    }

    /// Check whether `commit` is present in the selected branch's history.
    pub fn contains(&self, repo: &RepoId, branch: &BranchName, commit: &CommitId) -> bool {
        self.branches
            .get(&(repo.clone(), branch.clone()))
            .is_some_and(|tip| self.ancestors_inclusive(tip).contains(commit))
    }

    fn operation_ref(&self, operation: &GitOperation) -> Option<String> {
        self.operation_refs.get(&operation.id).cloned()
    }

    fn apply_resync(&mut self, operation: &GitOperation, seq: Seq) -> GitOperationResult {
        let completed_seq = Seq(seq.0.saturating_add(1));
        let Some(target) = operation.expected_target.as_ref() else {
            return reject_result("missing_target", "resync without target", completed_seq);
        };
        let actual = self.tip(&target.repo, &target.branch);
        if actual != target.commit {
            return GitOperationResult::Failed {
                failure: GitOperationFailure::ExpectedTargetMismatch { actual },
                completed_seq,
            };
        }
        let Some(source) = operation.expected_source.as_ref() else {
            return GitOperationResult::Failed {
                failure: GitOperationFailure::ExpectedSourceMissing,
                completed_seq,
            };
        };
        let Some(source_work_diff) = self.patch_id(source) else {
            return GitOperationResult::Failed {
                failure: GitOperationFailure::ExpectedSourceMissing,
                completed_seq,
            };
        };
        let work_diff = self
            .resync_work_diff_overrides
            .get(source)
            .cloned()
            .unwrap_or_else(|| source_work_diff.clone());
        if work_diff != source_work_diff {
            return reject_result(
                "resync-diff-drift",
                "resync changed the candidate work diff",
                completed_seq,
            );
        }
        let touched_paths = self
            .changed_paths
            .get(&(actual.clone(), source.clone()))
            .cloned();
        let empty_work_diff = WorkDiffId::from(Digest::of("empty").to_string());
        let Some(touched_paths) =
            touched_paths.filter(|paths| !paths.is_empty() || work_diff == empty_work_diff)
        else {
            return reject_result(
                "m2-git-command-failed",
                "resync changed paths are required for a non-empty work diff",
                completed_seq,
            );
        };
        let tree = TreeId::from(format!("resync:{}:{}", self.tree_label(&actual), work_diff));
        let commit = self.commit_with_work_diff(
            std::slice::from_ref(&actual),
            tree.clone(),
            work_diff.clone(),
        );
        GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            completed_seq,
            resync: Some(ResyncReceipt {
                commit,
                tree,
                work_diff,
                touched_paths,
            }),
            archive: None,
        }
    }

    fn apply_archive(&mut self, operation: &GitOperation, seq: Seq) -> GitOperationResult {
        let completed_seq = Seq(seq.0.saturating_add(1));
        let Some(source) = operation
            .expected_source
            .as_ref()
            .filter(|commit| self.commits.contains_key(*commit))
        else {
            return GitOperationResult::Failed {
                failure: GitOperationFailure::ExpectedSourceMissing,
                completed_seq,
            };
        };
        let archive_config = self.archive_tree_overrides.get(&operation.id).cloned();
        let archive = archive_config.and_then(|(tree, work_diff, touched_paths)| {
            if self.tree_of(source).as_ref() == Some(&tree) {
                return None;
            }
            let commit = self.commit_with_work_diff(
                std::slice::from_ref(source),
                tree.clone(),
                work_diff.clone(),
            );
            Some(ArchiveReceipt {
                commit,
                tree,
                work_diff,
                touched_paths,
            })
        });
        GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: operation.ship_candidate.clone(),
            pr_number: None,
            resync: None,
            archive,
            completed_seq,
        }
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
            .unwrap_or_else(|| self.merged_tree_for_strategy(&actual, &source, strategy));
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
            archive: None,
        }
    }

    fn apply_candidate_ref(&mut self, operation: &GitOperation, seq: Seq) -> GitOperationResult {
        let completed_seq = Seq(seq.0.saturating_add(1));
        let Some(commit) = operation
            .expected_source
            .as_ref()
            .filter(|commit| self.commits.contains_key(*commit))
        else {
            return GitOperationResult::Failed {
                failure: GitOperationFailure::ExpectedSourceMissing,
                completed_seq,
            };
        };
        let Some(candidate) = operation.candidate.as_ref() else {
            return reject_result(
                "missing_candidate",
                "create without candidate identity",
                completed_seq,
            );
        };
        let Some(ExpectedResult::ResultTree(expected_tree)) = operation.expected_result.as_ref()
        else {
            return reject_result(
                "missing_expected_tree",
                "create without expected result tree",
                completed_seq,
            );
        };
        if self.commits.get(commit).map(|source| &source.tree) != Some(expected_tree) {
            return reject_result(
                "candidate_tree_mismatch",
                "candidate source tree differs from expected result tree",
                completed_seq,
            );
        }
        let ref_name = candidate_ref_name(operation, candidate);
        if self
            .operation_ref(operation)
            .is_some_and(|bound| bound != ref_name)
        {
            return reject_result(
                "candidate_ref_name_mismatch",
                "bound candidate ref differs from candidate identity",
                completed_seq,
            );
        }
        if self
            .refs
            .get(&ref_name)
            .is_some_and(|existing| existing != commit)
        {
            return reject_result(
                "m2-candidate-ref-conflict",
                "candidate canonical ref already points at another commit",
                completed_seq,
            );
        }
        self.refs.insert(ref_name, commit.clone());
        succeeded(operation, completed_seq, None)
    }

    fn apply_recycle_candidate_ref(
        &mut self,
        operation: &GitOperation,
        seq: Seq,
    ) -> GitOperationResult {
        let completed_seq = Seq(seq.0.saturating_add(1));
        let Some(candidate) = operation.candidate.as_ref() else {
            return reject_result(
                "missing_candidate",
                "recycle without candidate identity",
                completed_seq,
            );
        };
        let ref_name = candidate_ref_name(operation, candidate);
        if self
            .operation_ref(operation)
            .is_some_and(|bound| bound != ref_name)
        {
            return reject_result(
                "candidate_ref_name_mismatch",
                "bound candidate ref differs from candidate identity",
                completed_seq,
            );
        }
        let Some(actual) = self.refs.get(&ref_name) else {
            return reject_result(
                "ref_not_found",
                "candidate ref does not exist",
                completed_seq,
            );
        };
        let Some(expected) = operation.expected_source.as_ref() else {
            return reject_result(
                "missing_expected_source",
                "recycle without expected candidate commit",
                completed_seq,
            );
        };
        if actual != expected {
            return reject_result(
                "ref_target_mismatch",
                "candidate ref points at a different commit",
                completed_seq,
            );
        }
        self.refs.remove(&ref_name);
        succeeded(operation, completed_seq, None)
    }

    fn apply_delete_branch(&mut self, operation: &GitOperation, seq: Seq) -> GitOperationResult {
        let completed_seq = Seq(seq.0.saturating_add(1));
        let Some(target) = operation.expected_target.as_ref() else {
            return reject_result(
                "missing_target",
                "delete branch without target",
                completed_seq,
            );
        };
        let key = (target.repo.clone(), target.branch.clone());
        let Some(actual) = self.branches.get(&key).cloned() else {
            return reject_result("branch_not_found", "branch does not exist", completed_seq);
        };
        if actual != target.commit {
            return GitOperationResult::Failed {
                failure: GitOperationFailure::ExpectedTargetMismatch { actual },
                completed_seq,
            };
        }
        self.branches.remove(&key);
        succeeded(operation, completed_seq, None)
    }
}

fn candidate_ref_name(operation: &GitOperation, candidate: &CandidateId) -> String {
    format!("refs/thala/candidates/{}/{}", operation.claim, candidate)
}

fn succeeded(
    operation: &GitOperation,
    completed_seq: Seq,
    resync: Option<ResyncReceipt>,
) -> GitOperationResult {
    GitOperationResult::Succeeded {
        receipt: None,
        ship_candidate: operation.ship_candidate.clone(),
        pr_number: None,
        completed_seq,
        resync,
        archive: None,
    }
}

fn strategy_key(strategy: MergeStrategy) -> u8 {
    match strategy {
        MergeStrategy::MergeCommit => 0,
        MergeStrategy::Squash => 1,
        MergeStrategy::Rebase => 2,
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
        strategy: MergeStrategy,
    ) -> MergePreview {
        MergePreview {
            result_tree: self.merged_tree_for_strategy(&target.commit, source, strategy),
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

    fn changed_paths(&self, base: &CommitId, commit: &CommitId) -> Option<BTreeSet<String>> {
        self.changed_paths
            .get(&(base.clone(), commit.clone()))
            .cloned()
    }

    fn reachable(&self, commit: &CommitId) -> Option<bool> {
        Some(self.is_reachable(commit))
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
            GitOperationKind::Archive => self.apply_archive(operation, seq),
            GitOperationKind::Resync => self.apply_resync(operation, seq),
            GitOperationKind::CreateCandidateRef => self.apply_candidate_ref(operation, seq),
            GitOperationKind::RecycleCandidateRef => {
                self.apply_recycle_candidate_ref(operation, seq)
            }
            GitOperationKind::DeleteBranch => self.apply_delete_branch(operation, seq),
            GitOperationKind::CreatePullRequest => GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: operation.ship_candidate.clone(),
                pr_number: Some(1),
                archive: None,
                completed_seq: Seq(seq.0 + 1),

                resync: None,
            },
            _ => GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: operation.ship_candidate.clone(),
                pr_number: None,
                archive: None,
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
    use std::collections::BTreeSet;
    use thala_domain::candidate::CandidateIdentity;
    use thala_domain::git_operation::{
        ExpectedResult, GitOperation, GitOperationFailure, GitOperationKind, GitOperationResult,
        MergeReconciliation, OutcomeUnknown,
    };
    use thala_domain::ids::{
        BranchName, CandidateId, ClaimId, CommitId, OperationId, RepoId, Seq, TreeId, WorkDiffId,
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

    #[test]
    fn seeded_target_history_is_checked_by_contains() {
        let repo = RepoId::from("repo");
        let branch = BranchName::from("main");
        let ancestor = CommitId::from("target-ancestor");
        let tip = CommitId::from("target-tip");
        let unknown = CommitId::from("off-target");
        let mut git = SimGit::new();
        git.seed_branch_history(&repo, &branch, &[ancestor.clone(), tip.clone()]);

        assert!(git.contains(&repo, &branch, &ancestor));
        assert!(git.contains(&repo, &branch, &tip));
        assert!(!git.contains(&repo, &branch, &unknown));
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
            candidate: None,
            child_candidate: None,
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

    fn simple_operation(
        f: &Fixture,
        id: &str,
        kind: GitOperationKind,
        source: Option<CommitId>,
    ) -> GitOperation {
        GitOperation {
            id: OperationId::from(id),
            claim: ClaimId::from("claim"),
            kind,
            expected_source: source,
            expected_target: Some(TargetTip {
                repo: f.repo.clone(),
                branch: f.branch.clone(),
                commit: f.t0.clone(),
            }),
            strategy: None,
            expected_result: None,
            ship_candidate: None,
            candidate: None,
            child_candidate: None,
            requested_seq: Seq(50),
            result: None,
        }
    }

    #[test]
    fn commit_work_diff_strategy_paths_and_reachability_are_overridable() {
        let mut f = fixture();
        let fixed_diff = WorkDiffId::from("fixed-diff");
        let fixed = f.git.commit_with_work_diff(
            std::slice::from_ref(&f.t0),
            TreeId::from("fixed-tree"),
            fixed_diff.clone(),
        );
        assert_eq!(f.git.patch_id(&fixed), Some(fixed_diff));

        let strategy_tree = TreeId::from("strategy-tree");
        f.git
            .set_merge_tree_for_strategy(&f.source, MergeStrategy::Squash, strategy_tree.clone());
        let target = TargetTip {
            repo: f.repo.clone(),
            branch: f.branch.clone(),
            commit: f.t0.clone(),
        };
        assert_eq!(
            f.git
                .merge_preview(&target, &f.source, MergeStrategy::Squash)
                .result_tree,
            strategy_tree
        );

        let paths = std::collections::BTreeSet::from(["src/change.rs".to_owned()]);
        f.git.set_changed_paths(&f.t0, &f.source, paths.clone());
        f.git.set_reachable(&f.source, false);
        assert_eq!(f.git.changed_paths(&f.t0, &f.source), Some(paths));
        assert_eq!(f.git.reachable(&f.source), Some(false));
    }

    #[test]
    fn resync_returns_receipt_with_preserved_patch_id_and_changed_paths() {
        let mut f = fixture();
        let paths = std::collections::BTreeSet::from(["src/resynced.rs".to_owned()]);
        let source_patch = f.git.patch_id(&f.source).unwrap();
        f.git.set_changed_paths(&f.t0, &f.source, paths.clone());
        let operation = simple_operation(
            &f,
            "op-resync",
            GitOperationKind::Resync,
            Some(f.source.clone()),
        );

        let result = f.git.execute(&operation).unwrap();
        let GitOperationResult::Succeeded {
            resync: Some(receipt),
            ..
        } = result
        else {
            panic!("resync should return a receipt");
        };
        assert_eq!(receipt.work_diff, source_patch);
        assert_eq!(receipt.touched_paths, paths);
        assert_eq!(f.git.tree_of(&receipt.commit), Some(receipt.tree));
    }

    #[test]
    fn archive_returns_receipt_only_when_fixture_changes_tree() {
        let mut f = fixture();
        let operation = simple_operation(
            &f,
            "op-archive-tree-change",
            GitOperationKind::Archive,
            Some(f.source.clone()),
        );
        let tree = TreeId::from("archive-tree");
        let work_diff = WorkDiffId::from("archive-work-diff");
        let touched_paths = BTreeSet::from(["src/archive.rs".to_owned()]);
        f.git.set_archive_tree_for_operation(
            &operation.id,
            tree.clone(),
            work_diff.clone(),
            touched_paths.clone(),
        );

        let result = f.git.execute(&operation).unwrap();
        let GitOperationResult::Succeeded {
            archive: Some(receipt),
            ..
        } = result
        else {
            panic!("changed Archive tree returns an ArchiveReceipt");
        };
        assert_eq!(receipt.tree, tree);
        assert_eq!(receipt.work_diff, work_diff);
        assert_eq!(receipt.touched_paths, touched_paths);
        assert_eq!(f.git.tree_of(&receipt.commit), Some(receipt.tree));

        let unchanged = simple_operation(
            &f,
            "op-archive-no-change",
            GitOperationKind::Archive,
            Some(f.source.clone()),
        );
        let unchanged_result = f.git.execute(&unchanged).unwrap();
        assert!(matches!(
            unchanged_result,
            GitOperationResult::Succeeded { archive: None, .. }
        ));
    }

    #[test]
    fn archive_tree_equal_to_source_returns_none() {
        let mut f = fixture();
        let operation = simple_operation(
            &f,
            "op-archive-same-tree",
            GitOperationKind::Archive,
            Some(f.source.clone()),
        );
        f.git.set_archive_tree_for_operation(
            &operation.id,
            f.git.tree_of(&f.source).unwrap(),
            WorkDiffId::from("unused-work-diff"),
            BTreeSet::new(),
        );
        assert!(matches!(
            f.git.execute(&operation).unwrap(),
            GitOperationResult::Succeeded { archive: None, .. }
        ));
    }

    #[test]
    fn resync_without_changed_paths_fails_closed_for_nonempty_diff() {
        let mut f = fixture();
        let operation = simple_operation(
            &f,
            "op-resync-without-paths",
            GitOperationKind::Resync,
            Some(f.source.clone()),
        );
        let result = f.git.execute(&operation).unwrap();
        assert!(matches!(
            result,
            GitOperationResult::Failed {
                failure: GitOperationFailure::ProviderRejected { ref code, .. },
                ..
            } if code == "m2-git-command-failed"
        ));
    }

    #[test]
    fn resync_work_diff_drift_fails_without_creating_receipt() {
        let mut f = fixture();
        f.git
            .set_resync_work_diff(&f.source, WorkDiffId::from("drifted-patch-id"));
        let operation = simple_operation(
            &f,
            "op-resync-drifted-work-diff",
            GitOperationKind::Resync,
            Some(f.source.clone()),
        );
        let result = f.git.execute(&operation).unwrap();
        assert!(matches!(
            result,
            GitOperationResult::Failed {
                failure: GitOperationFailure::ProviderRejected { ref code, .. },
                ..
            } if code == "resync-diff-drift"
        ));
    }

    #[test]
    fn recycle_candidate_ref_rejects_a_different_commit() {
        let mut f = fixture();
        let ref_name = "refs/thala/candidates/claim/ref-target-check";
        let create = simple_operation(
            &f,
            "op-create-target-check",
            GitOperationKind::CreateCandidateRef,
            Some(f.source.clone()),
        );
        let mut create = create;
        create.candidate = Some(CandidateId::from("ref-target-check"));
        create.expected_result = Some(ExpectedResult::ResultTree(TreeId::from("tree-source")));
        f.git.bind_operation_ref(&create.id, ref_name);
        assert!(matches!(
            f.git.execute(&create).unwrap(),
            GitOperationResult::Succeeded { .. }
        ));
        let other = f
            .git
            .commit(&[f.t0.clone()], TreeId::from("recycle-other-target"));
        let recycle = simple_operation(
            &f,
            "op-recycle-target-check",
            GitOperationKind::RecycleCandidateRef,
            Some(other),
        );
        let mut recycle = recycle;
        recycle.candidate = Some(CandidateId::from("ref-target-check"));
        f.git.bind_operation_ref(&recycle.id, ref_name);

        assert!(matches!(
            f.git.execute(&recycle).unwrap(),
            GitOperationResult::Failed {
                failure: GitOperationFailure::ProviderRejected { ref code, .. },
                ..
            } if code == "ref_target_mismatch"
        ));
        assert_eq!(f.git.refs()[ref_name], f.source);
    }

    #[test]
    fn m2_adv_06_candidate_ref_rejects_missing_fields_tree_mismatch_and_overwrite() {
        let mut f = fixture();
        let ref_name = "refs/thala/candidates/claim/ref-candidate-guard";
        let mut missing_candidate = simple_operation(
            &f,
            "op-missing-candidate",
            GitOperationKind::CreateCandidateRef,
            Some(f.source.clone()),
        );
        missing_candidate.expected_result =
            Some(ExpectedResult::ResultTree(TreeId::from("tree-source")));
        f.git.bind_operation_ref(&missing_candidate.id, ref_name);
        assert!(matches!(
            f.git.execute(&missing_candidate).unwrap(),
            GitOperationResult::Failed {
                failure: GitOperationFailure::ProviderRejected { ref code, .. },
                ..
            } if code == "missing_candidate"
        ));

        let mut missing_tree = simple_operation(
            &f,
            "op-missing-tree",
            GitOperationKind::CreateCandidateRef,
            Some(f.source.clone()),
        );
        missing_tree.candidate = Some(CandidateId::from("ref-candidate-guard"));
        f.git.bind_operation_ref(&missing_tree.id, ref_name);
        assert!(matches!(
            f.git.execute(&missing_tree).unwrap(),
            GitOperationResult::Failed {
                failure: GitOperationFailure::ProviderRejected { ref code, .. },
                ..
            } if code == "missing_expected_tree"
        ));

        let mut mismatched_tree = simple_operation(
            &f,
            "op-mismatched-tree",
            GitOperationKind::CreateCandidateRef,
            Some(f.source.clone()),
        );
        mismatched_tree.candidate = Some(CandidateId::from("ref-candidate-guard"));
        mismatched_tree.expected_result =
            Some(ExpectedResult::ResultTree(TreeId::from("wrong-tree")));
        f.git.bind_operation_ref(&mismatched_tree.id, ref_name);
        assert!(matches!(
            f.git.execute(&mismatched_tree).unwrap(),
            GitOperationResult::Failed {
                failure: GitOperationFailure::ProviderRejected { ref code, .. },
                ..
            } if code == "candidate_tree_mismatch"
        ));

        let mut create = simple_operation(
            &f,
            "op-create-candidate-guard",
            GitOperationKind::CreateCandidateRef,
            Some(f.source.clone()),
        );
        create.candidate = Some(CandidateId::from("ref-candidate-guard"));
        create.expected_result = Some(ExpectedResult::ResultTree(TreeId::from("tree-source")));
        f.git.bind_operation_ref(&create.id, ref_name);
        assert!(matches!(
            f.git.execute(&create).unwrap(),
            GitOperationResult::Succeeded { .. }
        ));
        assert!(matches!(
            f.git.execute(&create).unwrap(),
            GitOperationResult::Succeeded { .. }
        ));

        let replacement = f
            .git
            .commit(&[f.t0.clone()], TreeId::from("tree-replacement"));
        let mut overwrite = simple_operation(
            &f,
            "op-overwrite-candidate-guard",
            GitOperationKind::CreateCandidateRef,
            Some(replacement),
        );
        overwrite.candidate = Some(CandidateId::from("ref-candidate-guard"));
        overwrite.expected_result =
            Some(ExpectedResult::ResultTree(TreeId::from("tree-replacement")));
        f.git.bind_operation_ref(&overwrite.id, ref_name);
        assert!(matches!(
            f.git.execute(&overwrite).unwrap(),
            GitOperationResult::Failed {
                failure: GitOperationFailure::ProviderRejected { ref code, .. },
                ..
            } if code == "m2-candidate-ref-conflict"
        ));
        assert_eq!(f.git.refs()[ref_name], f.source);
    }

    #[test]
    fn delete_branch_rejects_stale_expected_target() {
        let mut f = fixture();
        let operation = simple_operation(
            &f,
            "op-delete-stale-tip",
            GitOperationKind::DeleteBranch,
            None,
        );
        let advanced = f.git.advance(&f.repo, &f.branch, "externally-advanced");

        assert!(matches!(
            f.git.execute(&operation).unwrap(),
            GitOperationResult::Failed {
                failure: GitOperationFailure::ExpectedTargetMismatch { actual },
                ..
            } if actual == advanced
        ));
        assert_eq!(f.git.tip(&f.repo, &f.branch), advanced);
    }

    #[test]
    fn candidate_refs_and_branch_deletion_change_state_and_gc_marks_refs() {
        let mut f = fixture();
        let ref_name = "refs/thala/candidates/claim/candidate-1";
        let create = simple_operation(
            &f,
            "op-create-ref",
            GitOperationKind::CreateCandidateRef,
            Some(f.source.clone()),
        );
        let mut create = create;
        create.candidate = Some(CandidateId::from("candidate-1"));
        create.expected_result = Some(ExpectedResult::ResultTree(TreeId::from("tree-source")));
        f.git.bind_operation_ref(&create.id, ref_name);
        let additional_root = f
            .git
            .commit(std::slice::from_ref(&f.t0), TreeId::from("gc-extra-root"));
        f.git
            .insert_ref("refs/fixture/extra-root", &additional_root);
        assert!(matches!(
            f.git.execute(&create).unwrap(),
            GitOperationResult::Succeeded { .. }
        ));
        f.git.gc();
        assert_eq!(f.git.refs()[ref_name], f.source);
        assert!(f.git.tree_of(&f.source).is_some());

        let recycle = simple_operation(
            &f,
            "op-recycle-ref",
            GitOperationKind::RecycleCandidateRef,
            Some(f.source.clone()),
        );
        let mut recycle = recycle;
        recycle.candidate = Some(CandidateId::from("candidate-1"));
        f.git.bind_operation_ref(&recycle.id, ref_name);
        assert!(matches!(
            f.git.execute(&recycle).unwrap(),
            GitOperationResult::Succeeded { .. }
        ));
        f.git.gc();
        assert!(!f.git.refs().contains_key(ref_name));
        assert!(f.git.tree_of(&f.source).is_none());
        assert!(f.git.tree_of(&additional_root).is_some());

        let branch = (f.repo.clone(), f.branch.clone());
        let delete = simple_operation(&f, "op-delete-branch", GitOperationKind::DeleteBranch, None);
        assert!(matches!(
            f.git.execute(&delete).unwrap(),
            GitOperationResult::Succeeded { .. }
        ));
        assert!(!f.git.branches.contains_key(&branch));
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
