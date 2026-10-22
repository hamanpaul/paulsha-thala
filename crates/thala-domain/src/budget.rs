use crate::claim::Claim;
use crate::ids::{
    BudgetId, ClaimId, DomainError, LedgerEntryId, PreparationId, ReservationId, Seq,
};
use crate::job::JobRef;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetScope {
    Preparation,
    Round,
    Claim,
    Api,
}

impl BudgetScope {
    pub const fn all() -> &'static [Self; 4] {
        &[Self::Preparation, Self::Round, Self::Claim, Self::Api]
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetOwner {
    Preparation(PreparationId),
    Claim(ClaimId),
    Round { claim: ClaimId, round: u32 },
    Api { provider: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Budget {
    pub id: BudgetId,
    pub scope: BudgetScope,
    pub owner: BudgetOwner,
    pub limit: Units,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BudgetWire {
    id: BudgetId,
    scope: BudgetScope,
    owner: BudgetOwner,
    limit: Units,
}

impl<'de> Deserialize<'de> for Budget {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let wire = BudgetWire::deserialize(deserializer)?;
        Self::new(wire.id, wire.scope, wire.owner, wire.limit)
            .map_err(<D::Error as serde::de::Error>::custom)
    }
}

impl Budget {
    pub fn new(
        id: BudgetId,
        scope: BudgetScope,
        owner: BudgetOwner,
        limit: Units,
    ) -> Result<Self, DomainError> {
        let matches = matches!(
            (&scope, &owner),
            (BudgetScope::Preparation, BudgetOwner::Preparation(_))
                | (BudgetScope::Round, BudgetOwner::Round { .. })
                | (BudgetScope::Claim, BudgetOwner::Claim(_))
                | (BudgetScope::Api, BudgetOwner::Api { .. })
        );
        if !matches {
            return Err(DomainError::BudgetScopeOwnerMismatch);
        }
        Ok(Self {
            id,
            scope,
            owner,
            limit,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Units(pub u64);

/// 預算單位；claim 使用 job 單位，pi API 使用千 token。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetUnitKind {
    JobUnits,
    KiloTokens,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageSourceKind {
    HarnessEvents,
    ApiResponse,
    Unobservable,
}

/// 每個 launched attempt 的真實用量。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsageRecord {
    pub job: JobRef,
    pub agent_model: crate::authorization::AgentModel,
    pub source: UsageSourceKind,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cost_micros: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettlementOutcome {
    pub usage: Option<Units>,
    pub settle: Units,
    pub release: Units,
    pub overrun: Units,
}

/// status／inspect 的成本基礎資料。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CostView {
    pub claim: ClaimId,
    pub claim_tokens: u64,
    pub root_tokens: u64,
    pub claim_jobs_settled: Units,
    pub api_settled: Units,
    pub api_overrun: Units,
    pub unobserved_jobs: u32,
    pub cost_micros: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LedgerKind {
    Estimate,
    Reserve,
    Bind,
    Usage,
    Settle,
    Release,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SettlementKey(String);

impl SettlementKey {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LedgerEntry {
    pub id: LedgerEntryId,
    pub budget: BudgetId,
    pub reservation: ReservationId,
    pub kind: LedgerKind,
    pub amount: Units,
    pub job: Option<JobRef>,
    pub settlement_key: Option<SettlementKey>,
    pub seq: Seq,
}

#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LedgerError {
    #[error("settlement key 已使用")]
    DuplicateSettlement,
    #[error("budget 已超支")]
    Overspend,
    #[error("budget ledger 狀態轉移不合法")]
    InvalidTransition,
    #[error("同一 reservation 不可跨 budget 轉記")]
    BudgetMismatch,
    #[error("job 與 reservation 綁定不一致")]
    JobMismatch,
}

/// Validates a reservation transition, settlement uniqueness, and aggregate budget limit.
pub fn ledger_apply(
    budget: &Budget,
    history: &[LedgerEntry],
    next: &LedgerEntry,
) -> Result<(), LedgerError> {
    if next.budget != budget.id {
        return Err(LedgerError::BudgetMismatch);
    }
    if let Some(key) = &next.settlement_key {
        if history
            .iter()
            .any(|entry| entry.settlement_key.as_ref() == Some(key))
        {
            return Err(LedgerError::DuplicateSettlement);
        }
    }

    if (next.kind == LedgerKind::Settle) != next.settlement_key.is_some() {
        return Err(LedgerError::InvalidTransition);
    }

    let reservation: Vec<_> = history
        .iter()
        .filter(|entry| entry.reservation == next.reservation)
        .collect();
    if reservation.iter().any(|entry| entry.budget != next.budget) {
        return Err(LedgerError::BudgetMismatch);
    }

    let last = reservation.iter().max_by_key(|entry| entry.seq.0);
    let valid_transition = match last.map(|entry| entry.kind) {
        None => next.kind == LedgerKind::Estimate,
        Some(LedgerKind::Estimate) => next.kind == LedgerKind::Reserve,
        Some(LedgerKind::Reserve) => next.kind == LedgerKind::Bind,
        Some(LedgerKind::Bind | LedgerKind::Usage) => {
            matches!(next.kind, LedgerKind::Usage | LedgerKind::Settle)
        }
        Some(LedgerKind::Settle) => next.kind == LedgerKind::Release,
        Some(LedgerKind::Release) => false,
    };
    if !valid_transition {
        return Err(LedgerError::InvalidTransition);
    }

    if matches!(
        next.kind,
        LedgerKind::Bind | LedgerKind::Usage | LedgerKind::Settle
    ) && next.job.is_none()
    {
        return Err(LedgerError::InvalidTransition);
    }

    let bound_job = reservation
        .iter()
        .find(|entry| entry.kind == LedgerKind::Bind)
        .and_then(|entry| entry.job.as_ref());
    if matches!(next.kind, LedgerKind::Usage | LedgerKind::Settle) && bound_job != next.job.as_ref()
    {
        return Err(LedgerError::JobMismatch);
    }

    if next.kind == LedgerKind::Release {
        let reserved = reservation
            .iter()
            .filter(|entry| entry.kind == LedgerKind::Reserve)
            .fold(0_u64, |sum, entry| sum.saturating_add(entry.amount.0));
        let settled = reservation
            .iter()
            .filter(|entry| entry.kind == LedgerKind::Settle)
            .fold(0_u64, |sum, entry| sum.saturating_add(entry.amount.0));
        if next.amount.0 != reserved.saturating_sub(settled) {
            return Err(LedgerError::InvalidTransition);
        }
    }

    let mut projected = history.to_vec();
    projected.push(next.clone());
    let projected_balance = balance(budget, &projected);
    if projected_balance
        .reserved
        .0
        .saturating_add(projected_balance.settled.0)
        > budget.limit.0
    {
        return Err(LedgerError::Overspend);
    }

    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Balance {
    pub limit: Units,
    pub reserved: Units,
    pub settled: Units,
    pub remaining: Units,
}

pub fn balance(budget: &Budget, history: &[LedgerEntry]) -> Balance {
    let mut reserved = 0_u64;
    let mut settled = 0_u64;

    let mut entries: Vec<_> = history
        .iter()
        .filter(|entry| entry.budget == budget.id)
        .collect();
    entries.sort_by_key(|entry| entry.seq.0);

    for entry in entries {
        match entry.kind {
            LedgerKind::Reserve => reserved = reserved.saturating_add(entry.amount.0),
            LedgerKind::Settle => {
                reserved = reserved.saturating_sub(entry.amount.0);
                settled = settled.saturating_add(entry.amount.0);
            }
            LedgerKind::Release => reserved = reserved.saturating_sub(entry.amount.0),
            LedgerKind::Estimate | LedgerKind::Bind | LedgerKind::Usage => {}
        }
    }

    let committed = reserved.saturating_add(settled);
    Balance {
        limit: budget.limit,
        reserved: Units(reserved),
        settled: Units(settled),
        remaining: Units(budget.limit.0.saturating_sub(committed)),
    }
}

pub fn root_cost(
    root: &ClaimId,
    claims: &[Claim],
    budgets: &[Budget],
    ledger: &[LedgerEntry],
) -> Units {
    let claim_ids: BTreeSet<_> = claims
        .iter()
        .filter(|claim| claim.id == *root || claim.root == *root)
        .map(|claim| claim.id.clone())
        .collect();
    let budget_ids: BTreeSet<_> = budgets
        .iter()
        .filter_map(|budget| match &budget.owner {
            BudgetOwner::Claim(claim) | BudgetOwner::Round { claim, .. }
                if claim_ids.contains(claim) =>
            {
                Some(budget.id.clone())
            }
            BudgetOwner::Preparation(_)
            | BudgetOwner::Claim(_)
            | BudgetOwner::Round { .. }
            | BudgetOwner::Api { .. } => None,
        })
        .collect();

    Units(
        ledger
            .iter()
            .filter(|entry| entry.kind == LedgerKind::Settle && budget_ids.contains(&entry.budget))
            .fold(0_u64, |sum, entry| sum.saturating_add(entry.amount.0)),
    )
}

/// Converts observable API token counts to whole kilo tokens, rounding upward.
///
/// m4-wp14-vendor-r1-rulings (2): input, output, cache write and cache read each count as one
/// token. The pi API budget limit is priced at the most expensive token, so every billed token
/// (cache tokens are cheaper, never free) must count for the limit to bound spend.
pub fn usage_units(unit: BudgetUnitKind, usage: &UsageRecord) -> Option<Units> {
    if unit != BudgetUnitKind::KiloTokens || usage.source == UsageSourceKind::Unobservable {
        return None;
    }
    let tokens = usage
        .input_tokens
        .saturating_add(usage.output_tokens)
        .saturating_add(usage.cache_write_tokens)
        .saturating_add(usage.cache_read_tokens);
    let kilo_tokens = tokens / 1_000 + u64::from(tokens % 1_000 != 0);
    Some(Units(kilo_tokens))
}

/// Settles no more than the reserved amount; excess observable usage is tracked separately.
pub fn settlement_for(
    unit: BudgetUnitKind,
    reserved: Units,
    usage: Option<&UsageRecord>,
) -> SettlementOutcome {
    if unit == BudgetUnitKind::JobUnits {
        return SettlementOutcome {
            usage: None,
            settle: reserved,
            release: Units(0),
            overrun: Units(0),
        };
    }

    let actual = usage.and_then(|record| usage_units(unit, record));
    let settle = actual.map_or(reserved, |actual| Units(actual.0.min(reserved.0)));
    let overrun = actual.map_or(Units(0), |actual| Units(actual.0.saturating_sub(settle.0)));
    SettlementOutcome {
        usage: actual,
        settle,
        release: Units(reserved.0.saturating_sub(settle.0)),
        overrun,
    }
}

pub fn api_budget_provider(profile: &str) -> String {
    format!("pi:{profile}")
}

pub fn api_budget_id(profile: &str, version: u32) -> BudgetId {
    BudgetId(format!("api:pi:{profile}:v{version}"))
}

/// Profile remaining after all versions' reservations, settlements, and overruns.
pub fn api_profile_remaining(
    active_limit: Units,
    consumed_all_versions: Units,
    overrun_all_versions: Units,
) -> Units {
    Units(
        active_limit
            .0
            .saturating_sub(consumed_all_versions.0)
            .saturating_sub(overrun_all_versions.0),
    )
}

/// Suppresses pi dispatch when less than one complete job reservation remains.
pub fn pi_dispatchable_remaining(profile_remaining: Units, reserve_per_job: Units) -> Units {
    if profile_remaining.0 < reserve_per_job.0 {
        Units(0)
    } else {
        profile_remaining
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{JobId, PreparationId};

    fn entry(
        n: u64,
        kind: LedgerKind,
        amount: u64,
        job: Option<JobRef>,
        settlement_key: Option<SettlementKey>,
    ) -> LedgerEntry {
        entry_for(
            n,
            "budget",
            "reservation",
            kind,
            amount,
            job,
            settlement_key,
        )
    }

    fn entry_for(
        n: u64,
        budget: &str,
        reservation: &str,
        kind: LedgerKind,
        amount: u64,
        job: Option<JobRef>,
        settlement_key: Option<SettlementKey>,
    ) -> LedgerEntry {
        LedgerEntry {
            id: LedgerEntryId(format!("entry-{n}")),
            budget: BudgetId(budget.to_owned()),
            reservation: ReservationId(reservation.to_owned()),
            kind,
            amount: Units(amount),
            job,
            settlement_key,
            seq: Seq(n),
        }
    }

    fn job() -> JobRef {
        JobRef {
            job: JobId("job".to_owned()),
            attempt: 1,
        }
    }

    fn claim_budget(limit: u64) -> Budget {
        Budget::new(
            BudgetId("budget".to_owned()),
            BudgetScope::Claim,
            BudgetOwner::Claim(ClaimId("claim".to_owned())),
            Units(limit),
        )
        .unwrap()
    }

    #[test]
    fn s12_6_budget_scope_four_values() {
        assert_eq!(
            BudgetScope::all(),
            &[
                BudgetScope::Preparation,
                BudgetScope::Round,
                BudgetScope::Claim,
                BudgetScope::Api,
            ]
        );
    }

    #[test]
    fn budget_new_rejects_scope_and_owner_mismatch() {
        assert_eq!(
            Budget::new(
                BudgetId("budget".to_owned()),
                BudgetScope::Claim,
                BudgetOwner::Preparation(PreparationId("preparation".to_owned())),
                Units(10),
            ),
            Err(DomainError::BudgetScopeOwnerMismatch)
        );
    }

    #[test]
    fn budget_new_accepts_each_matching_scope_and_owner() {
        let cases = [
            (
                BudgetScope::Preparation,
                BudgetOwner::Preparation(PreparationId("preparation".to_owned())),
            ),
            (
                BudgetScope::Round,
                BudgetOwner::Round {
                    claim: ClaimId("claim".to_owned()),
                    round: 1,
                },
            ),
            (
                BudgetScope::Claim,
                BudgetOwner::Claim(ClaimId("claim".to_owned())),
            ),
            (
                BudgetScope::Api,
                BudgetOwner::Api {
                    provider: "provider".to_owned(),
                },
            ),
        ];

        for (scope, owner) in cases {
            let budget = Budget::new(
                BudgetId("budget".to_owned()),
                scope,
                owner.clone(),
                Units(10),
            )
            .unwrap();
            assert_eq!(budget.scope, scope);
            assert_eq!(budget.owner, owner);
        }
    }

    #[test]
    fn budget_deserialization_rejects_scope_owner_mismatch() {
        let valid = Budget::new(
            BudgetId("budget".to_owned()),
            BudgetScope::Preparation,
            BudgetOwner::Preparation(PreparationId("preparation".to_owned())),
            Units(10),
        )
        .unwrap();
        let mut mismatched = serde_json::to_value(&valid).unwrap();
        mismatched["scope"] = serde_json::json!("claim");

        assert!(serde_json::from_value::<Budget>(mismatched).is_err());
        assert_eq!(
            serde_json::from_value::<Budget>(serde_json::to_value(valid).unwrap())
                .unwrap()
                .scope,
            BudgetScope::Preparation
        );
    }

    #[test]
    fn s12_6_ledger_state_chain() {
        let estimate = entry(1, LedgerKind::Estimate, 10, None, None);
        let reserve = entry(2, LedgerKind::Reserve, 10, None, None);
        let bind = entry(3, LedgerKind::Bind, 10, Some(job()), None);
        let usage = entry(4, LedgerKind::Usage, 4, Some(job()), None);
        let settle = entry(
            5,
            LedgerKind::Settle,
            4,
            Some(job()),
            Some(SettlementKey::new("job:1:terminal")),
        );
        let release = entry(6, LedgerKind::Release, 6, None, None);

        let mut history = Vec::new();
        let budget = claim_budget(10);
        for next in [estimate, reserve, bind, usage, settle, release] {
            assert_eq!(ledger_apply(&budget, &history, &next), Ok(()));
            history.push(next);
        }
    }

    #[test]
    fn s12_6_ledger_duplicate_settlement() {
        let key = SettlementKey::new("job:1:terminal");
        let history = vec![entry(
            1,
            LedgerKind::Settle,
            1,
            Some(job()),
            Some(key.clone()),
        )];
        let next = entry(2, LedgerKind::Settle, 1, Some(job()), Some(key));

        assert_eq!(
            ledger_apply(&claim_budget(10), &history, &next),
            Err(LedgerError::DuplicateSettlement)
        );
    }

    #[test]
    fn ledger_apply_rejects_release_amount_other_than_remainder() {
        let history = vec![
            entry(1, LedgerKind::Estimate, 10, None, None),
            entry(2, LedgerKind::Reserve, 10, None, None),
            entry(3, LedgerKind::Bind, 10, Some(job()), None),
            entry(
                4,
                LedgerKind::Settle,
                4,
                Some(job()),
                Some(SettlementKey::new("job:1:terminal")),
            ),
        ];
        let release_with_wrong_amount = entry(5, LedgerKind::Release, 2, None, None);

        assert_eq!(
            ledger_apply(&claim_budget(10), &history, &release_with_wrong_amount),
            Err(LedgerError::InvalidTransition)
        );
    }

    #[test]
    fn ledger_apply_rejects_aggregate_reservations_over_budget_limit() {
        let history = vec![
            entry_for(1, "budget", "first", LedgerKind::Estimate, 4, None, None),
            entry_for(2, "budget", "first", LedgerKind::Reserve, 4, None, None),
            entry_for(3, "budget", "second", LedgerKind::Estimate, 2, None, None),
        ];
        let next = entry_for(4, "budget", "second", LedgerKind::Reserve, 2, None, None);

        assert_eq!(
            ledger_apply(&claim_budget(5), &history, &next),
            Err(LedgerError::Overspend)
        );
    }

    #[test]
    fn ledger_apply_rejects_invalid_transition_budget_mismatch_and_job_mismatch() {
        let bind_without_estimate = entry(1, LedgerKind::Bind, 1, Some(job()), None);
        assert_eq!(
            ledger_apply(&claim_budget(10), &[], &bind_without_estimate),
            Err(LedgerError::InvalidTransition)
        );

        let estimate = entry(1, LedgerKind::Estimate, 10, None, None);
        let reserve_in_other_budget = entry_for(
            2,
            "other-budget",
            "reservation",
            LedgerKind::Reserve,
            10,
            None,
            None,
        );
        assert_eq!(
            ledger_apply(&claim_budget(10), &[estimate], &reserve_in_other_budget),
            Err(LedgerError::BudgetMismatch)
        );

        let history = vec![
            entry(1, LedgerKind::Estimate, 10, None, None),
            entry(2, LedgerKind::Reserve, 10, None, None),
            entry(3, LedgerKind::Bind, 10, Some(job()), None),
        ];
        let mismatched_job = JobRef {
            job: JobId("different-job".to_owned()),
            attempt: 1,
        };
        let usage = entry(4, LedgerKind::Usage, 1, Some(mismatched_job), None);
        assert_eq!(
            ledger_apply(&claim_budget(10), &history, &usage),
            Err(LedgerError::JobMismatch)
        );
    }

    #[test]
    fn balance_reports_reserved_settled_and_remaining_units() {
        let budget = Budget::new(
            BudgetId("budget".to_owned()),
            BudgetScope::Claim,
            BudgetOwner::Claim(ClaimId("claim".to_owned())),
            Units(12),
        )
        .unwrap();
        let history = vec![
            entry(1, LedgerKind::Reserve, 10, None, None),
            entry(2, LedgerKind::Bind, 10, Some(job()), None),
            entry(
                3,
                LedgerKind::Settle,
                4,
                Some(job()),
                Some(SettlementKey::new("job:1:terminal")),
            ),
            entry(4, LedgerKind::Release, 6, None, None),
        ];

        assert_eq!(
            balance(&budget, &history),
            Balance {
                limit: Units(12),
                reserved: Units(0),
                settled: Units(4),
                remaining: Units(8),
            }
        );
    }

    #[test]
    fn root_cost_sums_settlements_for_root_and_descendant_claim_budgets() {
        let workflow = crate::workflow::test_satisfy_until_done().identity();
        let make_claim = |id: &str, root: &str, parent: Option<&str>| Claim {
            id: ClaimId(id.to_owned()),
            issue: None,
            root: ClaimId(root.to_owned()),
            parent: parent.map(|id| ClaimId(id.to_owned())),
            repo: crate::ids::RepoId("repo".to_owned()),
            target_branch: crate::ids::BranchName("main".to_owned()),
            spec: crate::ids::SpecVersionRef {
                spec_id: crate::ids::SpecId("spec".to_owned()),
                version: 1,
            },
            authorization_version: 1,
            workflow: workflow.clone(),
            closure: None,
        };
        let claims = vec![
            make_claim("root", "root", None),
            make_claim("child", "root", Some("root")),
            make_claim("other", "other", None),
        ];
        let budgets = vec![
            Budget::new(
                BudgetId("root-budget".to_owned()),
                BudgetScope::Claim,
                BudgetOwner::Claim(ClaimId("root".to_owned())),
                Units(100),
            )
            .unwrap(),
            Budget::new(
                BudgetId("child-budget".to_owned()),
                BudgetScope::Round,
                BudgetOwner::Round {
                    claim: ClaimId("child".to_owned()),
                    round: 1,
                },
                Units(100),
            )
            .unwrap(),
            Budget::new(
                BudgetId("other-budget".to_owned()),
                BudgetScope::Claim,
                BudgetOwner::Claim(ClaimId("other".to_owned())),
                Units(100),
            )
            .unwrap(),
            Budget::new(
                BudgetId("preparation-budget".to_owned()),
                BudgetScope::Preparation,
                BudgetOwner::Preparation(PreparationId("preparation".to_owned())),
                Units(100),
            )
            .unwrap(),
        ];
        let ledger = vec![
            entry_for(
                1,
                "root-budget",
                "root-reservation",
                LedgerKind::Settle,
                3,
                None,
                None,
            ),
            entry_for(
                2,
                "child-budget",
                "child-reservation",
                LedgerKind::Settle,
                4,
                None,
                None,
            ),
            entry_for(
                3,
                "other-budget",
                "other-reservation",
                LedgerKind::Settle,
                9,
                None,
                None,
            ),
            entry_for(
                4,
                "preparation-budget",
                "prep-reservation",
                LedgerKind::Settle,
                8,
                None,
                None,
            ),
        ];

        assert_eq!(
            root_cost(&ClaimId("root".to_owned()), &claims, &budgets, &ledger),
            Units(7)
        );
    }
}
