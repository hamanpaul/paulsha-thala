use crate::ids::{CandidateId, ClaimId, OperationId, Seq, ShipCandidateId, WorkDiffId};
use crate::ids::{CommitId, TreeId};
use crate::ports::{GitHistoryPort, Relation};
use crate::ship_candidate::{MergeStrategy, ShipBinding, ShipCandidate, TargetTip};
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
    Resync,
}

impl GitOperationKind {
    /// 暫停擋下新的推進，已退役的分支、到期的 ref 與封存仍依原規則清理。
    pub fn advances_claim(self) -> bool {
        match self {
            Self::FormShipCandidate
            | Self::CreatePullRequest
            | Self::Merge
            | Self::CloseIssue
            | Self::CreateCandidateRef
            | Self::Resync => true,
            Self::Archive | Self::RecycleCandidateRef | Self::DeleteBranch => false,
        }
    }
}

/// 合併前已暫停且對帳確認未更新分支。恢復後重新檢查原有的 ship candidate。
pub const MERGE_PAUSED: &str = "core-merge-paused";

/// Expected merge output referenced by the ship binding contract.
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
pub struct ResyncReceipt {
    pub commit: CommitId,
    pub tree: TreeId,
    pub work_diff: WorkDiffId,
    pub touched_paths: std::collections::BTreeSet<String>,
}

/// Archive success receipt computed by the git adapter; the store persists its identity verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveReceipt {
    pub commit: CommitId,
    pub tree: TreeId,
    pub work_diff: WorkDiffId,
    pub touched_paths: std::collections::BTreeSet<String>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate: Option<CandidateId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_candidate: Option<CandidateId>,
    pub requested_seq: Seq,
    pub result: Option<GitOperationResult>,
}

