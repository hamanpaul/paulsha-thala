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
    use crate::candidate::{
        Candidate, CandidateIdentity, CandidateOrigin, Lineage, SubjectSurfaces,
    };
    use crate::ids::{BranchName, DecisionId, RepoId, WorkDiffId};
    use crate::ship_candidate::{
        ship_eligibility, ApprovalApplicability, MergeStrategy, ShipCandidate, ShipEligibility,
        ShipEligibilityInputs, TargetTip,
    };
    use std::collections::{BTreeMap, BTreeSet};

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

    #[test]
    fn merge_operation_copies_the_ship_binding_contract_unchanged() {
        let source = Candidate::new(
            ClaimId("claim".into()),
            CandidateIdentity::Git {
                tree: TreeId::from("source-tree"),
                base: CommitId::from("source-base"),
                work_diff: WorkDiffId::from("source-diff"),
            },
            1,
            Lineage {
                parent: None,
                origin: CandidateOrigin::Imported,
            },
            None,
        );
        let expected_target = TargetTip {
            repo: RepoId("repo".into()),
            branch: BranchName("main".into()),
            commit: CommitId::from("target-tip"),
        };
        let ship = ShipCandidate::new(
            ClaimId("claim".into()),
            source.id.clone(),
            expected_target.clone(),
            MergeStrategy::Squash,
            TreeId::from("tested-result-tree"),
            None,
            Seq(7),
        );
        let inputs = ShipEligibilityInputs {
            required_criteria: BTreeSet::new(),
            satisfied_criteria: BTreeSet::new(),
            required_integration_gates: BTreeSet::new(),
            integration_evidence: Vec::new(),
            current_surfaces: SubjectSurfaces(BTreeMap::new()),
            current_seq: Seq(1),
            pinned_gates: Vec::new(),
            approval: Some((
                DecisionId("approval".into()),
                ApprovalApplicability::Reusable,
            )),
            is_queue_head: true,
            has_approved_conflict_resolution_child: false,
            actual_target: expected_target.commit.clone(),
        };
        let binding = match ship_eligibility(&inputs, &ship, CommitId::from("source-commit")) {
            ShipEligibility::Eligible(binding) => binding,
            ShipEligibility::NotEligible(blockers) => panic!("unexpected blockers: {blockers:?}"),
        };
        let operation = GitOperation::merge(
            crate::ids::OperationId("operation".into()),
            ClaimId("claim".into()),
            &binding,
            Seq(8),
        );
        assert_eq!(operation.kind, GitOperationKind::Merge);
        assert_eq!(
            operation.expected_source,
            Some(CommitId::from("source-commit"))
        );
        assert_eq!(operation.expected_target, Some(expected_target));
        assert_eq!(operation.strategy, Some(MergeStrategy::Squash));
        assert_eq!(
            operation.expected_result,
            Some(ExpectedResult::ResultTree(TreeId::from(
                "tested-result-tree"
            )))
        );
        assert_eq!(operation.ship_candidate, Some(ship.id));
        assert_eq!(operation.requested_seq, Seq(8));
        assert_eq!(operation.result, None);
    }
}
