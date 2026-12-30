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
    /// r5：hold 類 reservation 的起點；只能記在 claim-scope budget；無 job、無 settlement_key；amount > 0。
    Hold,
    /// r5：子樹全部終態後，把子樹 settle 合計轉成本 budget 的已結算；無 job；settlement_key 必為 "hold-settle:<child>"。
    HoldSettle,
    /// r5：退回 held − hold_settled（可為 0）；無 job、無 key；hold 類終態。
    HoldRelease,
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

/// 讀取期間借用已驗證的文字，僅在轉移或結算需要保存分錄時才複製。
#[derive(Clone, Copy)]
pub struct LedgerEntryRef<'a> {
    pub id: &'a str,
    pub budget: &'a str,
    pub reservation: &'a str,
    pub kind: LedgerKind,
    pub amount: Units,
    pub job: Option<(&'a str, u32)>,
    pub settlement_key: Option<&'a str>,
    pub seq: Seq,
}

impl From<LedgerEntryRef<'_>> for LedgerEntry {
    fn from(entry: LedgerEntryRef<'_>) -> Self {
        Self {
            id: entry.id.into(),
            budget: entry.budget.into(),
            reservation: entry.reservation.into(),
            kind: entry.kind,
            amount: entry.amount,
            job: entry.job.map(|(job, attempt)| JobRef {
                job: job.into(),
                attempt,
            }),
            settlement_key: entry.settlement_key.map(SettlementKey::new),
            seq: entry.seq,
        }
    }
}

impl<'a> From<&'a LedgerEntry> for LedgerEntryRef<'a> {
    fn from(entry: &'a LedgerEntry) -> Self {
        Self {
            id: entry.id.as_ref(),
            budget: entry.budget.as_ref(),
            reservation: entry.reservation.as_ref(),
            kind: entry.kind,
            amount: entry.amount,
            job: entry
                .job
                .as_ref()
                .map(|job| (job.job.as_ref(), job.attempt)),
            settlement_key: entry.settlement_key.as_ref().map(SettlementKey::as_str),
            seq: entry.seq,
        }
    }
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
    validate_transition(budget, history, next)?;
    let balance = balance_for_entries(budget, history, Some(next), |_| true);
    check_limit(budget, (balance.reserved.0, balance.settled.0))
}

/// 從依 seq 排序的帳本驗證單次寫入。整份讀完才回報轉移或額度錯誤，讀取錯誤仍優先。
/// 同序號時，待寫入的列在現有列之後，與 ledger_apply 的穩定排序相同。
pub fn ledger_apply_in_order<E>(
    budget: &Budget,
    next: &LedgerEntry,
    read: impl FnOnce(&mut dyn FnMut(LedgerEntry)) -> Result<(), E>,
) -> Result<Result<(), LedgerError>, E> {
    let mut totals = (0, 0);
    let mut pending = true;
    let mut related = Vec::new();
    let mut last = Seq(0);
    read(&mut |entry| {
        debug_assert!(last <= entry.seq, "帳本須依序號遞增讀取");
        last = entry.seq;
        if pending && entry.seq > next.seq {
            totals = apply_amount(totals, next);
            pending = false;
        }
        if entry.budget == budget.id {
            totals = apply_amount(totals, &entry);
        }
        if entry.reservation == next.reservation
            || (next.settlement_key.is_some() && entry.settlement_key == next.settlement_key)
        {
            related.push(entry);
        }
    })?;
    if pending {
        totals = apply_amount(totals, next);
    }
    Ok(validate_transition(budget, &related, next).and_then(|()| check_limit(budget, totals)))
}

/// 收取時逐筆驗證同一筆預留的 Usage、Settle 及 Release。只保留轉移、重複結算
/// 所需的原列。其餘會影響此 budget 的分錄只記序號、種類與金額。
pub struct SettlementLedgerFacts<'a> {
    budget: &'a BudgetId,
    reservation: &'a ReservationId,
    keys: [Option<&'a SettlementKey>; 2],
    related: Vec<LedgerEntry>,
    amounts: Vec<(Seq, LedgerKind, Units)>,
}

impl<'a> SettlementLedgerFacts<'a> {
    pub fn new(
        budget: &'a BudgetId,
        reservation: &'a ReservationId,
        keys: [Option<&'a SettlementKey>; 2],
    ) -> Self {
        Self {
            budget,
            reservation,
            keys,
            related: Vec::new(),
            amounts: Vec::new(),
        }
    }

    pub fn push(&mut self, entry: LedgerEntry) {
        if self.record((&entry).into()) {
            self.related.push(entry);
        }
    }

    pub fn push_ref(&mut self, entry: LedgerEntryRef<'_>) {
        if self.record(entry) {
            self.related.push(entry.into());
        }
    }

    fn record(&mut self, entry: LedgerEntryRef<'_>) -> bool {
        if entry.budget == self.budget.as_ref()
            && !matches!(
                entry.kind,
                LedgerKind::Estimate | LedgerKind::Bind | LedgerKind::Usage
            )
        {
            let amount = (entry.seq, entry.kind, entry.amount);
            // 同序號依原順序套用。新寫入的序號即使比現存列小，仍須依序做飽和加減。
            if self.amounts.last().is_some_and(|a| a.0 > entry.seq) {
                let at = self.amounts.partition_point(|a| a.0 <= entry.seq);
                self.amounts.insert(at, amount);
            } else {
                self.amounts.push(amount);
            }
        }
        entry.reservation == self.reservation.as_ref()
            || entry.settlement_key.is_some_and(|key| {
                self.keys
                    .iter()
                    .flatten()
                    .any(|other| key == other.as_str())
            })
    }

    /// 沿用輸入順序，其他預留的重複結算鍵不參與最後一筆的判定。
    pub fn last(&self) -> Option<&LedgerEntry> {
        self.related
            .iter()
            .rev()
            .find(|entry| entry.reservation == *self.reservation)
    }

    pub fn check(&self, budget: &Budget, next: &LedgerEntry) -> Result<(), LedgerError> {
        if budget.id != *self.budget {
            return Err(LedgerError::BudgetMismatch);
        }
        if next.reservation != *self.reservation
            || next
                .settlement_key
                .as_ref()
                .is_some_and(|key| !self.keys.contains(&Some(key)))
        {
            return Err(LedgerError::InvalidTransition);
        }
        validate_transition(budget, &self.related, next)?;
        let at = self.amounts.partition_point(|a| a.0 <= next.seq);
        let add = |totals, &(_, kind, amount): &(Seq, LedgerKind, Units)| {
            apply_units(totals, kind, amount)
        };
        let before = self.amounts[..at].iter().fold((0, 0), add);
        let after = apply_amount(before, next);
        check_limit(budget, self.amounts[at..].iter().fold(after, add))
    }
}

/// 派工新增 Estimate 和 Reserve 前依序核對帳本。實際入帳的序號在讀完後才分配。
/// 既有 reservation 的轉移仍由 ledger_apply_in_order 核對。
pub struct ReservationLedgerFacts<'a> {
    estimate: &'a LedgerEntry,
    previous: Option<LedgerEntry>,
    last: Seq,
    totals: (u64, u64),
    // 僅在扣減與新預留可能因飽和加減而無法交換順序時，記錄序號、扣減前餘額和扣減量。
    debits: Vec<(Seq, u64, u64)>,
}

