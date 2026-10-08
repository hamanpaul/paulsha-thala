use crate::ids::{ClaimId, CommitId, OperationId, Seq, ShipCandidateId, TreeId};
use crate::ship_candidate::{MergeStrategy, ShipBinding, TargetTip};
use serde::{Deserialize, Serialize};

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExpectedResult {
    MergeCommit(CommitId),
    ResultTree(TreeId),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeReceipt {
    pub commit: CommitId,
    pub tree: TreeId,
    pub strategy_used: MergeStrategy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitOperation {
    pub id: OperationId,
    pub claim: ClaimId,
    pub kind: GitOperationKind,
    pub expected_source: Option<CommitId>,
    pub expected_target: Option<TargetTip>,
    pub strategy: Option<MergeStrategy>,
    pub expected_result: Option<ExpectedResult>,
    pub ship_candidate: Option<ShipCandidateId>,
    pub requested_seq: Seq,
    pub result: Option<GitOperationResult>,
}

impl GitOperation {
    pub fn merge(
        id: OperationId,
        claim: ClaimId,
        binding: &ShipBinding,
        requested_seq: Seq,
    ) -> Self {
        Self {
            id,
            claim,
            kind: GitOperationKind::Merge,
            expected_source: Some(binding.source_commit().clone()),
            expected_target: Some(binding.expected_target().clone()),
            strategy: Some(binding.strategy()),
            expected_result: Some(binding.expected_result().clone()),
            ship_candidate: Some(binding.ship_candidate().clone()),
            requested_seq,
            result: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitOperationResult {
    Succeeded {
        receipt: Option<MergeReceipt>,
        ship_candidate: Option<ShipCandidateId>,
        pr_number: Option<u64>,
        completed_seq: Seq,
    },
    Failed {
        failure: GitOperationFailure,
        completed_seq: Seq,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitOperationFailure {
    ExpectedTargetMismatch { actual: CommitId },
    ExpectedSourceMissing,
    Conflict,
    ProviderRejected { code: String, message: String },
    NotAuthorized,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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