impl GitOperation {
    pub fn merge(id: OperationId, claim: ClaimId, binding: &ShipBinding, seq: Seq) -> Self {
        Self {
            id,
            claim,
            kind: GitOperationKind::Merge,
            expected_source: Some(binding.source_commit().clone()),
            expected_target: Some(binding.expected_target().clone()),
            strategy: Some(binding.strategy()),
            expected_result: Some(binding.expected_result().clone()),
            ship_candidate: Some(binding.ship_candidate().clone()),
            candidate: None,
            child_candidate: None,
            requested_seq: seq,
            result: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
// The receipt field shape is pinned by the M2 wire contract; boxing it would change the Rust API.
#[allow(clippy::large_enum_variant)]
pub enum GitOperationResult {
    Succeeded {
        receipt: Option<MergeReceipt>,
        ship_candidate: Option<ShipCandidateId>,
        pr_number: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resync: Option<ResyncReceipt>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        archive: Option<ArchiveReceipt>,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeReconciliation {
    Done {
        merge_commit: CommitId,
    },
    TreeMismatch {
        expected: TreeId,
        actual: TreeId,
    },
    StrategyMismatch {
        expected: MergeStrategy,
        actual: MergeStrategy,
    },
    NotInHistory,
    ReceiptMissingRecovered {
        merge_commit: CommitId,
    },
    Pending,
}

/// Reconciles a valid merge operation against the target branch history.
///
/// The operation kind and required expected fields are guaranteed by the
/// `git_operations` DDL. `NotInHistory` on malformed in-memory values or a
/// history provider without a tree is a defensive fallback, not a recovery
/// classification for valid persisted operations.
pub fn reconcile_merge(
    operation: &GitOperation,
    ship_candidate: &ShipCandidate,
    history: &dyn GitHistoryPort,
) -> MergeReconciliation {
    debug_assert_eq!(
        operation.kind,
        GitOperationKind::Merge,
        "reconcile_merge requires a merge operation"
    );
    if operation.kind != GitOperationKind::Merge {
        return MergeReconciliation::NotInHistory;
    }

    debug_assert!(
        operation.expected_target.is_some(),
        "merge operations require an expected target"
    );
    let Some(target) = operation.expected_target.as_ref() else {
        return MergeReconciliation::NotInHistory;
    };
    debug_assert!(
        operation.expected_result.is_some(),
        "merge operations require an expected result"
    );
    let Some(expected_result) = operation.expected_result.as_ref() else {
        return MergeReconciliation::NotInHistory;
    };

    let (merge_commit, strategy_used, receipt_missing) = match operation.result.as_ref() {
        Some(GitOperationResult::Succeeded {
            receipt: Some(receipt),
            ..
        }) => (receipt.commit.clone(), Some(receipt.strategy_used), false),
        None | Some(GitOperationResult::Succeeded { receipt: None, .. }) => {
            let Some(commit) = history.find_by_expected_result(
                &target.repo,
                &target.branch,
                &target.commit,
                operation.expected_source.as_ref(),
                operation.strategy.unwrap_or(ship_candidate.strategy),
                expected_result,
            ) else {
                return MergeReconciliation::Pending;
            };
            (commit, None, true)
        }
        Some(GitOperationResult::Failed { .. }) => {
            return MergeReconciliation::NotInHistory;
        }
    };

    let expected_strategy = operation.strategy.unwrap_or(ship_candidate.strategy);
    if expected_strategy != ship_candidate.strategy {
        return MergeReconciliation::NotInHistory;
    }
    if let Some(actual) = strategy_used {
        if actual != ship_candidate.strategy {
            return MergeReconciliation::StrategyMismatch {
                expected: ship_candidate.strategy,
                actual,
            };
        }
    }
    let parents = history.parents(&merge_commit);
    let Some(parents) = parents else {
        return if receipt_missing {
            MergeReconciliation::Pending
        } else {
            MergeReconciliation::NotInHistory
        };
    };
    let target_is_parent = parents.contains(&target.commit);
    let source_is_parent = operation
        .expected_source
        .as_ref()
        .is_some_and(|source| parents.contains(source));
    let topology_matches = match expected_strategy {
        MergeStrategy::MergeCommit => target_is_parent && source_is_parent,
        MergeStrategy::Squash => parents.as_slice() == [target.commit.clone()],
        MergeStrategy::Rebase => target_is_parent,
    };
    if !topology_matches {
        return if receipt_missing {
            MergeReconciliation::Pending
        } else {
            MergeReconciliation::NotInHistory
        };
    }

    if !history.contains(&target.repo, &target.branch, &merge_commit) {
        return MergeReconciliation::NotInHistory;
    }
    let actual_tree = history.tree_of(&merge_commit);
    debug_assert!(
        actual_tree.is_some(),
        "history containing a merge commit must provide its tree"
    );
    let Some(actual_tree) = actual_tree else {
        return MergeReconciliation::NotInHistory;
    };
    if actual_tree != ship_candidate.result_tree {
        return MergeReconciliation::TreeMismatch {
            expected: ship_candidate.result_tree.clone(),
            actual: actual_tree,
        };
    }
    if history.relation_to_tip(&target.repo, &target.branch, &merge_commit)
        == Relation::NotInHistory
    {
        return MergeReconciliation::NotInHistory;
    }

    if receipt_missing {
        MergeReconciliation::ReceiptMissingRecovered { merge_commit }
    } else {
        MergeReconciliation::Done { merge_commit }
    }
}

/// The provider could not determine whether an operation completed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutcomeUnknown;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::candidate::{CandidateIdentity, SubjectSurfaces};
    use crate::ids::{BranchName, ClaimId, DecisionId, OperationId, RepoId, Seq, ShipCandidateId};
    use crate::ports::{GitHistoryPort, Relation};
    use crate::ship_candidate::{MergeStrategy, ShipCandidate, TargetTip};
    use std::cell::Cell;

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
    fn succeeded_git_operation_result_loads_m1_json_without_resync() {
        let m1_json = serde_json::json!({
            "succeeded": {
                "receipt": null,
                "ship_candidate": null,
                "pr_number": null,
                "completed_seq": 3
            }
        });
        let result: GitOperationResult = serde_json::from_value(m1_json).unwrap();
        assert!(matches!(
            &result,
            GitOperationResult::Succeeded {
                resync: None,
                archive: None,
                ..
            }
        ));
        let encoded = serde_json::to_value(result).unwrap();
        let succeeded = encoded["succeeded"].as_object().unwrap();
        assert!(!succeeded.contains_key("resync"));
        assert!(!succeeded.contains_key("archive"));
    }

    #[test]
    fn archive_receipt_roundtrips_and_rejects_unknown_fields() {
        let receipt = ArchiveReceipt {
            commit: CommitId::from("archive-commit"),
            tree: TreeId::from("archive-tree"),
            work_diff: WorkDiffId::from("archive-work-diff"),
            touched_paths: ["src/archive.rs".to_owned()].into(),
        };
        let encoded = serde_json::to_string(&receipt).unwrap();
        assert_eq!(
            serde_json::from_str::<ArchiveReceipt>(&encoded).unwrap(),
            receipt
        );
        let mut unknown: serde_json::Value = serde_json::from_str(&encoded).unwrap();
        unknown["unexpected"] = serde_json::json!(true);
        assert!(serde_json::from_value::<ArchiveReceipt>(unknown).is_err());
    }

    struct GitHistory {
        expected_result: Option<ExpectedResult>,
        recovered: Option<CommitId>,
        included: bool,
        tree: Option<TreeId>,
        relation: Relation,
        find_calls: Cell<usize>,
    }

    impl GitHistory {
        fn with_receipt(tree: &str, relation: Relation) -> Self {
            Self {
                expected_result: None,
                recovered: None,
                included: true,
                tree: Some(TreeId::from(tree)),
                relation,
                find_calls: Cell::new(0),
            }
        }
    }

    impl GitHistoryPort for GitHistory {
        fn tip(&self, _repo: &RepoId, _branch: &BranchName) -> CommitId {
            CommitId::from("tip")
        }

        fn contains(&self, _repo: &RepoId, _branch: &BranchName, _commit: &CommitId) -> bool {
            self.included
        }

        fn tree_of(&self, _commit: &CommitId) -> Option<TreeId> {
            self.tree.clone()
        }

        fn parents(&self, _commit: &CommitId) -> Option<Vec<CommitId>> {
            Some(vec![CommitId::from("base")])
        }

        fn relation_to_tip(
            &self,
            _repo: &RepoId,
            _branch: &BranchName,
            _commit: &CommitId,
        ) -> Relation {
            self.relation
        }

        fn merge_preview(
            &self,
            _target: &TargetTip,
            _source: &CommitId,
            _strategy: MergeStrategy,
        ) -> crate::ports::MergePreview {
            crate::ports::MergePreview {
                result_tree: TreeId::from("tree"),
                conflicts: Vec::new(),
            }
        }

        fn find_by_expected_result(
            &self,
            repo: &RepoId,
            branch: &BranchName,
            _expected_target: &CommitId,
            _expected_source: Option<&CommitId>,
            _strategy: MergeStrategy,
            expected: &ExpectedResult,
        ) -> Option<CommitId> {
            self.find_calls.set(self.find_calls.get() + 1);
            assert_eq!(repo, &RepoId::from("repo"));
            assert_eq!(branch, &BranchName::from("main"));
            assert_eq!(self.expected_result.as_ref(), Some(expected));
            self.recovered.clone()
        }

        fn commit_of_candidate(&self, _candidate: &CandidateIdentity) -> Option<CommitId> {
            None
        }

        fn resolution_diff(
            &self,
            _auto_merge: &TreeId,
            _resolved: &TreeId,
        ) -> crate::ship_candidate::ResolutionDiff {
            crate::ship_candidate::ResolutionDiff {
                regions: Vec::new(),
            }
        }
    }

    fn ship_candidate() -> ShipCandidate {
        ShipCandidate::new(
            ClaimId::from("claim"),
            crate::ids::CandidateId::from("source"),
            TargetTip {
                repo: RepoId::from("repo"),
                branch: BranchName::from("main"),
                commit: CommitId::from("base"),
            },
            MergeStrategy::Squash,
            TreeId::from("tested-tree"),
            None,
            Seq(1),
        )
    }

    fn operation(result: Option<GitOperationResult>) -> GitOperation {
        GitOperation {
            id: OperationId::from("operation"),
            claim: ClaimId::from("claim"),
            kind: GitOperationKind::Merge,
            expected_source: Some(CommitId::from("source-commit")),
            expected_target: Some(ship_candidate().expected_target),
            strategy: Some(MergeStrategy::Squash),
            expected_result: Some(ExpectedResult::ResultTree(TreeId::from("tested-tree"))),
            ship_candidate: Some(ShipCandidateId::from("ship")),
            candidate: None,
            child_candidate: None,
            requested_seq: Seq(2),
            result,
        }
    }

    #[test]
    fn git_operation_candidate_field_is_additive_and_omitted_when_absent() {
        let mut value = serde_json::to_value(operation(None)).unwrap();
        assert!(value.get("candidate").is_none());
        value.as_object_mut().unwrap().remove("candidate");
        let decoded: GitOperation = serde_json::from_value(value).unwrap();
        assert_eq!(decoded.candidate, None);

        let mut operation = operation(None);
        operation.candidate = Some(CandidateId::from("candidate-a"));
        let encoded = serde_json::to_value(&operation).unwrap();
        assert_eq!(encoded["candidate"], serde_json::json!("candidate-a"));
        assert_eq!(
            serde_json::from_value::<GitOperation>(encoded).unwrap(),
            operation
        );
    }

    #[test]
    fn reconcile_merge_done_from_receipt_when_commit_is_ancestor() {
        let history = GitHistory::with_receipt("tested-tree", Relation::Ancestor);
        let op = operation(Some(GitOperationResult::Succeeded {
            receipt: Some(MergeReceipt {
                commit: CommitId::from("merge"),
                tree: TreeId::from("tested-tree"),
                strategy_used: MergeStrategy::Squash,
            }),
            ship_candidate: None,
            pr_number: None,
            archive: None,
            completed_seq: Seq(3),

            resync: None,
        }));

        assert_eq!(
            reconcile_merge(&op, &ship_candidate(), &history),
            MergeReconciliation::Done {
                merge_commit: CommitId::from("merge")
            }
        );
        assert_eq!(history.find_calls.get(), 0);
    }

    #[test]
    fn reconcile_merge_recovers_missing_receipt_without_repeating_merge() {
        let mut history = GitHistory::with_receipt("tested-tree", Relation::Ancestor);
        history.expected_result = operation(None).expected_result;
        history.recovered = Some(CommitId::from("merge"));

        assert_eq!(
            reconcile_merge(&operation(None), &ship_candidate(), &history),
            MergeReconciliation::ReceiptMissingRecovered {
                merge_commit: CommitId::from("merge")
            }
        );
        assert_eq!(history.find_calls.get(), 1);

        let operation = operation(Some(GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: Some(ShipCandidateId::from("ship")),
            pr_number: None,
            archive: None,
            completed_seq: Seq(3),

            resync: None,
        }));
        assert_eq!(
            reconcile_merge(&operation, &ship_candidate(), &history),
            MergeReconciliation::ReceiptMissingRecovered {
                merge_commit: CommitId::from("merge")
            }
        );
        assert_eq!(history.find_calls.get(), 2);
    }

    #[test]
    fn reconcile_merge_pending_when_expected_result_is_not_found() {
        let mut history = GitHistory::with_receipt("tested-tree", Relation::IsTip);
        history.expected_result = operation(None).expected_result;

        assert_eq!(
            reconcile_merge(&operation(None), &ship_candidate(), &history),
            MergeReconciliation::Pending
        );
        assert_eq!(history.find_calls.get(), 1);
    }

    #[test]
    fn reconcile_merge_definitive_failure_is_not_in_history() {
        let history = GitHistory::with_receipt("tested-tree", Relation::IsTip);
        let op = operation(Some(GitOperationResult::Failed {
            failure: GitOperationFailure::ProviderRejected {
                code: "rejected".into(),
                message: "provider rejected merge".into(),
            },
            completed_seq: Seq(3),
        }));

        assert_eq!(
            reconcile_merge(&op, &ship_candidate(), &history),
            MergeReconciliation::NotInHistory
        );
        assert_eq!(history.find_calls.get(), 0);

        let receipt_op = operation(Some(GitOperationResult::Succeeded {
            receipt: Some(MergeReceipt {
                commit: CommitId::from("merge"),
                tree: TreeId::from("tested-tree"),
                strategy_used: MergeStrategy::Squash,
            }),
            ship_candidate: None,
            pr_number: None,
            archive: None,
            completed_seq: Seq(3),

            resync: None,
        }));
        let mut absent = GitHistory::with_receipt("tested-tree", Relation::IsTip);
        absent.included = false;
        assert_eq!(
            reconcile_merge(&receipt_op, &ship_candidate(), &absent),
            MergeReconciliation::NotInHistory
        );
        let outside_tip_history = GitHistory::with_receipt("tested-tree", Relation::NotInHistory);
        assert_eq!(
            reconcile_merge(&receipt_op, &ship_candidate(), &outside_tip_history),
            MergeReconciliation::NotInHistory
        );
    }

    #[test]
    fn reconcile_merge_reports_tree_and_strategy_mismatches() {
        let candidate = ship_candidate();
        let history = GitHistory::with_receipt("other-tree", Relation::IsTip);
        let receipt = |strategy_used| {
            operation(Some(GitOperationResult::Succeeded {
                receipt: Some(MergeReceipt {
                    commit: CommitId::from("merge"),
                    tree: TreeId::from("other-tree"),
                    strategy_used,
                }),
                ship_candidate: None,
                pr_number: None,
                archive: None,
                completed_seq: Seq(3),

                resync: None,
            }))
        };

        assert_eq!(
            reconcile_merge(&receipt(MergeStrategy::Squash), &candidate, &history),
            MergeReconciliation::TreeMismatch {
                expected: TreeId::from("tested-tree"),
                actual: TreeId::from("other-tree"),
            }
        );
        assert_eq!(
            reconcile_merge(&receipt(MergeStrategy::MergeCommit), &candidate, &history),
            MergeReconciliation::StrategyMismatch {
                expected: MergeStrategy::Squash,
                actual: MergeStrategy::MergeCommit,
            }
        );
    }

    #[test]
    fn git_operation_result_only_has_definitive_result_variants() {
        fn assert_definitive_failure(failure: GitOperationFailure) {
            match failure {
                GitOperationFailure::ExpectedTargetMismatch { .. }
                | GitOperationFailure::ExpectedSourceMissing
                | GitOperationFailure::Conflict
                | GitOperationFailure::ProviderRejected { .. }
                | GitOperationFailure::NotAuthorized => {}
            }
        }

        fn assert_definitive(result: GitOperationResult) {
            match result {
                GitOperationResult::Succeeded { .. } => {}
                GitOperationResult::Failed { failure, .. } => assert_definitive_failure(failure),
            }
        }

        assert_definitive(GitOperationResult::Failed {
            failure: GitOperationFailure::ExpectedTargetMismatch {
                actual: CommitId::from("actual"),
            },
            completed_seq: Seq(4),
        });
        assert_definitive(GitOperationResult::Failed {
            failure: GitOperationFailure::ExpectedSourceMissing,
            completed_seq: Seq(4),
        });
        assert_definitive(GitOperationResult::Failed {
            failure: GitOperationFailure::Conflict,
            completed_seq: Seq(4),
        });
        assert_definitive(GitOperationResult::Failed {
            failure: GitOperationFailure::ProviderRejected {
                code: "rejected".into(),
                message: "provider rejected merge".into(),
            },
            completed_seq: Seq(4),
        });
        assert_definitive(GitOperationResult::Failed {
            failure: GitOperationFailure::NotAuthorized,
            completed_seq: Seq(4),
        });
        let _: Result<GitOperationResult, OutcomeUnknown> = Err(OutcomeUnknown);
    }

    #[test]
    fn git_operation_merge_copies_the_ship_binding_contract() {
        let ship = ship_candidate();
        let inputs = crate::ship_candidate::ShipEligibilityInputs {
            required_criteria: Default::default(),
            satisfied_criteria: Default::default(),
            required_integration_gates: Default::default(),
            integration_evidence: vec![],
            current_surfaces: SubjectSurfaces::new(Default::default(), Seq(1)),
            pinned_gates: vec![],
            approval: Some((
                DecisionId::from("approval"),
                crate::ship_candidate::ApprovalApplicability::Reusable,
            )),
            is_queue_head: true,
            has_approved_conflict_resolution_child: false,
            actual_target: CommitId::from("base"),
        };
        let crate::ship_candidate::ShipEligibility::Eligible(binding) =
            crate::ship_candidate::ship_eligibility_from_inputs(
                &inputs,
                &ship,
                CommitId::from("source-commit"),
            )
        else {
            panic!("valid ship inputs must produce a binding");
        };

        let operation = GitOperation::merge(
            OperationId::from("operation"),
            ClaimId::from("claim"),
            &binding,
            Seq(7),
        );
        assert_eq!(operation.kind, GitOperationKind::Merge);
        assert_eq!(
            operation.expected_source,
            Some(CommitId::from("source-commit"))
        );
        assert_eq!(operation.expected_target, Some(ship.expected_target));
        assert_eq!(operation.strategy, Some(MergeStrategy::Squash));
        assert_eq!(
            operation.expected_result,
            Some(ExpectedResult::ResultTree(TreeId::from("tested-tree")))
        );
        assert_eq!(operation.ship_candidate, Some(ship.id));
        assert_eq!(operation.requested_seq, Seq(7));
        assert_eq!(operation.result, None);
    }
}