impl<'a> ReservationLedgerFacts<'a> {
    pub fn new(estimate: &'a LedgerEntry) -> Self {
        Self {
            estimate,
            previous: None,
            last: Seq(0),
            totals: (0, 0),
            debits: Vec::new(),
        }
    }

    /// 與帳本相同，須按序號遞增輸入，同序號保留原順序。
    pub fn push(&mut self, entry: LedgerEntry) {
        if self.record((&entry).into()) {
            self.previous = Some(entry);
        }
    }

    pub fn push_ref(&mut self, entry: LedgerEntryRef<'_>) {
        if self.record(entry) {
            self.previous = Some(entry.into());
        }
    }

    fn record(&mut self, entry: LedgerEntryRef<'_>) -> bool {
        debug_assert!(self.last <= entry.seq, "帳本須依序號遞增讀取");
        self.last = entry.seq;
        let same_budget = entry.budget == self.estimate.budget.as_ref();
        if same_budget {
            let before = self.totals.0;
            if matches!(
                entry.kind,
                LedgerKind::Settle
                    | LedgerKind::HoldSettle
                    | LedgerKind::Release
                    | LedgerKind::HoldRelease
            ) && (entry.amount.0 > before || self.estimate.amount.0 > u64::MAX - before)
            {
                self.debits.push((entry.seq, before, entry.amount.0));
            }
            self.totals = apply_units(self.totals, entry.kind, entry.amount);
        }
        // Estimate 只允許全新的預留。有既有分錄就不合法，跨 budget 的錯誤優先。
        entry.reservation == self.estimate.reservation.as_ref()
            && (self.previous.is_none() || !same_budget)
    }

    pub fn check_estimate(&self, budget: &Budget) -> Result<(), LedgerError> {
        if self.estimate.kind != LedgerKind::Estimate {
            return Err(LedgerError::InvalidTransition);
        }
        validate_transition(budget, self.previous.as_slice(), self.estimate)?;
        check_limit(budget, self.totals)
    }

    pub fn check_reserve(&self, budget: &Budget, reserve: &LedgerEntry) -> Result<(), LedgerError> {
        self.check_estimate(budget)?;
        if reserve.kind != LedgerKind::Reserve
            || reserve.amount != self.estimate.amount
            || reserve.reservation != self.estimate.reservation
        {
            return Err(LedgerError::InvalidTransition);
        }
        validate_transition(budget, std::slice::from_ref(self.estimate), reserve)?;
        // 預留的增量只會縮小。加法可合併，沒有觸及上下界的扣減也不影響增量。
        // 同序號時新分錄排在最後。只重算後續可能碰到上下界的扣減。
        let mut extra = reserve.amount.0;
        for &(seq, before, amount) in &self.debits {
            if seq > reserve.seq {
                let with_reserve = before.saturating_add(extra).saturating_sub(amount);
                extra = with_reserve - before.saturating_sub(amount);
            }
        }
        let (reserved, settled) = self.totals;
        check_limit(budget, (reserved.saturating_add(extra), settled))
    }
}

