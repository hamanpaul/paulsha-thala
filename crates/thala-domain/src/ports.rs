use crate::candidate::CandidateIdentity;
use crate::git_operation::{ExpectedResult, GitOperation, GitOperationResult, OutcomeUnknown};
use crate::ids::TreeId;
use crate::ids::{BranchName, CommitId, RepoId};
use crate::judgment::{JudgmentReply, JudgmentRequest};
use crate::ship_candidate::{ConflictHunk, MergeStrategy, ResolutionDiff, TargetTip};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum Relation {
    IsTip,
    Ancestor,
    NotInHistory,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergePreview {
    pub result_tree: TreeId,
    pub conflicts: Vec<ConflictHunk>,
}

pub trait GitHistoryPort {
    fn tip(&self, repo: &RepoId, branch: &BranchName) -> CommitId;
    fn contains(&self, repo: &RepoId, branch: &BranchName, commit: &CommitId) -> bool;
    fn tree_of(&self, commit: &CommitId) -> Option<TreeId>;
    fn parents(&self, commit: &CommitId) -> Option<Vec<CommitId>>;
    fn relation_to_tip(&self, repo: &RepoId, branch: &BranchName, commit: &CommitId) -> Relation;
    fn merge_preview(
        &self,
        target: &TargetTip,
        source: &CommitId,
        strategy: MergeStrategy,
    ) -> MergePreview;
    fn find_by_expected_result(
        &self,
        repo: &RepoId,
        branch: &BranchName,
        expected_target: &CommitId,
        expected_source: Option<&CommitId>,
        strategy: MergeStrategy,
        expected: &ExpectedResult,
    ) -> Option<CommitId>;
    fn commit_of_candidate(&self, candidate: &CandidateIdentity) -> Option<CommitId>;
    /// R102-F20：fallible lookup that separates "the query completed and found nothing"
    /// (`Ok(None)`) from "the query itself failed" (`Err`). Existing adapters keep the M1
    /// method only; the default maps it to `Ok`. GitCli overrides this with the real errors.
    fn commit_of_candidate_checked(
        &self,
        candidate: &CandidateIdentity,
    ) -> Result<Option<CommitId>, String> {
        Ok(self.commit_of_candidate(candidate))
    }
    fn resolution_diff(&self, auto_merge: &TreeId, resolved: &TreeId) -> ResolutionDiff;
    /// m2-adv-04：fallible path used by conflict approval so adapter failures cannot look like an empty diff.
    /// The M1 method remains intact for existing adapters; GitCli overrides this with command and parser errors.
    fn resolution_diff_checked(
        &self,
        auto_merge: &TreeId,
        resolved: &TreeId,
    ) -> Result<ResolutionDiff, String> {
        Ok(self.resolution_diff(auto_merge, resolved))
    }
    fn changed_paths(&self, _base: &CommitId, _commit: &CommitId) -> Option<BTreeSet<String>> {
        None
    }
    fn reachable(&self, _commit: &CommitId) -> Option<bool> {
        None
    }
}

pub trait GitOperationPort {
    fn execute(&mut self, operation: &GitOperation) -> Result<GitOperationResult, OutcomeUnknown>;
}

pub trait JudgmentPort {
    fn ask(&self, request: &JudgmentRequest) -> JudgmentReply;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeterministicFallback;

impl JudgmentPort for DeterministicFallback {
    fn ask(&self, _request: &JudgmentRequest) -> JudgmentReply {
        JudgmentReply::Unavailable
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::judgment::{JudgmentInput, JudgmentPoint};

    #[test]
    fn deterministic_fallback_always_reports_unavailable() {
        let request = JudgmentRequest {
            point: JudgmentPoint::ConflictResolutionScope,
            claim: None,
            input: JudgmentInput::Opaque(serde_json::Value::Null),
        };
        assert_eq!(
            DeterministicFallback.ask(&request),
            JudgmentReply::Unavailable
        );
    }

    #[test]
    fn merge_preview_is_data_only() {
        let value = MergePreview {
            result_tree: TreeId::from("tree"),
            conflicts: vec![],
        };
        assert_eq!(
            serde_json::from_str::<MergePreview>(&serde_json::to_string(&value).unwrap()).unwrap(),
            value
        );
    }

    #[test]
    fn ports_exposes_exactly_the_three_domain_traits() {
        let traits: Vec<_> = include_str!("ports.rs")
            .lines()
            .filter_map(|line| line.strip_prefix("pub trait "))
            .filter_map(|declaration| declaration.split_whitespace().next())
            .collect();
        assert_eq!(
            traits,
            ["GitHistoryPort", "GitOperationPort", "JudgmentPort"]
        );
    }
}
