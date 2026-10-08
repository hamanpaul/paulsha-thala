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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Budget {
    pub id: BudgetId,
    pub scope: BudgetScope,
    pub owner: BudgetOwner,
    pub limit: Units,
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
    #[error("實際結算超過 reservation")]
    Overspend,
    #[error("budget ledger 狀態轉移不合法")]
    InvalidTransition,
    #[error("同一 reservation 不可跨 budget 轉記")]
    BudgetMismatch,
    #[error("job 與 reservation 綁定不一致")]
    JobMismatch,
}

/// Validates a reservation's state transition and settlement bound.
/// The signature has no `Budget`, so the configured budget limit cannot be checked here.
pub fn ledger_apply(history: &[LedgerEntry], next: &LedgerEntry) -> Result<(), LedgerError> {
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

    if next.kind == LedgerKind::Settle {
        let reserved = reservation
            .iter()
            .filter(|entry| entry.kind == LedgerKind::Reserve)
            .fold(0_u64, |sum, entry| sum.saturating_add(entry.amount.0));
        if next.amount.0 > reserved {
            return Err(LedgerError::Overspend);
        }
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
        LedgerEntry {
            id: LedgerEntryId(format!("entry-{n}")),
            budget: BudgetId("budget".to_owned()),
            reservation: ReservationId("reservation".to_owned()),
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

    #[test]
    fn s12_6_budget_scope_four_values() {
        assert_eq!(BudgetScope::all().len(), 4);
    }

    #[test]
    fn budget_new_rejects_scope_and_owner_mismatch() {
        assert!(Budget::new(
            BudgetId("budget".to_owned()),
            BudgetScope::Claim,
            BudgetOwner::Preparation(PreparationId("preparation".to_owned())),
            Units(10),
        )
        .is_err());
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
        for next in [estimate, reserve, bind, usage, settle, release] {
            assert_eq!(ledger_apply(&history, &next), Ok(()));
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
            ledger_apply(&history, &next),
            Err(LedgerError::DuplicateSettlement)
        );
    }

    #[test]
    fn s12_6_ledger_overspend() {
        let key = SettlementKey::new("job:1:terminal");
        let history = vec![
            entry(1, LedgerKind::Estimate, 5, None, None),
            entry(2, LedgerKind::Reserve, 5, None, None),
            entry(3, LedgerKind::Bind, 5, Some(job()), None),
        ];
        let next = entry(4, LedgerKind::Settle, 6, Some(job()), Some(key));

        assert_eq!(ledger_apply(&history, &next), Err(LedgerError::Overspend));
    }
}
