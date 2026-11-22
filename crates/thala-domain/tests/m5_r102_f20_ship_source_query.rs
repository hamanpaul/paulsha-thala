//! R102-F20：形成 ship candidate 時，git 歷史查詢「失敗」與「查完沒有符合的 commit」要分開。
//!
//! 彩排 cohort #8：unit gate 與 review 都 Pass、claim 在 merge queue 隊首，`commit_of_candidate`
//! 因 git 子程序失敗被吞成 `None`，推導得到 `Blocked(NoLegalPath)`＋對主 agent 提問；下一輪查詢成功
//! 就自行往前走。修正：查詢失敗（`commit_of_candidate_checked` 回 `Err`）→ 沿用既有的
//! `Waiting(MergeQueueTurn)` 等下一個 tick、診斷帶出原因、保留 queue 位置、不提問；查完沒有符合的
//! commit（`Ok(None)`）仍是原本的 `NoLegalPath`（確定性，語意不變）。

use thala_domain::candidate::CandidateIdentity;
use thala_domain::facts::ClaimFacts;
use thala_domain::git_operation::ExpectedResult;
use thala_domain::ids::{BranchName, CommitId, RepoId, TreeId};
use thala_domain::next_step::{
    BlockedReason, Derivation, Diagnostic, GitOperationIntent, NextAction, NextStep,
    WaitingCondition,
};
use thala_domain::ports::{DeterministicFallback, GitHistoryPort, MergePreview, Relation};
use thala_domain::ship_candidate::{MergeStrategy, ResolutionDiff, TargetTip};
use thala_testkit::builders::{assert_both_paths_with_git, facts_git_for_test, ClaimFactsBuilder};

#[derive(Clone, Copy)]
enum Lookup {
    Healthy,
    /// 查詢本身失敗（git 子程序離開碼非 0 等）。
    Fails,
    /// 查完整份歷史，沒有符合 tree 與 work diff 的 commit。
    NoMatch,
}

struct LookupGit<G> {
    inner: G,
    lookup: Lookup,
}

impl<G: GitHistoryPort> GitHistoryPort for LookupGit<G> {
    fn tip(&self, repo: &RepoId, branch: &BranchName) -> CommitId {
        self.inner.tip(repo, branch)
    }
    fn contains(&self, repo: &RepoId, branch: &BranchName, commit: &CommitId) -> bool {
        self.inner.contains(repo, branch, commit)
    }
    fn tree_of(&self, commit: &CommitId) -> Option<TreeId> {
        self.inner.tree_of(commit)
    }
    fn parents(&self, commit: &CommitId) -> Option<Vec<CommitId>> {
        self.inner.parents(commit)
    }
    fn relation_to_tip(&self, repo: &RepoId, branch: &BranchName, commit: &CommitId) -> Relation {
        self.inner.relation_to_tip(repo, branch, commit)
    }
    fn merge_preview(
        &self,
        target: &TargetTip,
        source: &CommitId,
        strategy: MergeStrategy,
    ) -> MergePreview {
        self.inner.merge_preview(target, source, strategy)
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
        self.inner.find_by_expected_result(
            repo,
            branch,
            expected_target,
            expected_source,
            strategy,
            expected,
        )
    }
    fn commit_of_candidate(&self, candidate: &CandidateIdentity) -> Option<CommitId> {
        match self.lookup {
            Lookup::Healthy => self.inner.commit_of_candidate(candidate),
            Lookup::Fails | Lookup::NoMatch => None,
        }
    }
    fn commit_of_candidate_checked(
        &self,
        candidate: &CandidateIdentity,
    ) -> Result<Option<CommitId>, String> {
        match self.lookup {
            Lookup::Healthy => Ok(self.inner.commit_of_candidate(candidate)),
            Lookup::Fails => Err("git rev-list --all: fatal: simulated failure".into()),
            Lookup::NoMatch => Ok(None),
        }
    }
    fn resolution_diff(&self, auto_merge: &TreeId, resolved: &TreeId) -> ResolutionDiff {
        self.inner.resolution_diff(auto_merge, resolved)
    }
}

/// 隊首、AC 全部對 current source 成立（unit／review Pass）、尚無 ship candidate。
fn head_of_queue_facts() -> ClaimFacts {
    ClaimFactsBuilder::new("claim-r102-f20")
        .accepted_candidate("tree-r102-f20", "T0")
        .queue_position(0, &[])
        .build()
}

fn derive(facts: &ClaimFacts, lookup: Lookup) -> NextStep {
    let git = LookupGit {
        inner: facts_git_for_test(facts),
        lookup,
    };
    let Derivation::Continue(step) =
        assert_both_paths_with_git(facts, &git, &DeterministicFallback)
    else {
        panic!("the claim stays open");
    };
    step
}

fn forms_ship_candidate(step: &NextStep) -> bool {
    step.actions().iter().any(|action| {
        matches!(
            action,
            NextAction::GitOperation(GitOperationIntent::FormShipCandidate { .. })
        )
    })
}

#[test]
fn m5_r102_f20_healthy_lookup_forms_ship_candidate() {
    assert!(forms_ship_candidate(&derive(
        &head_of_queue_facts(),
        Lookup::Healthy
    )));
}

#[test]
fn m5_r102_f20_failed_lookup_waits_for_next_tick_instead_of_no_legal_path() {
    let facts = head_of_queue_facts();
    let step = derive(&facts, Lookup::Fails);
    assert!(
        !step.actions().iter().any(|action| matches!(
            action,
            NextAction::Blocked { .. } | NextAction::AskMainAgent(_)
        )),
        "{step:#?}"
    );
    assert!(
        step.actions().iter().any(|action| matches!(
            action,
            NextAction::Waiting(WaitingCondition::MergeQueueTurn { .. })
        )),
        "{step:#?}"
    );
    assert!(step.diagnostics.iter().any(|diagnostic| matches!(
        diagnostic,
        Diagnostic::ResourcePolicy(text)
            if text.contains("git history query failed") && text.contains("simulated failure")
    )));
    assert!(
        step.trace.queue_event.is_none(),
        "a failed query must not drop the claim from the queue"
    );
}

#[test]
fn m5_r102_f20_completed_lookup_without_match_keeps_no_legal_path() {
    let step = derive(&head_of_queue_facts(), Lookup::NoMatch);
    assert!(
        step.actions().iter().any(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::NoLegalPath { diagnostics }
            } if diagnostics.iter().any(|diagnostic| matches!(
                diagnostic,
                Diagnostic::ResourcePolicy(text) if text == "current candidate commit is unavailable"
            ))
        )),
        "{step:#?}"
    );
    assert!(!forms_ship_candidate(&step));
}
