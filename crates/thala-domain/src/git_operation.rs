use crate::ids::{CommitId, TreeId};
use serde::{Deserialize, Serialize};

/// Operation categories referenced by plans and authorizations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitOperationKind {
    FormShipCandidate,
    CreatePullRequest,
    Merge,
    CloseIssue,
    Archive,
    CreateCandidateRef,
    RecycleCandidateRef,
    DeleteBranch,
}

/// Expected merge output referenced by the ship binding contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExpectedResult {
    MergeCommit(CommitId),
    ResultTree(TreeId),
}

/// Opaque WP6 type required by `GitOperationPort`; WP6 supplies its domain fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitOperation;

/// Opaque WP6 result type required by `GitOperationPort`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitOperationResult;

/// The provider could not determine whether an operation completed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutcomeUnknown;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_operation_kind_serializes_all_declared_values() {
        let values = [
            GitOperationKind::FormShipCandidate,
            GitOperationKind::CreatePullRequest,
            GitOperationKind::Merge,
            GitOperationKind::CloseIssue,
            GitOperationKind::Archive,
            GitOperationKind::CreateCandidateRef,
            GitOperationKind::RecycleCandidateRef,
            GitOperationKind::DeleteBranch,
        ];
        for value in values {
            let encoded = serde_json::to_string(&value).unwrap();
            assert_eq!(
                serde_json::from_str::<GitOperationKind>(&encoded).unwrap(),
                value
            );
        }
    }
}