fn validate_transition(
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

    if matches!(next.kind, LedgerKind::Settle | LedgerKind::HoldSettle)
        != next.settlement_key.is_some()
    {
        return Err(LedgerError::InvalidTransition);
    }

    // 同序號取最後一筆，綁定則沿用輸入中第一筆 Bind，即使該筆缺 job。
    let mut last: Option<&LedgerEntry> = None;
    let mut bind = None;
    let (mut reserved, mut settled, mut held, mut hold_settled) = (0_u64, 0_u64, 0_u64, 0_u64);
    for entry in history
        .iter()
        .filter(|entry| entry.reservation == next.reservation)
    {
        if entry.budget != next.budget {
            return Err(LedgerError::BudgetMismatch);
        }
        if last.map_or(true, |last| entry.seq >= last.seq) {
            last = Some(entry);
        }
        match entry.kind {
            LedgerKind::Bind if bind.is_none() => bind = Some(entry),
            LedgerKind::Reserve => reserved = reserved.saturating_add(entry.amount.0),
            LedgerKind::Settle => settled = settled.saturating_add(entry.amount.0),
            LedgerKind::Hold => held = held.saturating_add(entry.amount.0),
            LedgerKind::HoldSettle => hold_settled = hold_settled.saturating_add(entry.amount.0),
            _ => {}
        }
    }

    let hold_child = next
        .reservation
        .0
        .strip_prefix(HOLD_RESERVATION_PREFIX)
        .filter(|child| !child.is_empty());
    let valid_transition = match last.map(|entry| entry.kind) {
        None if next.kind == LedgerKind::Hold => {
            budget.scope == BudgetScope::Claim
                && hold_child.is_some()
                && next.job.is_none()
                && next.settlement_key.is_none()
                && next.amount.0 > 0
        }
        None => {
            next.kind == LedgerKind::Estimate
                && !next.reservation.0.starts_with(HOLD_RESERVATION_PREFIX)
        }
        Some(LedgerKind::Estimate) => next.kind == LedgerKind::Reserve,
        Some(LedgerKind::Reserve) => next.kind == LedgerKind::Bind,
        Some(LedgerKind::Bind | LedgerKind::Usage) => {
            matches!(next.kind, LedgerKind::Usage | LedgerKind::Settle)
        }
        Some(LedgerKind::Settle) => next.kind == LedgerKind::Release,
        Some(LedgerKind::Release) => false,
        Some(LedgerKind::Hold) => {
            next.kind == LedgerKind::HoldSettle
                && hold_child.is_some_and(|child| {
                    next.settlement_key.as_ref()
                        == Some(&hold_settlement_key(&ClaimId(child.to_owned())))
                })
                && next.amount.0 <= held
        }
        Some(LedgerKind::HoldSettle) => {
            next.kind == LedgerKind::HoldRelease
                && next.settlement_key.is_none()
                // 歷史損毀（HoldSettle 大於 Hold）時不得 panic／wrap：以 checked_sub fail-closed。
                && held.checked_sub(hold_settled) == Some(next.amount.0)
        }
        Some(LedgerKind::HoldRelease) => false,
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
    if matches!(
        next.kind,
        LedgerKind::Hold | LedgerKind::HoldSettle | LedgerKind::HoldRelease
    ) && next.job.is_some()
    {
        return Err(LedgerError::InvalidTransition);
    }

    let bound_job = bind.and_then(|entry| entry.job.as_ref());
    if matches!(next.kind, LedgerKind::Usage | LedgerKind::Settle) && bound_job != next.job.as_ref()
    {
        return Err(LedgerError::JobMismatch);
    }

    if next.kind == LedgerKind::Release && next.amount.0 != reserved.saturating_sub(settled) {
        return Err(LedgerError::InvalidTransition);
    }

    Ok(())
}

fn check_limit(budget: &Budget, (reserved, settled): (u64, u64)) -> Result<(), LedgerError> {
    if reserved.saturating_add(settled) > budget.limit.0 {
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
    balance_for_entries(budget, history, None, |_| true)
}

fn apply_amount(totals: (u64, u64), entry: &LedgerEntry) -> (u64, u64) {
    apply_units(totals, entry.kind, entry.amount)
}

fn apply_units((reserved, settled): (u64, u64), kind: LedgerKind, amount: Units) -> (u64, u64) {
    match kind {
        LedgerKind::Reserve | LedgerKind::Hold => (reserved.saturating_add(amount.0), settled),
        LedgerKind::Settle | LedgerKind::HoldSettle => (
            reserved.saturating_sub(amount.0),
            settled.saturating_add(amount.0),
        ),
        LedgerKind::Release | LedgerKind::HoldRelease => {
            (reserved.saturating_sub(amount.0), settled)
        }
        LedgerKind::Estimate | LedgerKind::Bind | LedgerKind::Usage => (reserved, settled),
    }
}

pub(crate) fn balance_for_entries(
    budget: &Budget,
    history: &[LedgerEntry],
    next: Option<&LedgerEntry>,
    counted: impl Fn(&LedgerEntry) -> bool,
) -> Balance {
    // 飽和加減不能交換順序。遇到逆序才從頭穩定排序，待驗證紀錄排在同序號的最後。
    let entries = history.iter().chain(next).filter(|entry| {
        !matches!(
            entry.kind,
            LedgerKind::Estimate | LedgerKind::Bind | LedgerKind::Usage
        ) && entry.budget == budget.id
            && counted(entry)
    });
    let mut previous = Seq(0);
    let mut totals = (0, 0);
    for entry in entries.clone() {
        if entry.seq < previous {
            let mut sorted: Vec<_> = entries.collect();
            sorted.sort_by_key(|entry| entry.seq);
            totals = sorted.into_iter().fold((0, 0), apply_amount);
            break;
        }
        previous = entry.seq;
        totals = apply_amount(totals, entry);
    }
    let (reserved, settled) = totals;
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
        .map(|claim| &claim.id)
        .collect();
    let budget_ids: BTreeSet<_> = budgets
        .iter()
        .filter_map(|budget| match &budget.owner {
            BudgetOwner::Claim(claim) | BudgetOwner::Round { claim, .. }
                if claim_ids.contains(claim) =>
            {
                Some(&budget.id)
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

pub fn api_reservation_id(job: &JobRef) -> ReservationId {
    ReservationId::from(format!("api:{}:{}", job.job, job.attempt))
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

/// r5：Core 檢查點的結算金額（hold_settlement_for 的 Ok）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HoldSettlementOutcome {
    pub held: Units,
    pub settle: Units,
    pub release: Units,
}

/// r5：檢查點拒絕結算的原因（純函式結果；Core 下一 tick 重判，不是錯誤）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HoldSettlementRefusalReason {
    HoldMissing,
    HoldAlreadySettled,
    SubtreeOpen { claim: ClaimId },
    SubtreeReservationOpen { reservation: ReservationId },
    SettledExceedsHold { settled: Units, held: Units },
}

pub const HOLD_RESERVATION_PREFIX: &str = "hold:";

/// "hold:<child>"；job 類 reservation 的 id 不得以此前綴開頭（ledger_apply 檢查）。
pub fn hold_reservation_id(child: &ClaimId) -> ReservationId {
    ReservationId(format!("{HOLD_RESERVATION_PREFIX}{child}"))
}

/// "hold-settle:<child>"。
pub fn hold_settlement_key(child: &ClaimId) -> SettlementKey {
    SettlementKey::new(format!("hold-settle:{child}"))
}

/// r5 Core 檢查點（純函式）。全部終態才回 Ok。
pub fn hold_settlement_for(
    hold: &ReservationId,
    parent_history: &[LedgerEntry],
    subtree_claims: &[(ClaimId, bool)],
    subtree_budgets: &[Budget],
    subtree_history: &[LedgerEntry],
) -> Result<HoldSettlementOutcome, HoldSettlementRefusalReason> {
    let mut held: Option<u64> = None;
    let mut already_settled = false;
    for entry in parent_history
        .iter()
        .filter(|entry| &entry.reservation == hold)
    {
        match entry.kind {
            LedgerKind::Hold => {
                held = Some(held.unwrap_or_default().saturating_add(entry.amount.0))
            }
            LedgerKind::HoldSettle => already_settled = true,
            _ => {}
        }
    }
    let held = held.ok_or(HoldSettlementRefusalReason::HoldMissing)?;
    if already_settled {
        return Err(HoldSettlementRefusalReason::HoldAlreadySettled);
    }
    // 呼叫端漏傳子樹（例如空切片）時不得把 hold 全額退回：hold 對應的子 claim 必須在 subtree_claims 內。
    if let Some(child) = hold.0.strip_prefix(HOLD_RESERVATION_PREFIX) {
        if !subtree_claims.iter().any(|(claim, _)| claim.0 == child) {
            return Err(HoldSettlementRefusalReason::SubtreeOpen {
                claim: ClaimId(child.to_owned()),
            });
        }
    }
    if let Some((claim, _)) = subtree_claims.iter().find(|(_, closed)| !closed) {
        return Err(HoldSettlementRefusalReason::SubtreeOpen {
            claim: claim.clone(),
        });
    }
    let budget_ids: BTreeSet<_> = subtree_budgets.iter().map(|budget| &budget.id).collect();
    let mut settle = 0_u64;
    let mut last_by_reservation = std::collections::BTreeMap::new();
    for entry in subtree_history
        .iter()
        .filter(|entry| budget_ids.contains(&entry.budget))
    {
        if entry.kind == LedgerKind::Settle {
            settle = settle.saturating_add(entry.amount.0);
        }
        last_by_reservation
            .entry(&entry.reservation)
            .and_modify(|last: &mut &LedgerEntry| {
                if entry.seq.0 >= last.seq.0 {
                    *last = entry;
                }
            })
            .or_insert(entry);
    }
    if let Some((reservation, _)) = last_by_reservation
        .iter()
        .find(|(_, last)| last.kind != LedgerKind::Release)
    {
        return Err(HoldSettlementRefusalReason::SubtreeReservationOpen {
            reservation: (*reservation).clone(),
        });
    }
    if settle > held {
        return Err(HoldSettlementRefusalReason::SettledExceedsHold {
            settled: Units(settle),
            held: Units(held),
        });
    }
    Ok(HoldSettlementOutcome {
        held: Units(held),
        settle: Units(settle),
        release: Units(held - settle),
    })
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
    fn balance_preserves_tie_order_and_saturation_after_sorting() {
        let budget = claim_budget(9);
        let mut history = [
            entry(1, LedgerKind::Hold, u64::MAX, None, None),
            entry(2, LedgerKind::Reserve, 3, None, None),
            entry(2, LedgerKind::HoldRelease, u64::MAX, None, None),
            entry(3, LedgerKind::Settle, 1, Some(job()), None),
            entry_for(4, "other", "x", LedgerKind::Reserve, 7, None, None),
        ];
        let expected = Balance {
            limit: Units(9),
            reserved: Units(0),
            settled: Units(1),
            remaining: Units(8),
        };
        assert_eq!(balance(&budget, &history), expected);
        history.swap(0, 3);
        assert_eq!(balance(&budget, &history), expected);
        history.swap(1, 2);
        assert_eq!(
            balance(&budget, &history),
            Balance {
                reserved: Units(2),
                remaining: Units(6),
                ..expected
            }
        );
    }

    #[test]
    fn dispatch_reservation_matches_full_ledger_across_saturation_and_sequence_ties() {
        use LedgerKind::*;
        let large = u64::MAX;
        let mut history = Vec::new();
        for (seq, kind, amount) in [
            (1, Release, 4),
            (1, Reserve, 2),
            (2, Hold, large - 3),
            (4, HoldRelease, large - 5),
            (5, Settle, 8),
            (6, Reserve, 2),
            (7, HoldSettle, 1),
            (7, Reserve, 12),
        ] {
            history.push(entry_for(seq, "budget", "other", kind, amount, None, None));
        }
        history.push(entry_for(8, "foreign", "other", Reserve, large, None, None));
        for amount in [0, 1, 3, 8, 14, large] {
            let estimate = entry(3, Estimate, amount, None, None);
            let mut ledger = ReservationLedgerFacts::new(&estimate);
            for row in &history {
                ledger.push(row.clone());
            }
            let mut with_estimate = history.clone();
            with_estimate.push(estimate.clone());
            for limit in [0, 21, 22, 23, 24, 29, 30, 36, large - 1, large] {
                let budget = claim_budget(limit);
                let check = ledger_apply(&budget, &history, &estimate);
                assert_eq!(ledger.check_estimate(&budget), check);
                for seq in 0..=9 {
                    let reserve = entry(seq, Reserve, amount, None, None);
                    let expected = check
                        .clone()
                        .and_then(|()| ledger_apply(&budget, &with_estimate, &reserve));
                    assert_eq!(
                        ledger.check_reserve(&budget, &reserve),
                        expected,
                        "amount={amount}, limit={limit}, seq={seq}"
                    );
                }
            }
        }
        let estimate = entry(0, Estimate, 1, None, None);
        let mut ledger = ReservationLedgerFacts::new(&estimate);
        for (seq, name) in [(1, "budget"), (2, "foreign"), (3, "budget")] {
            let row = entry_for(seq, name, "reservation", Reserve, 3, None, None);
            ledger.push(row);
            let error = if seq == 1 {
                LedgerError::InvalidTransition
            } else {
                LedgerError::BudgetMismatch
            };
            assert_eq!(ledger.check_estimate(&claim_budget(1)), Err(error));
        }
    }

    #[test]
    fn settlement_facts_match_full_ledger_across_reordered_and_saturated_balances() {
        use LedgerKind::*;
        let key = SettlementKey::new("terminal");
        let bad_key = SettlementKey::new("other-key");
        let reservation = ReservationId("reservation".into());
        for seed in 0u64..4096 {
            let amount = [0, 1, 5, 19, u64::MAX][seed as usize % 5];
            let budget = claim_budget([0, 6, 40, u64::MAX][(seed / 5) as usize % 4]);
            let mut rows = vec![
                entry(0, Estimate, 5, None, None),
                entry(1, Reserve, 5, None, None),
                entry(2, Bind, 0, Some(job()), None),
            ];
            let mut n = seed.wrapping_mul(6364136223846793005);
            for _ in 0..15 {
                n = n.wrapping_mul(6364136223846793005).wrapping_add(1);
                let kind = [
                    Estimate,
                    Reserve,
                    Bind,
                    Usage,
                    Settle,
                    Release,
                    Hold,
                    HoldSettle,
                    HoldRelease,
                ][(n >> 28) as usize % 9];
                rows.push(entry_for(
                    n >> 60,
                    if n % 7 == 0 { "foreign" } else { "budget" },
                    if n % 31 == 0 { "reservation" } else { "other" },
                    kind,
                    [0, 1, 5, u64::MAX][(n >> 49) as usize % 4],
                    None,
                    match n % 97 {
                        0 => Some(key.clone()),
                        1 => Some(bad_key.clone()),
                        _ => None,
                    },
                ));
            }
            let mut facts =
                SettlementLedgerFacts::new(&budget.id, &reservation, [Some(&key), Some(&bad_key)]);
            for row in &rows {
                facts.push(row.clone());
            }
            for next in [
                entry(2, Usage, amount, Some(job()), None),
                entry(seed % 13, Settle, amount, Some(job()), Some(key.clone())),
                entry(
                    seed % 11,
                    Release,
                    5u64.saturating_sub(amount),
                    None,
                    (seed % 29 == 0).then(|| bad_key.clone()),
                ),
            ] {
                assert_eq!(
                    facts.last(),
                    rows.iter().rev().find(|e| e.reservation == reservation)
                );
                let expected = ledger_apply(&budget, &rows, &next);
                assert_eq!(
                    facts.check(&budget, &next),
                    expected,
                    "{seed} {:?}",
                    next.kind
                );
                if expected.is_ok() {
                    facts.push(next.clone());
                    rows.push(next);
                }
            }
        }
    }

    #[test]
    fn ledger_apply_places_next_after_existing_ties() {
        let budget = claim_budget(2);
        let history = [
            entry(0, LedgerKind::Estimate, 5, None, None),
            entry_for(1, "budget", "other", LedgerKind::Hold, u64::MAX, None, None),
            entry_for(
                3,
                "budget",
                "other",
                LedgerKind::HoldRelease,
                u64::MAX,
                None,
                None,
            ),
        ];
        let mut next = entry(2, LedgerKind::Reserve, 5, None, None);
        assert_eq!(ledger_apply(&budget, &history, &next), Ok(()));
        next.seq = Seq(3);
        assert_eq!(
            ledger_apply(&budget, &history, &next),
            Err(LedgerError::Overspend)
        );
    }

    #[test]
    fn ledger_entry_borrow_preserves_optional_fields_and_amounts() {
        for job in [None, Some(job())] {
            for key in [None, Some(SettlementKey::new("鍵"))] {
                let row = entry_for(
                    u64::MAX,
                    "量",
                    "預留",
                    LedgerKind::Settle,
                    u64::MAX,
                    job.clone(),
                    key,
                );
                let borrowed = LedgerEntryRef::from(&row);
                assert_eq!(LedgerEntry::from(borrowed), row);
            }
        }
    }

    #[test]
    fn ordered_ledger_keeps_ties_saturation_and_read_error_priority() {
        let budget = claim_budget(2);
        let duplicate = SettlementKey::new("already-settled");
        let history = [
            entry(0, LedgerKind::Estimate, 0, None, None),
            entry_for(
                1,
                "budget",
                "hold:a",
                LedgerKind::Hold,
                u64::MAX,
                None,
                None,
            ),
            entry_for(
                2,
                "other",
                "b",
                LedgerKind::Settle,
                3,
                Some(job()),
                Some(duplicate.clone()),
            ),
            entry_for(
                3,
                "budget",
                "hold:a",
                LedgerKind::HoldRelease,
                u64::MAX,
                None,
                None,
            ),
        ];
        let check = |next: &LedgerEntry, read_result| {
            ledger_apply_in_order(&budget, next, |visit| {
                for row in &history {
                    visit(row.clone());
                }
                read_result
            })
        };
        for seq in 0..=4 {
            let next = entry(seq, LedgerKind::Reserve, 5, None, None);
            assert_eq!(
                check(&next, Ok(())),
                Ok(ledger_apply(&budget, &history, &next))
            );
        }
        let next = entry(4, LedgerKind::Settle, 0, Some(job()), Some(duplicate));
        assert_eq!(
            check(&next, Ok(())),
            Ok(Err(LedgerError::DuplicateSettlement))
        );
        assert_eq!(check(&next, Err("late row")), Err("late row"));
    }

    #[test]
    fn ledger_apply_uses_last_transition_and_first_bind_in_damaged_history() {
        let mut history = [
            entry(7, LedgerKind::Release, 0, None, None),
            entry(7, LedgerKind::Bind, 0, None, None),
            entry(7, LedgerKind::Bind, 0, Some(job()), None),
        ];
        let next = entry(8, LedgerKind::Usage, 0, Some(job()), None);
        assert_eq!(
            ledger_apply(&claim_budget(10), &history, &next),
            Err(LedgerError::JobMismatch)
        );
        history.swap(1, 2);
        assert_eq!(ledger_apply(&claim_budget(10), &history, &next), Ok(()));
        history.swap(0, 2);
        assert_eq!(
            ledger_apply(&claim_budget(10), &history, &next),
            Err(LedgerError::InvalidTransition)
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

    // ---- M5 WP1：hold 類 reservation（規格 §4.3b；F-BUD1～F-BUD5、F-BUD10）----

    const ALL_KINDS: [LedgerKind; 9] = [
        LedgerKind::Estimate,
        LedgerKind::Reserve,
        LedgerKind::Bind,
        LedgerKind::Usage,
        LedgerKind::Settle,
        LedgerKind::Release,
        LedgerKind::Hold,
        LedgerKind::HoldSettle,
        LedgerKind::HoldRelease,
    ];

    fn child() -> ClaimId {
        ClaimId("child".to_owned())
    }

    fn hold_id() -> String {
        hold_reservation_id(&child()).0
    }

    fn hold_key() -> Option<SettlementKey> {
        Some(hold_settlement_key(&child()))
    }

    /// 最後一筆為 `last` 的同一 reservation 歷史；`None` 為空歷史。
    fn history_ending_with(last: Option<LedgerKind>) -> Vec<LedgerEntry> {
        let job_chain = [
            entry(1, LedgerKind::Estimate, 10, None, None),
            entry(2, LedgerKind::Reserve, 10, None, None),
            entry(3, LedgerKind::Bind, 10, Some(job()), None),
            entry(4, LedgerKind::Usage, 4, Some(job()), None),
            entry(
                5,
                LedgerKind::Settle,
                4,
                Some(job()),
                Some(SettlementKey::new("job:1:terminal")),
            ),
            entry(6, LedgerKind::Release, 6, None, None),
        ];
        let hold_chain = [
            entry_for(1, "budget", &hold_id(), LedgerKind::Hold, 40, None, None),
            entry_for(
                2,
                "budget",
                &hold_id(),
                LedgerKind::HoldSettle,
                15,
                None,
                hold_key(),
            ),
            entry_for(
                3,
                "budget",
                &hold_id(),
                LedgerKind::HoldRelease,
                25,
                None,
                None,
            ),
        ];
        match last {
            None => Vec::new(),
            Some(kind) => {
                if let Some(index) = job_chain.iter().position(|entry| entry.kind == kind) {
                    job_chain[..=index].to_vec()
                } else {
                    let index = hold_chain
                        .iter()
                        .position(|entry| entry.kind == kind)
                        .unwrap();
                    hold_chain[..=index].to_vec()
                }
            }
        }
    }

    fn sum_kind(history: &[LedgerEntry], kind: LedgerKind) -> u64 {
        history
            .iter()
            .filter(|entry| entry.kind == kind)
            .map(|entry| entry.amount.0)
            .sum()
    }

    /// 每種 kind 的「形狀正確」下一筆（金額依歷史算出正確值，只讓轉移本身決定結果）。
    fn well_formed_next(history: &[LedgerEntry], kind: LedgerKind) -> LedgerEntry {
        let hold_class = matches!(
            kind,
            LedgerKind::Hold | LedgerKind::HoldSettle | LedgerKind::HoldRelease
        );
        let reservation = history.last().map_or_else(
            || {
                if hold_class {
                    hold_id()
                } else {
                    "reservation".to_owned()
                }
            },
            |entry| entry.reservation.0.clone(),
        );
        let (amount, job, key) = match kind {
            LedgerKind::Estimate | LedgerKind::Reserve => (10, None, None),
            LedgerKind::Bind => (10, Some(job()), None),
            LedgerKind::Usage => (1, Some(job()), None),
            LedgerKind::Settle => (1, Some(job()), Some(SettlementKey::new("job:1:next"))),
            LedgerKind::Release => (
                sum_kind(history, LedgerKind::Reserve)
                    .saturating_sub(sum_kind(history, LedgerKind::Settle)),
                None,
                None,
            ),
            LedgerKind::Hold => (40, None, None),
            LedgerKind::HoldSettle => (15, None, hold_key()),
            LedgerKind::HoldRelease => (
                sum_kind(history, LedgerKind::Hold)
                    .saturating_sub(sum_kind(history, LedgerKind::HoldSettle)),
                None,
                None,
            ),
        };
        entry_for(100, "budget", &reservation, kind, amount, job, key)
    }

    #[test]
    fn m5_bud1_hold_transition_table() {
        let allowed: BTreeSet<(Option<LedgerKind>, LedgerKind)> = [
            (None, LedgerKind::Estimate),
            (None, LedgerKind::Hold),
            (Some(LedgerKind::Estimate), LedgerKind::Reserve),
            (Some(LedgerKind::Reserve), LedgerKind::Bind),
            (Some(LedgerKind::Bind), LedgerKind::Usage),
            (Some(LedgerKind::Bind), LedgerKind::Settle),
            (Some(LedgerKind::Usage), LedgerKind::Usage),
            (Some(LedgerKind::Usage), LedgerKind::Settle),
            (Some(LedgerKind::Settle), LedgerKind::Release),
            (Some(LedgerKind::Hold), LedgerKind::HoldSettle),
            (Some(LedgerKind::HoldSettle), LedgerKind::HoldRelease),
        ]
        .into_iter()
        .collect();
        let budget = claim_budget(100);
        let rows = std::iter::once(None).chain(ALL_KINDS.iter().copied().map(Some));
        let mut cells = 0;
        for last in rows {
            let history = history_ending_with(last);
            for next_kind in ALL_KINDS {
                let next = well_formed_next(&history, next_kind);
                let result = ledger_apply(&budget, &history, &next);
                if allowed.contains(&(last, next_kind)) {
                    assert_eq!(result, Ok(()), "{last:?} -> {next_kind:?}");
                } else {
                    // 重送已用過的 hold-settle key 由既有檢查先回 DuplicateSettlement；兩者皆為拒絕。
                    assert!(
                        matches!(
                            result,
                            Err(LedgerError::InvalidTransition | LedgerError::DuplicateSettlement)
                        ),
                        "{last:?} -> {next_kind:?}: {result:?}"
                    );
                }
                cells += 1;
            }
        }
        assert_eq!(cells, 90, "10×9 轉移矩陣逐格");
    }

    #[test]
    fn m5_bud1_hold_entry_shape_constraints() {
        let budget = claim_budget(100);
        let invalid = |budget: &Budget, history: &[LedgerEntry], next: LedgerEntry| {
            assert_eq!(
                ledger_apply(budget, history, &next),
                Err(LedgerError::InvalidTransition),
                "{next:?}"
            );
        };
        let hold = |amount, job, key| {
            entry_for(1, "budget", &hold_id(), LedgerKind::Hold, amount, job, key)
        };

        // Hold：非 claim scope、帶 job、帶 key、金額 0、id 非 hold:、hold: 後無 child。
        let round = Budget::new(
            BudgetId("budget".to_owned()),
            BudgetScope::Round,
            BudgetOwner::Round {
                claim: ClaimId("claim".to_owned()),
                round: 1,
            },
            Units(100),
        )
        .unwrap();
        invalid(&round, &[], hold(40, None, None));
        invalid(&budget, &[], hold(40, Some(job()), None));
        invalid(&budget, &[], hold(40, None, hold_key()));
        invalid(&budget, &[], hold(0, None, None));
        invalid(
            &budget,
            &[],
            entry_for(1, "budget", "reservation", LedgerKind::Hold, 40, None, None),
        );
        invalid(
            &budget,
            &[],
            entry_for(1, "budget", "hold:", LedgerKind::Hold, 40, None, None),
        );
        assert_eq!(ledger_apply(&budget, &[], &hold(40, None, None)), Ok(()));

        // Estimate 不得使用 hold: 前綴。
        invalid(
            &budget,
            &[],
            entry_for(
                1,
                "budget",
                &hold_id(),
                LedgerKind::Estimate,
                10,
                None,
                None,
            ),
        );

        // HoldSettle：缺 key、key 不對、帶 job、金額 > held；key 重複 → 拒。
        let held = vec![hold(40, None, None)];
        let settle = |amount, job, key| {
            entry_for(
                2,
                "budget",
                &hold_id(),
                LedgerKind::HoldSettle,
                amount,
                job,
                key,
            )
        };
        invalid(&budget, &held, settle(15, None, None));
        invalid(
            &budget,
            &held,
            settle(15, None, Some(SettlementKey::new("hold-settle:other"))),
        );
        invalid(&budget, &held, settle(15, Some(job()), hold_key()));
        invalid(&budget, &held, settle(41, None, hold_key()));
        let mut reused = held.clone();
        reused.push(entry_for(
            9,
            "budget",
            "elsewhere",
            LedgerKind::Settle,
            1,
            Some(job()),
            hold_key(),
        ));
        assert!(ledger_apply(&budget, &reused, &settle(15, None, hold_key())).is_err());
        assert_eq!(
            ledger_apply(&budget, &held, &settle(40, None, hold_key())),
            Ok(())
        );

        // HoldRelease：帶 key 或 job → 拒。
        let mut settled = held.clone();
        settled.push(settle(15, None, hold_key()));
        let release = |amount, job, key| {
            entry_for(
                3,
                "budget",
                &hold_id(),
                LedgerKind::HoldRelease,
                amount,
                job,
                key,
            )
        };
        invalid(&budget, &settled, release(25, Some(job()), None));
        invalid(
            &budget,
            &settled,
            release(25, None, Some(SettlementKey::new("hold-release:child"))),
        );
        assert_eq!(
            ledger_apply(&budget, &settled, &release(25, None, None)),
            Ok(())
        );
    }

    #[test]
    fn m5_bud2_hold_counts_in_overspend_and_balance() {
        let budget = claim_budget(100);
        let hold_a = hold_reservation_id(&ClaimId("a".to_owned())).0;
        let hold_b = hold_reservation_id(&ClaimId("b".to_owned())).0;
        let mut history = vec![
            entry_for(1, "budget", "job-res", LedgerKind::Estimate, 30, None, None),
            entry_for(2, "budget", "job-res", LedgerKind::Reserve, 30, None, None),
        ];
        let first = entry_for(3, "budget", &hold_a, LedgerKind::Hold, 40, None, None);
        assert_eq!(ledger_apply(&budget, &history, &first), Ok(()));
        history.push(first);
        let second = entry_for(4, "budget", &hold_b, LedgerKind::Hold, 40, None, None);
        assert_eq!(
            ledger_apply(&budget, &history, &second),
            Err(LedgerError::Overspend)
        );
        assert_eq!(balance(&budget, &history).remaining, Units(30));

        let settle = entry_for(
            5,
            "budget",
            &hold_a,
            LedgerKind::HoldSettle,
            15,
            None,
            Some(hold_settlement_key(&ClaimId("a".to_owned()))),
        );
        assert_eq!(ledger_apply(&budget, &history, &settle), Ok(()));
        history.push(settle);
        let release = entry_for(
            6,
            "budget",
            &hold_a,
            LedgerKind::HoldRelease,
            25,
            None,
            None,
        );
        assert_eq!(ledger_apply(&budget, &history, &release), Ok(()));
        history.push(release);
        assert_eq!(
            balance(&budget, &history),
            Balance {
                limit: Units(100),
                reserved: Units(30),
                settled: Units(15),
                remaining: Units(55),
            }
        );

        // budget 恰好用滿時，HoldSettle／HoldRelease 不改 committed，永不觸發 Overspend。
        let full = claim_budget(70);
        let mut at_limit = vec![
            entry_for(1, "budget", "job-res", LedgerKind::Estimate, 30, None, None),
            entry_for(2, "budget", "job-res", LedgerKind::Reserve, 30, None, None),
            entry_for(3, "budget", &hold_a, LedgerKind::Hold, 40, None, None),
        ];
        let settle_all = entry_for(
            4,
            "budget",
            &hold_a,
            LedgerKind::HoldSettle,
            40,
            None,
            Some(hold_settlement_key(&ClaimId("a".to_owned()))),
        );
        assert_eq!(ledger_apply(&full, &at_limit, &settle_all), Ok(()));
        at_limit.push(settle_all);
        let release_zero = entry_for(5, "budget", &hold_a, LedgerKind::HoldRelease, 0, None, None);
        assert_eq!(ledger_apply(&full, &at_limit, &release_zero), Ok(()));
    }

    #[test]
    fn m5_bud3_root_cost_excludes_hold_settle() {
        let workflow = crate::workflow::test_satisfy_until_done().identity();
        let make_claim = |id: &str, parent: Option<&str>| Claim {
            id: ClaimId(id.to_owned()),
            issue: None,
            root: ClaimId("root".to_owned()),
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
        let claims = vec![make_claim("root", None), make_claim("root+c", Some("root"))];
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
                BudgetScope::Claim,
                BudgetOwner::Claim(ClaimId("root+c".to_owned())),
                Units(40),
            )
            .unwrap(),
        ];
        let child_claim = ClaimId("root+c".to_owned());
        let ledger = vec![
            entry_for(1, "root-budget", "r", LedgerKind::Settle, 10, None, None),
            entry_for(2, "child-budget", "c", LedgerKind::Settle, 15, None, None),
            entry_for(
                3,
                "root-budget",
                &hold_reservation_id(&child_claim).0,
                LedgerKind::HoldSettle,
                15,
                None,
                Some(hold_settlement_key(&child_claim)),
            ),
        ];
        assert_eq!(
            root_cost(&ClaimId("root".to_owned()), &claims, &budgets, &ledger),
            Units(25)
        );
    }

    #[test]
    fn m5_bud4_existing_ledger_kind_serialization_unchanged() {
        let names: Vec<_> = ALL_KINDS
            .iter()
            .map(|kind| serde_json::to_value(kind).unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "estimate",
                "reserve",
                "bind",
                "usage",
                "settle",
                "release",
                "hold",
                "hold_settle",
                "hold_release",
            ]
            .map(serde_json::Value::from)
        );
        assert_eq!(
            hold_reservation_id(&child()),
            ReservationId("hold:child".to_owned())
        );
        assert_eq!(hold_settlement_key(&child()).as_str(), "hold-settle:child");
        assert!(hold_reservation_id(&child())
            .0
            .starts_with(HOLD_RESERVATION_PREFIX));
    }

    fn child_budget(limit: u64) -> Budget {
        Budget::new(
            BudgetId("child-budget".to_owned()),
            BudgetScope::Claim,
            BudgetOwner::Claim(child()),
            Units(limit),
        )
        .unwrap()
    }

    fn child_entry(
        n: u64,
        reservation: &str,
        kind: LedgerKind,
        amount: u64,
        key: Option<&str>,
    ) -> LedgerEntry {
        let job = matches!(
            kind,
            LedgerKind::Bind | LedgerKind::Usage | LedgerKind::Settle
        )
        .then(job);
        entry_for(
            n,
            "child-budget",
            reservation,
            kind,
            amount,
            job,
            key.map(SettlementKey::new),
        )
    }

    #[test]
    fn m5_bud1_corrupt_history_hold_release_does_not_panic() {
        // 歷史損毀（HoldSettle 大於 Hold）時 HoldRelease 檢查不得 panic／wrap（WP1 審查 low #1）。
        let budget = claim_budget(100);
        let history = vec![
            entry_for(1, "budget", &hold_id(), LedgerKind::Hold, 10, None, None),
            entry_for(
                2,
                "budget",
                &hold_id(),
                LedgerKind::HoldSettle,
                20,
                None,
                hold_key(),
            ),
        ];
        let next = entry_for(
            3,
            "budget",
            &hold_id(),
            LedgerKind::HoldRelease,
            0,
            None,
            None,
        );
        assert_eq!(
            ledger_apply(&budget, &history, &next),
            Err(LedgerError::InvalidTransition)
        );
    }

    #[test]
    fn m5_bud5_hold_settlement_refuses_when_child_missing_from_subtree() {
        // 呼叫端漏傳子樹時不得把 hold 全額退回（WP1 審查 low #2）。
        let hold = hold_reservation_id(&child());
        let parent = vec![entry_for(
            1,
            "budget",
            &hold.0,
            LedgerKind::Hold,
            40,
            None,
            None,
        )];
        let budgets = vec![child_budget(40)];
        assert_eq!(
            hold_settlement_for(&hold, &parent, &[], &budgets, &[]),
            Err(HoldSettlementRefusalReason::SubtreeOpen { claim: child() })
        );
    }

    #[test]
    fn m5_bud5_hold_settlement_waits_for_subtree() {
        let hold = hold_reservation_id(&child());
        let parent = vec![entry_for(
            1,
            "budget",
            &hold.0,
            LedgerKind::Hold,
            40,
            None,
            None,
        )];
        let budgets = vec![child_budget(40)];
        let finished = vec![
            child_entry(1, "r1", LedgerKind::Estimate, 10, None),
            child_entry(2, "r1", LedgerKind::Reserve, 10, None),
            child_entry(3, "r1", LedgerKind::Bind, 10, None),
            child_entry(4, "r1", LedgerKind::Settle, 6, Some("j:1:terminal")),
            child_entry(5, "r1", LedgerKind::Release, 4, None),
            child_entry(6, "r2", LedgerKind::Estimate, 5, None),
            child_entry(7, "r2", LedgerKind::Reserve, 5, None),
            child_entry(8, "r2", LedgerKind::Bind, 5, None),
            child_entry(9, "r2", LedgerKind::Settle, 5, Some("j:2:terminal")),
            child_entry(10, "r2", LedgerKind::Release, 0, None),
        ];

        assert_eq!(
            hold_settlement_for(&hold, &parent, &[(child(), false)], &budgets, &finished),
            Err(HoldSettlementRefusalReason::SubtreeOpen { claim: child() })
        );
        for open_tail in [
            vec![child_entry(11, "r3", LedgerKind::Estimate, 3, None)],
            vec![
                child_entry(11, "r3", LedgerKind::Estimate, 3, None),
                child_entry(12, "r3", LedgerKind::Reserve, 3, None),
            ],
            vec![
                child_entry(11, "r3", LedgerKind::Estimate, 3, None),
                child_entry(12, "r3", LedgerKind::Reserve, 3, None),
                child_entry(13, "r3", LedgerKind::Bind, 3, None),
            ],
        ] {
            let mut history = finished.clone();
            history.extend(open_tail);
            assert_eq!(
                hold_settlement_for(&hold, &parent, &[(child(), true)], &budgets, &history),
                Err(HoldSettlementRefusalReason::SubtreeReservationOpen {
                    reservation: ReservationId("r3".to_owned()),
                })
            );
        }
        assert_eq!(
            hold_settlement_for(&hold, &parent, &[(child(), true)], &budgets, &finished),
            Ok(HoldSettlementOutcome {
                held: Units(40),
                settle: Units(11),
                release: Units(29),
            })
        );

        let mut already = parent.clone();
        already.push(entry_for(
            2,
            "budget",
            &hold.0,
            LedgerKind::HoldSettle,
            11,
            None,
            Some(hold_settlement_key(&child())),
        ));
        assert_eq!(
            hold_settlement_for(&hold, &already, &[(child(), true)], &budgets, &finished),
            Err(HoldSettlementRefusalReason::HoldAlreadySettled)
        );
        assert_eq!(
            hold_settlement_for(&hold, &[], &[(child(), true)], &budgets, &finished),
            Err(HoldSettlementRefusalReason::HoldMissing)
        );

        let forged = vec![
            child_entry(1, "r1", LedgerKind::Estimate, 50, None),
            child_entry(2, "r1", LedgerKind::Reserve, 50, None),
            child_entry(3, "r1", LedgerKind::Bind, 50, None),
            child_entry(4, "r1", LedgerKind::Settle, 50, Some("j:1:terminal")),
            child_entry(5, "r1", LedgerKind::Release, 0, None),
        ];
        assert_eq!(
            hold_settlement_for(&hold, &parent, &[(child(), true)], &budgets, &forged),
            Err(HoldSettlementRefusalReason::SettledExceedsHold {
                settled: Units(50),
                held: Units(40),
            })
        );
    }

    #[test]
    fn m5_bud10_hold_release_amount_formula() {
        let budget = claim_budget(100);
        let with_settle = |settled: u64| {
            vec![
                entry_for(1, "budget", &hold_id(), LedgerKind::Hold, 40, None, None),
                entry_for(
                    2,
                    "budget",
                    &hold_id(),
                    LedgerKind::HoldSettle,
                    settled,
                    None,
                    hold_key(),
                ),
            ]
        };
        let release = |amount| {
            entry_for(
                3,
                "budget",
                &hold_id(),
                LedgerKind::HoldRelease,
                amount,
                None,
                None,
            )
        };
        let history = with_settle(15);
        assert_eq!(ledger_apply(&budget, &history, &release(25)), Ok(()));
        for wrong in [0, 24, 26, 40] {
            assert_eq!(
                ledger_apply(&budget, &history, &release(wrong)),
                Err(LedgerError::InvalidTransition),
                "HoldRelease {wrong}"
            );
        }
        let zero = with_settle(0);
        assert_eq!(ledger_apply(&budget, &zero, &release(40)), Ok(()));
        for wrong in [0, 39] {
            assert_eq!(
                ledger_apply(&budget, &zero, &release(wrong)),
                Err(LedgerError::InvalidTransition)
            );
        }
        let held_only = &with_settle(0)[..1];
        let over = entry_for(
            2,
            "budget",
            &hold_id(),
            LedgerKind::HoldSettle,
            41,
            None,
            hold_key(),
        );
        assert_eq!(
            ledger_apply(&budget, held_only, &over),
            Err(LedgerError::InvalidTransition)
        );
    }
}
