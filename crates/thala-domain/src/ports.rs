use crate::candidate::CandidateIdentity;
use crate::git_operation::{ExpectedResult, GitOperation, GitOperationResult, OutcomeUnknown};
use crate::ids::TreeId;
use crate::ids::{BranchName, CommitId, RepoId};
use crate::judgment::{JudgmentReply, JudgmentRequest};
use crate::ship_candidate::{ConflictHunk, MergeStrategy, TargetTip};
use serde::{Deserialize, Serialize};

macro_rules! public_enum {
    ($name:ident { $($body:tt)* }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($body)* }
    };
}

macro_rules! public_struct {
    ($name:ident { $($field:tt)* }) => {
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct $name { $($field)* }
    };
}

public_enum!(Relation {
    IsTip,
    Ancestor,
    NotInHistory
});
public_struct!(MergePreview { pub result_tree: TreeId, pub conflicts: Vec<ConflictHunk>, });

pub trait GitHistoryPort {
    fn tip(&self, repo: &RepoId, branch: &BranchName) -> CommitId;
    fn contains(&self, repo: &RepoId, branch: &BranchName, commit: &CommitId) -> bool;
    fn tree_of(&self, commit: &CommitId) -> Option<TreeId>;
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
        expected: &ExpectedResult,
    ) -> Option<CommitId>;
    fn commit_of_candidate(&self, candidate: &CandidateIdentity) -> Option<CommitId>;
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
