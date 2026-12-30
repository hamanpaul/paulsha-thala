use crate::facts::ClaimFacts;
use crate::git_operation::{GitOperationKind, GitOperationResult};
use crate::ids::{ClaimId, Seq};
use crate::next_step::{CriterionVerdict, DerivationTrace};
use crate::snapshot::SnapshotKind;
use crate::spec::VerificationKind;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ForgeObjectKey(pub String);

impl ForgeObjectKey {
    /// 僅供清單模式的 SQLite 請求及快取使用。已驗證的 repo_id 不含冒號。
    pub fn for_repo(&self, repo_id: &str) -> Self {
        Self(format!("repo:{repo_id}:{}", self.0))
    }

    /// 拆出登記識別與原有的 forge 物件鍵。舊單 repo 沒有前綴。
    pub fn repo_object(&self) -> Option<(&str, &str)> {
        self.0.strip_prefix("repo:")?.split_once(':')
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForgeRefreshReason {
    Dependency,
    Periodic,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForgeRefreshIntent {
    pub key: ForgeObjectKey,
    pub reason: ForgeRefreshReason,
    pub claim: Option<ClaimId>,
    pub requested_seq: Seq,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForgeResponseKind {
    Fresh,
    NotModified,
    Forbidden {
        retry_after_secs: Option<u64>,
        reset_unix: Option<u64>,
    },
    TooManyRequests {
        retry_after_secs: Option<u64>,
        reset_unix: Option<u64>,
    },
    NotFound,
    Malformed,
    Transport,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForgeEtagRecord {
    pub key: ForgeObjectKey,
    pub etag: Option<String>,
    pub last_response: ForgeResponseKind,
    pub fetched_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalApiBudgetFacts {
    pub window_start_unix: u64,
    pub window_secs: u64,
    pub limit_requests: u32,
    pub used_requests: u32,
    pub backoff_until_unix: Option<u64>,
    pub consecutive_failures: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForgeRefreshVerdict {
    Allowed,
    Deferred { until_unix: u64 },
    BudgetExhausted { until_unix: u64 },
}

pub fn forge_refresh_verdict(
    budget: &ExternalApiBudgetFacts,
    now_unix: u64,
) -> ForgeRefreshVerdict {
    if let Some(until_unix) = budget.backoff_until_unix.filter(|until| now_unix < *until) {
        return ForgeRefreshVerdict::Deferred { until_unix };
    }
    let window_end = budget.window_start_unix.saturating_add(budget.window_secs);
    if now_unix < window_end && budget.used_requests >= budget.limit_requests {
        return ForgeRefreshVerdict::BudgetExhausted {
            until_unix: window_end,
        };
    }
    ForgeRefreshVerdict::Allowed
}

pub fn forge_budget_after(
    budget: &ExternalApiBudgetFacts,
    response: &ForgeResponseKind,
    now_unix: u64,
) -> ExternalApiBudgetFacts {
    let mut next = budget.clone();
    if now_unix >= budget.window_start_unix.saturating_add(budget.window_secs) {
        next.window_start_unix = now_unix;
        next.used_requests = 0;
    }
    match response {
        ForgeResponseKind::Fresh | ForgeResponseKind::NotModified => {
            next.consecutive_failures = 0;
            next.backoff_until_unix = None;
        }
        ForgeResponseKind::Forbidden {
            retry_after_secs,
            reset_unix,
        }
        | ForgeResponseKind::TooManyRequests {
            retry_after_secs,
            reset_unix,
        } => {
            set_failure_backoff(&mut next, *retry_after_secs, *reset_unix, now_unix);
        }
        ForgeResponseKind::NotFound
        | ForgeResponseKind::Malformed
        | ForgeResponseKind::Transport => {
            set_failure_backoff(&mut next, None, None, now_unix);
        }
    }
    next
}

fn set_failure_backoff(
    budget: &mut ExternalApiBudgetFacts,
    retry_after_secs: Option<u64>,
    reset_unix: Option<u64>,
    now_unix: u64,
) {
    budget.consecutive_failures = budget.consecutive_failures.saturating_add(1);
    let exponent = budget.consecutive_failures.saturating_sub(1).min(6);
    let exponential = 60u64.saturating_mul(1u64 << exponent).min(3_600);
    budget.backoff_until_unix = Some(match (retry_after_secs, reset_unix) {
        (Some(retry_after), Some(reset)) => now_unix.saturating_add(retry_after).max(reset),
        (Some(retry_after), None) => now_unix.saturating_add(retry_after),
        (None, Some(reset)) => reset,
        (None, None) => now_unix.saturating_add(exponential),
    });
}

/// Returns only PR refresh keys needed by criteria that the current derivation still marks missing.
pub fn forge_refresh_needed(
    facts: &ClaimFacts,
    trace: &DerivationTrace,
    repo_slug: &str,
    _now_unix: u64,
) -> Vec<ForgeObjectKey> {
    let missing: BTreeSet<_> = trace
        .criteria
        .iter()
        .filter(|evaluation| matches!(evaluation.verdict, CriterionVerdict::Missing))
        .map(|evaluation| evaluation.id.clone())
        .collect();
    let needs_pr = facts.spec.acceptance_criteria.iter().any(|criterion| {
        missing.contains(&criterion.id)
            && matches!(
                criterion.verification,
                VerificationKind::GitSnapshot {
                    kind: SnapshotKind::PullRequest
                }
            )
    });
    if !needs_pr {
        return Vec::new();
    }
    let mut keys = BTreeSet::new();
    for operation in &facts.git_operations {
        if operation.kind != GitOperationKind::CreatePullRequest {
            continue;
        }
        let Some(GitOperationResult::Succeeded {
            pr_number: Some(number),
            ..
        }) = &operation.result
        else {
            continue;
        };
        keys.insert(ForgeObjectKey(format!("pr:{repo_slug}#{number}")));
    }
    keys.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git_operation::GitOperation;
    use crate::ids::{AcceptanceCriterionId, OperationId};
    use crate::next_step::{
        AcceptanceCriterionEvaluation, CriterionVerdict, DefinitionStatus, DerivationTrace,
        ReconcileSummary,
    };
    use crate::spec::{AcceptanceCriterion, GherkinScenario};

    fn trace(facts: &ClaimFacts, criterion: AcceptanceCriterionId) -> DerivationTrace {
        DerivationTrace {
            reconciled: ReconcileSummary {
                applied_results: Vec::new(),
                history_only: Vec::new(),
                pending_git_ops: Vec::new(),
                target_moved_to: None,
                merge_reconciliation: None,
                current_tip: facts.merge_queue.current_tip.clone(),
                current_source: None,
                active_ship: None,
                children_terminal: Default::default(),
                running_current: Vec::new(),
                retry_counts: Default::default(),
                adversarial_rounds: 0,
            },
            definitions: DefinitionStatus {
                ok: true,
                problems: Vec::new(),
                low_confidence: Vec::new(),
            },
            criteria: vec![AcceptanceCriterionEvaluation {
                id: criterion,
                verdict: CriterionVerdict::Missing,
            }],
            producers: Vec::new(),
            authorized: Vec::new(),
            removed: Vec::new(),
            scheduled: Vec::new(),
            judgments: Vec::new(),
            queue_event: None,
            derived_approval: None,
        }
    }

    fn facts_with_pr(number: u64) -> (ClaimFacts, DerivationTrace) {
        let mut facts = crate::facts::tests::test_claim_facts();
        let criterion_id = AcceptanceCriterionId::from("PR-criterion");
        facts.spec.acceptance_criteria.push(AcceptanceCriterion {
            id: criterion_id.clone(),
            statement: "PR observation is available".into(),
            verification: VerificationKind::GitSnapshot {
                kind: SnapshotKind::PullRequest,
            },
            gherkin: Vec::<GherkinScenario>::new(),
        });
        facts.git_operations.push(GitOperation {
            id: OperationId::from("create-pr"),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::CreatePullRequest,
            expected_source: None,
            expected_target: None,
            strategy: None,
            expected_result: None,
            ship_candidate: None,
            candidate: None,
            child_candidate: None,
            requested_seq: Seq(1),
            result: Some(GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: None,
                pr_number: Some(number),
                resync: None,
                archive: None,
                completed_seq: Seq(2),
            }),
        });
        let trace = trace(&facts, criterion_id);
        (facts, trace)
    }

    #[test]
    fn x8_dependency_scope_only_waiting_claims_requested() {
        let (facts, trace) = facts_with_pr(17);
        assert_eq!(
            forge_refresh_needed(&facts, &trace, "configured/repo", 100),
            vec![ForgeObjectKey("pr:configured/repo#17".into())]
        );
        let mut satisfied = trace.clone();
        satisfied.criteria[0].verdict = CriterionVerdict::Satisfied {
            evidence: crate::ids::EvidenceId::from("evidence"),
        };
        assert!(forge_refresh_needed(&facts, &satisfied, "configured/repo", 100).is_empty());

        let (mut no_pr_facts, no_pr_trace) = facts_with_pr(19);
        no_pr_facts.spec.acceptance_criteria.retain(|criterion| {
            !matches!(
                criterion.verification,
                VerificationKind::GitSnapshot {
                    kind: SnapshotKind::PullRequest
                }
            )
        });

        let mut second_claim = facts.clone();
        second_claim.claim.id = crate::ids::ClaimId::from("claim-with-satisfied-pr");
        let mut missing_for_second_claim = trace.clone();
        missing_for_second_claim.criteria[0].verdict = CriterionVerdict::Satisfied {
            evidence: crate::ids::EvidenceId::from("satisfied-pr"),
        };
        let mut third_claim = no_pr_facts;
        third_claim.claim.id = crate::ids::ClaimId::from("claim-without-pr-criterion");

        let claim_results = [
            forge_refresh_needed(&facts, &trace, "configured/repo", 100),
            forge_refresh_needed(
                &second_claim,
                &missing_for_second_claim,
                "configured/repo",
                100,
            ),
            forge_refresh_needed(&third_claim, &no_pr_trace, "configured/repo", 100),
        ];
        assert_eq!(
            claim_results,
            [
                vec![ForgeObjectKey("pr:configured/repo#17".into())],
                Vec::new(),
                Vec::new()
            ]
        );
    }

    proptest::proptest! {
        #[test]
        fn forge_refresh_needed_preserves_pr_identity(number in 1u64..u64::MAX) {
            let (facts, trace) = facts_with_pr(number);
            let expected = ForgeObjectKey(format!("pr:configured/repo#{number}"));
            proptest::prop_assert_eq!(forge_refresh_needed(&facts, &trace, "configured/repo", 0), vec![expected]);
        }
    }
}
