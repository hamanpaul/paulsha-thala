#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{BudgetId, ClaimId, JobId, LedgerEntryId, ReservationId, Seq};
    use crate::job::JobRef;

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
    fn budget_rejects_scope_and_owner_mismatch() {
        assert!(Budget::new(
            BudgetId("budget".to_owned()),
            BudgetScope::Claim,
            BudgetOwner::Preparation(crate::ids::PreparationId("preparation".to_owned())),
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
