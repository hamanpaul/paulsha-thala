//! Append-only writes and the few explicitly authorized one-time accept/close transitions.
//!
//! Every public mutation starts a `BEGIN IMMEDIATE` transaction. Helpers ending in `_tx`
//! participate in a caller-owned transaction and never commit it.

use rusqlite::{params, OptionalExtension, Transaction, TransactionBehavior};
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use thala_domain::authorization::Authorization;
use thala_domain::budget::{
    ledger_apply, Budget, BudgetOwner, LedgerEntry, LedgerError, ReservationLedgerFacts,
    SettlementLedgerFacts,
};
use thala_domain::candidate::{
    candidate_ref_recyclable, Candidate, CandidateIdentity, CandidateOrigin, CandidateRefRecord,
};
use thala_domain::claim::Claim;
use thala_domain::closure::Closure;
use thala_domain::decision::{
    decision_for_answer, AnswerError, AnswerRecord, Decision, DecisionKind, DecisionOrigin,
};
use thala_domain::digest::{canonical_json, canonical_json_with_digest, Digest};
use thala_domain::evidence::{
    evidence_admissible, Evidence, EvidenceSubject, EvidenceVerdict, ReviewQualityRecord,
};
use thala_domain::facts::ClaimFacts;
use thala_domain::gate::GateRecord;
use thala_domain::git_operation::{GitOperation, GitOperationResult};
use thala_domain::ids::{
    BranchName, CandidateId, ClaimId, CommitId, DecisionId, EvidenceId, LedgerEntryId,
    NonEmptyString, OperationId, RepoId, Seq, SnapshotId, SpecVersionRef, WorktreeId,
};
use thala_domain::job::{
    accept_job_result as compare_job_result, CancelIntent, Job, JobIsolation, JobOutcome, JobRef,
    JobResult, LaunchRefusal, ResultAcceptance, RuntimeEnvelope, RuntimeInstanceRecord,
    RuntimeInstanceSource,
};
use thala_domain::judgment::Judgment;
use thala_domain::plan::{
    validate_plan, validate_plan_against_gates, validate_plan_review, Plan, PlanValidation,
};
use thala_domain::preparation::Preparation;
use thala_domain::projection::{
    notification_event_id, DerivedViewRecord, MonitorCursor, NotificationKind, SubmitRecord,
};
use thala_domain::resource::SubscriptionAvailability;
use thala_domain::ship_candidate::{ShipCandidate, TargetTip};
use thala_domain::snapshot::{Snapshot, SnapshotBody};
use thala_domain::spec::Spec;
use thala_domain::workflow::{Workflow, WorkflowIdentity, WorkflowKind};
use thala_domain::worktree::{
    classify_directory, WorktreeEvent, WorktreeIntent, WorktreeOutcome, WorktreeReason,
    WorktreeRecord,
};

use crate::connection::StoreError;
use crate::facts::{gate_scope, load_memory_bundle};
use crate::merge_queue;

mod memory;
pub use memory::*;
pub mod pauses;

mod m5;
use crate::seq::next_seq;
pub use m5::*;
mod scheduling;
pub use scheduling::*;

/// 無進度期限：等待寫鎖時，其他連線在這段時間內都沒有提交，才視為卡死並回傳 BUSY。
/// 高負載下單筆交易（持鎖期間的 fsync 與排程）可停滯數十秒，30 秒會誤判為卡死。
const IMMEDIATE_STALL_TIMEOUT: Duration = Duration::from_secs(120);
/// 單次等待的總上限（即使其他連線持續提交也不超過）；只作為失控時的保底。
const IMMEDIATE_MAX_WAIT: Duration = Duration::from_secs(600);
static BUSY_RETRY_SEQUENCE: AtomicU64 = AtomicU64::new(0x6a09_e667_f3bc_c909);

/// 目前執行緒上寫入交易的邊界計數與寫鎖等待次數（僅供測試觀測；production 不讀取）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[doc(hidden)]
pub struct TxTrace {
    pub begins: u64,
    pub commits: u64,
    pub busy_waits: u64,
}

#[cfg(debug_assertions)]
thread_local! {
    static TX_TRACE: std::cell::Cell<TxTrace> = const {
        std::cell::Cell::new(TxTrace { begins: 0, commits: 0, busy_waits: 0 })
    };
    static BUSY_DEADLINE: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

#[cfg(debug_assertions)]
fn trace_tx(update: fn(&mut TxTrace)) {
    TX_TRACE.with(|cell| {
        let mut trace = cell.get();
        update(&mut trace);
        cell.set(trace);
    });
}

#[cfg(not(debug_assertions))]
fn trace_tx(_update: fn(&mut TxTrace)) {}

/// 目前執行緒的交易計數快照（測試用；只計算呼叫端執行緒上的寫入交易）。
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn thread_tx_trace_for_test() -> TxTrace {
    TX_TRACE.with(std::cell::Cell::get)
}

// 只在量測期間記錄當前執行緒的交易，避免併入背景 worker 的等待。
#[cfg(all(feature = "test-support", debug_assertions))]
thread_local! {
    static TX_TIMINGS: std::cell::RefCell<Option<Vec<[u128; 4]>>> = const { std::cell::RefCell::new(None) };
}

/// 依完成順序記錄取得寫鎖、執行、提交的奈秒數，以及取得寫鎖的 busy 回呼數。
#[cfg(all(feature = "test-support", debug_assertions))]
#[doc(hidden)]
pub fn time_transactions_for_test<T>(operation: impl FnOnce() -> T) -> (T, Vec<[u128; 4]>) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            TX_TIMINGS.with_borrow_mut(|rows| *rows = None);
        }
    }
    TX_TIMINGS.with_borrow_mut(|rows| {
        assert!(rows.is_none());
        *rows = Some(Vec::with_capacity(2));
    });
    let _reset = Reset;
    let result = operation();
    let times = TX_TIMINGS.with_borrow_mut(|rows| rows.take().unwrap());
    (result, times)
}

/// busy handler：每次 SQLite 因寫鎖被佔用而回呼即計數，並在與原 busy_timeout 相同的期限內重試。
#[cfg(debug_assertions)]
fn counting_busy_handler(_attempts: i32) -> bool {
    trace_tx(|trace| trace.busy_waits += 1);
    match BUSY_DEADLINE.with(std::cell::Cell::get) {
        Some(deadline) if Instant::now() < deadline => {
            thread::sleep(Duration::from_millis(1));
            true
        }
        _ => false,
    }
}

#[cfg(debug_assertions)]
fn install_counting_busy_handler(
    connection: &rusqlite::Connection,
    wait: Duration,
) -> rusqlite::Result<()> {
    BUSY_DEADLINE.with(|cell| cell.set(Some(Instant::now() + wait)));
    connection.busy_handler(Some(counting_busy_handler))
}

#[cfg(not(debug_assertions))]
fn install_counting_busy_handler(
    _connection: &rusqlite::Connection,
    _wait: Duration,
) -> rusqlite::Result<()> {
    Ok(())
}

#[cfg(debug_assertions)]
static WORKTREE_DELETED_TEST_PAUSE: std::sync::OnceLock<
    std::sync::Mutex<Option<(String, std::path::PathBuf, std::path::PathBuf)>>,
> = std::sync::OnceLock::new();

/// 暫停點觀測（僅供測試）：暫停時連線是否仍在交易中，以及暫停與 Deleted 寫入之間的交易邊界計數。
#[cfg(debug_assertions)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[doc(hidden)]
pub struct WorktreeDeletedTrace {
    pub in_transaction_at_pause: bool,
    pub at_pause: TxTrace,
    pub at_deleted_write: Option<TxTrace>,
}

#[cfg(debug_assertions)]
static WORKTREE_DELETED_TEST_OBSERVATION: std::sync::Mutex<Option<(String, WorktreeDeletedTrace)>> =
    std::sync::Mutex::new(None);

/// 讀取指定 worktree 最近一次暫停點觀測（僅供測試）。
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn worktree_deleted_observation_for_test(
    worktree: &WorktreeId,
) -> Option<WorktreeDeletedTrace> {
    let guard = WORKTREE_DELETED_TEST_OBSERVATION.lock().ok()?;
    guard
        .as_ref()
        .filter(|(id, _)| *id == worktree.0)
        .map(|(_, observation)| *observation)
}

#[cfg(debug_assertions)]
fn record_deleted_write_for_test(worktree: &WorktreeId) {
    if let Ok(mut guard) = WORKTREE_DELETED_TEST_OBSERVATION.lock() {
        if let Some((id, observation)) = guard.as_mut() {
            if *id == worktree.0 {
                observation.at_deleted_write = Some(thread_tx_trace_for_test());
            }
        }
    }
}

#[cfg(not(debug_assertions))]
fn record_deleted_write_for_test(_worktree: &WorktreeId) {}

/// Store outcome for atomic capacity checked dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchOutcome {
    Dispatched,
    AlreadyDispatched,
    CapacityFull,
    StageOccupied,
    BudgetExhausted,
}

/// 派工被拒（outcome 為 CapacityFull）時的可區分原因（M6 設計 §7.1）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchRefusalKind {
    LaunchGateClosed,
    SlotUsageUnavailable,
    ProviderUnclassified,
    GlobalFull,
    ProviderFull,
    SubscriptionSlotsFull,
    WorktreeFull,
    QuotaRefused,
    PreparationStale,
}

/// 派工結果加上拒絕原因；非 CapacityFull 的 outcome，refusal 為 None。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DispatchReportRecord {
    pub outcome: DispatchOutcome,
    pub refusal: Option<DispatchRefusalKind>,
}

impl DispatchReportRecord {
    fn of(outcome: DispatchOutcome) -> Self {
        Self {
            outcome,
            refusal: None,
        }
    }

    fn refused(kind: DispatchRefusalKind) -> Self {
        Self {
            outcome: DispatchOutcome::CapacityFull,
            refusal: Some(kind),
        }
    }
}

/// Core 推導時看到的策略啟用序號與授權序號；派工交易內以同一來源重載並核對。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DispatchPreparationRecord {
    pub policy_activated_seq: Option<Seq>,
    pub authorization_latest_seq: Option<Seq>,
}

/// Inputs for the job plus its Estimate and Reserve ledger transitions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchRecord {
    pub job: Job,
    pub estimate: LedgerEntry,
    pub reserve: LedgerEntry,
}

/// Persist the open/close edge for a durable M4 dispatch gate.
pub fn set_dispatch_gate(
    connection: &rusqlite::Connection,
    reason: thala_domain::release::DispatchGateReason,
    origin: &str,
    detail: &str,
    open: bool,
) -> Result<(), StoreError> {
    if origin.trim().is_empty() {
        return Err(StoreError::InvalidData(
            "dispatch gate origin 不可為空".into(),
        ));
    }
    immediate(connection, |tx| {
        set_dispatch_gate_tx(tx, reason, origin, detail, open)
    })
}

/// Change an operator-owned gate only if no release switch is in progress.
pub fn set_dispatch_gate_checked(
    connection: &rusqlite::Connection,
    reason: thala_domain::release::DispatchGateReason,
    origin: &str,
    detail: &str,
    open: bool,
) -> Result<(), StoreError> {
    if origin.trim().is_empty() {
        return Err(StoreError::InvalidData(
            "dispatch gate origin 不可為空".into(),
        ));
    }
    immediate(connection, |tx| {
        require_no_release_switch(tx)?;
        set_dispatch_gate_tx(tx, reason, origin, detail, open)
    })
}

/// Set an operator-owned gate and report whether this call opened a new row.
pub fn set_dispatch_gate_checked_changed(
    connection: &rusqlite::Connection,
    reason: thala_domain::release::DispatchGateReason,
    origin: &str,
    detail: &str,
    open: bool,
) -> Result<bool, StoreError> {
    if origin.trim().is_empty() {
        return Err(StoreError::InvalidData(
            "dispatch gate origin 不可為空".into(),
        ));
    }
    immediate(connection, |tx| {
        require_no_release_switch(tx)?;
        let reason_tag = enum_tag(&reason)?;
        let already_open: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM dispatch_gates
             WHERE reason = ?1 AND closed_seq IS NULL)",
            [&reason_tag],
            |row| row.get(0),
        )?;
        set_dispatch_gate_tx(tx, reason, origin, detail, open)?;
        Ok(open && !already_open)
    })
}

/// 設定閘門，並回傳本次新開閘門的序號。
pub fn set_dispatch_gate_checked_opened(
    connection: &rusqlite::Connection,
    reason: thala_domain::release::DispatchGateReason,
    origin: &str,
    detail: &str,
    open: bool,
) -> Result<Option<i64>, StoreError> {
    if origin.trim().is_empty() {
        return Err(StoreError::InvalidData(
            "dispatch gate origin 不可為空".into(),
        ));
    }
    immediate(connection, |tx| {
        require_no_release_switch(tx)?;
        let reason_tag = enum_tag(&reason)?;
        let already_open: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM dispatch_gates WHERE reason = ?1 AND closed_seq IS NULL)",
            [&reason_tag],
            |row| row.get(0),
        )?;
        set_dispatch_gate_tx(tx, reason, origin, detail, open)?;
        if open && !already_open {
            Ok(Some(tx.query_row(
                "SELECT opened_seq FROM dispatch_gates WHERE reason = ?1 AND closed_seq IS NULL",
                [&reason_tag],
                |row| row.get(0),
            )?))
        } else {
            Ok(None)
        }
    })
}

/// 僅在序號與來源均符合時關閉 Drain 閘門。
pub fn close_drain_gate_checked_seq(
    connection: &rusqlite::Connection,
    expected: i64,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        require_no_release_switch(tx)?;
        let gate: Option<(i64, String)> = tx.query_row(
            "SELECT opened_seq, origin FROM dispatch_gates WHERE reason = 'drain' AND closed_seq IS NULL",
            [], |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?;
        let Some((seq, origin)) = gate else {
            return Err(StoreError::InvalidData("gate 身分不符".into()));
        };
        if seq != expected {
            return Err(StoreError::InvalidData("gate 身分不符".into()));
        }
        if origin == "trial_envelope" {
            return Err(StoreError::InvalidData(
                "包絡閘門須經 trial envelope resume 覆核".into(),
            ));
        }
        if origin == "down" {
            return Err(StoreError::InvalidData(
                "origin=down 的 Drain gate 必須以 --reason down 重開".into(),
            ));
        }
        close_dispatch_gate_origin_tx(
            tx,
            thala_domain::release::DispatchGateReason::Drain,
            &origin,
        )?;
        Ok(())
    })
}

/// Close a gate only when its current open row has the requested origin.
pub fn close_dispatch_gate_origin(
    connection: &rusqlite::Connection,
    reason: thala_domain::release::DispatchGateReason,
    origin: &str,
    reject_release_switch: bool,
) -> Result<bool, StoreError> {
    if origin == "trial_envelope" {
        return Err(StoreError::InvalidData(
            "REFUSED：包絡閘門須經 trial envelope resume 覆核".into(),
        ));
    }
    immediate(connection, |tx| {
        if reject_release_switch {
            require_no_release_switch(tx)?;
        }
        close_dispatch_gate_origin_tx(tx, reason, origin)
    })
}

/// Close a stale `origin=down` gate after Core records the new runtime. The runtime
/// comparison, unresolved-process check, and gate close share one IMMEDIATE transaction.
pub fn close_stale_down_gate(connection: &rusqlite::Connection) -> Result<bool, StoreError> {
    immediate(connection, |tx| {
        if envelope_review_pending(tx)? {
            return Ok(false);
        }

        let runtime: Option<String> = tx
            .query_row(
                "SELECT runtime_instance_id FROM runtime_instances
                 ORDER BY created_seq DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let Some(runtime) = runtime else {
            return Ok(false);
        };
        let gate: Option<(String, String)> = tx
            .query_row(
                "SELECT gate_id, detail FROM dispatch_gates
                 WHERE reason = 'drain' AND origin = 'down' AND closed_seq IS NULL",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((gate_id, detail)) = gate else {
            return Ok(false);
        };
        let previous = detail
            .split(';')
            .find_map(|part| part.strip_prefix("runtime_instance_id="));
        if previous.is_none() || previous == Some(runtime.as_str()) {
            return Ok(false);
        }
        let unresolved: bool = tx.query_row(
            "SELECT EXISTS(
               SELECT 1 FROM jobs j
               WHERE j.state = 'launched' AND j.terminal_collected = 0
                 AND j.runtime_instance_id IS NOT NULL
                 AND j.runtime_instance_id <> ?1
                 AND NOT EXISTS (
                   SELECT 1 FROM process_tree_exits e
                   WHERE e.job_id = j.job_id AND e.attempt = j.attempt
                 )
             )",
            [&runtime],
            |row| row.get(0),
        )?;
        if unresolved {
            return Ok(false);
        }
        let seq = allocate_seq(tx)?;
        let changed = tx.execute(
            "UPDATE dispatch_gates SET closed_seq = ?1
             WHERE gate_id = ?2 AND origin = 'down' AND closed_seq IS NULL",
            params![seq, gate_id],
        )?;
        if changed == 1 {
            insert_notification_tx(
                tx,
                None,
                NotificationKind::DispatchGateChanged,
                current_facts_seq(tx)?,
                current_unix_seconds(),
            )?;
            return Ok(true);
        }
        Ok(false)
    })
}

/// Update a gate and its daemon refresh observation atomically.
#[allow(clippy::too_many_arguments)]
pub fn set_dispatch_gate_with_refresh(
    connection: &rusqlite::Connection,
    reason: thala_domain::release::DispatchGateReason,
    origin: &str,
    detail: &str,
    open: bool,
    kind: thala_domain::release::RefreshKind,
    now_unix: u64,
    error: Option<&str>,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        set_dispatch_gate_tx(tx, reason, origin, detail, open)?;
        record_refresh_freshness_tx(tx, kind, now_unix, error)
    })
}

// Stored in existing gate detail so independent stop intents survive the one-open-reason index.
const ENVELOPE_PENDING: &str = "\ntrial_envelope_pending_review";

/// 唯讀：是否有任何開啟中的包絡閘門（origin trial_envelope 或帶待覆核標記）。
/// `trial envelope resume` 在沒有 span 時以此判定是否有可恢復的對象（R101 F5）。
pub fn has_open_envelope_gate(connection: &rusqlite::Connection) -> Result<bool, StoreError> {
    envelope_review_pending(connection)
}

pub(super) fn envelope_review_pending(
    connection: &rusqlite::Connection,
) -> Result<bool, StoreError> {
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM dispatch_gates WHERE closed_seq IS NULL
         AND (origin='trial_envelope' OR instr(detail, ?1)>0))",
        [ENVELOPE_PENDING],
        |r| r.get(0),
    )?)
}

fn require_envelope_review_complete(connection: &rusqlite::Connection) -> Result<(), StoreError> {
    if envelope_review_pending(connection)? {
        return Err(StoreError::InvalidData(
            "REFUSED：包絡閘門須經 trial envelope resume 覆核".into(),
        ));
    }
    Ok(())
}

fn close_dispatch_gate_origin_tx(
    tx: &Transaction<'_>,
    reason: thala_domain::release::DispatchGateReason,
    origin: &str,
) -> Result<bool, StoreError> {
    if origin != "trial_envelope"
        && matches!(
            reason,
            thala_domain::release::DispatchGateReason::Drain
                | thala_domain::release::DispatchGateReason::IntakeClosed
        )
    {
        require_envelope_review_complete(tx)?;
    }
    let reason_tag = enum_tag(&reason)?;
    let gate_id: Option<String> = tx
        .query_row(
            "SELECT gate_id FROM dispatch_gates
             WHERE reason = ?1 AND origin = ?2 AND closed_seq IS NULL",
            params![reason_tag, origin],
            |row| row.get(0),
        )
        .optional()?;
    let Some(gate_id) = gate_id else {
        return Ok(false);
    };
    let seq = allocate_seq(tx)?;
    tx.execute(
        "UPDATE dispatch_gates SET closed_seq = ?1 WHERE gate_id = ?2 AND closed_seq IS NULL",
        params![seq, gate_id],
    )?;
    insert_notification_tx(
        tx,
        None,
        NotificationKind::DispatchGateChanged,
        current_facts_seq(tx)?,
        current_unix_seconds(),
    )?;
    Ok(true)
}

pub fn set_dispatch_gate_tx(
    tx: &Transaction<'_>,
    reason: thala_domain::release::DispatchGateReason,
    origin: &str,
    detail: &str,
    open: bool,
) -> Result<(), StoreError> {
    if !open
        && matches!(
            reason,
            thala_domain::release::DispatchGateReason::Drain
                | thala_domain::release::DispatchGateReason::IntakeClosed
        )
    {
        require_envelope_review_complete(tx)?;
    }
    if open && origin == "trial_envelope" {
        let changed = tx.execute(
            "UPDATE dispatch_gates SET detail=detail || ?1 WHERE reason=?2
             AND closed_seq IS NULL AND origin<>'trial_envelope' AND instr(detail, ?1)=0",
            params![ENVELOPE_PENDING, enum_tag(&reason)?],
        )?;
        if changed > 0 {
            allocate_seq(tx)?;
            insert_notification_tx(
                tx,
                None,
                NotificationKind::DispatchGateChanged,
                current_facts_seq(tx)?,
                current_unix_seconds(),
            )?;
        }
    }
    let reason_tag = enum_tag(&reason)?;
    let current: Option<String> = tx
        .query_row(
            "SELECT gate_id FROM dispatch_gates WHERE reason = ?1 AND closed_seq IS NULL",
            [&reason_tag],
            |row| row.get(0),
        )
        .optional()?;
    match (open, current) {
        (true, Some(_)) | (false, None) => Ok(()),
        (true, None) => {
            let seq = allocate_seq(tx)?;
            let gate_id = format!("{reason_tag}:{seq}");
            witness_bump(
                tx,
                "dispatch_gates",
                tx.execute(
                    "INSERT INTO dispatch_gates(gate_id, reason, origin, detail, opened_seq)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![gate_id, reason_tag, origin, detail, seq],
                )?,
            )?;
            insert_notification_tx(
                tx,
                None,
                NotificationKind::DispatchGateChanged,
                current_facts_seq(tx)?,
                current_unix_seconds(),
            )?;
            Ok(())
        }
        (false, Some(gate_id)) => {
            let seq = allocate_seq(tx)?;
            tx.execute(
                "UPDATE dispatch_gates SET closed_seq = ?1 WHERE gate_id = ?2 AND closed_seq IS NULL",
                params![seq, gate_id],
            )?;
            insert_notification_tx(
                tx,
                None,
                NotificationKind::DispatchGateChanged,
                current_facts_seq(tx)?,
                current_unix_seconds(),
            )?;
            Ok(())
        }
    }
}

fn launch_gate_open_tx(tx: &rusqlite::Connection) -> Result<bool, StoreError> {
    Ok(thala_domain::release::launch_allowed(
        &crate::facts::load_open_dispatch_gates(tx)?,
    ))
}

fn require_no_release_switch(tx: &Transaction<'_>) -> Result<(), StoreError> {
    if crate::facts::load_open_dispatch_gates(tx)?
        .iter()
        .any(|gate| gate.reason == thala_domain::release::DispatchGateReason::ReleaseSwitch)
    {
        Err(StoreError::ReleaseSwitchInProgress)
    } else {
        Ok(())
    }
}

fn require_submit_open(tx: &Transaction<'_>, smoke: bool) -> Result<(), StoreError> {
    let gates = crate::facts::load_open_dispatch_gates(tx)?;
    let claims = tx.query_row("SELECT count(*) FROM claims", [], |row| {
        row.get::<_, i64>(0)
    })?;
    if !thala_domain::release::submit_allowed(&gates, claims as u32, smoke) {
        if gates
            .iter()
            .any(|gate| gate.reason == thala_domain::release::DispatchGateReason::ReleaseSwitch)
        {
            return Err(StoreError::ReleaseSwitchInProgress);
        }
        return Err(StoreError::IntakeClosed);
    }
    Ok(())
}

/// Inputs for atomic terminal collection.
#[derive(Debug, Clone, PartialEq)]
pub struct HarvestRecord {
    pub job: JobRef,
    pub result: JobResult,
    pub isolation: JobIsolation,
    pub candidate: Option<Candidate>,
    pub evidence: Option<Evidence>,
    pub settle: Option<LedgerEntry>,
    pub release: Option<LedgerEntry>,
    pub quota: Option<SubscriptionAvailability>,
    /// §10.4 第 3 點：reviewer 的 first-review quality 列；必須綁定同一份 `evidence`（同 claim），與 evidence 同交易寫入。
    pub quality: Option<ReviewQualityRecord>,
}

/// Whether an evidence value can be represented by the frozen M2 SQLite checks.
pub fn evidence_representable(evidence: &Evidence) -> bool {
    match (&evidence.subject, &evidence.verdict) {
        (EvidenceSubject::CandidatePair { left, right }, EvidenceVerdict::Preferred { winner }) => {
            left < right && (winner == left || winner == right)
        }
        (EvidenceSubject::CandidatePair { .. }, _) | (_, EvidenceVerdict::Preferred { .. }) => {
            false
        }
        _ => true,
    }
}

/// Result of harvesting a terminal job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HarvestOutcome {
    Collected(ResultAcceptance),
    AlreadyCollected,
}

// ---- §4.13 同步清單 6、§6.6 第 2 點：witness_bump（WP3）----

thread_local! {
    /// 進行中的 store 寫入交易各自的 witness 待記數（以連線位址為鍵）；`retry_immediate` 在 commit 前合併寫入。
    static WITNESS_SCOPES: std::cell::RefCell<Vec<(usize, BTreeMap<String, i64>)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

fn connection_key(connection: &rusqlite::Connection) -> usize {
    connection as *const rusqlite::Connection as usize
}

/// 交易期間的 witness 合併範圍；drop（含錯誤與 panic）即丟棄未寫入的待記數。
struct WitnessScope {
    key: usize,
}

impl WitnessScope {
    fn enter(connection: &rusqlite::Connection) -> Self {
        let key = connection_key(connection);
        WITNESS_SCOPES.with(|scopes| scopes.borrow_mut().push((key, BTreeMap::new())));
        Self { key }
    }

    fn take(&self) -> BTreeMap<String, i64> {
        WITNESS_SCOPES.with(|scopes| {
            scopes
                .borrow_mut()
                .iter_mut()
                .rev()
                .find(|(key, _)| *key == self.key)
                .map(|(_, pending)| std::mem::take(pending))
                .unwrap_or_default()
        })
    }

    /// commit 前呼叫：同一交易同一張表合併為一次 `+n`。
    fn flush(&self, connection: &rusqlite::Connection) -> Result<(), StoreError> {
        let pending = self.take();
        if pending.values().all(|delta| *delta == 0) {
            return Ok(());
        }
        apply_witness_deltas(connection, &pending)
    }
}

impl Drop for WitnessScope {
    fn drop(&mut self) {
        WITNESS_SCOPES.with(|scopes| {
            let mut scopes = scopes.borrow_mut();
            if let Some(index) = scopes.iter().rposition(|(key, _)| *key == self.key) {
                scopes.remove(index);
            }
        });
    }
}

fn state_witness_exists(connection: &rusqlite::Connection) -> Result<bool, StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM main.sqlite_master WHERE type = 'table' AND name = 'state_witness')",
    )?;
    Ok(statement.query_row([], |row| row.get(0))?)
}

fn apply_witness_deltas(
    connection: &rusqlite::Connection,
    pending: &BTreeMap<String, i64>,
) -> Result<(), StoreError> {
    // schema < 6（M1～M4 測試的 v5 資料庫）沒有 state_witness：無計數可維護。
    if !state_witness_exists(connection)? {
        return Ok(());
    }
    for (table, delta) in pending.iter().filter(|(_, delta)| **delta != 0) {
        connection
            .prepare_cached(
                "UPDATE state_witness SET expected_rows = expected_rows + ?2 WHERE table_name = ?1",
            )?
            .execute(params![table, delta])?;
    }
    Ok(())
}

/// §6.6 第 2 點：append-only（witness）表的 INSERT 路徑在同一交易呼叫；`n`＝實際插入的列數
/// （`INSERT OR IGNORE` 只在實際插入時計數）。在 store 寫入交易內呼叫時於 commit 前合併為每表一次 `+n`；
/// 在 store 交易之外（例如 daemon 以原生交易寫 witness 表）呼叫時立即更新。
pub fn witness_bump(
    connection: &rusqlite::Connection,
    table: &str,
    n: usize,
) -> Result<(), StoreError> {
    if n == 0 {
        return Ok(());
    }
    let delta = i64::try_from(n).map_err(|_| StoreError::InvalidData("witness 計數溢位".into()))?;
    let key = connection_key(connection);
    let deferred = WITNESS_SCOPES.with(|scopes| {
        let mut scopes = scopes.borrow_mut();
        match scopes.iter_mut().rev().find(|(scope, _)| *scope == key) {
            Some((_, pending)) => {
                *pending.entry(table.to_owned()).or_default() += delta;
                true
            }
            None => false,
        }
    });
    if deferred {
        return Ok(());
    }
    apply_witness_deltas(connection, &BTreeMap::from([(table.to_owned(), delta)]))
}

/// 丟棄本交易已暫存、尚未於 commit 套用的 witness 差額。只供「同交易內把 expected_rows 重設為實際筆數」的
/// 路徑使用（`confirm_witness_baseline`）：重設後的期望值已含本交易的插入，若仍在 commit 時套用暫存差額會重複計數。
pub(crate) fn discard_pending_witness_deltas(connection: &rusqlite::Connection) {
    let key = connection_key(connection);
    WITNESS_SCOPES.with(|scopes| {
        if let Some((_, pending)) = scopes
            .borrow_mut()
            .iter_mut()
            .rev()
            .find(|(scope, _)| *scope == key)
        {
            pending.clear();
        }
    });
}

/// 目前每個 witness 表的實際筆數（無 state_witness 時為空）；只供持有寫鎖的交易計算自身插入差額。
pub(crate) fn witness_table_counts(
    connection: &rusqlite::Connection,
) -> Result<BTreeMap<String, i64>, StoreError> {
    if !state_witness_exists(connection)? {
        return Ok(BTreeMap::new());
    }
    let mut statement =
        connection.prepare("SELECT table_name FROM state_witness ORDER BY table_name")?;
    let tables = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(statement);
    let mut counts = BTreeMap::new();
    for table in tables {
        if !table
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
        {
            return Err(StoreError::InvalidData(format!(
                "state_witness 表名不合法：{table}"
            )));
        }
        let count: i64 =
            connection.query_row(&format!("SELECT count(*) FROM main.{table}"), [], |row| {
                row.get(0)
            })?;
        counts.insert(table, count);
    }
    Ok(counts)
}

/// 以 `before` 為基準，把本交易造成的筆數差額記進 witness（migration seed 用；呼叫端持有寫鎖）。
pub(crate) fn witness_record_count_delta(
    connection: &rusqlite::Connection,
    before: &BTreeMap<String, i64>,
) -> Result<(), StoreError> {
    let after = witness_table_counts(connection)?;
    for (table, count) in &after {
        let delta = count - before.get(table).copied().unwrap_or(*count);
        if delta > 0 {
            witness_bump(
                connection,
                table,
                usize::try_from(delta)
                    .map_err(|_| StoreError::InvalidData("witness 差額溢位".into()))?,
            )?;
        }
    }
    Ok(())
}

fn immediate<T>(
    connection: &rusqlite::Connection,
    operation: impl FnOnce(&Transaction<'_>) -> Result<T, StoreError>,
) -> Result<T, StoreError> {
    with_immediate_retry(connection, operation)
}

/// Run a fresh immediate transaction with the bounded BUSY/LOCKED retry contract used by ordinary store
/// writes. A waiting writer gives up only after `IMMEDIATE_STALL_TIMEOUT` without any commit by another
/// connection, or after `IMMEDIATE_MAX_WAIT` in total. Kept crate-visible for the migration and
/// merge-queue entry points.
pub(crate) fn with_immediate_retry<T>(
    connection: &rusqlite::Connection,
    operation: impl FnOnce(&Transaction<'_>) -> Result<T, StoreError>,
) -> Result<T, StoreError> {
    immediate_with_retry_timeout(
        connection,
        IMMEDIATE_STALL_TIMEOUT,
        IMMEDIATE_MAX_WAIT,
        operation,
    )
}

fn immediate_with_retry_timeout<T>(
    connection: &rusqlite::Connection,
    stall_timeout: Duration,
    max_wait: Duration,
    operation: impl FnOnce(&Transaction<'_>) -> Result<T, StoreError>,
) -> Result<T, StoreError> {
    immediate_with_retry_timeout_and_busy_hook(
        connection,
        stall_timeout,
        max_wait,
        || {},
        operation,
    )
}

fn immediate_with_retry_timeout_and_busy_hook<T>(
    connection: &rusqlite::Connection,
    stall_timeout: Duration,
    max_wait: Duration,
    on_busy: impl FnMut(),
    operation: impl FnOnce(&Transaction<'_>) -> Result<T, StoreError>,
) -> Result<T, StoreError> {
    retry_immediate(
        connection,
        stall_timeout,
        max_wait,
        || observed_commit_version(connection),
        on_busy,
        operation,
    )
}

// 僅在這條測試執行緒的真實寫鎖競爭中推進停滯時鐘。SQLite 本身仍照常等鎖。
#[cfg(feature = "test-support")]
thread_local! {
    static STALL_POLLS: std::cell::Cell<Option<u8>> = const { std::cell::Cell::new(None) };
}

#[cfg(feature = "test-support")]
#[doc(hidden)]
pub fn with_stalled_writer_clock_for_test<T>(f: impl FnOnce() -> T) -> T {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            STALL_POLLS.set(None);
        }
    }
    assert!(STALL_POLLS.get().is_none());
    let _reset = Reset;
    STALL_POLLS.set(Some(0));
    let result = f();
    assert_eq!(STALL_POLLS.get(), Some(2), "停滯期限前須再嘗試一次實際寫入");
    result
}

/// Retry `BEGIN IMMEDIATE` until it succeeds or the wait ends. The stall deadline restarts whenever the
/// observed commit version moves (another connection committed); `max_wait` caps the whole wait.
fn retry_immediate<T>(
    connection: &rusqlite::Connection,
    stall_timeout: Duration,
    max_wait: Duration,
    observe_commits: impl FnMut() -> Option<i64>,
    on_busy: impl FnMut(),
    operation: impl FnOnce(&Transaction<'_>) -> Result<T, StoreError>,
) -> Result<T, StoreError> {
    let acquired = acquire_immediate(
        connection,
        stall_timeout,
        max_wait,
        observe_commits,
        on_busy,
    )?;
    let witness = WitnessScope::enter(connection);
    let result = operation(&acquired.tx)?;
    witness.flush(&acquired.tx)?;
    drop(witness);
    acquired.commit()?;
    Ok(result)
}

// 取鎖、重試和提交與寫入結果的型別無關，所有寫入操作共用同一份程式碼。
struct ImmediateTransaction<'a> {
    tx: Transaction<'a>,
    #[cfg(all(feature = "test-support", debug_assertions))]
    timing: Option<(Instant, Instant, u64)>,
}

impl ImmediateTransaction<'_> {
    fn commit(self) -> Result<(), StoreError> {
        #[cfg(all(feature = "test-support", debug_assertions))]
        let commit = self
            .timing
            .map(|(started, held, busy)| (started, held, busy, Instant::now()));
        self.tx.commit()?;
        #[cfg(all(feature = "test-support", debug_assertions))]
        if let Some((started, held, busy, committing)) = commit {
            let ended = Instant::now();
            TX_TIMINGS.with_borrow_mut(|rows| {
                rows.as_mut().unwrap().push([
                    (held - started).as_nanos(),
                    (committing - held).as_nanos(),
                    (ended - committing).as_nanos(),
                    u128::from(busy),
                ])
            });
        }
        trace_tx(|trace| trace.commits += 1);
        Ok(())
    }
}

#[inline(never)]
fn acquire_immediate(
    connection: &rusqlite::Connection,
    stall_timeout: Duration,
    max_wait: Duration,
    mut observe_commits: impl FnMut() -> Option<i64>,
    mut on_busy: impl FnMut(),
) -> Result<ImmediateTransaction<'_>, StoreError> {
    let configured_timeout_ms: i64 =
        connection.pragma_query_value(None, "busy_timeout", |row| row.get(0))?;
    let configured_timeout = Duration::from_millis(configured_timeout_ms.max(0) as u64);
    #[cfg(all(feature = "test-support", debug_assertions))]
    let timed = TX_TIMINGS.with_borrow(|rows| {
        rows.is_some()
            .then(|| thread_tx_trace_for_test().busy_waits)
    });
    let started = Instant::now();
    #[cfg(feature = "test-support")]
    let retry_now = |busy: bool| {
        if let Some(polls) = STALL_POLLS.get() {
            let polls = polls + u8::from(busy);
            STALL_POLLS.set(Some(polls));
            match polls {
                0 => return started,
                1 => return started + Duration::from_millis(119_999),
                2 => return started + Duration::from_secs(120),
                _ => panic!("已達 120 秒停滯期限，仍在重試"),
            }
        }
        Instant::now()
    };
    #[cfg(not(feature = "test-support"))]
    let retry_now = |_: bool| Instant::now();
    let hard_deadline = started + max_wait;
    let mut stall_deadline = started + stall_timeout;
    let mut observed = observe_commits();
    let mut last_busy = None;

    loop {
        let deadline = stall_deadline.min(hard_deadline);
        let now = retry_now(false);
        if now >= deadline {
            if let Some(error) = last_busy.take() {
                connection.busy_timeout(configured_timeout)?;
                return Err(StoreError::Sqlite(error));
            }
        }

        let remaining = deadline.saturating_duration_since(now);
        let busy_wait = configured_timeout.min(remaining);
        connection.busy_timeout(busy_wait)?;
        install_counting_busy_handler(connection, busy_wait)?;
        match Transaction::new_unchecked(connection, TransactionBehavior::Immediate) {
            Ok(tx) => {
                #[cfg(all(feature = "test-support", debug_assertions))]
                let acquired = timed.map(|before| {
                    (
                        Instant::now(),
                        thread_tx_trace_for_test().busy_waits - before,
                    )
                });
                connection.busy_timeout(configured_timeout)?;
                trace_tx(|trace| trace.begins += 1);
                return Ok(ImmediateTransaction {
                    tx,
                    #[cfg(all(feature = "test-support", debug_assertions))]
                    timing: acquired.map(|(held, busy)| (started, held, busy)),
                });
            }
            Err(error) if is_busy_or_locked(&error) => {
                // 其他連線仍在提交代表佇列在前進：停滯期限順延；總上限 hard_deadline 不受影響。
                let current = observe_commits();
                if current.is_some() && current != observed {
                    observed = current;
                    stall_deadline = Instant::now() + stall_timeout;
                }
                let deadline = stall_deadline.min(hard_deadline);
                let remaining = deadline.saturating_duration_since(retry_now(true));
                if remaining.is_zero() {
                    connection.busy_timeout(configured_timeout)?;
                    return Err(StoreError::Sqlite(error));
                }
                last_busy = Some(error);
                on_busy();
                thread::sleep(busy_retry_delay().min(remaining));
            }
            Err(error) => {
                connection.busy_timeout(configured_timeout)?;
                return Err(error.into());
            }
        }
    }
}

/// `PRAGMA data_version` 只在其他連線提交後改變；讀取失敗時視為沒有進度資訊。
fn observed_commit_version(connection: &rusqlite::Connection) -> Option<i64> {
    connection
        .pragma_query_value(None, "data_version", |row| row.get(0))
        .ok()
}

impl StoreError {
    /// SQLite 寫鎖競爭（BUSY／LOCKED）：已在 busy_timeout 內重試仍取不到鎖的暫時性錯誤，
    /// 不代表資料無法讀取或驗證（R105-F6；與寫入路徑的 busy 重試同一判定）。
    pub fn is_busy_or_locked(&self) -> bool {
        matches!(self, Self::Sqlite(error) if is_busy_or_locked(error))
    }
}

fn is_busy_or_locked(error: &rusqlite::Error) -> bool {
    matches!(
        error,
        rusqlite::Error::SqliteFailure(failure, _)
            if matches!(
                failure.code,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
            )
    )
}

fn busy_retry_delay() -> Duration {
    let sequence = BUSY_RETRY_SEQUENCE.fetch_add(0x9e37_79b9_7f4a_7c15, Ordering::Relaxed);
    let mut hasher = DefaultHasher::new();
    thread::current().id().hash(&mut hasher);
    let mut value = sequence ^ hasher.finish();
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^= value >> 31;
    Duration::from_millis(value % 8 + 1)
}

#[cfg(test)]
mod immediate_retry_tests {
    use super::*;
    use std::time::Duration;

    #[cfg(feature = "test-support")]
    #[test]
    fn stalled_writer_clock_is_local_and_resets_on_unwind() {
        let result = std::panic::catch_unwind(|| {
            with_stalled_writer_clock_for_test(|| {
                assert_eq!(STALL_POLLS.get(), Some(0));
                assert_eq!(thread::spawn(|| STALL_POLLS.get()).join().unwrap(), None);
                panic!("模擬 tick 失敗");
            });
        });
        let error = result.expect_err("測試的 panic 應照常傳出");
        assert_eq!(error.downcast_ref::<&str>(), Some(&"模擬 tick 失敗"));
        assert_eq!(STALL_POLLS.get(), None);
    }

    #[test]
    fn immediate_returns_busy_when_lock_outlasts_injected_deadline() {
        let directory = tempfile::tempdir().expect("temporary state directory");
        let path = directory.path().join("busy-deadline.db");
        drop(crate::connection::open_path(&path).expect("create state database"));
        let holder = crate::connection::open_path(&path).expect("open lock holder");
        let writer = crate::connection::open_path(&path).expect("open writer");
        writer
            .busy_timeout(Duration::from_millis(5))
            .expect("set short SQLite busy timeout");
        holder
            .execute_batch("BEGIN IMMEDIATE")
            .expect("hold the SQLite write lock");

        let operation_ran = std::cell::Cell::new(false);
        let result = immediate_with_retry_timeout(
            &writer,
            Duration::from_millis(60),
            IMMEDIATE_MAX_WAIT,
            |_| {
                operation_ran.set(true);
                Ok(())
            },
        );

        let error = result.expect_err("writer deadline should return the SQLite busy error");
        assert!(
            !operation_ran.get(),
            "transaction body must not run without a lock"
        );
        assert!(matches!(
            error,
            StoreError::Sqlite(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error {
                    code: rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked,
                    ..
                },
                _
            ))
        ));
        holder
            .execute_batch("ROLLBACK")
            .expect("release the SQLite write lock");
    }

    #[test]
    fn immediate_retry_contract_only_retries_busy_or_locked_and_bounds_jitter() {
        assert!(is_busy_or_locked(&rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error {
                code: rusqlite::ErrorCode::DatabaseBusy,
                extended_code: rusqlite::ffi::SQLITE_BUSY,
            },
            None,
        )));
        assert!(is_busy_or_locked(&rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error {
                code: rusqlite::ErrorCode::DatabaseLocked,
                extended_code: rusqlite::ffi::SQLITE_LOCKED,
            },
            None,
        )));
        assert!(!is_busy_or_locked(&rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error {
                code: rusqlite::ErrorCode::ConstraintViolation,
                extended_code: rusqlite::ffi::SQLITE_CONSTRAINT,
            },
            None,
        )));

        for _ in 0..256 {
            let delay = busy_retry_delay();
            assert!((Duration::from_millis(1)..=Duration::from_millis(8)).contains(&delay));
        }
    }

    /// R105-F6：StoreError 層的 BUSY／LOCKED 判定與寫入路徑相同；其他 SQLite 錯誤與 store 錯誤不算。
    #[test]
    fn r105_f6_store_error_busy_or_locked_matches_only_lock_contention() {
        let sqlite = |code, extended_code| {
            StoreError::Sqlite(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error {
                    code,
                    extended_code,
                },
                None,
            ))
        };
        assert!(sqlite(
            rusqlite::ErrorCode::DatabaseBusy,
            rusqlite::ffi::SQLITE_BUSY
        )
        .is_busy_or_locked());
        assert!(sqlite(
            rusqlite::ErrorCode::DatabaseLocked,
            rusqlite::ffi::SQLITE_LOCKED
        )
        .is_busy_or_locked());
        assert!(!sqlite(
            rusqlite::ErrorCode::ConstraintViolation,
            rusqlite::ffi::SQLITE_CONSTRAINT
        )
        .is_busy_or_locked());
        assert!(!StoreError::InvalidData("x".into()).is_busy_or_locked());
        assert!(!StoreError::IntakeClosed.is_busy_or_locked());
    }

    #[test]
    fn immediate_retry_reacquires_after_injected_lock_contention() {
        use std::sync::mpsc;

        let directory = tempfile::tempdir().expect("temporary state directory");
        let path = directory.path().join("busy-released.db");
        drop(crate::connection::open_path(&path).expect("create state database"));
        let holder = crate::connection::open_path(&path).expect("open lock holder");
        let writer = crate::connection::open_path(&path).expect("open writer");
        writer
            .busy_timeout(Duration::ZERO)
            .expect("disable SQLite's internal busy wait");
        holder
            .execute_batch("BEGIN IMMEDIATE")
            .expect("hold the SQLite write lock");

        let (busy_sender, busy_receiver) = mpsc::sync_channel(1);
        let (release_sender, release_receiver) = mpsc::channel();
        let writer_thread = thread::spawn(move || {
            immediate_with_retry_timeout_and_busy_hook(
                &writer,
                Duration::from_secs(10),
                IMMEDIATE_MAX_WAIT,
                || {
                    busy_sender.send(()).expect("notify first BUSY retry");
                    release_receiver
                        .recv()
                        .expect("wait until test releases SQLite lock");
                },
                |_| Ok(()),
            )
        });

        busy_receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("writer encountered injected lock contention");
        holder
            .execute_batch("ROLLBACK")
            .expect("release the SQLite write lock");
        release_sender.send(()).expect("resume the retry loop");
        writer_thread
            .join()
            .expect("writer thread completes")
            .expect("transaction retries and acquires released lock");
    }

    #[test]
    fn immediate_retry_restores_configured_busy_timeout_after_lock_acquisition() {
        let connection = crate::connection::open_in_memory().expect("in-memory store");
        connection
            .busy_timeout(Duration::from_millis(137))
            .expect("configure busy timeout");
        with_immediate_retry(&connection, |_| Ok(())).expect("immediate transaction");
        let configured: i64 = connection
            .pragma_query_value(None, "busy_timeout", |row| row.get(0))
            .expect("read restored busy timeout");
        assert_eq!(configured, 137);
    }

    #[test]
    fn immediate_retry_budget_extends_while_other_connections_commit() {
        let directory = tempfile::tempdir().expect("temporary state directory");
        let path = directory.path().join("busy-progress.db");
        drop(crate::connection::open_path(&path).expect("create state database"));
        let holder = crate::connection::open_path(&path).expect("open lock holder");
        let writer = crate::connection::open_path(&path).expect("open writer");
        writer
            .busy_timeout(Duration::ZERO)
            .expect("disable SQLite's internal busy wait");
        holder
            .execute_batch("BEGIN IMMEDIATE")
            .expect("hold the SQLite write lock");

        // 停滯期限遠短於整體等待：前 PROGRESS_POLLS 次 BUSY 都觀測到其他連線提交（版本前進），之後才釋放鎖。
        // 只按牆鐘計時的預算會在前進期間逾時，這裡必須成功。
        const STALL: Duration = Duration::from_millis(250);
        const PROGRESS_POLLS: u64 = 300;
        const RELEASE_AFTER_PROGRESS: u64 = 10;
        let mut observations = 0_u64;
        let observe = move || {
            observations += 1;
            Some(observations.min(PROGRESS_POLLS) as i64)
        };
        let mut busy_calls = 0_u64;
        let on_busy = move || {
            busy_calls += 1;
            if busy_calls == PROGRESS_POLLS + RELEASE_AFTER_PROGRESS {
                holder
                    .execute_batch("ROLLBACK")
                    .expect("release the SQLite write lock");
            }
        };
        let writer_thread = thread::spawn(move || {
            let started = std::time::Instant::now();
            let result =
                retry_immediate(&writer, STALL, IMMEDIATE_MAX_WAIT, observe, on_busy, |_| {
                    Ok(())
                });
            (result, started.elapsed())
        });
        let (result, elapsed) = writer_thread.join().expect("writer thread completes");
        result.expect("a writer whose wait keeps making progress must not time out");
        assert!(
            elapsed > STALL,
            "the wait must outlast the stall budget to exercise progress (elapsed {elapsed:?})"
        );
    }

    #[test]
    fn immediate_retry_budget_never_exceeds_max_wait_even_while_progressing() {
        let directory = tempfile::tempdir().expect("temporary state directory");
        let path = directory.path().join("busy-max-wait.db");
        drop(crate::connection::open_path(&path).expect("create state database"));
        let holder = crate::connection::open_path(&path).expect("open lock holder");
        let writer = crate::connection::open_path(&path).expect("open writer");
        writer
            .busy_timeout(Duration::ZERO)
            .expect("disable SQLite's internal busy wait");
        holder
            .execute_batch("BEGIN IMMEDIATE")
            .expect("hold the SQLite write lock");

        let mut version = 0_i64;
        let started = std::time::Instant::now();
        let result = retry_immediate(
            &writer,
            Duration::from_secs(10),
            Duration::from_millis(60),
            move || {
                version += 1;
                Some(version)
            },
            || {},
            |_| Ok(()),
        );
        let elapsed = started.elapsed();

        let error =
            result.expect_err("the total wait is capped even while other connections commit");
        assert!(matches!(
            error,
            StoreError::Sqlite(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error {
                    code: rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked,
                    ..
                },
                _
            ))
        ));
        assert!(
            elapsed < Duration::from_secs(10),
            "the capped wait returned in {elapsed:?}"
        );
        holder
            .execute_batch("ROLLBACK")
            .expect("release the SQLite write lock");
    }
}

#[cfg(test)]
mod m3_wp4_followup_tests {
    use super::*;
    use std::collections::BTreeMap;
    use thala_domain::authorization::AgentModel;
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};
    use thala_domain::closure::Closure;
    use thala_domain::decision::{Decision, DecisionKind, DecisionOrigin};
    use thala_domain::ids::{
        BudgetId, ClaimId, DecisionId, JobId, LedgerEntryId, NonEmptyString, ReservationId, Seq,
    };
    use thala_domain::job::{
        CancelReason, InputManifest, Job, JobIsolation, JobRef, JobResult, JobState,
        RuntimeEnvelope, Shell,
    };
    use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
    use thala_domain::workflow::WorkflowKind;
    use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

    fn launched_job(facts: &ClaimFacts, name: &str, attempt: u32) -> Job {
        let stage = facts.plan.as_ref().unwrap().stages[0].clone();
        let skill_list = facts.snapshots.get(&SnapshotKind::SkillList).unwrap();
        let SnapshotBody::SkillList(list) = &skill_list.body else {
            unreachable!("fixture skill list has its declared snapshot kind")
        };
        let job_ref = JobRef {
            job: JobId::from(name),
            attempt,
        };
        let envelope = RuntimeEnvelope {
            runtime_instance_id: "ri-store-wp10-followup".into(),
            pid: 31,
            process_start_time: 41,
            process_group_id: 51,
            nonce: format!("nonce-{name}-{attempt}"),
        };
        Job {
            r#ref: job_ref,
            claim: facts.claim.id.clone(),
            stage: stage.id.clone(),
            persona: stage.persona,
            agent_model: AgentModel {
                harness: "codex".into(),
                model: "m3-followup-test".into(),
            },
            shell: Shell::Bash,
            stage_contract_digest: stage.contract_digest(),
            input: InputManifest {
                skill_list_digest: list.list_digest(),
                required_skill_digests: stage.required_skill_digests,
                seed_inputs: BTreeMap::new(),
                candidate_input: None,
                ship_candidate_input: None,
                memory_bundle: None,
                expected_build: None,
                child_inputs: BTreeMap::new(),
            },
            reservation: ReservationId::from(format!("reservation-{name}-{attempt}")),
            generation: 1,
            state: JobState::Launched(envelope.clone()),
            last_runtime_envelope: Some(envelope),
            current: true,
        }
    }

    fn quota(subscription: &str) -> SubscriptionAvailability {
        SubscriptionAvailability {
            subscription: subscription.into(),
            agent_model: AgentModel {
                harness: "codex".into(),
                model: "same-model".into(),
            },
            weekly_remaining_pct: Some(50),
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: None,
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: None,
            five_hour_reset_unix: None,
            observed_unix: Some(100),
            valid_until_unix: Some(500),
            weekly_observed_unix: None,
            five_hour_observed_unix: None,
        }
    }

    #[test]
    fn m3_wp4_quota_snapshot_dedup_is_per_subscription_for_same_model() {
        let connection = crate::connection::open_in_memory().unwrap();
        assert!(insert_snapshot_if_changed(
            &connection,
            SnapshotKind::Quota,
            SnapshotBody::Quota(quota("subscription-a")),
            100,
        )
        .unwrap());
        assert!(insert_snapshot_if_changed(
            &connection,
            SnapshotKind::Quota,
            SnapshotBody::Quota(quota("subscription-b")),
            100,
        )
        .unwrap());
        assert!(!insert_snapshot_if_changed(
            &connection,
            SnapshotKind::Quota,
            SnapshotBody::Quota(quota("subscription-a")),
            100,
        )
        .unwrap());

        let rows: i64 = connection
            .query_row(
                "SELECT count(*) FROM snapshots WHERE kind = 'quota'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(rows, 2);
    }

    #[test]
    fn m3_wp4_new_cancel_reasons_are_persisted_with_their_exact_mapping() {
        let connection = crate::connection::open_in_memory().unwrap();
        let mut facts = ClaimFactsBuilder::development_m3().build();
        let reasons = [
            (CancelReason::ClaimRejected, "claim_rejected"),
            (CancelReason::StaleAttempt, "stale_attempt"),
            (
                CancelReason::AuthorizationTightened,
                "authorization_tightened",
            ),
        ];
        let jobs = reasons
            .iter()
            .enumerate()
            .map(|(index, _)| launched_job(&facts, &format!("cancel-reason-{index}"), 1))
            .collect::<Vec<_>>();
        facts.jobs.extend(jobs.clone());
        write_claim_facts_fixture(&connection, &facts).unwrap();

        for ((reason, expected), job) in reasons.into_iter().zip(jobs) {
            let intent = CancelIntent {
                job: job.r#ref.clone(),
                reason,
                detail: NonEmptyString::new("WP10 follow-up cancellation").unwrap(),
                origin: DecisionOrigin::Core,
            };
            request_job_cancel(&connection, &intent).unwrap();
            let actual: (String, String, String) = connection
                .query_row(
                    "SELECT reason_kind, detail, origin FROM job_cancel_requests
                     WHERE job_id = ?1 AND attempt = ?2",
                    rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .unwrap();
            assert_eq!(
                actual,
                (expected.into(), intent.detail.to_string(), "core".into())
            );
        }
    }

    #[test]
    fn m3_wp4_harvest_rejects_result_binding_for_a_different_attempt() {
        let connection = crate::connection::open_in_memory().unwrap();
        let mut facts = ClaimFactsBuilder::development_m3().build();
        let job = launched_job(&facts, "harvest-binding-attempt", 1);
        facts.jobs.push(job.clone());
        write_claim_facts_fixture(&connection, &facts).unwrap();
        let mut result: JobResult = serde_json::from_value(serde_json::json!({
            "binding": {
                "job": {"job": "harvest-binding-attempt", "attempt": 2},
                "stage_contract_digest": job.stage_contract_digest,
                "input_manifest_digest": job.input.digest(),
                "runtime_instance_id": "ri-store-wp10-followup",
                "resolved_agent_model": {"harness": "codex", "model": "m3-followup-test"},
                "actual_build": null
            },
            "outcome": {"completed": {"payload": null}},
            "used_skills": [],
            "result_seq": 0,
            "terminal_exit": 0
        }))
        .unwrap();
        result.terminal_exit = Some(0);
        let record = HarvestRecord {
            job: job.r#ref.clone(),
            result,
            isolation: JobIsolation::SameUidOptIn,
            candidate: None,
            evidence: None,
            settle: None,
            release: None,
            quota: None,
            quality: None,
        };
        assert!(matches!(
            harvest_job_result(&connection, &record, 100),
            Err(StoreError::InvalidData(message))
                if message == "harvest result binding 與 job 不一致"
        ));
        let rows: i64 = connection
            .query_row("SELECT count(*) FROM job_results", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 0);
    }

    #[test]
    fn m3_wp4_submit_claim_rejects_budget_workflow_and_invalid_spec_before_writes() {
        let make_record = || {
            let facts = ClaimFactsBuilder::development_m3().build();
            let budget = Budget::new(
                BudgetId::from("submit-followup-budget"),
                BudgetScope::Claim,
                BudgetOwner::Claim(facts.claim.id.clone()),
                Units(20),
            )
            .unwrap();
            let record = SubmitRecord {
                claim: facts.claim.id.clone(),
                issue: None,
                repo: facts.claim.repo.to_string(),
                target_branch: facts.claim.target_branch.to_string(),
                spec: facts.spec.clone(),
                authorization: facts.authorization.clone(),
                budget,
                workflow: facts.workflow.kind,
            };
            (facts, record)
        };

        let connection = crate::connection::open_in_memory().unwrap();
        let (facts, mut record) = make_record();
        record.budget = Budget::new(
            BudgetId::from("wrong-owner-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(ClaimId::from("other-claim")),
            Units(20),
        )
        .unwrap();
        assert!(matches!(
            submit_claim(&connection, &record, &facts.workflow),
            Err(StoreError::InvalidData(message)) if message == "submit budget 必須屬於該 claim"
        ));
        assert!(matches!(
            connection.query_row("SELECT count(*) FROM claims", [], |row| row
                .get::<_, i64>(0)),
            Ok(0)
        ));

        let connection = crate::connection::open_in_memory().unwrap();
        let (facts, mut record) = make_record();
        record.workflow = WorkflowKind::CrossValidation;
        assert!(matches!(
            submit_claim(&connection, &record, &facts.workflow),
            Err(StoreError::InvalidData(message)) if message == "workflow kind 與 SubmitRecord 不一致"
        ));

        let connection = crate::connection::open_in_memory().unwrap();
        let (facts, mut record) = make_record();
        record.spec.acceptance_criteria[0].id = thala_domain::ids::AcceptanceCriterionId::from("");
        assert!(matches!(
            submit_claim(&connection, &record, &facts.workflow),
            Err(StoreError::InvalidData(_))
        ));
    }

    #[test]
    fn m3_wp4_adopt_plan_uses_latest_non_isolated_skill_list() {
        let connection = crate::connection::open_in_memory().unwrap();
        let facts = ClaimFactsBuilder::development_m3().build();
        write_claim_facts_fixture(&connection, &facts).unwrap();
        let old = facts.snapshots.get(&SnapshotKind::SkillList).unwrap();
        let SnapshotBody::SkillList(mut latest_list) = old.body.clone() else {
            unreachable!("development fixture includes a skill-list body")
        };
        latest_list
            .entries
            .push(thala_domain::skill::SkillListEntry {
                name: "isolated-new-skill".into(),
                description: "newer list deliberately isolated in this regression".into(),
                digest: Digest::of("isolated-new-skill"),
                validation: thala_domain::skill::SkillValidation::Valid,
            });
        let newest = Snapshot::new(
            SnapshotKind::SkillList,
            Seq(old.observed_seq.0.saturating_add(100)),
            SnapshotBody::SkillList(latest_list),
        )
        .unwrap();
        insert_snapshot(&connection, &newest).unwrap();
        isolate_snapshot(
            &connection,
            &newest.id,
            "WP10 adopt_plan isolation regression",
        )
        .unwrap();
        let plan = facts.plan.as_ref().unwrap();
        let decision_id = DecisionId::from("adopt-plan-after-isolated-skill-list");
        insert_decision(
            &connection,
            &Decision {
                id: decision_id.clone(),
                claim: Some(facts.claim.id.clone()),
                kind: DecisionKind::PlanAdopted {
                    plan: plan.id.clone(),
                    revision: plan.revision,
                    plan_review: None,
                },
                seq: Seq(facts.observed_seq.0.saturating_add(200)),
            },
        )
        .unwrap();
        adopt_plan(&connection, &plan.id, plan.revision, &decision_id, &|_| {
            true
        })
        .expect("the most recent non-isolated list remains authoritative");

        let adopted: Option<String> = connection
            .query_row(
                "SELECT adopted_decision_id FROM plans WHERE plan_id = ?1 AND revision = ?2",
                rusqlite::params![plan.id.as_ref(), plan.revision],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(adopted.as_deref(), Some(decision_id.as_ref()));
    }

    #[test]
    fn m3_wp4_closed_claim_cannot_dispatch_a_ready_job() {
        let connection = crate::connection::open_in_memory().unwrap();
        let facts = ClaimFactsBuilder::development_m3().build();
        let mut job = launched_job(&facts, "closed-claim-dispatch", 1);
        job.state = JobState::Ready;
        job.last_runtime_envelope = None;
        write_claim_facts_fixture(&connection, &facts).unwrap();
        close_claim(
            &connection,
            &facts.claim.id,
            &Closure::Reject {
                reason: NonEmptyString::new("closed before dispatch").unwrap(),
                decided_by: DecisionId::from("closed-claim-dispatch-decision"),
            },
            100,
            3600,
        )
        .unwrap();

        let entry = |suffix: &str, kind| LedgerEntry {
            id: LedgerEntryId::from(format!("closed-claim-dispatch:{suffix}")),
            budget: BudgetId::from("closed-claim-budget"),
            reservation: job.reservation.clone(),
            kind,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(0),
        };
        let error = dispatch_job(
            &connection,
            &DispatchRecord {
                job: job.clone(),
                estimate: entry("estimate", LedgerKind::Estimate),
                reserve: entry("reserve", LedgerKind::Reserve),
            },
            2,
            101,
        )
        .unwrap_err();
        assert!(
            matches!(error, StoreError::InvalidData(message) if message == "已結案 claim 不可派工")
        );
        let jobs: i64 = connection
            .query_row("SELECT count(*) FROM jobs", [], |row| row.get(0))
            .unwrap();
        assert_eq!(jobs, 0, "dispatch must not insert a job row");
    }

    #[test]
    fn lookup_keeps_first_match_and_validates_the_rest_of_the_claim() {
        let connection = crate::connection::open_in_memory().unwrap();
        let mut facts = ClaimFactsBuilder::development_m3().build();
        let mut job = launched_job(&facts, "ready", 2);
        job.state = JobState::Ready;
        job.last_runtime_envelope = None;
        facts.jobs.push(job.clone());
        write_claim_facts_fixture(&connection, &facts).unwrap();
        let lookup = |reference| crate::facts::load_job(&connection, &facts.claim.id, reference);

        let mut missing = job.r#ref.clone();
        missing.attempt = 1;
        assert!(lookup(&missing).unwrap().is_none());
        connection
            .execute_batch(
                "CREATE TEMP TABLE jobs AS SELECT * FROM main.jobs;
                 UPDATE temp.jobs SET created_seq=created_seq+1, agent_model='another';
                 INSERT INTO temp.jobs SELECT * FROM main.jobs;",
            )
            .unwrap();
        assert_eq!(lookup(&job.r#ref).unwrap().as_ref(), Some(&job));
        connection
            .execute(
                "UPDATE temp.jobs SET input_manifest_json='{' WHERE agent_model='another'",
                [],
            )
            .unwrap();
        for reference in [&job.r#ref, &missing] {
            assert!(matches!(lookup(reference), Err(StoreError::Json(_))));
        }
    }

    #[test]
    fn m3_wp4_load_launchable_jobs_preserves_attempt_two_identity() {
        let connection = crate::connection::open_in_memory().unwrap();
        let mut facts = ClaimFactsBuilder::development_m3().build();
        let mut job = launched_job(&facts, "attempt-two-launchable", 2);
        job.state = JobState::Ready;
        job.last_runtime_envelope = None;
        facts.jobs.push(job.clone());
        write_claim_facts_fixture(&connection, &facts).unwrap();

        let launchable = crate::facts::load_launchable_jobs(&connection).unwrap();

        assert!(launchable
            .iter()
            .any(|loaded| loaded.r#ref == job.r#ref && loaded.claim == facts.claim.id));
    }
}

trait JsonValue {
    fn canonical(&self) -> Result<String, StoreError>;
    fn value(&self) -> Result<serde_json::Value, StoreError>;
}

macro_rules! impl_json_value {
    ($($value_type:ty),+ $(,)?) => {
        $(
            impl JsonValue for $value_type {
                fn canonical(&self) -> Result<String, StoreError> {
                    json_text(canonical_json(self))
                }
                fn value(&self) -> Result<serde_json::Value, StoreError> {
                    Ok(serde_json::to_value(self)?)
                }
            }
        )+
    };
}

impl_json_value!(
    thala_domain::spec::Spec,
    Workflow,
    thala_domain::closure::Closure,
    Authorization,
    thala_domain::snapshot::SnapshotBody,
    thala_domain::snapshot::SnapshotKind,
    Plan,
    thala_domain::candidate::AcceptanceRecord,
    thala_domain::candidate::Lineage,
    thala_domain::ship_candidate::ConflictInfo,
    thala_domain::ship_candidate::MergeStrategy,
    thala_domain::release::DispatchGateReason,
    thala_domain::release::ReleaseRequestKind,
    thala_domain::release::PromotionStateKind,
    thala_domain::release::RefreshKind,
    thala_domain::agent::HarnessKind,
    thala_domain::forge::ForgeRefreshReason,
    thala_domain::job::UidPoolKind,
    thala_domain::job::CredentialGrantStateKind,
    thala_domain::budget::UsageSourceKind,
    thala_domain::persona::Persona,
    thala_domain::job::Shell,
    thala_domain::job::InputManifest,
    [thala_domain::experience::ExperienceRecord],
    thala_domain::experience::ExperienceUsageKind,
    Vec<thala_domain::evidence::Finding>,
    BTreeSet<thala_domain::ids::AcceptanceCriterionId>,
    BTreeMap<thala_domain::candidate::Surface, Digest>,
    thala_domain::evidence::Provenance,
    thala_domain::evidence::FreshnessRule,
    serde_json::Value,
    thala_domain::judgment::QualificationKey,
    thala_domain::judgment::JudgmentOutcome,
    thala_domain::judgment::JudgmentRequest,
    thala_domain::decision::DecisionKind,
    thala_domain::git_operation::GitOperationKind,
    thala_domain::git_operation::GitOperationFailure,
    thala_domain::job::FailureClass,
    Vec<thala_domain::job::BindingMismatch>,
    thala_domain::job::JobResultBinding,
    Vec<(String, Digest)>,
    thala_domain::budget::LedgerKind,
    thala_domain::judgment::JudgmentPoint,
    thala_domain::judgment_provider::JudgmentProviderKind,
    thala_domain::judgment_provider::JudgmentCallOutcomeKind,
    thala_domain::judgment_provider::JudgmentCallDeferralReason,
    thala_domain::judgment_provider::JudgmentProxyRefusalReason,
    DecisionOrigin,
    BTreeSet<thala_domain::candidate::Surface>,
    BTreeSet<String>,
    NotificationKind,
    RuntimeInstanceSource,
    JobIsolation,
    thala_domain::job::CancelReason,
    LaunchRefusal,
    Vec<LaunchRefusal>,
    thala_domain::next_step::Question,
    AnswerRecord,
    DerivedViewRecord,
);

fn json_text(bytes: Vec<u8>) -> Result<String, StoreError> {
    String::from_utf8(bytes)
        .map_err(|error| StoreError::InvalidData(format!("JSON 不是 UTF-8：{error}")))
}

fn json<T: JsonValue + ?Sized>(value: &T) -> Result<String, StoreError> {
    value.canonical()
}

fn enum_tag<T: JsonValue + ?Sized>(value: &T) -> Result<String, StoreError> {
    let value = value.value()?;
    match value {
        serde_json::Value::String(name) => Ok(name),
        serde_json::Value::Object(map) => map
            .into_iter()
            .next()
            .map(|(name, _)| name)
            .ok_or_else(|| StoreError::InvalidData("空 enum object".into())),
        _ => Err(StoreError::InvalidData("無法取得 enum tag".into())),
    }
}

fn workflow_kind(kind: WorkflowKind) -> &'static str {
    match kind {
        WorkflowKind::ClassifyChildren => "classify_children",
        WorkflowKind::MultiProducerIntegrate => "multi_producer_integrate",
        WorkflowKind::CrossValidation => "cross_validation",
        WorkflowKind::GenerateSelect => "generate_select",
        WorkflowKind::CompareTournament => "compare_tournament",
        WorkflowKind::SatisfyUntilDone => "satisfy_until_done",
    }
}

fn identity_text(identity: &WorkflowIdentity) -> Result<String, StoreError> {
    Ok(serde_json::from_value::<String>(serde_json::to_value(
        identity,
    )?)?)
}

fn sqlite_seq(seq: Seq) -> Result<i64, StoreError> {
    i64::try_from(seq.0).map_err(|_| StoreError::InvalidData("序號超出 SQLite INTEGER 範圍".into()))
}

fn closure_json(closure: &Closure) -> Result<String, StoreError> {
    match closure {
        Closure::Done(_) => json(closure),
        Closure::Reject { reason, decided_by } => {
            json(&serde_json::json!({"reason": reason.as_str(), "decided_by": decided_by}))
        }
    }
}

fn bump_sequence(tx: &Transaction<'_>, seq: Seq) -> Result<(), StoreError> {
    let next = sqlite_seq(seq)?.saturating_add(1);
    tx.execute(
        "UPDATE sequence SET next = max(next, ?1) WHERE name = 'facts'",
        [next],
    )?;
    Ok(())
}

fn allocate_seq(tx: &Transaction<'_>) -> Result<i64, StoreError> {
    next_seq(tx)
}

/// Insert an immutable spec version. The digest is always stored as lowercase hexadecimal.
pub fn insert_spec(connection: &rusqlite::Connection, spec: &Spec) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        require_no_release_switch(tx)?;
        insert_spec_tx(tx, spec)?;
        insert_notification_tx(
            tx,
            None,
            NotificationKind::NextStepChanged,
            current_facts_seq(tx)?,
            current_unix_seconds(),
        )
    })
}

/// 寫入修訂後的 spec。版本不高於已提交的最高版本時不寫入並回傳 false，因為它不會生效。
/// 比較與寫入在同一交易，同時送出的兩份修訂不會讓較舊的那份混進來。
pub fn insert_spec_revision(
    connection: &rusqlite::Connection,
    spec: &Spec,
) -> Result<bool, StoreError> {
    immediate(connection, |tx| {
        require_no_release_switch(tx)?;
        let latest: Option<u32> = tx.query_row(
            "SELECT max(version) FROM specs WHERE spec_id = ?1",
            [spec.id.as_ref()],
            |row| row.get(0),
        )?;
        if latest.is_some_and(|latest| spec.version <= latest) {
            return Ok(false);
        }
        insert_spec_tx(tx, spec)?;
        insert_notification_tx(
            tx,
            None,
            NotificationKind::NextStepChanged,
            current_facts_seq(tx)?,
            current_unix_seconds(),
        )?;
        Ok(true)
    })
}

pub(crate) fn insert_spec_tx(tx: &Transaction<'_>, spec: &Spec) -> Result<(), StoreError> {
    if let Some(candidate) = &spec.derived_from {
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM candidates WHERE candidate_id = ?1)",
            [candidate.as_ref()],
            |row| row.get(0),
        )?;
        if !exists {
            return Err(StoreError::InvalidData(format!(
                "spec derived_from candidate 不存在：{candidate}"
            )));
        }
    }
    let created_seq = allocate_seq(tx)?;
    let content_json = json(spec)?;
    let digest = spec.content_digest().to_string();
    witness_bump(tx, "specs", tx.execute(
        "INSERT INTO specs(spec_id, version, content_json, content_digest, derived_from_candidate_id, created_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![spec.id.as_ref(), spec.version, content_json, digest, spec.derived_from.as_ref().map(CandidateId::as_ref), created_seq],
    )?)?;
    invalidate_spec_input_jobs_tx(tx, spec)?;
    Ok(())
}

fn invalidate_spec_input_jobs_tx(tx: &Transaction<'_>, spec: &Spec) -> Result<(), StoreError> {
    let mut statement =
        tx.prepare("SELECT claim_id FROM claims WHERE spec_id = ?1 AND spec_version < ?2")?;
    let claim_ids = statement
        .query_map(params![spec.id.as_ref(), spec.version], |row| {
            row.get::<_, String>(0)
        })?
        .collect::<Result<Vec<_>, _>>()?;
    drop(statement);

    for claim_id in claim_ids {
        let plan_json: Option<String> = tx
            .query_row(
                "SELECT content_json FROM plans WHERE claim_id = ?1 ORDER BY revision DESC LIMIT 1",
                [&claim_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(plan_json) = plan_json else {
            continue;
        };
        let plan: Plan = serde_json::from_str(&plan_json)?;
        for stage in plan
            .stages
            .iter()
            .filter(|stage| stage.inputs.contains(&thala_domain::plan::StageInput::Spec))
        {
            tx.execute(
                "UPDATE jobs SET is_current = 0 WHERE claim_id = ?1 AND stage_id = ?2 AND state = 'launched' AND is_current = 1",
                params![claim_id, stage.id.as_ref()],
            )?;
        }
    }
    Ok(())
}

/// Insert an immutable typed workflow by its canonical composition identity.
pub fn insert_workflow(
    connection: &rusqlite::Connection,
    workflow: &Workflow,
) -> Result<(), StoreError> {
    immediate(connection, |tx| insert_workflow_tx(tx, workflow))
}

pub(crate) fn insert_workflow_tx(
    tx: &Transaction<'_>,
    workflow: &Workflow,
) -> Result<(), StoreError> {
    workflow
        .validate()
        .map_err(|_| StoreError::InvalidData("workflow 定義不符合領域規則".into()))?;
    let identity = identity_text(&workflow.identity())?;
    let definition = json(workflow)?;
    let existing: Option<String> = tx
        .query_row(
            "SELECT definition_json FROM workflows WHERE workflow_identity = ?1",
            [&identity],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(existing) = existing {
        if existing != definition {
            return Err(StoreError::InvalidData(format!(
                "workflow identity 已綁定不同定義：{identity}"
            )));
        }
    } else {
        witness_bump(tx, "workflows", tx.execute(
            "INSERT INTO workflows(workflow_identity, kind, version, definition_json) VALUES (?1, ?2, ?3, ?4)",
            params![identity, workflow_kind(workflow.kind), workflow.version, definition],
        )?)?;
    }
    Ok(())
}

/// Insert a claim; its spec version and workflow must already exist.
pub fn insert_claim(connection: &rusqlite::Connection, claim: &Claim) -> Result<(), StoreError> {
    immediate(connection, |tx| insert_claim_tx(tx, claim))
}

/// 以單一交易寫入夾具 claim 與授權，避免讀取到不完整的 claim。
#[cfg(feature = "test-support")]
pub fn insert_claim_with_authorization_for_fixture(
    connection: &rusqlite::Connection,
    claim: &Claim,
    authorization: &Authorization,
    latest: Option<&Authorization>,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        require_no_release_switch(tx)?;
        insert_claim_tx(tx, claim)?;
        insert_authorization_version_tx(tx, &claim.id, claim.authorization_version, authorization)?;
        if let Some(latest) = latest.filter(|latest| latest.version != authorization.version) {
            insert_authorization_tx(tx, &claim.id, latest)?;
        }
        insert_notification_tx(
            tx,
            Some(&claim.id),
            NotificationKind::NextStepChanged,
            current_facts_seq(tx)?,
            current_unix_seconds(),
        )
    })
}

pub(crate) fn insert_claim_tx(tx: &Transaction<'_>, claim: &Claim) -> Result<(), StoreError> {
    let created_seq = allocate_seq(tx)?;
    insert_claim_at_seq_tx(tx, claim, created_seq)
}

fn insert_claim_at_seq_tx(
    tx: &Transaction<'_>,
    claim: &Claim,
    created_seq: i64,
) -> Result<(), StoreError> {
    let (closure_kind, closure_json, closure_seq) = match &claim.closure {
        None => (None, None, None),
        Some(closure) => (
            Some(match closure {
                Closure::Done(_) => "done",
                Closure::Reject { .. } => "reject",
            }),
            Some(closure_json(closure)?),
            Some(allocate_seq(tx)?),
        ),
    };
    let workflow = identity_text(&claim.workflow)?;
    witness_bump(tx, "claims", tx.execute(
        "INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, issue_ref, repo, target_branch, spec_id, spec_version, workflow_identity, authorization_version, created_seq, closure_kind, closure_json, closure_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![claim.id.as_ref(), claim.root.as_ref(), claim.parent.as_ref().map(ClaimId::as_ref), claim.issue, claim.repo.as_ref(), claim.target_branch.as_ref(), claim.spec.spec_id.as_ref(), claim.spec.version, workflow, claim.authorization_version, created_seq, closure_kind, closure_json, closure_seq],
    )?)?;
    Ok(())
}

/// Create the initial claim and its immutable authority in one transaction.
/// The workflow definition is explicit because SubmitRecord stores only its kind.
pub fn submit_claim(
    connection: &rusqlite::Connection,
    record: &SubmitRecord,
    workflow: &Workflow,
) -> Result<ClaimId, StoreError> {
    // §4.13 同步清單 6：既有入口委派 M5 提交（無 placement、無登記清單），同交易最後寫 claim_clock；
    // 凍結有效時一律須經 `submit_claim_m5` 帶登記清單，否則被 `validate_submit_m5` 拒絕。
    submit_claim_m5(
        connection,
        record,
        workflow,
        &thala_domain::projection::SubmitPlacementRecord::default(),
        &[],
        current_unix_seconds(),
    )
}

/// Submit the installer smoke claim, allowing an identical retry with the same claim id.
pub fn submit_smoke_claim(
    connection: &rusqlite::Connection,
    record: &SubmitRecord,
    workflow: &Workflow,
) -> Result<ClaimId, StoreError> {
    validate_submit_record(record, workflow)?;

    immediate(connection, |tx| {
        require_no_release_switch(tx)?;
        let claim_count = tx.query_row("SELECT count(*) FROM claims", [], |row| {
            row.get::<_, i64>(0)
        })?;
        if claim_count == 1 && smoke_submission_matches_tx(tx, record, workflow)? {
            return Ok(record.claim.clone());
        }
        if claim_count != 0 {
            return Err(StoreError::IntakeClosed);
        }
        let intake_closed = crate::facts::load_open_dispatch_gates(tx)?
            .iter()
            .any(|gate| gate.reason == thala_domain::release::DispatchGateReason::IntakeClosed);
        if !intake_closed {
            return Err(StoreError::IntakeClosed);
        }
        m5::refuse_smoke_under_freeze_tx(tx)?;
        let claim = insert_submit_tx(tx, record, workflow)?;
        m5::insert_claim_clock_tx(tx, &claim, current_unix_seconds())?;
        Ok(claim)
    })
}

fn validate_submit_record(record: &SubmitRecord, workflow: &Workflow) -> Result<(), StoreError> {
    thala_domain::projection::validate_submit(record)
        .map_err(|error| StoreError::InvalidData(error.to_string()))?;
    record
        .spec
        .validate()
        .map_err(|errors| StoreError::InvalidData(format!("spec 無效：{errors:?}")))?;
    if workflow.kind != record.workflow {
        return Err(StoreError::InvalidData(
            "workflow kind 與 SubmitRecord 不一致".into(),
        ));
    }
    if record.authorization.version == 0 {
        return Err(StoreError::InvalidData(
            "authorization version 必須從 1 開始".into(),
        ));
    }
    if record.budget.scope != thala_domain::budget::BudgetScope::Claim
        || !matches!(
            &record.budget.owner,
            BudgetOwner::Claim(owner) if owner == &record.claim
        )
    {
        return Err(StoreError::InvalidData(
            "submit budget 必須屬於該 claim".into(),
        ));
    }
    Ok(())
}

fn insert_submit_tx(
    tx: &Transaction<'_>,
    record: &SubmitRecord,
    workflow: &Workflow,
) -> Result<ClaimId, StoreError> {
    insert_spec_tx(tx, &record.spec)?;
    insert_workflow_tx(tx, workflow)?;
    let claim = Claim {
        id: record.claim.clone(),
        issue: record.issue.clone(),
        root: record.claim.clone(),
        parent: None,
        repo: RepoId::from(record.repo.clone()),
        target_branch: BranchName::from(record.target_branch.clone()),
        spec: SpecVersionRef {
            spec_id: record.spec.id.clone(),
            version: record.spec.version,
        },
        authorization_version: record.authorization.version,
        workflow: workflow.identity(),
        closure: None,
    };
    insert_claim_tx(tx, &claim)?;
    insert_authorization_tx(tx, &claim.id, &record.authorization)?;
    insert_budget_tx(tx, &record.budget)?;
    insert_notification_tx(
        tx,
        Some(&claim.id),
        NotificationKind::ClaimSubmitted,
        current_facts_seq(tx)?,
        current_unix_seconds(),
    )?;
    Ok(claim.id)
}

fn smoke_submission_matches_tx(
    tx: &Transaction<'_>,
    record: &SubmitRecord,
    workflow: &Workflow,
) -> Result<bool, StoreError> {
    let claim: Option<String> = tx
        .query_row(
            "SELECT json_object(
                    'issue_ref', issue_ref, 'repo', repo, 'target_branch', target_branch,
                    'spec_id', spec_id, 'spec_version', spec_version,
                    'authorization_version', authorization_version,
                    'workflow_identity', workflow_identity)
             FROM claims WHERE claim_id = ?1 AND root_claim_id = ?1 AND parent_claim_id IS NULL",
            [record.claim.as_ref()],
            |row| row.get(0),
        )
        .optional()?;
    let Some(claim) = claim else {
        return Ok(false);
    };
    let expected_workflow_id = identity_text(&workflow.identity())?;
    let claim: serde_json::Value = serde_json::from_str(&claim)?;
    let expected_claim = serde_json::json!({
        "issue_ref": record.issue,
        "repo": record.repo,
        "target_branch": record.target_branch,
        "spec_id": record.spec.id,
        "spec_version": record.spec.version,
        "authorization_version": record.authorization.version,
        "workflow_identity": expected_workflow_id,
    });
    if claim != expected_claim {
        return Ok(false);
    }

    let expected_spec_json = json(&record.spec)?;
    let expected_spec_digest = record.spec.content_digest().to_string();
    let stored_spec: Option<(String, String)> = tx
        .query_row(
            "SELECT content_json, content_digest FROM specs WHERE spec_id = ?1 AND version = ?2",
            params![record.spec.id.as_ref(), record.spec.version],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if stored_spec != Some((expected_spec_json, expected_spec_digest)) {
        return Ok(false);
    }

    let expected_authorization_json = json(&record.authorization)?;
    let expected_authorization_digest = record.authorization.content_digest().to_string();
    let stored_authorization: Option<(String, String)> = tx
        .query_row(
            "SELECT content_json, content_digest FROM authorization
             WHERE claim_id = ?1 AND version = ?2",
            params![record.claim.as_ref(), record.authorization.version],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if stored_authorization != Some((expected_authorization_json, expected_authorization_digest)) {
        return Ok(false);
    }

    let expected_limit = i64::try_from(record.budget.limit.0)
        .map_err(|_| StoreError::InvalidData("budget limit 超出 SQLite INTEGER 範圍".into()))?;
    let stored_budget: Option<(String, Option<String>, i64)> = tx
        .query_row(
            "SELECT scope, claim_id, limit_units FROM budgets WHERE budget_id = ?1",
            [record.budget.id.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    if stored_budget
        != Some((
            "claim".to_owned(),
            Some(record.claim.to_string()),
            expected_limit,
        ))
    {
        return Ok(false);
    }

    let expected_workflow_json = json(workflow)?;
    let stored_workflow: Option<String> = tx
        .query_row(
            "SELECT definition_json FROM workflows WHERE workflow_identity = ?1",
            [&expected_workflow_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(stored_workflow == Some(expected_workflow_json))
}

/// Insert one immutable authorization version.
pub fn insert_authorization(
    connection: &rusqlite::Connection,
    claim: &ClaimId,
    authorization: &Authorization,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        insert_authorization_tx(tx, claim, authorization)?;
        insert_notification_tx(
            tx,
            Some(claim),
            NotificationKind::NextStepChanged,
            current_facts_seq(tx)?,
            current_unix_seconds(),
        )
    })
}

/// Insert an authorization payload under the claim's asserted version number.
pub fn insert_authorization_version(
    connection: &rusqlite::Connection,
    claim: &ClaimId,
    version: u32,
    authorization: &Authorization,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        require_no_release_switch(tx)?;
        insert_authorization_version_tx(tx, claim, version, authorization)?;
        insert_notification_tx(
            tx,
            Some(claim),
            NotificationKind::NextStepChanged,
            current_facts_seq(tx)?,
            current_unix_seconds(),
        )
    })
}

pub(crate) fn insert_authorization_tx(
    tx: &Transaction<'_>,
    claim: &ClaimId,
    authorization: &Authorization,
) -> Result<(), StoreError> {
    insert_authorization_version_tx(tx, claim, authorization.version, authorization)
}

fn insert_authorization_version_tx(
    tx: &Transaction<'_>,
    claim: &ClaimId,
    version: u32,
    authorization: &Authorization,
) -> Result<(), StoreError> {
    authorization
        .validate()
        .map_err(|error| StoreError::InvalidData(error.to_string()))?;
    scheduling::require_restorable_expiry_tx(tx, claim, authorization)?;
    m5::require_measurement_authorization(tx, authorization)?;
    // §11.2 第 5a 點（D7）：有 spawn 列的子 claim 新版本不得比父授權重推結果寬。
    m5::require_spawned_child_authorization_within_tx(tx, claim, authorization)?;
    let seq = allocate_seq(tx)?;
    witness_bump(tx, "authorization", tx.execute(
        "INSERT INTO authorization(claim_id, version, content_json, content_digest, decision_id, created_seq) VALUES (?1, ?2, ?3, ?4, NULL, ?5)",
        params![claim.as_ref(), version, json(authorization)?, authorization.content_digest().to_string(), seq],
    )?)?;
    // §11.2 第 5a 點：父授權新版本同交易收窄未結案子 claim（version > 1 才可能有子 claim 已建立）。
    if version > 1 {
        m5::narrow_open_children_tx(tx, claim, authorization)?;
    }
    Ok(())
}

/// Insert a typed snapshot. Skill-list body digests use the full list digest, including invalid entries.
pub fn insert_snapshot(
    connection: &rusqlite::Connection,
    snapshot: &Snapshot,
) -> Result<(), StoreError> {
    immediate(connection, |tx| insert_snapshot_tx(tx, snapshot))
}

/// Insert an observational snapshot without moving the fact-sequence watermark.
///
/// Testkit fixtures use this while assembling historical rows, then advance the watermark once
/// all fixture facts have been inserted.
#[cfg(feature = "fixtures")]
pub fn insert_snapshot_without_sequence_advance(
    connection: &rusqlite::Connection,
    snapshot: &Snapshot,
) -> Result<(), StoreError> {
    immediate(connection, |tx| insert_snapshot_row_tx(tx, snapshot, false))
}

/// Advance the fact sequence to an externally observed watermark after fixture assembly.
#[cfg(feature = "fixtures")]
pub fn advance_sequence_to(
    connection: &rusqlite::Connection,
    observed: Seq,
) -> Result<(), StoreError> {
    immediate(connection, |tx| bump_sequence(tx, observed))
}

pub(crate) fn insert_snapshot_tx(
    tx: &Transaction<'_>,
    snapshot: &Snapshot,
) -> Result<(), StoreError> {
    insert_snapshot_row_tx(tx, snapshot, true)
}

fn insert_snapshot_row_tx(
    tx: &Transaction<'_>,
    snapshot: &Snapshot,
    advance_sequence: bool,
) -> Result<(), StoreError> {
    let (kind, freshness) = crate::facts::snapshot_tags(snapshot.kind);
    let body_digest = snapshot.body.body_digest();
    let observed = sqlite_seq(snapshot.observed_seq)?;
    if advance_sequence {
        bump_sequence(tx, snapshot.observed_seq)?;
    }
    witness_bump(tx, "snapshots", tx.execute(
        "INSERT INTO snapshots(snapshot_id, kind, observed_seq, freshness_class, body_json, body_digest) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![snapshot.id.as_ref(), kind, observed, freshness, json(&snapshot.body)?, body_digest.to_string()],
    )?)?;
    Ok(())
}

/// Insert a budget using its scope/owner pair as the relational authority.
pub fn insert_budget(connection: &rusqlite::Connection, budget: &Budget) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        if budget.scope == thala_domain::budget::BudgetScope::Api {
            require_no_release_switch(tx)?;
        }
        insert_budget_tx(tx, budget)
    })
}

pub(crate) fn insert_budget_tx(tx: &Transaction<'_>, budget: &Budget) -> Result<(), StoreError> {
    let (scope, claim, preparation, round, provider) = match (&budget.scope, &budget.owner) {
        (thala_domain::budget::BudgetScope::Preparation, BudgetOwner::Preparation(id)) => {
            ("preparation", None, Some(id.as_ref()), None, None)
        }
        (thala_domain::budget::BudgetScope::Claim, BudgetOwner::Claim(id)) => {
            ("claim", Some(id.as_ref()), None, None, None)
        }
        (thala_domain::budget::BudgetScope::Round, BudgetOwner::Round { claim, round }) => {
            ("round", Some(claim.as_ref()), None, Some(*round), None)
        }
        (thala_domain::budget::BudgetScope::Api, BudgetOwner::Api { provider }) => {
            ("api", None, None, None, Some(provider.as_str()))
        }
        _ => {
            return Err(StoreError::InvalidData(
                "budget scope 與 owner 不一致".into(),
            ))
        }
    };
    let unit_kind = match budget.scope {
        thala_domain::budget::BudgetScope::Api => "kilo_tokens",
        _ => "job_units",
    };
    witness_bump(tx, "budgets", tx.execute(
        "INSERT INTO budgets(budget_id, scope, claim_id, preparation_id, round_no, provider, limit_units, unit_kind) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![budget.id.as_ref(), scope, claim, preparation, round, provider, i64::try_from(budget.limit.0).map_err(|_| StoreError::InvalidData("budget limit 超出 SQLite INTEGER 範圍".into()))?, unit_kind],
    )?)?;
    Ok(())
}

/// Insert an immutable plan revision. Adoption is a separate one-time operation.
pub fn insert_plan(connection: &rusqlite::Connection, plan: &Plan) -> Result<(), StoreError> {
    immediate(connection, |tx| insert_plan_tx(tx, plan))
}

pub(crate) fn insert_plan_tx(tx: &Transaction<'_>, plan: &Plan) -> Result<(), StoreError> {
    let seq = allocate_seq(tx)?;
    let workflow = identity_text(&plan.workflow)?;
    let (content, digest) = canonical_json_with_digest(plan);
    witness_bump(tx, "plans", tx.execute(
        "INSERT INTO plans(plan_id, revision, claim_id, spec_version, workflow_identity, content_json, content_digest, adopted_decision_id, created_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, ?8)",
        params![plan.id.as_ref(), plan.revision, plan.claim.as_ref(), plan.spec_version, workflow, json_text(content)?, digest.to_string(), seq],
    )?)?;
    Ok(())
}

/// Insert one immutable gate revision; a replay is accepted only when its digest is identical.
pub fn insert_gate(
    connection: &rusqlite::Connection,
    record: &GateRecord,
) -> Result<(), StoreError> {
    insert_gate_in_repo(connection, None, record)
}

/// 在指定 repo 登記 gate。舊版同 repo 已寫入的 revision 仍受原本的不可變檢查。
pub fn insert_repo_gate(
    connection: &rusqlite::Connection,
    repo: &RepoId,
    record: &GateRecord,
) -> Result<(), StoreError> {
    insert_gate_in_repo(connection, Some(repo), record)
}

fn insert_gate_in_repo(
    connection: &rusqlite::Connection,
    repo: Option<&RepoId>,
    record: &GateRecord,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        record
            .gate
            .validate()
            .map_err(|error| StoreError::InvalidData(error.to_string()))?;
        let digest = Digest::of(&record.gate);
        if digest != record.content_digest {
            return Err(StoreError::InvalidData("gate content_digest 不一致".into()));
        }
        let id = record.gate.id.as_ref();
        if id.starts_with('/') {
            return Err(StoreError::InvalidData("gate 識別不可從斜線開始".into()));
        }
        let (key, legacy) = match repo {
            Some(repo) => {
                let key = gate_scope::prefix(repo) + id;
                let inherited = gate_scope::legacy_owner(tx)?.as_ref() == Some(repo);
                (key, inherited.then_some(id))
            }
            None => (id.to_owned(), None),
        };
        let existing: Option<String> = tx
            .query_row(
                "SELECT content_digest FROM gates WHERE gate_id IN (?1, ?3) AND revision = ?2",
                params![key, record.gate.revision.0, legacy],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(existing) = existing {
            if existing == record.content_digest.to_string() {
                return Ok(());
            }
            return Err(StoreError::InvalidData(format!(
                "gate {}@{} 已存在不同內容",
                record.gate.id, record.gate.revision.0
            )));
        }
        if repo.is_none()
            && tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM gates WHERE gate_id GLOB '/*')
                 OR (SELECT count(DISTINCT repo) > 1 FROM claims)",
                [],
                |row| row.get::<_, bool>(0),
            )?
        {
            return Err(StoreError::InvalidData("登記 gate 需要指定 repo".into()));
        }
        bump_sequence(tx, record.created_seq)?;
        witness_bump(tx, "gates", tx.execute(
            "INSERT INTO gates(gate_id, revision, how_to_execute, required_environment, evidence_surfaces_json, ship_required, implementation_paths_json, source_commit, content_digest, created_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![key, record.gate.revision.0, record.gate.how_to_execute, record.gate.required_environment, json(&record.gate.evidence_surfaces)?, i64::from(record.gate.ship_required), json(&record.gate.implementation_paths)?, record.source_commit.to_string(), record.content_digest.to_string(), sqlite_seq(record.created_seq)?],
        )?)?;
        insert_notification_tx(
            tx,
            None,
            NotificationKind::NextStepChanged,
            current_facts_seq(tx)?,
            current_unix_seconds(),
        )?;
        Ok(())
    })
}

/// Persist the worktree intent and its first `intended` event atomically.
pub fn insert_worktree_intent(
    connection: &rusqlite::Connection,
    intent: &WorktreeIntent,
) -> Result<Seq, StoreError> {
    immediate(connection, |tx| {
        let seq_value = allocate_seq(tx)?;
        let seq = Seq(u64::try_from(seq_value)
            .map_err(|_| StoreError::InvalidData("worktree seq 為負值".into()))?);
        WorktreeRecord {
            intent: intent.clone(),
            events: Vec::new(),
        }
        .apply(seq, WorktreeEvent::Intended)
        .map_err(|error| StoreError::InvalidData(error.to_string()))?;
        witness_bump(tx, "worktrees", tx.execute(
            "INSERT INTO worktrees(worktree_id, job_id, attempt, claim_id, path, branch, temp_ref, created_seq, deleted_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL)",
            params![intent.id.0, intent.job.job.as_ref(), intent.job.attempt, intent.claim.as_ref(), intent.path, intent.branch.as_ref().map(|branch| branch.as_ref()), intent.temp_ref, seq_value],
        )?)?;
        insert_worktree_event_tx(tx, &intent.id, &WorktreeEvent::Intended, seq_value)?;
        insert_notification_tx(
            tx,
            Some(&intent.claim),
            NotificationKind::NextStepChanged,
            current_facts_seq(tx)?,
            current_unix_seconds(),
        )?;
        Ok(seq)
    })
}

/// Append one validated worktree lifecycle event and mirror deletion into `worktrees.deleted_seq`.
pub fn append_worktree_event(
    connection: &rusqlite::Connection,
    worktree: &WorktreeId,
    event: &WorktreeEvent,
) -> Result<Seq, StoreError> {
    immediate(connection, |tx| {
        let claim: String = tx.query_row(
            "SELECT claim_id FROM worktrees WHERE worktree_id = ?1",
            [worktree.0.as_str()],
            |row| row.get(0),
        )?;
        let records = crate::facts::load_worktrees(tx, &ClaimId::from(claim.clone()))?;
        let record = records
            .iter()
            .find(|record| record.intent.id == *worktree)
            .ok_or_else(|| StoreError::InvalidData(format!("worktree 未登記：{}", worktree.0)))?;
        let seq_value = allocate_seq(tx)?;
        let seq = Seq(u64::try_from(seq_value)
            .map_err(|_| StoreError::InvalidData("worktree seq 為負值".into()))?);
        record
            .apply(seq, event.clone())
            .map_err(|error| StoreError::InvalidData(error.to_string()))?;
        insert_worktree_event_tx(tx, worktree, event, seq_value)?;
        if matches!(event, WorktreeEvent::Deleted) {
            tx.execute("UPDATE worktrees SET deleted_seq = ?1 WHERE worktree_id = ?2 AND deleted_seq IS NULL", params![seq_value, worktree.0])?;
        }
        insert_notification_tx(
            tx,
            Some(&ClaimId::from(claim)),
            NotificationKind::NextStepChanged,
            current_facts_seq(tx)?,
            current_unix_seconds(),
        )?;
        Ok(seq)
    })
}

/// Recheck live cleanup facts and append Deleted in one immediate transaction. A stale daemon
/// precheck cannot delete a worktree after a concurrent dispatch starts using its output.
pub fn append_worktree_deleted_if_deletable(
    connection: &rusqlite::Connection,
    worktree: &WorktreeId,
    now_unix: u64,
) -> Result<WorktreeOutcome, StoreError> {
    immediate(connection, |tx| {
        let claim = ClaimId::from(tx.query_row(
            "SELECT claim_id FROM worktrees WHERE worktree_id = ?1",
            [worktree.0.as_str()],
            |row| row.get::<_, String>(0),
        )?);
        let runtime = crate::facts::load_runtime_instance(tx)?.ok_or_else(|| {
            StoreError::InvalidData("worktree Deleted 缺少 daemon runtime instance".into())
        })?;
        let facts = crate::facts::load_claim_facts_with_runtime_in_transaction(
            tx,
            &claim,
            &runtime.runtime_instance_id,
            now_unix,
        )?;
        let record = facts
            .worktrees
            .iter()
            .find(|record| record.intent.id == *worktree)
            .ok_or_else(|| StoreError::InvalidData(format!("worktree 未登記：{}", worktree.0)))?;
        let condition = thala_domain::worktree::worktree_condition_with_exit(&facts, record);
        let outcome = thala_domain::worktree::worktree_cleanup(record, &condition);
        pause_worktree_deleted_after_check_for_test(worktree, tx)?;
        if matches!(outcome, WorktreeOutcome::Delete) {
            let seq_value = allocate_seq(tx)?;
            let seq = Seq(u64::try_from(seq_value)
                .map_err(|_| StoreError::InvalidData("worktree seq 為負值".into()))?);
            record
                .apply(seq, WorktreeEvent::Deleted)
                .map_err(|error| StoreError::InvalidData(error.to_string()))?;
            insert_worktree_event_tx(tx, worktree, &WorktreeEvent::Deleted, seq_value)?;
            let changed = tx.execute(
                "UPDATE worktrees SET deleted_seq = ?1 WHERE worktree_id = ?2 AND deleted_seq IS NULL",
                params![seq_value, worktree.0],
            )?;
            if changed != 1 {
                return Err(StoreError::InvalidData(format!(
                    "worktree Deleted 狀態競態：{}",
                    worktree.0
                )));
            }
            record_deleted_write_for_test(worktree);
            insert_notification_tx(
                tx,
                Some(&claim),
                NotificationKind::NextStepChanged,
                current_facts_seq(tx)?,
                current_unix_seconds(),
            )?;
        }
        Ok(outcome)
    })
}

/// Arm a one-shot pause after the cleanup recheck and before the Deleted write.
/// This is available only in debug builds so production behavior is unaffected.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn arm_worktree_deleted_pause_for_test(
    worktree: WorktreeId,
    marker: std::path::PathBuf,
    release: std::path::PathBuf,
) -> Result<(), String> {
    let pause = WORKTREE_DELETED_TEST_PAUSE.get_or_init(|| std::sync::Mutex::new(None));
    let mut pause = pause
        .lock()
        .map_err(|_| "worktree Deleted test pause lock poisoned".to_owned())?;
    if pause.is_some() {
        return Err("worktree Deleted test pause already armed".into());
    }
    *pause = Some((worktree.0, marker, release));
    Ok(())
}

/// Clear the one-shot pause if it is still armed for `worktree`; returns whether it was cleared.
/// Test isolation: a hook that was armed but never consumed must not leak into later tests.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn disarm_worktree_deleted_pause_for_test(worktree: &WorktreeId) -> bool {
    let pause = WORKTREE_DELETED_TEST_PAUSE.get_or_init(|| std::sync::Mutex::new(None));
    let mut pause = pause
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if pause
        .as_ref()
        .is_some_and(|(worktree_id, _, _)| worktree_id == &worktree.0)
    {
        *pause = None;
        true
    } else {
        false
    }
}

#[cfg(debug_assertions)]
fn pause_worktree_deleted_after_check_for_test(
    worktree: &WorktreeId,
    tx: &Transaction<'_>,
) -> Result<(), StoreError> {
    let pause = WORKTREE_DELETED_TEST_PAUSE.get_or_init(|| std::sync::Mutex::new(None));
    let armed = {
        let mut pause = pause
            .lock()
            .map_err(|_| StoreError::InvalidData("worktree Deleted test pause poisoned".into()))?;
        if pause
            .as_ref()
            .is_some_and(|(worktree_id, _, _)| worktree_id == &worktree.0)
        {
            pause.take()
        } else {
            None
        }
    };
    let Some((_, marker, release)) = armed else {
        return Ok(());
    };
    *WORKTREE_DELETED_TEST_OBSERVATION
        .lock()
        .map_err(|_| StoreError::InvalidData("worktree Deleted observation poisoned".into()))? =
        Some((
            worktree.0.clone(),
            WorktreeDeletedTrace {
                in_transaction_at_pause: !tx.is_autocommit(),
                at_pause: thread_tx_trace_for_test(),
                at_deleted_write: None,
            },
        ));
    std::fs::write(&marker, b"paused")
        .map_err(|error| StoreError::InvalidData(format!("test pause marker: {error}")))?;
    let deadline = Instant::now() + Duration::from_secs(30);
    while !release.is_file() {
        if Instant::now() >= deadline {
            return Err(StoreError::InvalidData(
                "timed out waiting for worktree Deleted test pause release".into(),
            ));
        }
        thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

#[cfg(not(debug_assertions))]
fn pause_worktree_deleted_after_check_for_test(
    _worktree: &WorktreeId,
    _tx: &Transaction<'_>,
) -> Result<(), StoreError> {
    Ok(())
}

/// Classify a directory against this claim's registered worktrees and record the doctor hint for
/// an unregistered directory without creating a worktree row.
pub fn classify_worktree_directory(
    connection: &rusqlite::Connection,
    claim: &ClaimId,
    path: &str,
    exists: bool,
) -> Result<Result<WorktreeEvent, WorktreeOutcome>, StoreError> {
    immediate(connection, |tx| {
        let records = crate::facts::load_worktrees(tx, claim)?;
        let outcome = classify_directory(path, exists, &records);
        if matches!(
            &outcome,
            Err(WorktreeOutcome::Keep { reasons })
                if reasons.contains(&WorktreeReason::NotRegistered)
        ) {
            let cursor = current_facts_seq(tx)?;
            insert_notification_tx(
                tx,
                Some(claim),
                NotificationKind::WorktreeNotRegistered,
                cursor,
                current_unix_seconds(),
            )?;
        }
        Ok(outcome)
    })
}

fn insert_worktree_event_tx(
    tx: &Transaction<'_>,
    worktree: &WorktreeId,
    event: &WorktreeEvent,
    seq: i64,
) -> Result<(), StoreError> {
    let (kind, detail) = match event {
        WorktreeEvent::Intended => ("intended", serde_json::json!({})),
        WorktreeEvent::Created => ("created", serde_json::json!({})),
        WorktreeEvent::Deleted => ("deleted", serde_json::json!({})),
        WorktreeEvent::CleanupFailed { reason } => {
            ("cleanup_failed", serde_json::json!({"reason": reason}))
        }
    };
    witness_bump(tx, "worktree_events", tx.execute(
        "INSERT INTO worktree_events(worktree_id, seq, kind, detail_json) VALUES (?1, ?2, ?3, ?4)",
        params![worktree.0, seq, kind, json(&detail)?],
    )?)?;
    Ok(())
}

/// Adopt a plan revision once; the decision is immutable and the trigger prevents a second adoption.
pub fn adopt_plan(
    connection: &rusqlite::Connection,
    plan_id: &thala_domain::ids::PlanId,
    revision: u32,
    decision: &DecisionId,
    on_target: &dyn Fn(&CommitId) -> bool,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        adopt_plan_tx(tx, plan_id, revision, decision, on_target)
    })
}

/// R44: validate before creating the immutable decision, then adopt in the same
/// transaction. Replays compare the complete binding and never allocate another seq.
pub fn adopt_plan_with_review(
    connection: &rusqlite::Connection,
    plan: &Plan,
    decision_id: &DecisionId,
    review: Option<&EvidenceId>,
    authorization_version: u32,
    on_target: &dyn Fn(&CommitId) -> bool,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        let kind = DecisionKind::PlanAdopted {
            plan: plan.id.clone(),
            revision: plan.revision,
            plan_review: review.cloned(),
        };
        let (claim, content, adopted): (String, String, Option<String>) = tx.query_row(
            "SELECT claim_id, content_json, adopted_decision_id FROM plans WHERE plan_id = ?1 AND revision = ?2",
            params![plan.id.as_ref(), plan.revision], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        if claim != plan.claim.as_ref() || serde_json::from_str::<Plan>(&content)? != *plan {
            return Err(StoreError::InvalidData(
                "planner plan id/revision 已存在但內容不一致".into(),
            ));
        }
        let existing: Option<(Option<String>, String)> = tx
            .query_row(
                "SELECT claim_id, content_json FROM decisions WHERE decision_id = ?1",
                [decision_id.as_ref()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((claim, content)) = &existing {
            if claim.as_deref() != Some(plan.claim.as_ref())
                || serde_json::from_str::<DecisionKind>(content)? != kind
            {
                return Err(StoreError::InvalidData(
                    "planner adoption decision id 已存在但內容不一致".into(),
                ));
            }
        }
        if let Some(adopted) = adopted {
            return if adopted == decision_id.as_ref() && existing.is_some() {
                Ok(())
            } else {
                Err(StoreError::InvalidData(
                    "planner plan revision 已由另一個 decision 採納".into(),
                ))
            };
        }
        let latest: u32 = tx.query_row(
            "SELECT max(version) FROM authorization WHERE claim_id = ?1",
            [plan.claim.as_ref()],
            |row| row.get(0),
        )?;
        if latest != authorization_version {
            return Err(StoreError::InvalidData(
                "plan 收取後授權已變更，需重新判斷".into(),
            ));
        }
        validate_plan_for_adoption_tx(tx, plan, review, on_target)?;
        if existing.is_none() {
            let decision = Decision {
                id: decision_id.clone(),
                claim: Some(plan.claim.clone()),
                kind,
                seq: Seq(allocate_seq(tx)? as u64),
            };
            insert_decision_tx(tx, &decision)?;
            insert_notification_tx(
                tx,
                decision.claim.as_ref(),
                NotificationKind::DecisionRecorded,
                current_facts_seq(tx)?,
                current_unix_seconds(),
            )?;
        }
        adopt_plan_tx(tx, &plan.id, plan.revision, decision_id, on_target)
    })
}

fn adopt_plan_tx(
    tx: &Transaction<'_>,
    plan_id: &thala_domain::ids::PlanId,
    revision: u32,
    decision: &DecisionId,
    on_target: &dyn Fn(&CommitId) -> bool,
) -> Result<(), StoreError> {
    let target: Option<(String, String)> = tx
            .query_row(
                "SELECT claim_id, content_json FROM plans WHERE plan_id = ?1 AND revision = ?2 AND adopted_decision_id IS NULL",
                params![plan_id.as_ref(), revision],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
    let Some((claim_id, target_json)) = target else {
        return Err(StoreError::InvalidData(
            "plan revision 不存在或已採信".into(),
        ));
    };
    let plan: Plan = serde_json::from_str(&target_json)?;
    let decision_json: String = tx
            .query_row(
                "SELECT content_json FROM decisions WHERE decision_id = ?1 AND claim_id = ?2 AND kind = 'plan_adopted'",
                params![decision.as_ref(), claim_id],
                |row| row.get(0),
            )
            .map_err(|_| StoreError::InvalidData("plan adoption decision 不存在".into()))?;
    let decision_kind: DecisionKind = serde_json::from_str(&decision_json)?;
    let review_id = match decision_kind {
        DecisionKind::PlanAdopted {
            plan: decision_plan,
            revision: decision_revision,
            plan_review,
        } if decision_plan == *plan_id && decision_revision == revision => plan_review,
        _ => {
            return Err(StoreError::InvalidData(
                "plan adoption decision 與 revision 不一致".into(),
            ))
        }
    };
    validate_plan_for_adoption_tx(tx, &plan, review_id.as_ref(), on_target)?;
    let previous_json: Option<String> = tx
            .query_row(
                "SELECT content_json FROM plans WHERE claim_id = ?1 AND adopted_decision_id IS NOT NULL ORDER BY revision DESC LIMIT 1",
                [&claim_id],
                |row| row.get(0),
            )
            .optional()?;
    let changed = tx.execute(
            "UPDATE plans SET adopted_decision_id = ?1 WHERE plan_id = ?2 AND revision = ?3 AND adopted_decision_id IS NULL",
            params![decision.as_ref(), plan_id.as_ref(), revision],
        )?;
    if changed != 1 {
        return Err(StoreError::InvalidData(
            "plan revision 不存在或已採信".into(),
        ));
    }
    if let Some(previous_json) = previous_json {
        let previous: Plan = serde_json::from_str(&previous_json)?;
        let target: Plan = serde_json::from_str(&target_json)?;
        invalidate_changed_gate_jobs_tx(tx, &claim_id, &previous, &target)?;
    }
    adopt_plan_spec_tx(tx, &plan)?;
    insert_notification_tx(
        tx,
        Some(&ClaimId::from(claim_id)),
        NotificationKind::NextStepChanged,
        current_facts_seq(tx)?,
        current_unix_seconds(),
    )?;
    Ok(())
}

/// 修訂後的 spec 隨第一個以它為準的 plan 一起採納，claim 從此以新版驗收。
fn adopt_plan_spec_tx(tx: &Transaction<'_>, plan: &Plan) -> Result<(), StoreError> {
    let changed = tx.execute(
        "UPDATE claims SET spec_version = ?1 WHERE claim_id = ?2 AND spec_version < ?1",
        params![plan.spec_version, plan.claim.as_ref()],
    )?;
    if changed == 0 {
        return Ok(());
    }
    // 還在跑的 builder 與 reviewer 依舊版派出，結果只留作歷史。
    tx.execute(
        "UPDATE jobs SET is_current = 0 WHERE claim_id = ?1 AND persona <> 'planner' AND state = 'launched' AND is_current = 1",
        [plan.claim.as_ref()],
    )?;
    let (spec_id, content): (String, String) = tx.query_row(
        "SELECT s.spec_id, s.content_json FROM claims c
         JOIN specs s ON s.spec_id = c.spec_id AND s.version = c.spec_version
         WHERE c.claim_id = ?1",
        [plan.claim.as_ref()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let spec: Spec = serde_json::from_str(&content)?;
    let decision = Decision {
        id: DecisionId::from(format!(
            "core-spec-{}",
            &Digest::of(&(&plan.claim, &spec_id, plan.spec_version)).to_string()[..16]
        )),
        claim: Some(plan.claim.clone()),
        kind: DecisionKind::SpecAdopted {
            spec: thala_domain::ids::SpecVersionRef {
                spec_id: spec.id,
                version: spec.version,
            },
            derived_from: spec.derived_from,
        },
        seq: Seq(allocate_seq(tx)? as u64),
    };
    insert_decision_tx(tx, &decision)
}

fn validate_plan_for_adoption_tx(
    tx: &Transaction<'_>,
    plan: &Plan,
    review_id: Option<&EvidenceId>,
    on_target: &dyn Fn(&CommitId) -> bool,
) -> Result<(), StoreError> {
    let (spec_json, workflow_json, auth_json, previous_json): (String, String, String, Option<String>) = tx.query_row(
        "SELECT s.content_json, w.definition_json, a.content_json,
                (SELECT p.content_json FROM plans p WHERE p.claim_id = c.claim_id AND p.adopted_decision_id IS NOT NULL ORDER BY p.revision DESC LIMIT 1)
         FROM claims c JOIN specs s ON s.spec_id = c.spec_id AND s.version = ?2
         JOIN workflows w ON w.workflow_identity = ?3
         JOIN authorization a ON a.claim_id = c.claim_id AND a.version = (SELECT max(version) FROM authorization WHERE claim_id = c.claim_id)
         WHERE c.claim_id = ?1",
        params![plan.claim.as_ref(), plan.spec_version, identity_text(&plan.workflow)?],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    let spec: Spec = serde_json::from_str(&spec_json)?;
    let workflow: Workflow = serde_json::from_str(&workflow_json)?;
    let authorization: Authorization = serde_json::from_str(&auth_json)?;
    let previous = previous_json
        .as_deref()
        .map(serde_json::from_str::<Plan>)
        .transpose()?;
    match validate_plan(plan, &spec, &workflow) {
        PlanValidation::Valid | PlanValidation::ValidLowConfidence { .. } => {}
        PlanValidation::Invalid(errors) => {
            return Err(StoreError::InvalidData(format!("plan 無效：{errors:?}")))
        }
    }
    let repo = gate_scope::claim_repo(tx, &plan.claim)?;
    let (gates, sources) = crate::facts::load_plan_gates(tx, &repo)?;
    let skill_digest: Option<String> = tx
        .query_row(
            "SELECT s.body_digest FROM snapshots s
         WHERE s.kind = 'skill_list' AND NOT EXISTS (
           SELECT 1 FROM isolated_snapshots i WHERE i.snapshot_id = s.snapshot_id
         )
         ORDER BY s.observed_seq DESC, s.snapshot_id LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let skill_digest = skill_digest
        .ok_or_else(|| StoreError::InvalidData("plan adoption 缺少 skill_list snapshot".into()))?;
    let skill_digest: Digest = crate::facts::decode_quoted(&skill_digest)?;
    let skills = crate::facts::load_skill_list_by_digest(tx, &skill_digest)?.ok_or_else(|| {
        StoreError::InvalidData("plan adoption skill_list snapshot 不存在".into())
    })?;
    validate_plan_against_gates(
        plan,
        previous.as_ref(),
        &gates,
        &sources,
        on_target,
        &skills,
        &spec,
        &workflow,
    )
    .map_err(|errors| StoreError::InvalidData(format!("plan 與 gates 不符：{errors:?}")))?;
    let review = review_id
        .map(|id| crate::facts::load_evidence_by_id(tx, &plan.claim, id))
        .transpose()?
        .flatten();
    if review_id.is_some() && review.is_none() {
        return Err(StoreError::InvalidData(
            "plan review evidence 不存在".into(),
        ));
    }
    validate_plan_review(plan, &authorization, review.as_ref())
        .map_err(|error| StoreError::InvalidData(format!("plan review 不符：{error:?}")))?;
    Ok(())
}

fn invalidate_changed_gate_jobs_tx(
    tx: &Transaction<'_>,
    claim_id: &str,
    previous: &Plan,
    target: &Plan,
) -> Result<(), StoreError> {
    let previous_pins = previous
        .gate_pins
        .iter()
        .map(|pin| (pin.gate.clone(), pin.revision))
        .collect::<BTreeMap<_, _>>();
    let target_pins = target
        .gate_pins
        .iter()
        .map(|pin| (pin.gate.clone(), pin.revision))
        .collect::<BTreeMap<_, _>>();
    let changed_gates = previous_pins
        .keys()
        .chain(target_pins.keys())
        .filter(|gate| previous_pins.get(*gate) != target_pins.get(*gate))
        .cloned()
        .collect::<BTreeSet<_>>();

    for stage in previous.stages.iter().filter(|stage| {
        stage.outputs.iter().any(|output| {
            matches!(output, thala_domain::plan::StageOutput::Evidence { gate } if changed_gates.contains(gate))
        })
    }) {
        tx.execute(
            "UPDATE jobs SET is_current = 0 WHERE claim_id = ?1 AND stage_id = ?2 AND state = 'launched' AND is_current = 1",
            params![claim_id, stage.id.as_ref()],
        )?;
    }
    Ok(())
}

/// Insert a candidate identity. Acceptance is recorded in the same row at insertion when present.
pub fn insert_candidate(
    connection: &rusqlite::Connection,
    candidate: &Candidate,
) -> Result<(), StoreError> {
    immediate(connection, |tx| insert_candidate_tx(tx, candidate))
}

/// Insert a candidate with an optional changed-path observation from the git adapter.
pub fn insert_candidate_with_touched_paths(
    connection: &rusqlite::Connection,
    candidate: &Candidate,
    touched_paths: Option<&BTreeSet<String>>,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        insert_candidate_with_touched_paths_tx(tx, candidate, touched_paths)
    })
}

pub(crate) fn insert_candidate_tx(
    tx: &Transaction<'_>,
    candidate: &Candidate,
) -> Result<(), StoreError> {
    insert_candidate_with_touched_paths_tx(tx, candidate, None)
}

pub(crate) fn insert_candidate_with_touched_paths_tx(
    tx: &Transaction<'_>,
    candidate: &Candidate,
    touched_paths: Option<&BTreeSet<String>>,
) -> Result<(), StoreError> {
    let (kind, tree, base, work_diff, content_hash, artifact_type) = match &candidate.identity {
        CandidateIdentity::Git {
            tree,
            base,
            work_diff,
        } => (
            "git",
            Some(tree.to_string()),
            Some(base.to_string()),
            Some(work_diff.to_string()),
            None,
            None,
        ),
        CandidateIdentity::Blob {
            content_hash,
            artifact_type,
        } => (
            "blob",
            None,
            None,
            None,
            Some(content_hash.to_string()),
            Some(artifact_type.as_str()),
        ),
    };
    let (accepted_seq, accepted_job, accepted_attempt, accepted_operation, acceptance_json) =
        match &candidate.accepted {
            Some(accepted) => (
                Some(sqlite_seq(accepted.seq)?),
                accepted.by_job.as_ref().map(|job| job.job.as_ref()),
                accepted.by_job.as_ref().map(|job| job.attempt),
                accepted.by_operation.as_ref().map(OperationId::as_ref),
                Some(json(accepted)?),
            ),
            None => (None, None, None, None, None),
        };
    let created = allocate_seq(tx)?;
    if let Some(seq) = accepted_seq {
        bump_sequence(tx, Seq(seq as u64))?;
    }
    witness_bump(tx, "candidates", tx.execute(
        "INSERT INTO candidates(candidate_id, claim_id, kind, tree_id, base_commit, work_diff_id, content_hash, artifact_type, spec_version, lineage_json, created_seq, accepted_seq, accepted_job_id, accepted_attempt, accepted_operation_id, acceptance_json, touched_paths_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        params![candidate.id.as_ref(), candidate.claim.as_ref(), kind, tree, base, work_diff, content_hash, artifact_type, candidate.spec_version, json(&candidate.lineage)?, created, accepted_seq, accepted_job, accepted_attempt, accepted_operation, acceptance_json, touched_paths.map(json).transpose()?],
    )?)?;
    let edges = match &candidate.lineage.origin {
        CandidateOrigin::Resync { from, .. } => vec![(from.clone(), "resync")],
        CandidateOrigin::ConflictResolution { from, .. } => {
            vec![(from.clone(), "conflict_resolution")]
        }
        CandidateOrigin::Archive { from } => vec![(from.clone(), "archive")],
        CandidateOrigin::ChildOutput(child) => {
            // The child claim's terminal candidate is its latest accepted candidate, matching
            // `load_children`; a ChildOutput without that authority is malformed, not edge-free.
            let parent: String = tx.query_row(
                "SELECT candidate_id FROM candidates WHERE claim_id = ?1 AND accepted_seq IS NOT NULL ORDER BY accepted_seq DESC, candidate_id LIMIT 1",
                [child.as_ref()], |row| row.get(0),
            ).optional()?.ok_or_else(|| {
                StoreError::InvalidData(format!("ChildOutput claim {child} 沒有 terminal candidate"))
            })?;
            vec![(CandidateId::from(parent), "child_output")]
        }
        CandidateOrigin::JobOutput(job) => {
            let parent: Option<String> = tx.query_row(
                "SELECT json_extract(input_manifest_json, '$.candidate_input') FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                params![job.job.as_ref(), job.attempt], |row| row.get(0),
            ).optional()?.flatten();
            let mut edges = parent
                .map(CandidateId::from)
                .filter(|parent| parent != &candidate.id)
                .map(|parent| (parent, "chain_input"))
                .into_iter()
                .collect::<Vec<_>>();
            edges.extend(child_input_edges_tx(tx, job, &candidate.claim)?);
            edges
        }
        CandidateOrigin::Imported => Vec::new(),
    };
    for (parent, kind) in edges {
        witness_bump(tx, "candidate_edges", tx.execute(
            "INSERT INTO candidate_edges(parent_candidate_id, child_candidate_id, kind) VALUES (?1, ?2, ?3)",
            params![parent.as_ref(), candidate.id.as_ref(), kind],
        )?)?;
    }
    Ok(())
}

/// r7c（m5-owner-64，§11.2 第 9 點 (a)）：integrator job 的 `child_inputs` 每值一條 `child_output` 邊。
/// 只驗靜態事實——candidate 存在、屬於有 spawn 列的 `<parent>+<name>`、已採信；不沿用 legacy 的
/// 「子 claim 最新已採信者」規則（子 claim 之後有更新的 candidate 時 harvest 仍要成功，F-CHD33）。
fn child_input_edges_tx(
    tx: &Transaction<'_>,
    job: &JobRef,
    parent: &ClaimId,
) -> Result<Vec<(CandidateId, &'static str)>, StoreError> {
    let mut statement = tx.prepare(
        "SELECT input.key, input.value FROM jobs j, json_each(j.input_manifest_json, '$.child_inputs') input
         WHERE j.job_id = ?1 AND j.attempt = ?2 ORDER BY input.key",
    )?;
    let inputs = statement
        .query_map(params![job.job.as_ref(), job.attempt], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut edges = Vec::with_capacity(inputs.len());
    for (name, child_candidate) in inputs {
        let valid = tx
            .query_row(
                "SELECT 1 FROM candidates c JOIN child_claim_spawns s ON s.child_claim_id = c.claim_id
                 WHERE c.candidate_id = ?1 AND s.parent_claim_id = ?2 AND s.child_name = ?3
                   AND c.accepted_seq IS NOT NULL",
                params![child_candidate, parent.as_ref(), name],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if !valid {
            return Err(StoreError::InvalidData(format!(
                "child_inputs {name}={child_candidate} 不是 {parent}+{name}（有 spawn 列）已採信的 candidate"
            )));
        }
        edges.push((CandidateId::from(child_candidate), "child_output"));
    }
    Ok(edges)
}

/// Accept one previously unaccepted candidate. The trigger enforces the one-time transition.
pub fn accept_candidate(
    connection: &rusqlite::Connection,
    candidate: &CandidateId,
    acceptance: &thala_domain::candidate::AcceptanceRecord,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        accept_candidate_tx(tx, candidate, acceptance)
    })
}

pub(crate) fn accept_candidate_tx(
    tx: &Transaction<'_>,
    candidate: &CandidateId,
    acceptance: &thala_domain::candidate::AcceptanceRecord,
) -> Result<(), StoreError> {
    let changed = tx.execute(
        "UPDATE candidates SET accepted_seq = ?1, accepted_job_id = ?2, accepted_attempt = ?3, accepted_operation_id = ?4, acceptance_json = ?5 WHERE candidate_id = ?6 AND accepted_seq IS NULL",
        params![sqlite_seq(acceptance.seq)?, acceptance.by_job.as_ref().map(|job| job.job.as_ref()), acceptance.by_job.as_ref().map(|job| job.attempt), acceptance.by_operation.as_ref().map(OperationId::as_ref), json(acceptance)?, candidate.as_ref()],
    )?;
    if changed != 1 {
        return Err(StoreError::InvalidData(format!(
            "candidate 不存在或已接受：{candidate}"
        )));
    }
    bump_sequence(tx, acceptance.seq)
}

/// Register the canonical ref created by a successful `create_candidate_ref` operation.
pub fn insert_candidate_ref(
    connection: &rusqlite::Connection,
    record: &CandidateRefRecord,
) -> Result<(), StoreError> {
    immediate(connection, |tx| insert_candidate_ref_tx(tx, record))
}

fn insert_candidate_ref_tx(
    tx: &Transaction<'_>,
    record: &CandidateRefRecord,
) -> Result<(), StoreError> {
    if record.ref_name
        != format!(
            "refs/thala/candidates/{}/{}",
            record.claim, record.candidate
        )
    {
        return Err(StoreError::InvalidData(
            "candidate ref 名稱非 canonical 路徑".into(),
        ));
    }
    let (operation_kind, operation_candidate, child_candidate): (
        String,
        Option<String>,
        Option<String>,
    ) = tx.query_row(
        "SELECT kind, candidate_id, child_candidate_id
         FROM git_operations WHERE operation_id = ?1 AND claim_id = ?2",
        params![record.created_by.as_ref(), record.claim.as_ref()],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let (expected_result_kind, expected_result_id, result_kind, result_candidate): (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    ) = tx.query_row(
        "SELECT expected_result_kind, expected_result_id, result_kind, result_candidate_id
         FROM git_operations WHERE operation_id = ?1 AND claim_id = ?2",
        params![record.created_by.as_ref(), record.claim.as_ref()],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    let identity_matches = match operation_kind.as_str() {
        "create_candidate_ref" => {
            require_successful_operation_tx(
                tx,
                &record.created_by,
                "create_candidate_ref",
                &record.claim,
            )?;
            operation_candidate.as_deref() == Some(record.candidate.as_ref())
        }
        "resync" => {
            result_kind.as_deref() == Some("succeeded")
                && child_candidate.as_deref() == Some(record.candidate.as_ref())
                && result_candidate.as_deref() == Some(record.candidate.as_ref())
        }
        _ => false,
    };
    if !identity_matches {
        return Err(StoreError::InvalidData(
            "git operation candidate 與 CandidateRefRecord 不一致".into(),
        ));
    }
    if expected_result_kind.as_deref() != Some("result_tree") {
        return Err(StoreError::InvalidData(
            "create_candidate_ref operation 必須宣告 result tree".into(),
        ));
    }
    let candidate_tree: Option<String> = tx.query_row(
        "SELECT tree_id FROM candidates WHERE candidate_id = ?1 AND claim_id = ?2",
        params![record.candidate.as_ref(), record.claim.as_ref()],
        |row| row.get(0),
    )?;
    if candidate_tree
        .as_deref()
        .is_some_and(|tree| Some(tree) != expected_result_id.as_deref())
    {
        return Err(StoreError::InvalidData(
            "create_candidate_ref result tree 與 candidate identity 不一致".into(),
        ));
    }
    if record.recycled_by.is_some() {
        return Err(StoreError::InvalidData(
            "新 candidate ref 不可預先帶 recycled_by".into(),
        ));
    }
    let existing: Option<(String, String, Option<String>, Option<i64>)> = tx
        .query_row(
            "SELECT candidate_id, created_by, recycled_by, retain_until_unix
             FROM candidate_refs WHERE ref_name = ?1 AND claim_id = ?2",
            params![record.ref_name, record.claim.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;
    if let Some((candidate, created_by, recycled_by, retain_until_unix)) = existing {
        if candidate == record.candidate.as_ref()
            && created_by == record.created_by.as_ref()
            && recycled_by.as_deref() == record.recycled_by.as_ref().map(OperationId::as_ref)
            && retain_until_unix == record.retain_until_unix
        {
            return Ok(());
        }
        return Err(StoreError::InvalidData(
            "candidate ref 已存在但其建立身分不一致".into(),
        ));
    }
    witness_bump(tx, "candidate_refs", tx.execute(
        "INSERT INTO candidate_refs(ref_name, claim_id, candidate_id, created_by, recycled_by, retain_until_unix) VALUES (?1, ?2, ?3, ?4, NULL, ?5)",
        params![record.ref_name, record.claim.as_ref(), record.candidate.as_ref(), record.created_by.as_ref(), record.retain_until_unix],
    )?)?;
    Ok(())
}

/// Return true when a successful CreateCandidateRef is confirming a ref that
/// was already atomically created by a valid operation for the same candidate.
/// The original creator and retention are immutable; this only acknowledges
/// the second operation's successful git effect.
struct CandidateRefCreatorRow {
    kind: String,
    candidate: Option<String>,
    child_candidate: Option<String>,
    result: Option<String>,
    result_candidate: Option<String>,
    result_tree: Option<String>,
    result_commit: Option<String>,
    expected_source: Option<String>,
    expected_tree: Option<String>,
}

fn candidate_ref_already_registered_for_operation_tx(
    tx: &Transaction<'_>,
    operation: &OperationId,
    claim: &ClaimId,
    candidate: &CandidateId,
) -> Result<bool, StoreError> {
    let ref_name = format!("refs/thala/candidates/{claim}/{candidate}");
    let existing: Option<(String, String, Option<String>)> = tx
        .query_row(
            "SELECT candidate_id, created_by, recycled_by FROM candidate_refs
             WHERE ref_name = ?1 AND claim_id = ?2",
            params![ref_name, claim.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((existing_candidate, creator_id, recycled_by)) = existing else {
        return Ok(false);
    };
    if existing_candidate != candidate.as_ref() || recycled_by.is_some() {
        return Err(StoreError::InvalidData(
            "candidate ref 已存在但其建立身分不一致".into(),
        ));
    }

    let (new_source, new_tree): (Option<String>, Option<String>) = tx.query_row(
        "SELECT expected_source_commit, expected_result_id FROM git_operations
         WHERE operation_id = ?1 AND claim_id = ?2 AND kind = 'create_candidate_ref'
           AND candidate_id = ?3 AND result_kind = 'succeeded' AND expected_result_kind = 'result_tree'",
        params![operation.as_ref(), claim.as_ref(), candidate.as_ref()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let candidate_tree: Option<String> = tx.query_row(
        "SELECT tree_id FROM candidates WHERE candidate_id = ?1 AND claim_id = ?2",
        params![candidate.as_ref(), claim.as_ref()],
        |row| row.get(0),
    )?;
    if new_tree.as_deref().is_none()
        || new_tree != candidate_tree
        || new_source.as_deref().is_none()
    {
        return Err(StoreError::InvalidData(
            "CreateCandidateRef intent 與 candidate identity 不一致".into(),
        ));
    }

    let creator: CandidateRefCreatorRow = tx.query_row(
        "SELECT kind, candidate_id, child_candidate_id, result_kind, result_candidate_id,
                result_tree, receipt_commit, expected_source_commit, expected_result_id
         FROM git_operations WHERE operation_id = ?1 AND claim_id = ?2",
        params![creator_id, claim.as_ref()],
        |row| {
            Ok(CandidateRefCreatorRow {
                kind: row.get(0)?,
                candidate: row.get(1)?,
                child_candidate: row.get(2)?,
                result: row.get(3)?,
                result_candidate: row.get(4)?,
                result_tree: row.get(5)?,
                result_commit: row.get(6)?,
                expected_source: row.get(7)?,
                expected_tree: row.get(8)?,
            })
        },
    )?;
    let creator_is_valid = match creator.kind.as_str() {
        "resync" => {
            creator.result.as_deref() == Some("succeeded")
                && creator.child_candidate.as_deref() == Some(candidate.as_ref())
                && creator.result_candidate.as_deref() == Some(candidate.as_ref())
                && creator.result_tree == new_tree
                && creator.result_commit == new_source
        }
        "create_candidate_ref" => {
            require_successful_operation_tx(
                tx,
                &OperationId::from(creator_id),
                "create_candidate_ref",
                claim,
            )?;
            creator.candidate.as_deref() == Some(candidate.as_ref())
                && creator.expected_source == new_source
                && creator.expected_tree == new_tree
                && creator.result_tree.is_none()
        }
        _ => false,
    };
    if !creator_is_valid {
        return Err(StoreError::InvalidData(
            "candidate ref 已存在但其建立身分不一致".into(),
        ));
    }
    Ok(true)
}

/// Recycle a candidate ref only after the domain retention/reference checks pass.
pub fn recycle_candidate_ref(
    connection: &rusqlite::Connection,
    ref_name: &str,
    operation: &OperationId,
    now_unix: i64,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        let (claim_text, recycled_by): (String, Option<String>) = tx.query_row(
            "SELECT claim_id, recycled_by FROM candidate_refs WHERE ref_name = ?1",
            [ref_name],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if recycled_by.is_some() {
            return Err(StoreError::InvalidData("candidate ref 已回收".into()));
        }
        let claim = ClaimId::from(claim_text);
        require_successful_operation_tx(tx, operation, "recycle_candidate_ref", &claim)?;
        let facts = crate::facts::load_claim_facts_in_transaction(tx, &claim)?;
        let parent_closed = if let Some(parent) = facts.claim.parent.as_ref() {
            Some(tx.query_row(
                "SELECT closure_kind IS NOT NULL FROM claims WHERE claim_id = ?1",
                [parent.as_ref()],
                |row| row.get::<_, bool>(0),
            )?)
        } else {
            None
        };
        let record = facts
            .candidate_refs
            .iter()
            .find(|record| record.ref_name == ref_name)
            .ok_or_else(|| StoreError::InvalidData("candidate ref facts 不存在".into()))?;
        candidate_ref_recyclable(record, &facts, parent_closed, now_unix).map_err(|reason| {
            StoreError::InvalidData(format!("candidate ref 尚不可回收：{reason:?}"))
        })?;
        let changed = tx.execute(
            "UPDATE candidate_refs SET recycled_by = ?1 WHERE ref_name = ?2 AND recycled_by IS NULL",
            params![operation.as_ref(), ref_name],
        )?;
        if changed != 1 {
            return Err(StoreError::InvalidData(
                "candidate ref 不存在或已回收".into(),
            ));
        }
        Ok(())
    })
}

fn require_successful_operation_tx(
    tx: &Transaction<'_>,
    operation: &OperationId,
    expected_kind: &str,
    claim: &ClaimId,
) -> Result<(), StoreError> {
    let valid: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM git_operations WHERE operation_id = ?1 AND claim_id = ?2 AND kind = ?3 AND result_kind = 'succeeded')",
        params![operation.as_ref(), claim.as_ref(), expected_kind],
        |row| row.get(0),
    )?;
    if valid {
        Ok(())
    } else {
        Err(StoreError::InvalidData(format!(
            "git operation {operation} 未成功完成 {expected_kind}"
        )))
    }
}

/// Insert an immutable ship candidate. Ship bindings are derived and are never deserialized here.
pub fn insert_ship_candidate(
    connection: &rusqlite::Connection,
    candidate: &ShipCandidate,
) -> Result<(), StoreError> {
    immediate(connection, |tx| insert_ship_candidate_tx(tx, candidate))
}

pub(crate) fn insert_ship_candidate_tx(
    tx: &Transaction<'_>,
    candidate: &ShipCandidate,
) -> Result<(), StoreError> {
    let TargetTip {
        repo,
        branch,
        commit,
    } = &candidate.expected_target;
    witness_bump(tx, "ship_candidates", tx.execute(
        "INSERT INTO ship_candidates(ship_candidate_id, claim_id, source_candidate_id, repo, target_branch, expected_target_commit, strategy, result_tree, conflict_json, created_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![candidate.id.as_ref(), candidate.claim.as_ref(), candidate.source.as_ref(), repo.as_ref(), branch.as_ref(), commit.to_string(), enum_tag(&candidate.strategy)?, candidate.result_tree.to_string(), candidate.conflict.as_ref().map(json).transpose()?, sqlite_seq(candidate.created_seq)?],
    )?)?;
    bump_sequence(tx, candidate.created_seq)
}

/// Insert a job only when its skill-list snapshot exists in the same store.
pub fn insert_job(connection: &rusqlite::Connection, job: &Job) -> Result<(), StoreError> {
    immediate(connection, |tx| insert_job_tx(tx, job))
}

pub(crate) fn insert_job_tx(tx: &Transaction<'_>, job: &Job) -> Result<(), StoreError> {
    let digest = job.input.skill_list_digest.to_string();
    let has_list: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM snapshots WHERE kind = 'skill_list' AND body_digest = ?1)",
        [&digest],
        |row| row.get(0),
    )?;
    if !has_list {
        return Err(StoreError::InvalidData(format!(
            "job {} 指向不存在的 skill_list snapshot {}",
            job.r#ref.job, digest
        )));
    }
    let (state, terminal_collected, runtime) = match &job.state {
        thala_domain::job::JobState::Ready => ("ready", false, job.last_runtime_envelope.as_ref()),
        thala_domain::job::JobState::Launched(envelope) => ("launched", false, Some(envelope)),
        thala_domain::job::JobState::Terminal { collected } => {
            ("terminal", *collected, job.last_runtime_envelope.as_ref())
        }
    };
    let (runtime_id, pid, start, group, nonce) = match runtime {
        Some(envelope) => (
            Some(envelope.runtime_instance_id.as_str()),
            Some(
                i64::try_from(envelope.pid)
                    .map_err(|_| StoreError::InvalidData("runtime pid 超出範圍".into()))?,
            ),
            Some(
                i64::try_from(envelope.process_start_time)
                    .map_err(|_| StoreError::InvalidData("runtime start 超出範圍".into()))?,
            ),
            Some(
                i64::try_from(envelope.process_group_id)
                    .map_err(|_| StoreError::InvalidData("runtime group 超出範圍".into()))?,
            ),
            Some(envelope.nonce.as_str()),
        ),
        None => (None, None, None, None, None),
    };
    let created_seq = allocate_seq(tx)?;
    witness_bump(tx, "jobs", tx.execute(
        "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model, shell, stage_contract_digest, input_manifest_digest, input_manifest_json, skill_list_digest, reservation_id, generation, state, is_current, terminal_collected, runtime_instance_id, pid, process_start_time, process_group_id, nonce, created_seq, expected_build_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24)",
        params![job.r#ref.job.as_ref(), job.r#ref.attempt, job.claim.as_ref(), job.stage.as_ref(), enum_tag(&job.persona)?, job.agent_model.harness, job.agent_model.model, enum_tag(&job.shell)?, job.stage_contract_digest.to_string(), job.input.digest().to_string(), json(&job.input)?, digest, job.reservation.as_ref(), job.generation, state, i64::from(job.current), i64::from(terminal_collected), runtime_id, pid, start, group, nonce, created_seq, job.input.expected_build.map(|build| build.0.to_string())],
    )?)?;
    Ok(())
}

/// Persist a Ready job, its budget reservation, and the dispatch hint atomically.
pub fn dispatch_job(
    connection: &rusqlite::Connection,
    record: &DispatchRecord,
    worktree_capacity: u32,
    now: u64,
) -> Result<DispatchOutcome, StoreError> {
    dispatch_job_with_api_budget(
        connection,
        record,
        worktree_capacity,
        now,
        None,
        None,
        &BTreeMap::new(),
    )
}

/// Dispatch with the configured pi API profile and per-job API reservation.
///
/// A pi job must use this entry point so its API budget is checked and reserved in the same
/// transaction as its claim budget and Ready row.
pub fn dispatch_job_with_api_budget(
    connection: &rusqlite::Connection,
    record: &DispatchRecord,
    worktree_capacity: u32,
    now: u64,
    api_profile: Option<&str>,
    api_reserve_per_job: Option<thala_domain::budget::Units>,
    provider_of_model: &BTreeMap<
        thala_domain::authorization::AgentModel,
        thala_domain::measurement::ProviderClassKind,
    >,
) -> Result<DispatchOutcome, StoreError> {
    dispatch_job_with_api_budget_and_trace(
        connection,
        record,
        worktree_capacity,
        now,
        api_profile,
        api_reserve_per_job,
        None,
        provider_of_model,
    )
}

/// Dispatch and persist the selected fallback trace in the same transaction.
#[allow(clippy::too_many_arguments)]
pub fn dispatch_job_with_api_budget_and_trace(
    connection: &rusqlite::Connection,
    record: &DispatchRecord,
    worktree_capacity: u32,
    now: u64,
    api_profile: Option<&str>,
    api_reserve_per_job: Option<thala_domain::budget::Units>,
    selection_trace: Option<&thala_domain::resource::FallbackTrace>,
    provider_of_model: &BTreeMap<
        thala_domain::authorization::AgentModel,
        thala_domain::measurement::ProviderClassKind,
    >,
) -> Result<DispatchOutcome, StoreError> {
    dispatch_job_with_reservations_and_trace(
        connection,
        record,
        worktree_capacity,
        now,
        api_profile,
        api_reserve_per_job,
        selection_trace,
        &std::collections::BTreeMap::new(),
        None,
        None,
        provider_of_model,
    )
}

/// WP7 dispatch: configured subscription reservation and claim diagnostic share the transaction.
#[allow(clippy::too_many_arguments)]
pub fn dispatch_job_with_reservations_and_trace(
    connection: &rusqlite::Connection,
    record: &DispatchRecord,
    worktree_capacity: u32,
    now: u64,
    api_profile: Option<&str>,
    api_reserve_per_job: Option<thala_domain::budget::Units>,
    selection_trace: Option<&thala_domain::resource::FallbackTrace>,
    quota_reservation_pct: &std::collections::BTreeMap<thala_domain::persona::Persona, u8>,
    diagnostic: Option<&DerivedViewRecord>,
    configured_limits: Option<&thala_domain::resource::ConcurrencyLimitRecord>,
    provider_of_model: &BTreeMap<
        thala_domain::authorization::AgentModel,
        thala_domain::measurement::ProviderClassKind,
    >,
) -> Result<DispatchOutcome, StoreError> {
    dispatch_job_with_reservations_and_trace_and_quota_ttl(
        connection,
        record,
        worktree_capacity,
        now,
        api_profile,
        api_reserve_per_job,
        selection_trace,
        quota_reservation_pct,
        diagnostic,
        21_600,
        configured_limits,
        provider_of_model,
    )
}

/// WP7 dispatch with the same weekly TTL as harvest and runtime facts.
#[allow(clippy::too_many_arguments)]
pub fn dispatch_job_with_reservations_and_trace_and_quota_ttl(
    connection: &rusqlite::Connection,
    record: &DispatchRecord,
    worktree_capacity: u32,
    now: u64,
    api_profile: Option<&str>,
    api_reserve_per_job: Option<thala_domain::budget::Units>,
    selection_trace: Option<&thala_domain::resource::FallbackTrace>,
    quota_reservation_pct: &std::collections::BTreeMap<thala_domain::persona::Persona, u8>,
    diagnostic: Option<&DerivedViewRecord>,
    weekly_quota_ttl_secs: u64,
    configured_limits: Option<&thala_domain::resource::ConcurrencyLimitRecord>,
    provider_of_model: &BTreeMap<
        thala_domain::authorization::AgentModel,
        thala_domain::measurement::ProviderClassKind,
    >,
) -> Result<DispatchOutcome, StoreError> {
    dispatch_job_impl(
        connection,
        record,
        worktree_capacity,
        now,
        api_profile,
        api_reserve_per_job,
        selection_trace,
        quota_reservation_pct,
        diagnostic,
        weekly_quota_ttl_secs,
        configured_limits,
        provider_of_model,
        None,
    )
    .map(|report| report.outcome)
}

/// M6 派工：同一個交易內核對 Core 推導時的策略啟用序號與授權序號，過期回 `PreparationStale`。
#[allow(clippy::too_many_arguments)]
pub fn dispatch_job_prepared(
    connection: &rusqlite::Connection,
    record: &DispatchRecord,
    worktree_capacity: u32,
    now: u64,
    api_profile: Option<&str>,
    api_reserve_per_job: Option<thala_domain::budget::Units>,
    selection_trace: Option<&thala_domain::resource::FallbackTrace>,
    quota_reservation_pct: &std::collections::BTreeMap<thala_domain::persona::Persona, u8>,
    diagnostic: Option<&DerivedViewRecord>,
    weekly_quota_ttl_secs: u64,
    configured_limits: Option<&thala_domain::resource::ConcurrencyLimitRecord>,
    provider_of_model: &BTreeMap<
        thala_domain::authorization::AgentModel,
        thala_domain::measurement::ProviderClassKind,
    >,
    preparation: &DispatchPreparationRecord,
) -> Result<DispatchReportRecord, StoreError> {
    dispatch_job_impl(
        connection,
        record,
        worktree_capacity,
        now,
        api_profile,
        api_reserve_per_job,
        selection_trace,
        quota_reservation_pct,
        diagnostic,
        weekly_quota_ttl_secs,
        configured_limits,
        provider_of_model,
        Some(preparation),
    )
}

/// 準備時與交易內都沒有啟用策略則視為未過期；否則策略或授權序號任一不同即過期。
pub(crate) fn preparation_is_stale_tx(
    tx: &Transaction<'_>,
    prepared: &DispatchPreparationRecord,
    authorization_latest_seq: Option<Seq>,
) -> Result<bool, StoreError> {
    let active_seq =
        crate::facts::load_active_scheduling_policy(tx)?.map(|activation| activation.activated_seq);
    Ok(
        (prepared.policy_activated_seq.is_some() || active_seq.is_some())
            && (prepared.policy_activated_seq != active_seq
                || prepared.authorization_latest_seq != authorization_latest_seq),
    )
}

/// 以交易內的 facts 與最近啟用的策略計算重選原因；沒有啟用策略一律回 None
/// （沒有啟用策略時所有路徑維持原行為）。判定只用 `ready_reselect_reason`。
pub(crate) fn ready_reselect_reason_tx(
    tx: &Transaction<'_>,
    claim: &ClaimId,
    job: &JobRef,
) -> Result<
    Option<(
        thala_domain::job::ReadyReselectReason,
        thala_domain::facts::ClaimFacts,
    )>,
    StoreError,
> {
    let Some(activation) = crate::facts::load_active_scheduling_policy(tx)? else {
        return Ok(None);
    };
    let mut facts = crate::facts::load_claim_facts_in_transaction(tx, claim)?;
    if facts.scheduling.is_none() {
        facts.scheduling = Some(thala_domain::scheduling::SchedulingSelectionFacts::new(
            activation,
            vec![],
            vec![],
        ));
    }
    let Some(stored) = facts.jobs.iter().find(|stored| stored.r#ref == *job) else {
        return Ok(None);
    };
    Ok(thala_domain::job::ready_reselect_reason(&facts, stored).map(|reason| (reason, facts)))
}

/// 派工交易的輸入；`dispatch_job_tx` 與 `reselect_ready_job` 共用同一份參數。
#[derive(Clone, Copy)]
pub(crate) struct DispatchArgs<'a> {
    record: &'a DispatchRecord,
    worktree_capacity: u32,
    now: u64,
    api_profile: Option<&'a str>,
    api_reserve_per_job: Option<thala_domain::budget::Units>,
    selection_trace: Option<&'a thala_domain::resource::FallbackTrace>,
    quota_reservation_pct: &'a std::collections::BTreeMap<thala_domain::persona::Persona, u8>,
    diagnostic: Option<&'a DerivedViewRecord>,
    weekly_quota_ttl_secs: u64,
    configured_limits: Option<&'a thala_domain::resource::ConcurrencyLimitRecord>,
    provider_of_model: &'a BTreeMap<
        thala_domain::authorization::AgentModel,
        thala_domain::measurement::ProviderClassKind,
    >,
    preparation: Option<&'a DispatchPreparationRecord>,
}

#[allow(clippy::too_many_arguments)]
fn dispatch_job_impl(
    connection: &rusqlite::Connection,
    record: &DispatchRecord,
    worktree_capacity: u32,
    now: u64,
    api_profile: Option<&str>,
    api_reserve_per_job: Option<thala_domain::budget::Units>,
    selection_trace: Option<&thala_domain::resource::FallbackTrace>,
    quota_reservation_pct: &std::collections::BTreeMap<thala_domain::persona::Persona, u8>,
    diagnostic: Option<&DerivedViewRecord>,
    weekly_quota_ttl_secs: u64,
    configured_limits: Option<&thala_domain::resource::ConcurrencyLimitRecord>,
    provider_of_model: &BTreeMap<
        thala_domain::authorization::AgentModel,
        thala_domain::measurement::ProviderClassKind,
    >,
    preparation: Option<&DispatchPreparationRecord>,
) -> Result<DispatchReportRecord, StoreError> {
    let args = DispatchArgs {
        record,
        worktree_capacity,
        now,
        api_profile,
        api_reserve_per_job,
        selection_trace,
        quota_reservation_pct,
        diagnostic,
        weekly_quota_ttl_secs,
        configured_limits,
        provider_of_model,
        preparation,
    };
    immediate(connection, |tx| dispatch_job_tx(tx, &args))
}

/// 派工交易內容：在呼叫端已開啟的交易內執行，不提交。
pub(crate) fn dispatch_job_tx(
    tx: &Transaction<'_>,
    args: &DispatchArgs<'_>,
) -> Result<DispatchReportRecord, StoreError> {
    let DispatchArgs {
        record,
        worktree_capacity,
        now,
        api_profile,
        api_reserve_per_job,
        selection_trace,
        quota_reservation_pct,
        diagnostic,
        weekly_quota_ttl_secs,
        configured_limits,
        provider_of_model,
        preparation,
    } = *args;
    {
        let existing_claim: Option<String> = tx
            .query_row(
                "SELECT claim_id FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                params![record.job.r#ref.job.as_ref(), record.job.r#ref.attempt],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(existing_claim) = existing_claim {
            let stored =
                crate::facts::load_job(tx, &ClaimId::from(existing_claim), &record.job.r#ref)?
                    .ok_or_else(|| StoreError::InvalidData("job attempt 無法回讀".into()))?;
            if !same_dispatch_binding(&stored, &record.job) {
                return Err(StoreError::InvalidData(format!(
                    "job attempt 已存在但 binding 不同：{}@{}",
                    record.job.r#ref.job, record.job.r#ref.attempt
                )));
            }
            if let Some(trace) = selection_trace {
                insert_job_selection_trace_tx(tx, &record.job.r#ref, trace)?;
            }
            return Ok(DispatchReportRecord::of(DispatchOutcome::AlreadyDispatched));
        }
        if record.job.state != thala_domain::job::JobState::Ready || !record.job.current {
            return Err(StoreError::InvalidData(
                "dispatch_job 只接受 current Ready job".into(),
            ));
        }

        if let Some(bundle) = &record.job.input.memory_bundle {
            if load_memory_bundle(tx, bundle)?.is_none() {
                return Err(StoreError::InvalidData(format!(
                    "job {} 指向不存在的經驗 {bundle}",
                    record.job.r#ref.job
                )));
            }
        }

        if !launch_gate_open_tx(tx)? {
            return Ok(DispatchReportRecord::refused(
                DispatchRefusalKind::LaunchGateClosed,
            ));
        }

        let is_pi = record.job.agent_model.harness == "pi";
        if is_pi != api_profile.is_some() || is_pi != api_reserve_per_job.is_some() {
            return if is_pi {
                Ok(DispatchReportRecord::of(DispatchOutcome::BudgetExhausted))
            } else {
                Err(StoreError::InvalidData(
                    "非 pi job 不可攜帶 API profile 預留".into(),
                ))
            };
        }

        let mut ledger = ReservationLedgerFacts::new(&record.estimate);
        let facts =
            crate::facts::load_claim_facts_for_dispatch(tx, &record.job.claim, &mut |entry| {
                ledger.push_ref(entry)
            })?;
        if facts.claim.closure.is_some() {
            return Err(StoreError::InvalidData("已結案 claim 不可派工".into()));
        }
        // 準備核對：只讀、在任何寫入之前；準備時與交易內都沒有啟用策略則略過。
        if let Some(prepared) = preparation {
            if preparation_is_stale_tx(tx, prepared, facts.authorization_latest_seq)? {
                return Ok(DispatchReportRecord::refused(
                    DispatchRefusalKind::PreparationStale,
                ));
            }
        }
        if stage_process_unconfirmed_tx(
            tx,
            &record.job.claim,
            &record.job.stage,
            Some(&record.job.r#ref),
        )? {
            return Ok(DispatchReportRecord::of(DispatchOutcome::StageOccupied));
        }

        let Some(usage) = crate::facts::load_slot_usage_with_providers(tx, provider_of_model)?
        else {
            return Ok(DispatchReportRecord::refused(
                DispatchRefusalKind::SlotUsageUnavailable,
            ));
        };
        let harness = (!record.job.agent_model.is_local_gate())
            .then_some(record.job.agent_model.harness.as_str());
        let Some(class) = thala_domain::measurement::ProviderClassKind::for_model(
            &record.job.agent_model,
            provider_of_model,
        ) else {
            return Ok(DispatchReportRecord::refused(
                DispatchRefusalKind::ProviderUnclassified,
            ));
        };
        let provider = class.provider();
        let needs_worktree = record.job.persona != thala_domain::persona::Persona::Planner
            && thala_domain::next_step::plan_review::plan_for_job(&facts, &record.job).is_none();
        // 啟用策略的分級格數：與 Core 共用 domain 函式，只縮小、不放大；兩處訂閱格數檢查用同一上限。
        let slot_cap = if harness.is_some() && !is_pi {
            subscription_slot_cap_tx(tx, &record.job, now, weekly_quota_ttl_secs)?
        } else {
            None
        };
        let per_subscription_limit = match dispatch_capacity_with_slot_cap_tx(
            &usage,
            &facts,
            configured_limits,
            harness,
            provider,
            needs_worktree,
            worktree_capacity,
            slot_cap,
        ) {
            Ok(limit) => limit,
            Err(shortfall) => {
                use thala_domain::measurement::DispatchCapacityShortfallKind as Shortfall;
                return Ok(DispatchReportRecord::refused(match shortfall {
                    Shortfall::Global => DispatchRefusalKind::GlobalFull,
                    Shortfall::Provider => DispatchRefusalKind::ProviderFull,
                    Shortfall::Subscription => DispatchRefusalKind::SubscriptionSlotsFull,
                    Shortfall::Worktree => DispatchRefusalKind::WorktreeFull,
                }));
            }
        };

        let subscription_reservation = if harness.is_some() && !is_pi {
            let reservation = match subscription_reservation_for_job(
                tx,
                &record.job,
                per_subscription_limit.unwrap_or(0),
                now,
                quota_reservation_pct.get(&record.job.persona).copied(),
                weekly_quota_ttl_secs,
            )? {
                Ok(reservation) => reservation,
                Err((kind, refusal)) => {
                    if let Some(diagnostic) = diagnostic {
                        persist_subscription_wait_tx(tx, diagnostic, &record.job, &refusal)?;
                    }
                    return Ok(DispatchReportRecord::refused(kind));
                }
            };
            Some(reservation)
        } else {
            None
        };

        let api_budget = if let (Some(profile), Some(reserve)) = (api_profile, api_reserve_per_job)
        {
            let Some((budget, remaining)) = api_profile_budget_tx(tx, profile)? else {
                return Ok(DispatchReportRecord::of(DispatchOutcome::BudgetExhausted));
            };
            if thala_domain::budget::pi_dispatchable_remaining(remaining, reserve).0 == 0 {
                return Ok(DispatchReportRecord::of(DispatchOutcome::BudgetExhausted));
            }
            Some((budget, reserve))
        } else {
            None
        };

        // 在這個寫入交易中，從讀取 facts 到此處只做查核，尚未改動帳本。
        // 將已載入的紀錄交給試算。寫入 job 後仍重新讀取，核對實際入帳時的狀態。
        if validate_dispatch_ledger(record, &facts.budgets, ledger)?
            == DispatchLedgerValidation::Overspend
        {
            insert_notification_tx(
                tx,
                Some(&record.job.claim),
                NotificationKind::NextStepChanged,
                current_facts_seq(tx)?,
                now,
            )?;
            return Ok(DispatchReportRecord::of(DispatchOutcome::BudgetExhausted));
        }
        insert_job_tx(tx, &record.job)?;

        let budget = facts
            .budgets
            .iter()
            .find(|budget| budget.id == record.estimate.budget)
            .ok_or_else(|| {
                StoreError::InvalidData("dispatch reservation budget 不屬於 claim".into())
            })?;
        let history = read_reservation_ledger(tx, &record.job.claim, &record.estimate)?;
        let mut estimate = record.estimate.clone();
        estimate.seq = Seq(allocate_seq(tx)? as u64);
        history
            .check_estimate(budget)
            .map_err(|error| ledger_store_error("Estimate", error))?;
        insert_ledger_entry_tx(tx, &estimate)?;

        let mut reserve = record.reserve.clone();
        reserve.seq = Seq(allocate_seq(tx)? as u64);
        history
            .check_reserve(budget, &reserve)
            .map_err(|error| ledger_store_error("Reserve", error))?;
        insert_ledger_entry_tx(tx, &reserve)?;

        if let Some((subscription, quota_pct)) = subscription_reservation {
            let reserved_seq = allocate_seq(tx)?;
            witness_bump(tx, "subscription_reservations", tx.execute(
                "INSERT INTO subscription_reservations(
                   job_id, attempt, subscription, slot, quota_pct, ledger_reservation_id, reserved_seq
                 ) VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6)",
                params![
                    record.job.r#ref.job.as_ref(),
                    record.job.r#ref.attempt,
                    subscription,
                    quota_pct,
                    record.job.reservation.as_ref(),
                    reserved_seq,
                ],
            )?)?;
        }

        if let Some((budget, api_reserve)) = api_budget {
            let reservation = thala_domain::budget::api_reservation_id(&record.job.r#ref);
            let estimate = LedgerEntry {
                id: LedgerEntryId::from(format!(
                    "{}:{}:api-estimate",
                    record.job.r#ref.job, record.job.r#ref.attempt
                )),
                budget: budget.id.clone(),
                reservation: reservation.clone(),
                kind: thala_domain::budget::LedgerKind::Estimate,
                amount: api_reserve,
                job: None,
                settlement_key: None,
                seq: Seq(allocate_seq(tx)? as u64),
            };
            let api_history = read_reservation_ledger(tx, &record.job.claim, &estimate)?;
            api_history
                .check_estimate(&budget)
                .map_err(|error| ledger_store_error("API Estimate", error))?;
            insert_ledger_entry_tx(tx, &estimate)?;
            let api_reserved = LedgerEntry {
                id: LedgerEntryId::from(format!(
                    "{}:{}:api-reserve",
                    record.job.r#ref.job, record.job.r#ref.attempt
                )),
                budget: budget.id.clone(),
                reservation,
                kind: thala_domain::budget::LedgerKind::Reserve,
                amount: api_reserve,
                job: None,
                settlement_key: None,
                seq: Seq(allocate_seq(tx)? as u64),
            };
            api_history
                .check_reserve(&budget, &api_reserved)
                .map_err(|error| ledger_store_error("API Reserve", error))?;
            insert_ledger_entry_tx(tx, &api_reserved)?;
            witness_bump(tx, "job_api_reservations", tx.execute(
                "INSERT INTO job_api_reservations(job_id, attempt, budget_id, reservation_id, profile)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    record.job.r#ref.job.as_ref(),
                    record.job.r#ref.attempt,
                    budget.id.as_ref(),
                    api_reserved.reservation.as_ref(),
                    api_profile.unwrap_or_default(),
                ],
            )?)?;
        }

        if let Some(diagnostic) = diagnostic {
            if diagnostic.claim != record.job.claim {
                return Err(StoreError::InvalidData("claim diagnostic 不符".into()));
            }
            persist_derived_view_tx(tx, diagnostic)?;
        }

        if let Some(trace) = selection_trace {
            insert_job_selection_trace_tx(tx, &record.job.r#ref, trace)?;
        }

        insert_notification_tx(
            tx,
            Some(&record.job.claim),
            NotificationKind::JobDispatched,
            current_facts_seq(tx)?,
            now,
        )?;
        Ok(DispatchReportRecord::of(DispatchOutcome::Dispatched))
    }
}

fn insert_job_selection_trace_tx(
    tx: &Transaction<'_>,
    job: &JobRef,
    trace: &thala_domain::resource::FallbackTrace,
) -> Result<(), StoreError> {
    let existing: Option<String> = tx
        .query_row(
            "SELECT trace_json FROM job_selection_traces WHERE job_id = ?1 AND attempt = ?2",
            params![job.job.as_ref(), job.attempt],
            |row| row.get(0),
        )
        .optional()?;
    let trace_json = serde_json::to_string(trace)?;
    if let Some(existing) = existing {
        if existing == trace_json {
            return Ok(());
        }
        return Err(StoreError::InvalidData(
            "job selection trace 重放內容與已記錄值不同".into(),
        ));
    }
    let exists: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM jobs WHERE job_id = ?1 AND attempt = ?2)",
        params![job.job.as_ref(), job.attempt],
        |row| row.get(0),
    )?;
    if !exists {
        return Err(StoreError::InvalidData("selection trace job 不存在".into()));
    }
    witness_bump(
        tx,
        "job_selection_traces",
        tx.execute(
            "INSERT INTO job_selection_traces(job_id, attempt, trace_json) VALUES (?1, ?2, ?3)",
            params![job.job.as_ref(), job.attempt, trace_json],
        )?,
    )?;
    Ok(())
}

/// Persist a fallback explanation for an already durable attempt.
pub fn record_job_selection_trace(
    connection: &rusqlite::Connection,
    job: &JobRef,
    trace: &thala_domain::resource::FallbackTrace,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        insert_job_selection_trace_tx(tx, job, trace)
    })
}

fn persist_subscription_wait_tx(
    tx: &Transaction<'_>,
    diagnostic: &DerivedViewRecord,
    job: &Job,
    refusal: &str,
) -> Result<(), StoreError> {
    if diagnostic.claim != job.claim {
        return Err(StoreError::InvalidData("claim diagnostic 不符".into()));
    }
    let mut waiting = diagnostic.clone();
    for (index, action) in waiting.rendered.actions.iter_mut().enumerate() {
        if *action == format!("啟動 job {}", job.stage) {
            *action = "等待 agent 容量".to_owned();
            if let Some(attempt) = waiting.rendered.action_attempts.get_mut(index) {
                *attempt = None;
            }
        }
    }
    if let Some(trace) = waiting.rendered.selection_traces.get_mut(&job.stage) {
        trace.selected = None;
        trace.entered_api = false;
        trace.refusal = Some(refusal.to_owned());
    }
    persist_derived_view_tx(tx, &waiting)?;
    Ok(())
}

/// §13.4「實際上限」（WP7）：派工交易內以 `effective_concurrency_limit` 取實際上限＝min（正在派工者
/// 的最新授權，所有其他 active claim 授權）（§8.2 第 2 點，F-LIM7）。其他 active claim 的最小值由同一
/// 交易載入的 `ResourceFacts.concurrency_limits` 提供（與 next_step 讀同一欄）；daemon 設定的硬上限
/// 由 `configured` 傳入，與前者逐維取 min（同 daemon `fold_limits`），三處判定吃同一輸入（F-LIM2）。
fn m5_actual_limit(
    facts: &ClaimFacts,
    configured: Option<&thala_domain::resource::ConcurrencyLimitRecord>,
    harness: Option<&str>,
    provider: Option<thala_domain::trial::ProviderKind>,
) -> (u32, Option<u32>, Option<u32>) {
    let limits = m5_fold_limits(configured, facts.resources.concurrency_limits.as_ref());
    thala_domain::measurement::effective_concurrency_limit(
        &[facts
            .latest_authorization
            .as_ref()
            .unwrap_or(&facts.authorization)],
        limits.as_ref(),
        harness,
        provider,
    )
}

/// 設定的硬上限與 store 推導的其他 active claim 授權最小值逐維取 min（同 daemon `fold_limits`）。
fn m5_fold_limits(
    configured: Option<&thala_domain::resource::ConcurrencyLimitRecord>,
    active: Option<&thala_domain::resource::ConcurrencyLimitRecord>,
) -> Option<thala_domain::resource::ConcurrencyLimitRecord> {
    let Some(limits) = configured else {
        return active.cloned();
    };
    let Some(active) = active else {
        return Some(limits.clone());
    };
    Some(thala_domain::resource::ConcurrencyLimitRecord {
        global: limits.global.min(active.global),
        default_per_subscription: limits
            .default_per_subscription
            .min(active.default_per_subscription),
        per_subscription: limits
            .per_subscription
            .iter()
            .map(|(name, limit)| {
                (
                    name.clone(),
                    (*limit).min(
                        active
                            .per_subscription
                            .get(name)
                            .copied()
                            .unwrap_or(active.default_per_subscription),
                    ),
                )
            })
            .collect(),
        per_provider: limits.per_provider.clone(),
    })
}

/// 派工交易的容量判定（§8.2 第 3 點，三處判定之一）：實際上限與 `dispatch_capacity_within` 同一路徑，
/// 含 per_provider（以該 job 的 provider 計數）。
#[cfg(test)]
fn dispatch_capacity_ok_tx(
    usage: &thala_domain::job::SlotUsage,
    facts: &ClaimFacts,
    configured: Option<&thala_domain::resource::ConcurrencyLimitRecord>,
    harness: Option<&str>,
    provider: Option<thala_domain::trial::ProviderKind>,
    needs_worktree: bool,
    worktree_capacity: u32,
) -> bool {
    dispatch_capacity_ok_with_slot_cap_tx(
        usage,
        facts,
        configured,
        harness,
        provider,
        needs_worktree,
        worktree_capacity,
        None,
    )
}

/// 同 `dispatch_capacity_ok_tx`，另套用啟用策略的分級格數（只縮小每訂閱上限）。
#[allow(clippy::too_many_arguments)]
fn dispatch_capacity_with_slot_cap_tx(
    usage: &thala_domain::job::SlotUsage,
    facts: &ClaimFacts,
    configured: Option<&thala_domain::resource::ConcurrencyLimitRecord>,
    harness: Option<&str>,
    provider: Option<thala_domain::trial::ProviderKind>,
    needs_worktree: bool,
    worktree_capacity: u32,
    slot_cap: Option<u32>,
) -> Result<Option<u32>, thala_domain::measurement::DispatchCapacityShortfallKind> {
    let (global, per_subscription, per_provider) =
        m5_actual_limit(facts, configured, harness, provider);
    let per_subscription = per_subscription
        .map(|limit| thala_domain::scheduling::cap_subscription_limit(limit, slot_cap));
    match thala_domain::measurement::dispatch_capacity_shortfall(
        usage,
        harness,
        provider,
        needs_worktree,
        global,
        per_subscription,
        per_provider,
        worktree_capacity,
    ) {
        Some(shortfall) => Err(shortfall),
        None => Ok(per_subscription),
    }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn dispatch_capacity_ok_with_slot_cap_tx(
    usage: &thala_domain::job::SlotUsage,
    facts: &ClaimFacts,
    configured: Option<&thala_domain::resource::ConcurrencyLimitRecord>,
    harness: Option<&str>,
    provider: Option<thala_domain::trial::ProviderKind>,
    needs_worktree: bool,
    worktree_capacity: u32,
    slot_cap: Option<u32>,
) -> bool {
    dispatch_capacity_with_slot_cap_tx(
        usage,
        facts,
        configured,
        harness,
        provider,
        needs_worktree,
        worktree_capacity,
        slot_cap,
    )
    .is_ok()
}

/// 該 job 共用後的額度觀測（經 `merge_quota_windows`，不扣預留）。
fn merged_observation_tx(
    tx: &Transaction<'_>,
    job: &Job,
    now_unix: u64,
    weekly_quota_ttl_secs: u64,
) -> Result<thala_domain::resource::SubscriptionAvailability, StoreError> {
    let (_, mut quotas) = crate::facts::load_runtime_agent_observations(tx)?;
    if !quotas.iter().any(|quota| {
        quota.subscription == job.agent_model.harness && quota.agent_model == job.agent_model
    }) {
        quotas.push(absent_observation(job));
    }
    thala_domain::resource::share_subscription_quota(&mut quotas);
    let quota = quotas
        .iter()
        .find(|quota| {
            quota.subscription == job.agent_model.harness && quota.agent_model == job.agent_model
        })
        .expect("job 的觀測已存在");
    Ok(thala_domain::resource::merge_quota_windows(
        quota,
        &[],
        now_unix,
        weekly_quota_ttl_secs,
    ))
}

fn absent_observation(job: &Job) -> thala_domain::resource::SubscriptionAvailability {
    thala_domain::resource::SubscriptionAvailability {
        subscription: job.agent_model.harness.clone(),
        agent_model: job.agent_model.clone(),
        weekly_remaining_pct: None,
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: None,
        five_hour_reset_unix: None,
        observed_unix: None,
        valid_until_unix: None,
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
    }
}

/// 啟用策略對該 job 訂閱的並行格數上限；沒有啟用策略或策略沒列該訂閱時為 None。
fn subscription_slot_cap_tx(
    tx: &Transaction<'_>,
    job: &Job,
    now_unix: u64,
    weekly_quota_ttl_secs: u64,
) -> Result<Option<u32>, StoreError> {
    let Some(activation) = crate::facts::load_active_scheduling_policy(tx)? else {
        return Ok(None);
    };
    let observed = merged_observation_tx(tx, job, now_unix, weekly_quota_ttl_secs)?;
    Ok(thala_domain::scheduling::subscription_slot_cap(
        &activation.version.policy,
        &job.agent_model.harness,
        Some(&observed),
        now_unix,
    ))
}

/// 訂閱預留的結果：成功回（訂閱, 額度百分比），拒絕回（原因, 說明文字）。
type SubscriptionReservationResult = Result<(String, u8), (DispatchRefusalKind, String)>;

fn subscription_reservation_for_job(
    tx: &Transaction<'_>,
    job: &Job,
    per_subscription_limit: u32,
    now_unix: u64,
    configured_quota_pct: Option<u8>,
    weekly_quota_ttl_secs: u64,
) -> Result<SubscriptionReservationResult, StoreError> {
    let subscription = job.agent_model.harness.clone();
    let active = crate::facts::load_subscription_reservations(
        tx,
        crate::facts::ReservationRows::Open(&subscription),
    )?;
    let observed = merged_observation_tx(tx, job, now_unix, weekly_quota_ttl_secs)?;
    let quota_pct = configured_quota_pct
        .unwrap_or_else(|| thala_domain::resource::default_reservation_quota_pct(job.persona));
    let mut demand = thala_domain::resource::QuotaDemandFacts::new(quota_pct);
    demand.max_used_pct = crate::facts::load_active_scheduling_policy(tx)?
        .and_then(|activation| activation.version.policy.guard_line(&subscription));
    match thala_domain::resource::subscription_reservation_check(
        &subscription,
        &active,
        &observed,
        per_subscription_limit,
        &demand,
    ) {
        Ok(()) => Ok(Ok((subscription, quota_pct))),
        Err(error) => {
            let kind = match error {
                thala_domain::resource::SubscriptionReservationError::SlotsFull { .. } => {
                    DispatchRefusalKind::SubscriptionSlotsFull
                }
                thala_domain::resource::SubscriptionReservationError::QuotaRefused { .. } => {
                    DispatchRefusalKind::QuotaRefused
                }
            };
            Ok(Err((
                kind,
                subscription_refusal_text(&error, &active, &observed, quota_pct),
            )))
        }
    }
}

/// 派工被每訂閱 slot 或週額度保留門檻拒絕時，寫進 status refusal 的說明。內容只由事實決定
/// （不含目前時間），derived view 才不會每個 tick 都變。
fn subscription_refusal_text(
    error: &thala_domain::resource::SubscriptionReservationError,
    active: &[thala_domain::resource::SubscriptionReservationRecord],
    observed: &thala_domain::resource::SubscriptionAvailability,
    quota_pct: u8,
) -> String {
    use thala_domain::resource::SubscriptionReservationError;
    let open = |subscription: &str| {
        active
            .iter()
            .filter(|reservation| {
                reservation.subscription == subscription && reservation.released_seq.is_none()
            })
            .collect::<Vec<_>>()
    };
    match error {
        SubscriptionReservationError::SlotsFull {
            subscription,
            limit,
        } => format!(
            "訂閱 {subscription} 並行 slot 已滿：進行中 {} 個、上限 {limit}",
            open(subscription).iter().filter(|r| r.slot).count()
        ),
        SubscriptionReservationError::QuotaRefused {
            subscription,
            refusal,
        } => {
            let at = |value: Option<u64>| value.map_or_else(|| "無".to_owned(), |v| v.to_string());
            let headline = match refusal.kind {
                thala_domain::resource::QuotaRefusalKind::BelowReserveFloor => "週額度低於保留門檻",
                thala_domain::resource::QuotaRefusalKind::GuardLineReached => "週用量達到守門線",
            };
            format!(
                "訂閱 {subscription} {headline}（{}）：觀測剩餘 {}%、進行中預留 {}%、\
                 本 job 預留 {}%，{refusal}；快照到期 unix {}、週重置 unix {}；\
                 預留釋放、額度觀測更新、快照到期或週重置後重新判定",
                observed.agent_model.model,
                refusal.remaining_pct,
                refusal.reserved_pct,
                quota_pct,
                at(observed.valid_until_unix),
                at(observed.weekly_reset_unix),
            )
        }
    }
}

fn api_profile_budget_tx(
    tx: &Transaction<'_>,
    profile: &str,
) -> Result<Option<(Budget, thala_domain::budget::Units)>, StoreError> {
    let provider = thala_domain::budget::api_budget_provider(profile);
    let mut statement = tx.prepare(
        "SELECT budget_id, limit_units FROM budgets
         WHERE scope = 'api' AND provider = ?1 AND unit_kind = 'kilo_tokens'
         ORDER BY budget_id",
    )?;
    let rows = statement
        .query_map([&provider], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    drop(statement);
    let mut latest: Option<(u32, String, i64)> = None;
    for (budget_id, limit) in rows {
        let Some(version) = crate::facts::api_budget_version(&budget_id) else {
            eprintln!("忽略格式錯誤的 API budget id：{budget_id}");
            continue;
        };
        if latest
            .as_ref()
            .map_or(true, |(latest_version, _, _)| version > *latest_version)
        {
            latest = Some((version, budget_id, limit));
        }
    }
    let Some((_, budget_id, limit)) = latest else {
        return Ok(None);
    };
    let consumed: i64 = tx.query_row(
        "SELECT coalesce(sum(CASE kind WHEN 'reserve' THEN amount WHEN 'release' THEN -amount ELSE 0 END), 0)
         FROM budget_ledger WHERE budget_id IN
           (SELECT budget_id FROM budgets WHERE scope = 'api' AND provider = ?1 AND unit_kind = 'kilo_tokens')",
        [&provider],
        |row| row.get(0),
    )?;
    let overrun: i64 = tx.query_row(
        "SELECT coalesce(sum(u.overrun_units), 0)
         FROM job_usage u JOIN job_api_reservations r USING(job_id, attempt)
         WHERE r.profile = ?1",
        [profile],
        |row| row.get(0),
    )?;
    let remaining = thala_domain::budget::api_profile_remaining(
        thala_domain::budget::Units(
            u64::try_from(limit)
                .map_err(|_| StoreError::InvalidData("API budget limit 為負值".into()))?,
        ),
        thala_domain::budget::Units(
            u64::try_from(consumed.max(0))
                .map_err(|_| StoreError::InvalidData("API budget 用量超出範圍".into()))?,
        ),
        thala_domain::budget::Units(
            u64::try_from(overrun.max(0))
                .map_err(|_| StoreError::InvalidData("API budget overrun 超出範圍".into()))?,
        ),
    );
    let budget = Budget::new(
        thala_domain::ids::BudgetId::from(budget_id),
        thala_domain::budget::BudgetScope::Api,
        BudgetOwner::Api { provider },
        thala_domain::budget::Units(
            u64::try_from(limit)
                .map_err(|_| StoreError::InvalidData("API budget limit 為負值".into()))?,
        ),
    )
    .map_err(|error| StoreError::InvalidData(error.to_string()))?;
    Ok(Some((budget, remaining)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DispatchLedgerValidation {
    Valid,
    Overspend,
}

fn read_reservation_ledger<'a>(
    tx: &Transaction<'_>,
    claim: &ClaimId,
    estimate: &'a LedgerEntry,
) -> Result<ReservationLedgerFacts<'a>, StoreError> {
    let mut ledger = ReservationLedgerFacts::new(estimate);
    crate::facts::visit_ledger(tx, claim, None, &mut |entry| ledger.push_ref(entry))?;
    Ok(ledger)
}

fn validate_dispatch_ledger(
    record: &DispatchRecord,
    budgets: &[Budget],
    history: ReservationLedgerFacts<'_>,
) -> Result<DispatchLedgerValidation, StoreError> {
    let estimate = &record.estimate;
    let reserve = &record.reserve;
    if estimate.kind != thala_domain::budget::LedgerKind::Estimate
        || reserve.kind != thala_domain::budget::LedgerKind::Reserve
        || estimate.budget != reserve.budget
        || estimate.reservation != record.job.reservation
        || reserve.reservation != record.job.reservation
        || estimate.amount != reserve.amount
        || estimate.job.is_some()
        || reserve.job.is_some()
        || estimate.settlement_key.is_some()
        || reserve.settlement_key.is_some()
    {
        return Err(StoreError::InvalidData(
            "dispatch_job 的 Estimate／Reserve 與 job reservation 不一致".into(),
        ));
    }
    let budget = budgets
        .iter()
        .find(|budget| budget.id == estimate.budget)
        .ok_or_else(|| {
            StoreError::InvalidData("dispatch reservation budget 不屬於 claim".into())
        })?;
    if let Err(error) = history.check_estimate(budget) {
        return match error {
            LedgerError::Overspend => Ok(DispatchLedgerValidation::Overspend),
            other => Err(ledger_store_error("Estimate", other)),
        };
    }
    match history.check_reserve(budget, reserve) {
        Ok(()) => Ok(DispatchLedgerValidation::Valid),
        Err(LedgerError::Overspend) => Ok(DispatchLedgerValidation::Overspend),
        Err(error) => Err(ledger_store_error("Reserve", error)),
    }
}

fn same_dispatch_binding(stored: &Job, requested: &Job) -> bool {
    stored.r#ref == requested.r#ref
        && stored.claim == requested.claim
        && stored.stage == requested.stage
        && stored.persona == requested.persona
        && stored.agent_model == requested.agent_model
        && stored.shell == requested.shell
        && stored.stage_contract_digest == requested.stage_contract_digest
        && stored.input == requested.input
        && stored.reservation == requested.reservation
        && stored.generation == requested.generation
}

fn validate_stored_ledger(
    tx: &Transaction<'_>,
    claim: &ClaimId,
    budget: &Budget,
    entry: &LedgerEntry,
    step: &str,
) -> Result<(), StoreError> {
    thala_domain::budget::ledger_apply_in_order(budget, entry, |visit| {
        crate::facts::visit_ledger(tx, claim, None, &mut |entry| visit(entry.into()))
    })?
    .map_err(|error| ledger_store_error(step, error))
}

fn ledger_store_error(step: &str, error: LedgerError) -> StoreError {
    StoreError::InvalidData(format!("budget ledger {step} 轉移不合法：{error}"))
}

fn stage_process_unconfirmed_tx(
    tx: &Transaction<'_>,
    claim: &ClaimId,
    stage: &thala_domain::ids::StageId,
    except: Option<&JobRef>,
) -> Result<bool, StoreError> {
    let exists: bool = tx.query_row(
        "SELECT EXISTS(
           SELECT 1 FROM jobs j
           WHERE j.claim_id = ?1 AND j.stage_id = ?2
             AND NOT (j.job_id = coalesce(?3, '') AND j.attempt = coalesce(?4, -1))
             AND (
               (j.state = 'ready' AND j.launch_pending_seq IS NOT NULL)
               OR (j.state = 'launched' AND j.terminal_collected = 0
                   AND NOT EXISTS (
                     SELECT 1 FROM process_tree_exits e
                     WHERE e.job_id = j.job_id AND e.attempt = j.attempt
                   ))
             )
         )",
        params![
            claim.as_ref(),
            stage.as_ref(),
            except.map(|job| job.job.as_ref()),
            except.map(|job| job.attempt),
        ],
        |row| row.get(0),
    )?;
    Ok(exists)
}

/// Record or return the daemon's current runtime identity.
pub fn record_runtime_instance(
    connection: &rusqlite::Connection,
    source: RuntimeInstanceSource,
    epoch: &str,
    now_unix: u64,
) -> Result<RuntimeInstanceRecord, StoreError> {
    immediate(connection, |tx| {
        let previous = crate::facts::load_runtime_instance(tx)?;
        let (record, created) =
            thala_domain::job::runtime_instance_for(previous.as_ref(), source, epoch, now_unix);
        if !created {
            return Ok(record);
        }
        let unresolved: bool = tx.query_row(
            "SELECT EXISTS(
               SELECT 1 FROM jobs j
               WHERE j.state = 'launched' AND j.terminal_collected = 0
                 AND j.runtime_instance_id IS NOT NULL
                 AND j.runtime_instance_id <> ?1
                 AND NOT EXISTS (
                   SELECT 1 FROM process_tree_exits e
                   WHERE e.job_id = j.job_id AND e.attempt = j.attempt
                 )
             )",
            [&record.runtime_instance_id],
            |row| row.get(0),
        )?;
        if unresolved {
            return Err(StoreError::InvalidData(
                "前一 runtime instance 仍有未確認退出的 job".into(),
            ));
        }
        let created_seq = allocate_seq(tx)?;
        witness_bump(tx, "runtime_instances", tx.execute(
            "INSERT INTO runtime_instances(runtime_instance_id, source, epoch, created_unix, created_seq)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                record.runtime_instance_id,
                enum_tag(&record.source)?,
                record.epoch,
                i64::try_from(record.created_unix)
                    .map_err(|_| StoreError::InvalidData("runtime instance 時間超出範圍".into()))?,
                created_seq,
            ],
        )?)?;
        insert_notification_tx(
            tx,
            None,
            NotificationKind::RuntimeInstanceChanged,
            current_facts_seq(tx)?,
            now_unix,
        )?;
        Ok(record)
    })
}

/// Mark a Ready job as being prepared for spawn before the daemon performs process work.
///
/// 自行開啟 `BEGIN IMMEDIATE` 並提交；呼叫端已持有交易時改用 [`begin_launch_in`]。
pub fn begin_launch(
    connection: &rusqlite::Connection,
    job: &JobRef,
    isolation: JobIsolation,
) -> Result<bool, StoreError> {
    immediate(connection, |tx| begin_launch_tx(tx, job, isolation))
}

/// 與 [`begin_launch`] 相同的寫入，但在呼叫端交易內執行且不提交，讓 provider deadline 與
/// 啟動授權落在同一筆 `BEGIN IMMEDIATE`；呼叫端 rollback 時不留列。
pub fn begin_launch_in(
    tx: &Transaction<'_>,
    job: &JobRef,
    isolation: JobIsolation,
) -> Result<bool, StoreError> {
    begin_launch_tx(tx, job, isolation)
}

/// 啟動資格的授權面：claim 未結案、最新授權未到期、同 UID 已授權；
/// 有還原紀錄（authorization_revisions 非空）時，另要求最新授權允許該 job 的模型。
/// 沒有還原紀錄時不看模型名單（既有行為，名單外模型的既有測試仍可啟動）。
fn launch_authorized(
    facts: &thala_domain::facts::ClaimFacts,
    job: &JobRef,
    isolation: JobIsolation,
    now_unix: u64,
) -> bool {
    let latest = facts
        .latest_authorization
        .as_ref()
        .unwrap_or(&facts.authorization);
    if facts.claim.closure.is_some()
        || latest.expired_at(now_unix)
        || (isolation == JobIsolation::SameUidOptIn && !latest.same_uid_opt_in)
    {
        return false;
    }
    if facts.authorization_revisions.is_empty() {
        return true;
    }
    facts
        .jobs
        .iter()
        .find(|candidate| candidate.r#ref == *job)
        .is_some_and(|candidate| {
            thala_domain::agent::authorization_permits(latest, candidate, isolation)
        })
}

fn begin_launch_tx(
    tx: &Transaction<'_>,
    job: &JobRef,
    isolation: JobIsolation,
) -> Result<bool, StoreError> {
    let row: Option<(String, String, i64)> = tx
        .query_row(
            "SELECT claim_id, state, is_current FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            params![job.job.as_ref(), job.attempt],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((claim_text, state, is_current)) = row else {
        return Ok(false);
    };
    if state != "ready" || is_current != 1 {
        return Ok(false);
    }
    // R105-F6：gate 允許 launch，且凍結期間包絡觀測新鮮；現在時間在取得寫鎖之後讀取。
    if !crate::facts::launch_permitted(tx, current_unix_seconds())? {
        return Ok(false);
    }
    let claim = ClaimId::from(claim_text);
    let facts = crate::facts::load_claim_facts_in_transaction(tx, &claim)?;
    m5::require_measurement_authorization(
        tx,
        facts
            .latest_authorization
            .as_ref()
            .unwrap_or(&facts.authorization),
    )?;
    if let Some((freeze, _)) = crate::facts::load_active_measurement_freeze(tx)? {
        let input = thala_domain::measurement::measurement_input(&freeze)
            .map_err(StoreError::InvalidData)?;
        let selected: (String, String) = tx.query_row(
            "SELECT agent_harness, agent_model FROM jobs WHERE job_id=?1 AND attempt=?2",
            params![job.job.as_ref(), job.attempt],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let model = thala_domain::authorization::AgentModel {
            harness: selected.0,
            model: selected.1,
        };
        if !model.is_local_gate() && !input.required_routes.contains(&model) {
            return Err(StoreError::InvalidData("REFUSED：job 超出量測名單".into()));
        }
    }

    if !launch_authorized(&facts, job, isolation, current_unix_seconds()) {
        return Ok(false);
    }
    // 預留後策略或授權已變動：不取得啟動資格，由 Core 下一輪重選。
    if ready_reselect_reason_tx(tx, &claim, job)?.is_some() {
        return Ok(false);
    }
    let seq = allocate_seq(tx)?;
    tx.execute(
        "UPDATE jobs SET launch_pending_seq = ?1 WHERE job_id = ?2 AND attempt = ?3",
        params![seq, job.job.as_ref(), job.attempt],
    )?;
    insert_notification_tx(
        tx,
        Some(&claim),
        NotificationKind::NextStepChanged,
        current_facts_seq(tx)?,
        current_unix_seconds(),
    )?;
    Ok(true)
}

/// Acquire one UID from the persona's configured pool and mark the Ready job launch-pending
/// in the same SQLite transaction as the gate check.
pub fn begin_launch_with_uid_pool(
    connection: &rusqlite::Connection,
    job: &JobRef,
    isolation: JobIsolation,
    pool: &[(u32, u32)],
) -> Result<bool, StoreError> {
    immediate(connection, |tx| {
        begin_launch_with_uid_pool_tx(tx, job, isolation, pool)
    })
}

/// 與 [`begin_launch_with_uid_pool`] 相同的寫入，但在呼叫端交易內執行且不提交（與
/// [`begin_launch_in`] 對應）。
pub fn begin_launch_with_uid_pool_in(
    tx: &Transaction<'_>,
    job: &JobRef,
    isolation: JobIsolation,
    pool: &[(u32, u32)],
) -> Result<bool, StoreError> {
    begin_launch_with_uid_pool_tx(tx, job, isolation, pool)
}

#[allow(clippy::type_complexity)]
fn begin_launch_with_uid_pool_tx(
    tx: &Transaction<'_>,
    job: &JobRef,
    isolation: JobIsolation,
    pool: &[(u32, u32)],
) -> Result<bool, StoreError> {
    let row: Option<(String, String, i64, String, String, String, Option<i64>)> = tx
        .query_row(
            "SELECT claim_id, state, is_current, persona, agent_harness, agent_model,
                        launch_pending_seq
                 FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            params![job.job.as_ref(), job.attempt],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ))
            },
        )
        .optional()?;
    let Some((claim_text, state, is_current, persona_text, harness, model, pending_seq)) = row
    else {
        return Ok(false);
    };
    // R105-F6：gate 與包絡觀測新鮮度用同一判定（見 begin_launch_tx）。
    if state != "ready"
        || is_current != 1
        || pending_seq.is_some()
        || !crate::facts::launch_permitted(tx, current_unix_seconds())?
    {
        return Ok(false);
    }
    let claim = ClaimId::from(claim_text);
    let facts = crate::facts::load_claim_facts_in_transaction(tx, &claim)?;
    m5::require_measurement_authorization(
        tx,
        facts
            .latest_authorization
            .as_ref()
            .unwrap_or(&facts.authorization),
    )?;
    if let Some((freeze, _)) = crate::facts::load_active_measurement_freeze(tx)? {
        let input = thala_domain::measurement::measurement_input(&freeze)
            .map_err(StoreError::InvalidData)?;
        let selected: (String, String) = tx.query_row(
            "SELECT agent_harness, agent_model FROM jobs WHERE job_id=?1 AND attempt=?2",
            params![job.job.as_ref(), job.attempt],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let model = thala_domain::authorization::AgentModel {
            harness: selected.0,
            model: selected.1,
        };
        if !model.is_local_gate() && !input.required_routes.contains(&model) {
            return Err(StoreError::InvalidData("REFUSED：job 超出量測名單".into()));
        }
    }

    if !launch_authorized(&facts, job, isolation, current_unix_seconds()) {
        return Ok(false);
    }
    // 預留後策略或授權已變動：不取得啟動資格，由 Core 下一輪重選（local gate 不受影響）。
    if ready_reselect_reason_tx(tx, &claim, job)?.is_some() {
        return Ok(false);
    }
    let persona: thala_domain::persona::Persona = crate::facts::decode_quoted(&persona_text)?;
    let local_gate = thala_domain::authorization::AgentModel { harness, model }.is_local_gate();
    let pool_kind = thala_domain::job::uid_pool_for(persona, local_gate);
    let pool_tag = enum_tag(&pool_kind)?;
    let existing_lease: Option<(u32, u32, String)> = tx
        .query_row(
            "SELECT uid, gid, pool FROM uid_leases
                 WHERE job_id = ?1 AND attempt = ?2 AND released_seq IS NULL",
            params![job.job.as_ref(), job.attempt],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    if existing_lease
        .as_ref()
        .is_some_and(|(_, _, stored_pool)| stored_pool != &pool_tag)
    {
        return Err(StoreError::InvalidData(
            "現役 UID lease pool 與 job persona 不符".into(),
        ));
    }
    let mut statement = tx.prepare(
        "SELECT uid FROM uid_leases WHERE released_seq IS NULL
                        AND NOT (job_id = ?1 AND attempt = ?2) ORDER BY uid",
    )?;
    let leased = statement
        .query_map(params![job.job.as_ref(), job.attempt], |row| {
            row.get::<_, u32>(0)
        })?
        .collect::<Result<BTreeSet<_>, _>>()?;
    drop(statement);
    let (uid, gid, insert_lease) = if let Some((uid, gid, _)) = existing_lease {
        if !pool.contains(&(uid, gid)) {
            return Err(StoreError::UidPoolExhausted { pool: pool_kind });
        }
        (uid, gid, false)
    } else if let Some((uid, gid)) = pool.iter().find(|(uid, _)| !leased.contains(uid)) {
        (*uid, *gid, true)
    } else {
        return Err(StoreError::UidPoolExhausted { pool: pool_kind });
    };
    if insert_lease {
        let lease_seq = allocate_seq(tx)?;
        let lease_id = format!("{}:{}", job.job, job.attempt);
        witness_bump(
            tx,
            "uid_leases",
            tx.execute(
                "INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    lease_id,
                    pool_tag,
                    uid,
                    gid,
                    job.job.as_ref(),
                    job.attempt,
                    lease_seq,
                ],
            )?,
        )?;
    }
    let pending_seq = allocate_seq(tx)?;
    tx.execute(
        "UPDATE jobs SET launch_pending_seq = ?1 WHERE job_id = ?2 AND attempt = ?3",
        params![pending_seq, job.job.as_ref(), job.attempt],
    )?;
    insert_notification_tx(
        tx,
        Some(&claim),
        NotificationKind::NextStepChanged,
        current_facts_seq(tx)?,
        current_unix_seconds(),
    )?;
    Ok(true)
}

/// Mark a UID lease safe for release after the process scan confirms the UID is empty.
pub fn mark_uid_processes_cleared(
    connection: &rusqlite::Connection,
    job: &JobRef,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        let seq = allocate_seq(tx)?;
        let changed = tx.execute(
            "UPDATE uid_leases SET processes_cleared_seq = ?1
             WHERE job_id = ?2 AND attempt = ?3 AND processes_cleared_seq IS NULL AND released_seq IS NULL",
            params![seq, job.job.as_ref(), job.attempt],
        )?;
        if changed == 0 {
            let exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM uid_leases WHERE job_id = ?1 AND attempt = ?2 AND processes_cleared_seq IS NOT NULL)",
                params![job.job.as_ref(), job.attempt],
                |row| row.get(0),
            )?;
            if !exists {
                return Err(StoreError::InvalidData("UID lease 不存在".into()));
            }
        }
        Ok(())
    })
}

/// Release a cleared UID lease after attempt cleanup has completed.
pub fn release_uid_lease(
    connection: &rusqlite::Connection,
    job: &JobRef,
    reason: &str,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        let cleared: Option<i64> = tx
            .query_row(
                "SELECT processes_cleared_seq FROM uid_leases WHERE job_id = ?1 AND attempt = ?2 AND released_seq IS NULL",
                params![job.job.as_ref(), job.attempt],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        if cleared.is_none() {
            return Err(StoreError::InvalidData(
                "UID lease 仍有程序或尚未完成清理".into(),
            ));
        }
        let seq = allocate_seq(tx)?;
        tx.execute(
            "UPDATE uid_leases SET released_seq = ?1, release_reason = ?2
             WHERE job_id = ?3 AND attempt = ?4 AND released_seq IS NULL",
            params![seq, reason, job.job.as_ref(), job.attempt],
        )?;
        Ok(())
    })
}

/// Create the durable credential-grant intent before any credential file is materialized.
pub fn create_credential_grant(
    connection: &rusqlite::Connection,
    id: &thala_domain::job::CredentialGrantId,
    job: &JobRef,
    harness: thala_domain::agent::HarnessKind,
    files: &[String],
) -> Result<thala_domain::job::CredentialGrantRecord, StoreError> {
    immediate(connection, |tx| {
        if files.is_empty()
            || files.iter().any(|file| {
                let path = std::path::Path::new(file);
                file.trim().is_empty()
                    || path.is_absolute()
                    || path.components().any(|component| {
                        matches!(
                            component,
                            std::path::Component::ParentDir | std::path::Component::RootDir
                        )
                    })
            })
        {
            return Err(StoreError::InvalidData(
                "credential grant 只接受非空相對檔案路徑".into(),
            ));
        }
        let binding: Option<(String, String)> = tx
            .query_row(
                "SELECT agent_harness, agent_model FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                params![job.job.as_ref(), job.attempt],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let (job_harness, _job_model) =
            binding.ok_or_else(|| StoreError::InvalidData("credential grant job 不存在".into()))?;
        let harness_tag = enum_tag(&harness)?;
        if job_harness == "local" || job_harness != harness_tag {
            return Err(StoreError::InvalidData(
                "credential grant harness 與 job 不一致或不允許授予".into(),
            ));
        }
        let existing: Option<String> = tx
            .query_row(
                "SELECT job_id FROM credential_grants WHERE grant_id = ?1",
                [id.0.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        if existing.is_some() {
            return Err(StoreError::InvalidData("credential grant id 已存在".into()));
        }
        let seq = Seq(allocate_seq(tx)? as u64);
        let record = thala_domain::job::CredentialGrantRecord {
            id: id.clone(),
            job: job.clone(),
            harness,
            files: files.to_vec(),
            state: thala_domain::job::CredentialGrantStateKind::Intended,
            refreshed_in_attempt: None,
            seq,
        };
        witness_bump(
            tx,
            "credential_grants",
            tx.execute(
                "INSERT INTO credential_grants(grant_id, job_id, attempt, harness, files_json,
               state, refreshed_in_attempt, seq)
             VALUES (?1, ?2, ?3, ?4, ?5, 'intended', NULL, ?6)",
                params![
                    record.id.0,
                    record.job.job.as_ref(),
                    record.job.attempt,
                    harness_tag,
                    serde_json::to_string(&record.files)?,
                    sqlite_seq(record.seq)?,
                ],
            )?,
        )?;
        Ok(record)
    })
}

/// Advance a credential grant through intended, materialized, and revoked states.
pub fn transition_credential_grant(
    connection: &rusqlite::Connection,
    id: &thala_domain::job::CredentialGrantId,
    state: thala_domain::job::CredentialGrantStateKind,
    refreshed_in_attempt: Option<bool>,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        let existing: Option<(String, Option<i64>)> = tx
            .query_row(
                "SELECT state, refreshed_in_attempt FROM credential_grants WHERE grant_id = ?1",
                [id.0.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((old_state, old_refreshed)) = existing else {
            return Err(StoreError::InvalidData("credential grant 不存在".into()));
        };
        let next_state = enum_tag(&state)?;
        let allowed = matches!(
            (old_state.as_str(), next_state.as_str()),
            ("intended", "intended" | "materialized" | "revoked")
                | ("materialized", "materialized" | "revoked")
                | ("revoked", "revoked")
        );
        if !allowed {
            return Err(StoreError::InvalidData(
                "credential grant state 不可倒退".into(),
            ));
        }
        if old_refreshed == Some(1) && refreshed_in_attempt == Some(false) {
            return Err(StoreError::InvalidData(
                "credential grant refreshed_in_attempt 不可改寫".into(),
            ));
        }
        let next_refreshed = if old_refreshed == Some(1) || refreshed_in_attempt == Some(true) {
            Some(1)
        } else {
            old_refreshed.or(refreshed_in_attempt.map(i64::from))
        };
        if old_state == next_state && old_refreshed == next_refreshed {
            return Ok(());
        }
        let seq = allocate_seq(tx)?;
        tx.execute(
            "UPDATE credential_grants
             SET state = ?1, refreshed_in_attempt = ?2, seq = ?3
             WHERE grant_id = ?4",
            params![next_state, next_refreshed, seq, id.0,],
        )?;
        Ok(())
    })
}

/// Store one immutable release manifest; a repeated identical seed is a no-op.
pub fn record_release_manifest(
    connection: &rusqlite::Connection,
    manifest: &thala_domain::release::ReleaseManifestRecord,
) -> Result<Seq, StoreError> {
    immediate(connection, |tx| {
        let manifest_json = serde_json::to_string(manifest)?;
        let digest = manifest.binary_sha256.to_string();
        let existing: Option<(String, String, i64)> = tx
            .query_row(
                "SELECT manifest_json, binary_sha256, installed_seq
                 FROM release_records WHERE release_id = ?1",
                [manifest.release.0.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        if let Some((existing_json, existing_digest, installed_seq)) = existing {
            if existing_json != manifest_json || existing_digest != digest {
                return Err(StoreError::InvalidData(
                    "release id 已綁定不同 manifest".into(),
                ));
            }
            return Ok(Seq(u64::try_from(installed_seq).map_err(|_| {
                StoreError::InvalidData("release installed_seq 為負值".into())
            })?));
        }
        let installed_seq = allocate_seq(tx)?;
        witness_bump(tx, "release_records", tx.execute(
            "INSERT INTO release_records(release_id, manifest_json, binary_sha256, installed_seq)
             VALUES (?1, ?2, ?3, ?4)",
            params![manifest.release.0, manifest_json, digest, installed_seq],
        )?)?;
        Ok(Seq(u64::try_from(installed_seq).map_err(|_| {
            StoreError::InvalidData("release installed_seq 為負值".into())
        })?))
    })
}

/// Create a CLI-owned release request. Manual restore records are written only in restore-tmp.
pub fn insert_release_request(
    connection: &rusqlite::Connection,
    request: &thala_domain::release::ReleaseRequestRecord,
    requested_unix: u64,
) -> Result<thala_domain::release::ReleaseRequestRecord, StoreError> {
    immediate(connection, |tx| {
        require_no_release_switch(tx)?;
        if request.kind == thala_domain::release::ReleaseRequestKind::ManualRestore {
            return Err(StoreError::InvalidData(
                "manual_restore 只能由還原流程寫入".into(),
            ));
        }
        if request.origin.trim().is_empty() {
            return Err(StoreError::InvalidData(
                "release request origin 不可為空".into(),
            ));
        }
        let requested_unix = sqlite_units(requested_unix, "release request time")?;
        let mut stored = request.clone();
        stored.requested_seq = Seq(allocate_seq(tx)? as u64);
        witness_bump(tx, "release_requests", tx.execute(
            "INSERT INTO release_requests(request_seq, kind, payload_json, origin, requested_unix)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                sqlite_seq(stored.requested_seq)?,
                enum_tag(&stored.kind)?,
                serde_json::to_string(&stored)?,
                stored.origin,
                requested_unix,
            ],
        )?)?;
        Ok(stored)
    })
}

/// Mark a release request as processed exactly once.
pub fn complete_release_request(
    connection: &rusqlite::Connection,
    request_seq: Seq,
    processed_unix: u64,
    outcome: &str,
    detail: Option<&str>,
) -> Result<(), StoreError> {
    if !matches!(outcome, "done" | "refused" | "failed") {
        return Err(StoreError::InvalidData(
            "release request outcome 無效".into(),
        ));
    }
    immediate(connection, |tx| {
        let processed_unix = sqlite_units(processed_unix, "release request time")?;
        let changed = tx.execute(
            "UPDATE release_requests SET processed_unix = ?1, outcome = ?2, detail = ?3
             WHERE request_seq = ?4 AND processed_unix IS NULL",
            params![processed_unix, outcome, detail, sqlite_seq(request_seq)?],
        )?;
        if changed != 1 {
            return Err(StoreError::InvalidData(
                "release request 不存在或已處理".into(),
            ));
        }
        Ok(())
    })
}

/// Insert one immutable promotion record with store-owned sequence numbers.
pub fn insert_release_promotion(
    connection: &rusqlite::Connection,
    promotion: &thala_domain::release::ReleasePromotionRecord,
) -> Result<thala_domain::release::ReleasePromotionRecord, StoreError> {
    immediate(connection, |tx| {
        if promotion.state != thala_domain::release::PromotionStateKind::Requested {
            return Err(StoreError::InvalidData(
                "release promotion 必須以 requested 狀態建立".into(),
            ));
        }
        let requested_seq = allocate_seq(tx)?;
        let stored = thala_domain::release::ReleasePromotionRecord {
            requested_seq: Seq(requested_seq as u64),
            updated_seq: Seq(requested_seq as u64),
            ..promotion.clone()
        };
        witness_bump(
            tx,
            "release_promotions",
            tx.execute(
                "INSERT INTO release_promotions(promotion_id, from_release, to_release,
               approved_sha256, origin, state, backup_path, backup_sha256, reason,
               requested_seq, updated_seq)
             VALUES (?1, ?2, ?3, ?4, ?5, 'requested', ?6, ?7, ?8, ?9, ?10)",
                params![
                    stored.id.0,
                    stored.from.as_ref().map(|release| release.0.as_str()),
                    stored.to.0,
                    stored.approved_sha256.to_string(),
                    stored.origin,
                    stored.backup,
                    stored.backup_sha256.as_ref().map(ToString::to_string),
                    stored.reason,
                    requested_seq,
                    requested_seq,
                ],
            )?,
        )?;
        Ok(stored)
    })
}

fn manifest_schema_version(
    tx: &Transaction<'_>,
    release_id: &str,
) -> Result<Option<i64>, StoreError> {
    let raw: Option<String> = tx
        .query_row(
            "SELECT manifest_json FROM release_records WHERE release_id = ?1",
            [release_id],
            |row| row.get(0),
        )
        .optional()?;
    let Some(raw) = raw else {
        return Ok(None);
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return Ok(None);
    };
    Ok(value
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
        .and_then(|version| i64::try_from(version).ok()))
}

/// A switch needs a backup only if the live database must migrate to the target schema.
/// The previous pointer may still name a newer release after restore (D-31, adv2).
/// Unknown target schemas fail closed; a backup never authorizes schema downgrade.
fn switch_requires_backup(
    tx: &Transaction<'_>,
    current: &thala_domain::release::ReleasePromotionRecord,
) -> Result<bool, StoreError> {
    let to_schema = manifest_schema_version(tx, current.to.0.as_str())?;
    let user_version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if to_schema.is_some_and(|schema| schema < user_version) {
        return Err(StoreError::InvalidData(
            "CurrentSwitched 不得將現役 DB schema 降版".into(),
        ));
    }
    Ok(to_schema.map_or(true, |schema| schema > user_version))
}

fn image_adoption_id(origin: &str, promotion_id: &str) -> Option<String> {
    if origin != "image-builtin" {
        return None;
    }
    let hex = promotion_id.strip_prefix("image-")?.get(..64)?;
    let digest: Digest = serde_json::from_value(serde_json::Value::String(hex.to_owned())).ok()?;
    Some(digest.to_string())
}

fn close_terminal_release_gates(
    tx: &Transaction<'_>,
    state: thala_domain::release::PromotionStateKind,
) -> Result<(), StoreError> {
    use thala_domain::release::PromotionStateKind;
    if !matches!(
        state,
        PromotionStateKind::Healthy | PromotionStateKind::RolledBack | PromotionStateKind::Refused
    ) {
        return Ok(());
    }
    set_dispatch_gate_tx(
        tx,
        thala_domain::release::DispatchGateReason::ReleaseSwitch,
        "release",
        "promotion_terminal",
        false,
    )?;
    if state == PromotionStateKind::Healthy {
        // J8 keeps dispatch blocked through doctor --strict. Only the host's
        // subsequent drain --reopen may close an upgrade Drain gate.
        // R101 F3：Healthy 只解除 release 流程自己建立的 Drain（origin='release'）。
        // trial_envelope、upgrade、operator、host-disk、down 等其他來源一律保留；
        // 帶包絡待覆核標記的 gate 只能經 trial envelope resume 解除。
        // 任一包絡閘門仍開著時（含只開 IntakeClosed 的情形）一併保留，不讓 promotion 失敗。
        let own: Option<String> = if envelope_review_pending(tx)? {
            None
        } else {
            tx.query_row(
                "SELECT origin FROM dispatch_gates
                 WHERE reason = 'drain' AND origin = 'release' AND closed_seq IS NULL",
                [],
                |row| row.get(0),
            )
            .optional()?
        };
        if let Some(origin) = own {
            close_dispatch_gate_origin_tx(
                tx,
                thala_domain::release::DispatchGateReason::Drain,
                &origin,
            )?;
        }
    }
    Ok(())
}

/// Apply a promotion event through the domain transition function and persist the next state.
pub fn advance_release_promotion(
    connection: &rusqlite::Connection,
    id: &thala_domain::release::PromotionId,
    event: &thala_domain::release::PromotionEvent,
    backup_sha256: Option<&thala_domain::digest::Digest>,
) -> Result<
    (
        thala_domain::release::ReleasePromotionRecord,
        thala_domain::release::PromotionOutcome,
    ),
    StoreError,
> {
    immediate(connection, |tx| {
        let json: String = tx
            .query_row(
                "SELECT json_object(
                   'id', promotion_id, 'from', from_release, 'to', to_release,
                   'approved_sha256', approved_sha256, 'origin', origin, 'state', state,
                   'backup', backup_path, 'backup_sha256', backup_sha256, 'reason', reason,
                   'requested_seq', requested_seq, 'updated_seq', updated_seq)
                 FROM release_promotions WHERE promotion_id = ?1",
                [id.0.as_str()],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| StoreError::InvalidData("release promotion 不存在".into()))?;
        let current: thala_domain::release::ReleasePromotionRecord = serde_json::from_str(&json)?;
        if let thala_domain::release::PromotionEvent::BackupWritten { path } = event {
            if path.trim().is_empty() || backup_sha256.is_none() {
                return Err(StoreError::InvalidData(
                    "首次 BackupWritten 必須同時提供非空路徑與 backup_sha256".into(),
                ));
            }
        }
        let (mut next, outcome) = thala_domain::release::promotion_next(&current, event);
        if let (
            Some(current_backup),
            thala_domain::release::PromotionEvent::BackupWritten { path },
        ) = (current.backup.as_deref(), event)
        {
            if current_backup != path {
                return Err(StoreError::InvalidData(
                    "release promotion 備份路徑不可變更".into(),
                ));
            }
        }
        if let (Some(current_digest), Some(next_digest)) = (current.backup_sha256, backup_sha256) {
            if current_digest != *next_digest {
                return Err(StoreError::InvalidData(
                    "release promotion backup_sha256 不可變更".into(),
                ));
            }
        }
        if let Some(digest) = backup_sha256 {
            if next.backup.is_none() {
                return Err(StoreError::InvalidData(
                    "backup_sha256 需要先由 BackupWritten 設定 backup path".into(),
                ));
            }
            next.backup_sha256 = Some(*digest);
        }
        if next.state == thala_domain::release::PromotionStateKind::Switched {
            let requires_backup = switch_requires_backup(tx, &current)?;
            let missing_backup = next
                .backup
                .as_deref()
                .map_or(true, |path| path.trim().is_empty())
                || next.backup_sha256.is_none();
            if missing_backup && requires_backup {
                return Err(StoreError::InvalidData(
                    "CurrentSwitched 需要有效的 backup path 與 backup_sha256".into(),
                ));
            }
        }
        let updated_seq = allocate_seq(tx)?;
        next.updated_seq = Seq(updated_seq as u64);
        tx.execute(
            "UPDATE release_promotions SET state = ?1, backup_path = ?2,
               backup_sha256 = coalesce(backup_sha256, ?3), reason = ?4, updated_seq = ?5
             WHERE promotion_id = ?6",
            params![
                enum_tag(&next.state)?,
                next.backup,
                next.backup_sha256.as_ref().map(ToString::to_string),
                next.reason,
                updated_seq,
                id.0,
            ],
        )?;
        insert_notification_tx(
            tx,
            None,
            NotificationKind::ReleaseChanged,
            Seq(updated_seq as u64),
            current_unix_seconds(),
        )?;
        close_terminal_release_gates(tx, next.state)?;
        if next.state == thala_domain::release::PromotionStateKind::Healthy {
            if let Some(image) = image_adoption_id(current.origin.as_str(), current.id.0.as_str()) {
                let exists: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM image_adoptions WHERE promotion_id = ?1)",
                    [current.id.0.as_str()],
                    |row| row.get(0),
                )?;
                if !exists {
                    witness_bump(tx, "image_adoptions", tx.execute(
                        "INSERT INTO image_adoptions(adopted_seq, image_build_id, release_id, promotion_id)
                         VALUES (?1, ?2, ?3, ?4)",
                        params![updated_seq, image, current.to.0, current.id.0],
                    )?)?;
                }
            }
        }
        Ok((next, outcome))
    })
}

/// Record an image's immutable built-in release mapping idempotently.
pub fn record_image_builtin_release(
    connection: &rusqlite::Connection,
    image_build_id: &thala_domain::ids::BuildId,
    release: &thala_domain::release::ReleaseId,
) -> Result<Seq, StoreError> {
    immediate(connection, |tx| {
        let existing: Option<(String, i64)> = tx
            .query_row(
                "SELECT release_id, first_seen_seq FROM image_builtin_releases WHERE image_build_id = ?1",
                [image_build_id.0.to_string()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((existing_release, seq)) = existing {
            if existing_release != release.0 {
                return Err(StoreError::InvalidData(
                    "image build id 已綁定不同 built-in release".into(),
                ));
            }
            return Ok(Seq(u64::try_from(seq).map_err(|_| {
                StoreError::InvalidData("image builtin sequence 為負值".into())
            })?));
        }
        let seq = allocate_seq(tx)?;
        witness_bump(
            tx,
            "image_builtin_releases",
            tx.execute(
                "INSERT INTO image_builtin_releases(image_build_id, release_id, first_seen_seq)
             VALUES (?1, ?2, ?3)",
                params![image_build_id.0.to_string(), release.0, seq],
            )?,
        )?;
        Ok(Seq(seq as u64))
    })
}

/// Append one adoption event; adopting the same image again is still a distinct event.
pub fn record_image_adoption(
    connection: &rusqlite::Connection,
    image_build_id: &thala_domain::ids::BuildId,
    release: &thala_domain::release::ReleaseId,
    promotion: Option<&thala_domain::release::PromotionId>,
) -> Result<Seq, StoreError> {
    immediate(connection, |tx| {
        let seq = allocate_seq(tx)?;
        witness_bump(
            tx,
            "image_adoptions",
            tx.execute(
                "INSERT INTO image_adoptions(adopted_seq, image_build_id, release_id, promotion_id)
             VALUES (?1, ?2, ?3, ?4)",
                params![
                    seq,
                    image_build_id.0.to_string(),
                    release.0,
                    promotion.map(|id| id.0.as_str())
                ],
            )?,
        )?;
        Ok(Seq(seq as u64))
    })
}

/// Store the singleton database volume identity. A different key can never replace it.
pub fn record_volume_identity(
    connection: &rusqlite::Connection,
    key: &thala_domain::release::VolumeSetKey,
    created_unix: u64,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        let created_unix = sqlite_units(created_unix, "volume identity time")?;
        let existing: Option<(String, i64)> = tx
            .query_row(
                "SELECT volume_set_key, created_unix FROM volume_identity WHERE singleton = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((existing_key, _existing_created)) = existing {
            if existing_key == key.0 {
                return Ok(());
            }
            return Err(StoreError::InvalidData(
                "volume identity 已存在且不可改寫".into(),
            ));
        }
        witness_bump(
            tx,
            "volume_identity",
            tx.execute(
                "INSERT INTO volume_identity(singleton, volume_set_key, created_unix)
             VALUES (1, ?1, ?2)",
                params![key.0, created_unix],
            )?,
        )?;
        Ok(())
    })
}

/// Record the latest refresh start and either its success time or error detail.
pub fn record_refresh_freshness(
    connection: &rusqlite::Connection,
    kind: thala_domain::release::RefreshKind,
    now_unix: u64,
    error: Option<&str>,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        record_refresh_freshness_tx(tx, kind, now_unix, error)
    })
}

fn record_refresh_freshness_tx(
    tx: &Transaction<'_>,
    kind: thala_domain::release::RefreshKind,
    now_unix: u64,
    error: Option<&str>,
) -> Result<(), StoreError> {
    let kind = enum_tag(&kind)?;
    let now_unix = sqlite_units(now_unix, "refresh time")?;
    tx.execute(
        "INSERT INTO refresh_freshness(kind, last_started_unix, last_ok_unix, last_error)
         VALUES (?1, ?2, CASE WHEN ?3 IS NULL THEN ?2 ELSE NULL END, ?3)
         ON CONFLICT(kind) DO UPDATE SET
           last_started_unix = excluded.last_started_unix,
           last_ok_unix = CASE WHEN excluded.last_error IS NULL
                               THEN excluded.last_started_unix
                               ELSE refresh_freshness.last_ok_unix END,
           last_error = excluded.last_error
         WHERE excluded.last_started_unix >= COALESCE(refresh_freshness.last_started_unix, 0)
           AND NOT (COALESCE(refresh_freshness.last_error, '') = 'manual agent refresh requested'
                    AND COALESCE(excluded.last_error, '') = 'agent discovery running')",
        params![kind, now_unix, error],
    )?;
    Ok(())
}

/// Claim a discovery pass and its manual-request status in one IMMEDIATE transaction.
/// `None` leaves a manual request queued. `Some(true)` requires credential synchronization
/// after this commit and before queueing; a later request remains marked for the next pass.
pub fn begin_refresh_freshness(
    connection: &rusqlite::Connection,
    kind: thala_domain::release::RefreshKind,
    now_unix: u64,
    consume_manual: bool,
) -> Result<Option<bool>, StoreError> {
    immediate(connection, |tx| {
        let tag = enum_tag(&kind)?;
        let manual: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM refresh_freshness WHERE kind=?1
               AND last_error='manual agent refresh requested')",
            [&tag],
            |row| row.get(0),
        )?;
        if manual && !consume_manual {
            return Ok(None);
        }
        if manual {
            tx.execute(
                "UPDATE refresh_freshness SET last_error='agent discovery running' WHERE kind=?1",
                [&tag],
            )?;
        }
        record_refresh_freshness_tx(tx, kind, now_unix, Some("agent discovery running"))?;
        Ok(Some(manual))
    })
}

/// Finish one discovery pass without moving `last_started_unix`.
///
/// The update matches only the stamp this pass wrote. A newer manual request changes that
/// column, or still carries the manual error, and this statement leaves the row alone.
/// Zero updated rows are success: the newer request stays queued.
pub fn complete_refresh_freshness(
    connection: &rusqlite::Connection,
    kind: thala_domain::release::RefreshKind,
    started_unix: u64,
    now_unix: u64,
    error: Option<&str>,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        let kind = enum_tag(&kind)?;
        let now_unix = sqlite_units(now_unix, "refresh time")?;
        let started_unix = sqlite_units(started_unix, "refresh time")?;
        tx.execute(
            "UPDATE refresh_freshness
             SET last_ok_unix = CASE WHEN ?3 IS NULL THEN ?2 ELSE last_ok_unix END,
                 last_error = ?3
             WHERE kind = ?1
               AND last_started_unix = ?4
               AND COALESCE(last_error, '') != 'manual agent refresh requested'",
            params![kind, now_unix, error, started_unix],
        )?;
        Ok(())
    })
}

/// Complete a startup pass which did not obtain a start stamp. Its request check and write
/// share the IMMEDIATE transaction, so a manual request arriving after a caller's read is kept.
pub fn complete_refresh_freshness_without_start(
    connection: &rusqlite::Connection,
    kind: thala_domain::release::RefreshKind,
    now_unix: u64,
    error: Option<&str>,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        let tag = enum_tag(&kind)?;
        let pending: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM refresh_freshness WHERE kind=?1
               AND last_error='manual agent refresh requested')",
            [&tag],
            |row| row.get(0),
        )?;
        if !pending {
            record_refresh_freshness_tx(tx, kind, now_unix, error)?;
        }
        Ok(())
    })
}

/// Record a merge intent before target ref compare-and-swap; identical retries reuse it.
pub fn record_merge_intent(
    connection: &rusqlite::Connection,
    intent: &thala_domain::merge_queue::MergeIntentRecord,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        let existing: Option<(String, String, String, String, i64)> = tx
            .query_row(
                "SELECT planned_commit, planned_tree, expected_old, strategy, created_seq
                 FROM merge_intents WHERE operation_id = ?1",
                [intent.operation.as_ref()],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()?;
        let values = (
            intent.planned_commit.to_string(),
            intent.planned_tree.to_string(),
            intent.expected_old.to_string(),
            enum_tag(&intent.strategy)?,
            sqlite_seq(intent.created_seq)?,
        );
        if let Some(existing) = existing {
            if existing == values {
                return Ok(());
            }
            return Err(StoreError::InvalidData("merge intent 不可改寫".into()));
        }
        witness_bump(
            tx,
            "merge_intents",
            tx.execute(
                "INSERT INTO merge_intents(operation_id, planned_commit, planned_tree,
               expected_old, strategy, created_seq)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    intent.operation.as_ref(),
                    values.0,
                    values.1,
                    values.2,
                    values.3,
                    values.4,
                ],
            )?,
        )?;
        Ok(())
    })
}

/// Create a ship ref record in the same store transaction as its ship candidate.
pub fn record_ship_ref(
    connection: &rusqlite::Connection,
    ship_ref: &thala_domain::ship_candidate::ShipRefRecord,
) -> Result<(), StoreError> {
    immediate(connection, |tx| record_ship_ref_tx(tx, ship_ref))
}

fn record_ship_ref_tx(
    tx: &Transaction<'_>,
    ship_ref: &thala_domain::ship_candidate::ShipRefRecord,
) -> Result<(), StoreError> {
    let candidate_claim: Option<String> = tx
        .query_row(
            "SELECT claim_id FROM ship_candidates WHERE ship_candidate_id = ?1",
            [ship_ref.ship_candidate.as_ref()],
            |row| row.get(0),
        )
        .optional()?;
    if candidate_claim.as_deref() != Some(ship_ref.claim.as_ref()) {
        return Err(StoreError::InvalidData(
            "ship ref claim 必須符合其 ShipCandidate".into(),
        ));
    }
    let expected_ref = format!(
        "refs/thala/ship/{}/{}",
        ship_ref.claim, ship_ref.ship_candidate
    );
    if ship_ref.reference != expected_ref {
        return Err(StoreError::InvalidData("ship ref 必須使用規範路徑".into()));
    }

    let existing: Option<(String, String, i64)> = tx
        .query_row(
            "SELECT claim_id, ref_name, created_seq FROM ship_refs
             WHERE ship_candidate_id = ?1",
            [ship_ref.ship_candidate.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let values = (
        ship_ref.claim.to_string(),
        ship_ref.reference.clone(),
        sqlite_seq(ship_ref.created_seq)?,
    );
    if let Some(existing) = existing {
        if existing == values {
            return Ok(());
        }
        return Err(StoreError::InvalidData("ship ref 不可改寫".into()));
    }
    witness_bump(
        tx,
        "ship_refs",
        tx.execute(
            "INSERT INTO ship_refs(ship_candidate_id, claim_id, ref_name, created_seq)
         VALUES (?1, ?2, ?3, ?4)",
            params![
                ship_ref.ship_candidate.as_ref(),
                values.0,
                values.1,
                values.2
            ],
        )?,
    )?;
    Ok(())
}

/// Mark a ship ref as recycled once after worktree/ref cleanup.
pub fn recycle_ship_ref(
    connection: &rusqlite::Connection,
    ship_candidate: &thala_domain::ids::ShipCandidateId,
    recycled_seq: Seq,
) -> Result<bool, StoreError> {
    immediate(connection, |tx| {
        let changed = tx.execute(
            "UPDATE ship_refs SET recycled_seq = ?1
             WHERE ship_candidate_id = ?2 AND recycled_seq IS NULL",
            params![sqlite_seq(recycled_seq)?, ship_candidate.as_ref()],
        )?;
        Ok(changed == 1)
    })
}

/// Merge one pending request per forge object key.
pub fn request_forge_refresh(
    connection: &rusqlite::Connection,
    intent: &thala_domain::forge::ForgeRefreshIntent,
) -> Result<bool, StoreError> {
    immediate(connection, |tx| {
        let pending: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM forge_refresh_requests
             WHERE object_key = ?1 AND served_seq IS NULL)",
            [intent.key.0.as_str()],
            |row| row.get(0),
        )?;
        if pending {
            return Ok(false);
        }
        let requested_seq = allocate_seq(tx)?;
        let request_id = format!("forge:{}:{requested_seq}", intent.key.0);
        witness_bump(
            tx,
            "forge_refresh_requests",
            tx.execute(
                "INSERT INTO forge_refresh_requests(request_id, object_key, reason, claim_id,
               requested_seq)
             VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    request_id,
                    intent.key.0,
                    enum_tag(&intent.reason)?,
                    intent.claim.as_ref().map(|claim| claim.as_ref()),
                    requested_seq,
                ],
            )?,
        )?;
        Ok(true)
    })
}

/// Mark the pending request for a forge object as served.
pub fn serve_forge_refresh(
    connection: &rusqlite::Connection,
    key: &thala_domain::forge::ForgeObjectKey,
    served_seq: Seq,
    outcome: &str,
) -> Result<bool, StoreError> {
    immediate(connection, |tx| {
        let changed = tx.execute(
            "UPDATE forge_refresh_requests SET served_seq = ?1, outcome = ?2
             WHERE request_id = (
               SELECT request_id FROM forge_refresh_requests
               WHERE object_key = ?3 AND served_seq IS NULL
               ORDER BY requested_seq LIMIT 1
             )",
            params![sqlite_seq(served_seq)?, outcome, key.0],
        )?;
        Ok(changed == 1)
    })
}

/// Persist the latest conditional-request result for a forge object.
pub fn record_forge_etag(
    connection: &rusqlite::Connection,
    record: &thala_domain::forge::ForgeEtagRecord,
    snapshot: Option<&SnapshotId>,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        tx.execute(
            "INSERT INTO forge_etags(object_key, etag, last_response, fetched_unix, snapshot_id)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(object_key) DO UPDATE SET etag = excluded.etag,
               last_response = excluded.last_response, fetched_unix = excluded.fetched_unix,
               snapshot_id = excluded.snapshot_id",
            params![
                record.key.0,
                record.etag,
                serde_json::to_string(&record.last_response)?,
                sqlite_units(record.fetched_unix, "forge ETag time")?,
                snapshot.map(|id| id.as_ref()),
            ],
        )?;
        Ok(())
    })
}

/// Charge one forge request before the worker spawns `gh`.
pub fn reserve_forge_api_request(
    connection: &rusqlite::Connection,
    now_unix: u64,
    limit_requests: u32,
    window_secs: u64,
) -> Result<thala_domain::forge::ForgeRefreshVerdict, StoreError> {
    if window_secs == 0 {
        return Err(StoreError::InvalidData("forge API window 不可為 0".into()));
    }
    immediate(connection, |tx| {
        let now = sqlite_units(now_unix, "forge API time")?;
        let window = sqlite_units(window_secs, "forge API window")?;
        let start = (now / window) * window;
        let latest: Option<(i64, i64, Option<i64>, i64)> = tx
            .query_row(
                "SELECT window_start_unix, requests, backoff_until_unix, consecutive_failures
                 FROM forge_api_windows ORDER BY window_start_unix DESC LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let current: Option<(i64, i64, i64, Option<i64>, i64)> = tx
            .query_row(
                "SELECT window_start_unix, requests, not_modified, backoff_until_unix,
                        consecutive_failures FROM forge_api_windows WHERE window_start_unix = ?1",
                [start],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()?;
        let (requests, backoff, failures) = current.as_ref().map_or_else(
            || {
                latest
                    .as_ref()
                    .map_or((0, None, 0), |(_, _, backoff, failures)| {
                        (0, *backoff, *failures)
                    })
            },
            |(_, requests, _, backoff, failures)| (*requests, *backoff, *failures),
        );
        let budget = thala_domain::forge::ExternalApiBudgetFacts {
            window_start_unix: u64::try_from(start)
                .map_err(|_| StoreError::InvalidData("forge window start 為負值".into()))?,
            window_secs,
            limit_requests,
            used_requests: u32::try_from(requests)
                .map_err(|_| StoreError::InvalidData("forge request count 超出 u32".into()))?,
            backoff_until_unix: backoff
                .map(|value| {
                    u64::try_from(value)
                        .map_err(|_| StoreError::InvalidData("forge backoff 為負值".into()))
                })
                .transpose()?,
            consecutive_failures: u32::try_from(failures)
                .map_err(|_| StoreError::InvalidData("forge failure count 超出 u32".into()))?,
        };
        let verdict = thala_domain::forge::forge_refresh_verdict(&budget, now_unix);
        if verdict == thala_domain::forge::ForgeRefreshVerdict::Allowed {
            if current.is_some() {
                tx.execute(
                    "UPDATE forge_api_windows SET requests = requests + 1
                     WHERE window_start_unix = ?1",
                    [start],
                )?;
            } else {
                witness_bump(
                    tx,
                    "forge_api_windows",
                    tx.execute(
                        "INSERT INTO forge_api_windows(window_start_unix, requests,
                       backoff_until_unix, consecutive_failures)
                     VALUES (?1, 1, ?2, ?3)",
                        params![start, backoff, failures],
                    )?,
                )?;
            }
        }
        Ok(verdict)
    })
}

/// Persist response counters and backoff without changing the already charged request count.
pub fn record_forge_api_response(
    connection: &rusqlite::Connection,
    request_window_start_unix: u64,
    now_unix: u64,
    limit_requests: u32,
    window_secs: u64,
    response: &thala_domain::forge::ForgeResponseKind,
) -> Result<(), StoreError> {
    if window_secs == 0 {
        return Err(StoreError::InvalidData("forge API window 不可為 0".into()));
    }
    immediate(connection, |tx| {
        record_forge_api_response_tx(
            tx,
            request_window_start_unix,
            now_unix,
            limit_requests,
            window_secs,
            response,
        )
    })
}

/// Commit a forge response as one replay-safe transaction. The request charge is deliberately
/// excluded: callers must have committed [`reserve_forge_api_request`] before spawning `gh`.
/// A repeated completion after a process crash is therefore safe even when its deterministic
/// snapshot id already exists.
#[allow(clippy::too_many_arguments)]
pub fn record_forge_response(
    connection: &rusqlite::Connection,
    key: &thala_domain::forge::ForgeObjectKey,
    requested_seq: Seq,
    request_window_start_unix: u64,
    completed_unix: u64,
    limit_requests: u32,
    window_secs: u64,
    response: &thala_domain::forge::ForgeResponseKind,
    etag: Option<&str>,
    snapshot: Option<&Snapshot>,
    preserve_cached_snapshot: bool,
) -> Result<(), StoreError> {
    if window_secs == 0 {
        return Err(StoreError::InvalidData("forge API window 不可為 0".into()));
    }
    immediate(connection, |tx| {
        let snapshot_id = if let Some(snapshot) = snapshot {
            let (kind, freshness) = crate::facts::snapshot_tags(snapshot.kind);
            let body_digest = snapshot.body.body_digest();
            let inserted = tx.execute(
                "INSERT OR IGNORE INTO snapshots(snapshot_id, kind, observed_seq, freshness_class, body_json, body_digest)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    snapshot.id.as_ref(),
                    kind,
                    sqlite_seq(snapshot.observed_seq)?,
                    freshness,
                    json(&snapshot.body)?,
                    body_digest.to_string(),
                ],
            )?;
            witness_bump(tx, "snapshots", inserted)?;
            if inserted == 1 {
                bump_sequence(tx, snapshot.observed_seq)?;
            }
            Some(snapshot.id.as_ref())
        } else {
            None
        };

        record_forge_api_response_tx(
            tx,
            request_window_start_unix,
            completed_unix,
            limit_requests,
            window_secs,
            response,
        )?;
        let can_serve = !matches!(
            response,
            thala_domain::forge::ForgeResponseKind::Transport
                | thala_domain::forge::ForgeResponseKind::Forbidden { .. }
                | thala_domain::forge::ForgeResponseKind::TooManyRequests { .. }
        ) && (!matches!(
            response,
            thala_domain::forge::ForgeResponseKind::NotModified
        ) || preserve_cached_snapshot);
        if !can_serve || matches!(response, thala_domain::forge::ForgeResponseKind::Malformed) {
            crate::forge::preserve_provider_success(tx, key)?;
        }
        tx.execute(
            "INSERT INTO forge_etags(object_key, etag, last_response, fetched_unix, snapshot_id)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(object_key) DO UPDATE SET
               etag = excluded.etag,
               last_response = excluded.last_response,
               fetched_unix = excluded.fetched_unix,
               snapshot_id = CASE WHEN ?6 THEN forge_etags.snapshot_id ELSE excluded.snapshot_id END",
            params![
                key.0,
                etag,
                serde_json::to_string(response)?,
                sqlite_units(completed_unix, "forge ETag time")?,
                snapshot_id,
                preserve_cached_snapshot,
            ],
        )?;
        if can_serve {
            tx.execute(
                "UPDATE forge_refresh_requests SET served_seq = ?1, outcome = ?2
                 WHERE object_key = ?3 AND requested_seq = ?4 AND served_seq IS NULL",
                params![
                    sqlite_seq(requested_seq)?,
                    forge_response_name(response),
                    key.0,
                    sqlite_seq(requested_seq)?,
                ],
            )?;
        }
        Ok(())
    })
}

fn forge_response_name(response: &thala_domain::forge::ForgeResponseKind) -> &'static str {
    match response {
        thala_domain::forge::ForgeResponseKind::Fresh => "fresh",
        thala_domain::forge::ForgeResponseKind::NotModified => "not_modified",
        thala_domain::forge::ForgeResponseKind::Forbidden { .. } => "forbidden",
        thala_domain::forge::ForgeResponseKind::TooManyRequests { .. } => "too_many_requests",
        thala_domain::forge::ForgeResponseKind::NotFound => "not_found",
        thala_domain::forge::ForgeResponseKind::Malformed => "malformed",
        thala_domain::forge::ForgeResponseKind::Transport => "transport",
    }
}

fn record_forge_api_response_tx(
    tx: &Transaction<'_>,
    request_window_start_unix: u64,
    now_unix: u64,
    limit_requests: u32,
    window_secs: u64,
    response: &thala_domain::forge::ForgeResponseKind,
) -> Result<(), StoreError> {
    let start = sqlite_units(request_window_start_unix, "forge request window")?;
    let now = sqlite_units(now_unix, "forge API response time")?;
    let window = sqlite_units(window_secs, "forge API window")?;
    let current_start = (now / window) * window;
    let row: (i64, i64, Option<i64>, i64, i64, i64) = tx.query_row(
        "SELECT requests, not_modified, backoff_until_unix, consecutive_failures,
                    rate_limited, window_start_unix
             FROM forge_api_windows WHERE window_start_unix = ?1",
        [start],
        |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        },
    )?;
    let carrier: Option<(i64, i64, Option<i64>, i64)> = if current_start == start {
        None
    } else {
        let current = tx
            .query_row(
                "SELECT window_start_unix, requests, backoff_until_unix,
                        consecutive_failures
                 FROM forge_api_windows WHERE window_start_unix = ?1",
                [current_start],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        match current {
            Some(current) => Some(current),
            None => tx
                .query_row(
                    "SELECT window_start_unix, requests, backoff_until_unix,
                            consecutive_failures
                     FROM forge_api_windows ORDER BY window_start_unix DESC LIMIT 1",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .optional()?,
        }
    };
    let (facts_start, facts_requests, facts_backoff, facts_failures) = carrier
        .as_ref()
        .map_or((row.5, row.0, row.2, row.3), |carrier| {
            (carrier.0, carrier.1, carrier.2, carrier.3)
        });
    let facts = thala_domain::forge::ExternalApiBudgetFacts {
        window_start_unix: u64::try_from(facts_start)
            .map_err(|_| StoreError::InvalidData("forge window start 為負值".into()))?,
        window_secs,
        limit_requests,
        used_requests: u32::try_from(facts_requests)
            .map_err(|_| StoreError::InvalidData("forge request count 超出 u32".into()))?,
        backoff_until_unix: facts_backoff
            .map(|value| {
                u64::try_from(value)
                    .map_err(|_| StoreError::InvalidData("forge backoff 為負值".into()))
            })
            .transpose()?,
        consecutive_failures: u32::try_from(facts_failures)
            .map_err(|_| StoreError::InvalidData("forge failure count 超出 u32".into()))?,
    };
    let next = thala_domain::forge::forge_budget_after(&facts, response, now_unix);
    let not_modified = row.1
        + i64::from(matches!(
            response,
            thala_domain::forge::ForgeResponseKind::NotModified
        ));
    let rate_limited = row.4
        + i64::from(matches!(
            response,
            thala_domain::forge::ForgeResponseKind::Forbidden { .. }
                | thala_domain::forge::ForgeResponseKind::TooManyRequests { .. }
        ));
    tx.execute(
        "UPDATE forge_api_windows SET not_modified = ?1, rate_limited = ?2,
           backoff_until_unix = ?3, consecutive_failures = ?4
         WHERE window_start_unix = ?5",
        params![
            not_modified,
            rate_limited,
            next.backoff_until_unix
                .map(|value| sqlite_units(value, "forge backoff time"))
                .transpose()?,
            next.consecutive_failures,
            start,
        ],
    )?;
    if let Some((carrier_start, _, _, _)) = carrier.filter(|carrier| carrier.0 != start) {
        tx.execute(
            "UPDATE forge_api_windows SET backoff_until_unix = ?1,
               consecutive_failures = ?2 WHERE window_start_unix = ?3",
            params![
                next.backoff_until_unix
                    .map(|value| sqlite_units(value, "forge backoff time"))
                    .transpose()?,
                next.consecutive_failures,
                carrier_start,
            ],
        )?;
    }
    Ok(())
}

/// Clear a spawn-pending marker only after the daemon has established that no process started.
pub fn clear_launch_pending(
    connection: &rusqlite::Connection,
    job: &JobRef,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        let row: Option<(String, String, i64, Option<i64>)> = tx
            .query_row(
                "SELECT claim_id, state, is_current, launch_pending_seq
                 FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                params![job.job.as_ref(), job.attempt],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let Some((claim_text, state, is_current, pending)) = row else {
            return Err(StoreError::InvalidData(format!("job 不存在：{}", job.job)));
        };
        if state != "ready" {
            return Err(StoreError::InvalidData(
                "launch 中登記只能由 Ready job 清除".into(),
            ));
        }
        if pending.is_none() {
            return Ok(());
        }
        tx.execute(
            "UPDATE jobs SET launch_pending_seq = NULL WHERE job_id = ?1 AND attempt = ?2",
            params![job.job.as_ref(), job.attempt],
        )?;
        let claim = ClaimId::from(claim_text);
        if is_current == 0 || !crate::facts::load_claim_row_is_open(tx, &claim)? {
            release_unlaunched_uid_lease_tx(tx, job)?;
            release_unlaunched_api_reservation_tx(tx, job, &claim)?;
        } else if pauses::is_paused(tx, &claim)? {
            // 套用暫停時此 job 正在啟動，尚不能釋放。現在才確認程序從未啟動，
            // 必須同時撤銷 Ready，否則下一輪 daemon 仍可重新取得啟動資格。
            return supersede_ready_job_tx(tx, job, current_unix_seconds());
        }
        insert_notification_tx(
            tx,
            Some(&claim),
            NotificationKind::NextStepChanged,
            current_facts_seq(tx)?,
            current_unix_seconds(),
        )?;
        Ok(())
    })
}

/// Release a current Ready job's reservation using the M1 ledger transition chain.
pub fn supersede_ready_job(
    connection: &rusqlite::Connection,
    job: &JobRef,
    now_unix: u64,
) -> Result<(), StoreError> {
    immediate(connection, |tx| supersede_ready_job_tx(tx, job, now_unix))
}

/// 僅在 job 仍為目前的 Ready job 時執行 supersede；過期 facts 回傳 false。
pub fn supersede_ready_job_if_current(
    connection: &rusqlite::Connection,
    job: &JobRef,
    now_unix: u64,
) -> Result<bool, StoreError> {
    immediate(connection, |tx| {
        let current_ready: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM jobs WHERE job_id = ?1 AND attempt = ?2 AND state = 'ready' AND is_current = 1)",
            params![job.job.as_ref(), job.attempt],
            |row| row.get(0),
        )?;
        if !current_ready {
            return Ok(false);
        }
        supersede_ready_job_tx(tx, job, now_unix)?;
        Ok(true)
    })
}

/// Persist one usage row per attempt. Replaying identical usage is idempotent; conflicting
/// values for the same attempt are rejected without replacing the original observation.
#[allow(clippy::type_complexity)]
pub fn record_job_usage(
    connection: &rusqlite::Connection,
    usage: &thala_domain::budget::UsageRecord,
    settled_units: thala_domain::budget::Units,
    overrun_units: thala_domain::budget::Units,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        record_job_usage_tx(tx, usage, settled_units, overrun_units)
    })
}

#[allow(clippy::type_complexity)]
fn record_job_usage_tx(
    tx: &Transaction<'_>,
    usage: &thala_domain::budget::UsageRecord,
    settled_units: thala_domain::budget::Units,
    overrun_units: thala_domain::budget::Units,
) -> Result<(), StoreError> {
    let derived = job_usage_settlement_tx(tx, usage)?;
    if settled_units != derived.settle || overrun_units != derived.overrun {
        return Err(StoreError::InvalidData(
            "job usage settled_units／overrun_units 與觀測用量及預留不一致".into(),
        ));
    }
    let existing: Option<(String, String, String, i64, i64, i64, i64, Option<i64>, i64, i64)> = tx
            .query_row(
                "SELECT agent_harness, agent_model, source, input_tokens, output_tokens,
                        cache_read_tokens, cache_write_tokens, cost_micros, settled_units, overrun_units
                 FROM job_usage WHERE job_id = ?1 AND attempt = ?2",
                params![usage.job.job.as_ref(), usage.job.attempt],
                |row| {
                    Ok((
                        row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?,
                        row.get(5)?, row.get(6)?, row.get(7)?, row.get(8)?, row.get(9)?,
                    ))
                },
            )
            .optional()?;
    let fields = (
        usage.agent_model.harness.clone(),
        usage.agent_model.model.clone(),
        enum_tag(&usage.source)?,
        sqlite_units(usage.input_tokens, "input tokens")?,
        sqlite_units(usage.output_tokens, "output tokens")?,
        sqlite_units(usage.cache_read_tokens, "cache read tokens")?,
        sqlite_units(usage.cache_write_tokens, "cache write tokens")?,
        usage
            .cost_micros
            .map(|value| sqlite_units(value, "usage cost"))
            .transpose()?,
        sqlite_units(settled_units.0, "settled usage")?,
        sqlite_units(overrun_units.0, "usage overrun")?,
    );
    if let Some(existing) = existing {
        if existing == fields {
            return Ok(());
        }
        return Err(StoreError::InvalidData(
            "job usage 重放內容與已記錄值不同".into(),
        ));
    }
    let job_binding: Option<(String, String)> = tx
        .query_row(
            "SELECT agent_harness, agent_model FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            params![usage.job.job.as_ref(), usage.job.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if job_binding.as_ref()
        != Some(&(
            usage.agent_model.harness.clone(),
            usage.agent_model.model.clone(),
        ))
    {
        return Err(StoreError::InvalidData(
            "job usage harness/model 與 job binding 不一致".into(),
        ));
    }
    let recorded_seq = allocate_seq(tx)?;
    witness_bump(
        tx,
        "job_usage",
        tx.execute(
            "INSERT INTO job_usage(job_id, attempt, agent_harness, agent_model, source,
               input_tokens, output_tokens, cache_read_tokens, cache_write_tokens,
               settled_units, overrun_units, cost_micros, recorded_seq)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                usage.job.job.as_ref(),
                usage.job.attempt,
                fields.0,
                fields.1,
                fields.2,
                fields.3,
                fields.4,
                fields.5,
                fields.6,
                fields.8,
                fields.9,
                fields.7,
                recorded_seq,
            ],
        )?,
    )?;
    Ok(())
}

fn job_usage_settlement_tx(
    tx: &Transaction<'_>,
    usage: &thala_domain::budget::UsageRecord,
) -> Result<thala_domain::budget::SettlementOutcome, StoreError> {
    let api_reservation: Option<(String, String, String, String, String, i64)> = tx
        .query_row(
            "SELECT r.budget_id, r.reservation_id, r.profile, b.scope, b.unit_kind, l.amount
             FROM job_api_reservations r
             JOIN budgets b ON b.budget_id = r.budget_id
             JOIN budget_ledger l ON l.budget_id = r.budget_id
                                AND l.reservation_id = r.reservation_id
                                AND l.kind = 'reserve'
             WHERE r.job_id = ?1 AND r.attempt = ?2",
            params![usage.job.job.as_ref(), usage.job.attempt],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .optional()?;
    if let Some((budget_id, reservation_id, profile, scope, unit_kind, reserved)) = api_reservation
    {
        if scope != "api" || unit_kind != "kilo_tokens" {
            return Err(StoreError::InvalidData(
                "job API reservation 的 budget 類型不一致".into(),
            ));
        }
        if reservation_id != thala_domain::budget::api_reservation_id(&usage.job).as_ref() {
            return Err(StoreError::InvalidData(
                "job API reservation id 與 attempt 不一致".into(),
            ));
        }
        let expected_provider = thala_domain::budget::api_budget_provider(&profile);
        let actual_provider: String = tx.query_row(
            "SELECT provider FROM budgets WHERE budget_id = ?1",
            [&budget_id],
            |row| row.get(0),
        )?;
        if actual_provider != expected_provider {
            return Err(StoreError::InvalidData(
                "job API reservation profile 與 budget provider 不一致".into(),
            ));
        }
        let reserved = u64::try_from(reserved)
            .map_err(|_| StoreError::InvalidData("API reservation 為負值".into()))?;
        return Ok(thala_domain::budget::settlement_for(
            thala_domain::budget::BudgetUnitKind::KiloTokens,
            thala_domain::budget::Units(reserved),
            Some(usage),
        ));
    }

    let claim: Option<String> = tx
        .query_row(
            "SELECT claim_id FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            params![usage.job.job.as_ref(), usage.job.attempt],
            |row| row.get(0),
        )
        .optional()?;
    let Some(claim) = claim else {
        return Err(StoreError::InvalidData("job usage 找不到 job".into()));
    };

    let reservation: Option<(String, i64)> = tx
        .query_row(
            "SELECT b.unit_kind, l.amount
             FROM jobs j
             JOIN budgets b ON b.claim_id = j.claim_id AND b.scope = 'claim'
             JOIN budget_ledger l ON l.budget_id = b.budget_id
                                AND l.reservation_id = j.reservation_id
                                AND l.kind = 'reserve'
             WHERE j.job_id = ?1 AND j.attempt = ?2",
            params![usage.job.job.as_ref(), usage.job.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((unit_kind, reserved)) = reservation else {
        let has_claim_budget: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM budgets WHERE claim_id = ?1 AND scope = 'claim')",
            [&claim],
            |row| row.get(0),
        )?;
        if has_claim_budget {
            return Err(StoreError::InvalidData(
                "job usage 找不到 claim budget 預留".into(),
            ));
        }
        return Ok(thala_domain::budget::settlement_for(
            thala_domain::budget::BudgetUnitKind::JobUnits,
            thala_domain::budget::Units(0),
            Some(usage),
        ));
    };
    if unit_kind != "job_units" {
        return Err(StoreError::InvalidData(
            "claim budget unit_kind 不是 job_units".into(),
        ));
    }
    let reserved = u64::try_from(reserved)
        .map_err(|_| StoreError::InvalidData("claim reservation 為負值".into()))?;
    Ok(thala_domain::budget::settlement_for(
        thala_domain::budget::BudgetUnitKind::JobUnits,
        thala_domain::budget::Units(reserved),
        Some(usage),
    ))
}

fn sqlite_units(value: u64, label: &str) -> Result<i64, StoreError> {
    i64::try_from(value)
        .map_err(|_| StoreError::InvalidData(format!("{label} 超出 SQLite INTEGER 範圍")))
}

fn release_subscription_reservation_tx(
    tx: &Transaction<'_>,
    job: &JobRef,
) -> Result<(), StoreError> {
    let active: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM subscription_reservations
         WHERE job_id = ?1 AND attempt = ?2 AND released_seq IS NULL)",
        params![job.job.as_ref(), job.attempt],
        |row| row.get(0),
    )?;
    if active {
        let seq = allocate_seq(tx)?;
        tx.execute(
            "UPDATE subscription_reservations SET released_seq = ?1
             WHERE job_id = ?2 AND attempt = ?3 AND released_seq IS NULL",
            params![seq, job.job.as_ref(), job.attempt],
        )?;
    }
    Ok(())
}

fn supersede_ready_job_tx(
    tx: &Transaction<'_>,
    job: &JobRef,
    now_unix: u64,
) -> Result<(), StoreError> {
    let row: Option<(String, String, i64, String, Option<i64>)> = tx
        .query_row(
            "SELECT claim_id, state, is_current, reservation_id, launch_pending_seq
             FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            params![job.job.as_ref(), job.attempt],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()?;
    let Some((claim, state, is_current, reservation, launch_pending_seq)) = row else {
        return Err(StoreError::InvalidData(format!("job 不存在：{}", job.job)));
    };
    if state != "ready" {
        return Err(StoreError::InvalidData(
            "supersede_ready_job 只接受 Ready job".into(),
        ));
    }
    tx.execute(
        "UPDATE jobs SET is_current = 0 WHERE job_id = ?1 AND attempt = ?2 AND is_current = 1",
        params![job.job.as_ref(), job.attempt],
    )?;
    release_subscription_reservation_tx(tx, job)?;

    let claim = ClaimId::from(claim);
    if launch_pending_seq.is_none() {
        release_unlaunched_uid_lease_tx(tx, job)?;
        release_unlaunched_api_reservation_tx(tx, job, &claim)?;
    }
    let reservation = thala_domain::ids::ReservationId::from(reservation);
    let entries = crate::facts::load_reservation_ledger(tx, &claim, &reservation)?;
    let last = entries.last();
    if let Some(reserve) =
        last.filter(|entry| entry.kind == thala_domain::budget::LedgerKind::Reserve)
    {
        let budget = crate::facts::load_budgets(tx, &claim)?
            .into_iter()
            .find(|budget| budget.id == reserve.budget)
            .ok_or_else(|| StoreError::InvalidData("reservation budget 不存在".into()))?;
        let settlement_key = thala_domain::budget::SettlementKey::new(format!(
            "{}:{}:superseded",
            job.job, job.attempt
        ));
        for (suffix, kind, amount, key) in [
            ("bind", thala_domain::budget::LedgerKind::Bind, 0, None),
            (
                "settle",
                thala_domain::budget::LedgerKind::Settle,
                0,
                Some(settlement_key),
            ),
            (
                "release",
                thala_domain::budget::LedgerKind::Release,
                reserve.amount.0,
                None,
            ),
        ] {
            let entry = LedgerEntry {
                id: LedgerEntryId::from(format!("{}:{}:{suffix}", job.job, job.attempt)),
                budget: reserve.budget.clone(),
                reservation: reservation.clone(),
                kind,
                amount: thala_domain::budget::Units(amount),
                job: matches!(
                    kind,
                    thala_domain::budget::LedgerKind::Bind
                        | thala_domain::budget::LedgerKind::Settle
                )
                .then(|| job.clone()),
                settlement_key: key,
                seq: Seq(allocate_seq(tx)? as u64),
            };
            validate_stored_ledger(tx, &claim, &budget, &entry, "supersede")?;
            insert_ledger_entry_tx(tx, &entry)?;
        }
    }
    if is_current != 0 {
        insert_notification_tx(
            tx,
            Some(&claim),
            NotificationKind::NextStepChanged,
            current_facts_seq(tx)?,
            now_unix,
        )?;
    }
    Ok(())
}

fn release_unlaunched_uid_lease_tx(tx: &Transaction<'_>, job: &JobRef) -> Result<(), StoreError> {
    // ISO-1：owner 裁決不代表已清理；每個 phase 的事故都必須有 cleanup 證據。
    // 保持 UID 持有並回報，讓 supersede／cancel／clear_launch_pending 的交易照常完成。
    let cleanup_pending: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM isolation_incidents i
         WHERE i.job_id = ?1 AND i.attempt = ?2
           AND NOT EXISTS (SELECT 1 FROM isolation_incident_cleanups c
                           WHERE c.incident_id = i.incident_id))",
        params![job.job.as_ref(), job.attempt],
        |row| row.get(0),
    )?;
    if cleanup_pending {
        eprintln!(
            "UID lease 保持持有：job {} attempt {} 仍有未清理的隔離事故",
            job.job, job.attempt
        );
        return Ok(());
    }
    let exists: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM uid_leases
         WHERE job_id = ?1 AND attempt = ?2 AND released_seq IS NULL)",
        params![job.job.as_ref(), job.attempt],
        |row| row.get(0),
    )?;
    if exists {
        let seq = allocate_seq(tx)?;
        tx.execute(
            "UPDATE uid_leases SET released_seq = ?1, release_reason = 'superseded_before_launch'
             WHERE job_id = ?2 AND attempt = ?3 AND released_seq IS NULL",
            params![seq, job.job.as_ref(), job.attempt],
        )?;
    }
    Ok(())
}

fn release_unlaunched_api_reservation_tx(
    tx: &Transaction<'_>,
    job: &JobRef,
    claim: &ClaimId,
) -> Result<(), StoreError> {
    let reservation: Option<(String, String, String, String, i64)> = tx
        .query_row(
            "SELECT r.budget_id, r.reservation_id, r.profile, b.provider, b.limit_units
             FROM job_api_reservations r JOIN budgets b ON b.budget_id = r.budget_id
             WHERE r.job_id = ?1 AND r.attempt = ?2",
            params![job.job.as_ref(), job.attempt],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()?;
    let Some((budget_id, reservation_id, profile, provider, limit)) = reservation else {
        return Ok(());
    };
    let reservation_id = thala_domain::ids::ReservationId::from(reservation_id);
    let mut reservation_history =
        crate::facts::load_reservation_ledger(tx, claim, &reservation_id)?;
    let Some(last) = reservation_history.last() else {
        return Err(StoreError::InvalidData(
            "API reservation 缺少 ledger 歷程".into(),
        ));
    };
    if last.kind != thala_domain::budget::LedgerKind::Reserve {
        return Ok(());
    }
    let budget = Budget::new(
        thala_domain::ids::BudgetId::from(budget_id),
        thala_domain::budget::BudgetScope::Api,
        BudgetOwner::Api { provider },
        thala_domain::budget::Units(
            u64::try_from(limit)
                .map_err(|_| StoreError::InvalidData("API budget limit 為負值".into()))?,
        ),
    )
    .map_err(|error| StoreError::InvalidData(error.to_string()))?;
    let settlement_key = thala_domain::budget::SettlementKey::new(format!(
        "{}:{}:api-superseded",
        job.job, job.attempt
    ));
    for (suffix, kind, amount, key) in [
        ("bind", thala_domain::budget::LedgerKind::Bind, 0, None),
        (
            "settle",
            thala_domain::budget::LedgerKind::Settle,
            0,
            Some(settlement_key),
        ),
        (
            "release",
            thala_domain::budget::LedgerKind::Release,
            last.amount.0,
            None,
        ),
    ] {
        let entry = LedgerEntry {
            id: LedgerEntryId::from(format!(
                "{}:{}:api-superseded-{suffix}",
                job.job, job.attempt
            )),
            budget: budget.id.clone(),
            reservation: reservation_id.clone(),
            kind,
            amount: thala_domain::budget::Units(amount),
            job: matches!(
                kind,
                thala_domain::budget::LedgerKind::Bind | thala_domain::budget::LedgerKind::Settle
            )
            .then(|| job.clone()),
            settlement_key: key,
            seq: Seq(allocate_seq(tx)? as u64),
        };
        ledger_apply(&budget, &reservation_history, &entry)
            .map_err(|error| ledger_store_error("supersede API reservation", error))?;
        insert_ledger_entry_tx(tx, &entry)?;
        reservation_history.push(entry);
    }
    // Keep the profile binding read above part of the validated reservation identity.
    if profile.is_empty() {
        return Err(StoreError::InvalidData(
            "API reservation profile 不可為空".into(),
        ));
    }
    Ok(())
}

/// Persist a daemon-confirmed process-tree exit for the exact launch instance.
pub fn record_process_tree_exit(
    connection: &rusqlite::Connection,
    job: &JobRef,
    instance: &str,
    reason: &str,
) -> Result<(), StoreError> {
    if !matches!(reason, "tree_exited" | "runtime_instance_changed") {
        return Err(StoreError::InvalidData(
            "process tree exit reason 不在清單".into(),
        ));
    }
    immediate(connection, |tx| {
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM process_tree_exits WHERE job_id = ?1 AND attempt = ?2)",
            params![job.job.as_ref(), job.attempt],
            |row| row.get(0),
        )?;
        if exists {
            return Ok(());
        }
        let claim: String = tx.query_row(
            "SELECT claim_id FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            params![job.job.as_ref(), job.attempt],
            |row| row.get(0),
        )?;
        let observed_seq = allocate_seq(tx)?;
        witness_bump(tx, "process_tree_exits", tx.execute(
            "INSERT INTO process_tree_exits(job_id, attempt, runtime_instance_id, origin, reason, observed_seq)
             VALUES (?1, ?2, ?3, 'daemon', ?4, ?5)",
            params![job.job.as_ref(), job.attempt, instance, reason, observed_seq],
        )?)?;
        insert_notification_tx(
            tx,
            Some(&ClaimId::from(claim)),
            NotificationKind::NextStepChanged,
            current_facts_seq(tx)?,
            current_unix_seconds(),
        )?;
        Ok(())
    })
}

/// Persist the launch envelope after spawn; stale launches are recorded then cancelled atomically.
pub fn launch_job(
    connection: &rusqlite::Connection,
    job: &JobRef,
    envelope: &RuntimeEnvelope,
    launched_unix: u64,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        let claim_text: String = tx.query_row(
            "SELECT claim_id FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            params![job.job.as_ref(), job.attempt],
            |row| row.get(0),
        )?;
        let claim = ClaimId::from(claim_text);
        let stored = crate::facts::load_job(tx, &claim, job)?
            .ok_or_else(|| StoreError::InvalidData("job 不存在".into()))?;
        if stored.last_runtime_envelope.as_ref() == Some(envelope) {
            return Ok(());
        }
        if stored.state != thala_domain::job::JobState::Ready {
            return Err(StoreError::InvalidData(format!(
                "launch envelope 與既有 runtime fact 不同：{}@{}",
                job.job, job.attempt
            )));
        }
        let claim_open = stored.current && crate::facts::load_claim_row_is_open(tx, &claim)?;
        let entries = crate::facts::load_reservation_ledger(tx, &claim, &stored.reservation)?;
        let last = entries.last();
        let should_bind = claim_open
            && last.is_some_and(|entry| entry.kind == thala_domain::budget::LedgerKind::Reserve);

        tx.execute(
            "UPDATE jobs SET state = 'launched', runtime_instance_id = ?1, pid = ?2,
             process_start_time = ?3, process_group_id = ?4, nonce = ?5, launched_unix = ?6
             WHERE job_id = ?7 AND attempt = ?8 AND state = 'ready'",
            params![
                envelope.runtime_instance_id,
                i64::try_from(envelope.pid)
                    .map_err(|_| StoreError::InvalidData("runtime pid 超出範圍".into()))?,
                i64::try_from(envelope.process_start_time)
                    .map_err(|_| StoreError::InvalidData("runtime start 超出範圍".into()))?,
                i64::try_from(envelope.process_group_id)
                    .map_err(|_| StoreError::InvalidData("runtime group 超出範圍".into()))?,
                envelope.nonce,
                i64::try_from(launched_unix)
                    .map_err(|_| StoreError::InvalidData("launch 時間超出範圍".into()))?,
                job.job.as_ref(),
                job.attempt,
            ],
        )?;

        if should_bind {
            let reserve = last.expect("the bind precondition selected a Reserve entry");
            let budget = crate::facts::load_budgets(tx, &claim)?
                .into_iter()
                .find(|budget| budget.id == reserve.budget)
                .ok_or_else(|| StoreError::InvalidData("reservation budget 不存在".into()))?;
            let bind = LedgerEntry {
                id: LedgerEntryId::from(format!("{}:{}:bind", job.job, job.attempt)),
                budget: reserve.budget.clone(),
                reservation: stored.reservation.clone(),
                kind: thala_domain::budget::LedgerKind::Bind,
                amount: thala_domain::budget::Units(0),
                job: Some(job.clone()),
                settlement_key: None,
                seq: Seq(allocate_seq(tx)? as u64),
            };
            validate_stored_ledger(tx, &claim, &budget, &bind, "Bind")?;
            insert_ledger_entry_tx(tx, &bind)?;
        } else {
            let reason = if crate::facts::load_claim_row_is_open(tx, &claim)? {
                "stale_attempt"
            } else {
                "claim_rejected"
            };
            insert_cancel_request_tx(tx, job, reason, "launch 與取消競態", "core")?;
            insert_notification_tx(
                tx,
                Some(&claim),
                NotificationKind::JobCancelRequested,
                current_facts_seq(tx)?,
                launched_unix,
            )?;
        }
        bind_api_reservation_tx(tx, job, &claim)?;
        insert_notification_tx(
            tx,
            Some(&claim),
            NotificationKind::JobLaunched,
            current_facts_seq(tx)?,
            launched_unix,
        )?;
        Ok(())
    })
}

fn bind_api_reservation_tx(
    tx: &Transaction<'_>,
    job: &JobRef,
    claim: &ClaimId,
) -> Result<(), StoreError> {
    let reservation: Option<(String, String)> = tx
        .query_row(
            "SELECT budget_id, reservation_id FROM job_api_reservations
             WHERE job_id = ?1 AND attempt = ?2",
            params![job.job.as_ref(), job.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((budget_id, reservation_id)) = reservation else {
        return Ok(());
    };
    let reservation_id = thala_domain::ids::ReservationId::from(reservation_id);
    let entries = crate::facts::load_reservation_ledger(tx, claim, &reservation_id)?;
    let Some(last) = entries.last() else {
        return Err(StoreError::InvalidData(
            "API reservation 缺少 ledger 歷程".into(),
        ));
    };
    if last.kind == thala_domain::budget::LedgerKind::Bind {
        return Ok(());
    }
    if last.kind != thala_domain::budget::LedgerKind::Reserve {
        return Err(StoreError::InvalidData(
            "launch API reservation 必須從 Reserve 綁定".into(),
        ));
    }
    let budget = crate::facts::load_budgets(tx, claim)?
        .into_iter()
        .find(|budget| budget.id.as_ref() == budget_id)
        .ok_or_else(|| StoreError::InvalidData("API reservation budget 不存在".into()))?;
    let bind = LedgerEntry {
        id: LedgerEntryId::from(format!("{}:{}:api-bind", job.job, job.attempt)),
        budget: budget.id.clone(),
        reservation: reservation_id,
        kind: thala_domain::budget::LedgerKind::Bind,
        amount: thala_domain::budget::Units(0),
        job: Some(job.clone()),
        settlement_key: None,
        seq: Seq(allocate_seq(tx)? as u64),
    };
    validate_stored_ledger(tx, claim, &budget, &bind, "API Bind")?;
    insert_ledger_entry_tx(tx, &bind)
}

/// Persist a durable cancel intent and invalidate the job unless this is only a timeout.
pub fn request_job_cancel(
    connection: &rusqlite::Connection,
    intent: &CancelIntent,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        let claim: String = tx.query_row(
            "SELECT claim_id FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            params![intent.job.job.as_ref(), intent.job.attempt],
            |row| row.get(0),
        )?;
        let reason = match intent.reason {
            thala_domain::job::CancelReason::ClaimRejected => "claim_rejected",
            thala_domain::job::CancelReason::Timeout => "timeout",
            thala_domain::job::CancelReason::AuthorizationTightened => "authorization_tightened",
            thala_domain::job::CancelReason::StaleAttempt => "stale_attempt",
        };
        let origin = enum_tag(&intent.origin)?;
        let inserted =
            insert_cancel_request_tx(tx, &intent.job, reason, intent.detail.as_str(), &origin)?;
        if intent.reason != thala_domain::job::CancelReason::Timeout {
            tx.execute(
                "UPDATE jobs SET is_current = 0 WHERE job_id = ?1 AND attempt = ?2",
                params![intent.job.job.as_ref(), intent.job.attempt],
            )?;
        }
        if inserted {
            insert_notification_tx(
                tx,
                Some(&ClaimId::from(claim)),
                NotificationKind::JobCancelRequested,
                current_facts_seq(tx)?,
                current_unix_seconds(),
            )?;
        }
        Ok(())
    })
}

fn insert_cancel_request_tx(
    tx: &Transaction<'_>,
    job: &JobRef,
    reason: &str,
    detail: &str,
    origin: &str,
) -> Result<bool, StoreError> {
    let exists: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM job_cancel_requests WHERE job_id = ?1 AND attempt = ?2)",
        params![job.job.as_ref(), job.attempt],
        |row| row.get(0),
    )?;
    if exists {
        return Ok(false);
    }
    let requested_seq = allocate_seq(tx)?;
    witness_bump(tx, "job_cancel_requests", tx.execute(
        "INSERT INTO job_cancel_requests(job_id, attempt, reason_kind, detail, origin, requested_seq)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![job.job.as_ref(), job.attempt, reason, detail, origin, requested_seq],
    )?)?;
    Ok(true)
}

/// Insert an evidence observation. Accepted observations receive their own sequence.
pub fn insert_evidence(
    connection: &rusqlite::Connection,
    evidence: &Evidence,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        if !evidence_representable(evidence) {
            return Err(StoreError::InvalidData(
                "evidence 無法由 M2 schema 表示".into(),
            ));
        }
        if evidence.accepted {
            validate_evidence_admission_tx(tx, evidence)?;
        }
        insert_evidence_tx(tx, evidence)
    })
}

/// Insert evidence as unaccepted while reserving its accepted sequence for the testkit fixture writer.
#[cfg(feature = "fixtures")]
pub fn insert_evidence_pending(
    connection: &rusqlite::Connection,
    evidence: &Evidence,
) -> Result<Seq, StoreError> {
    if !evidence.accepted {
        return Err(StoreError::InvalidData(
            "insert_evidence_pending 需要 accepted evidence".into(),
        ));
    }
    immediate(connection, |tx| {
        let mut pending = evidence.clone();
        pending.accepted = false;
        insert_evidence_tx(tx, &pending)?;
        let seq = allocate_seq(tx)?;
        u64::try_from(seq)
            .map(Seq)
            .map_err(|_| StoreError::InvalidData(format!("SQLite 序號為負值：{seq}")))
    })
}

/// Insert accepted evidence directly for legacy fixture facts that intentionally predate
/// admission checks. Production code must use `insert_evidence` or `accept_evidence`.
/// This wp4-dev-03 fixture escape hatch is scheduled for `cfg(feature = "fixtures")` in M3.
#[cfg(feature = "fixtures")]
pub fn insert_evidence_fixture_accepted(
    connection: &rusqlite::Connection,
    evidence: &Evidence,
) -> Result<(), StoreError> {
    if !evidence.accepted {
        return Err(StoreError::InvalidData(
            "insert_evidence_fixture_accepted 需要 accepted evidence".into(),
        ));
    }
    immediate(connection, |tx| insert_evidence_tx(tx, evidence))
}

pub(crate) fn insert_evidence_tx(
    tx: &Transaction<'_>,
    evidence: &Evidence,
) -> Result<(), StoreError> {
    let created_seq = allocate_seq(tx)?;
    let accepted_seq = if evidence.accepted {
        Some(allocate_seq(tx)?)
    } else {
        None
    };
    insert_evidence_at_seq_tx(tx, evidence, created_seq, accepted_seq)
}

fn insert_evidence_at_seq_tx(
    tx: &Transaction<'_>,
    evidence: &Evidence,
    created_seq: i64,
    accepted_seq: Option<i64>,
) -> Result<(), StoreError> {
    let (subject_kind, subject_id, subject_right_id) = match &evidence.subject {
        thala_domain::evidence::EvidenceSubject::Candidate(id) => {
            ("candidate", id.as_ref().to_owned(), None)
        }
        thala_domain::evidence::EvidenceSubject::ShipCandidate(id) => {
            ("ship_candidate", id.as_ref().to_owned(), None)
        }
        thala_domain::evidence::EvidenceSubject::Spec(version) => (
            "spec",
            format!("{}:{}", version.spec_id, version.version),
            None,
        ),
        thala_domain::evidence::EvidenceSubject::CandidatePair { left, right } => (
            "candidate_pair",
            left.as_ref().to_owned(),
            Some(right.as_ref()),
        ),
        thala_domain::evidence::EvidenceSubject::Plan { plan, revision } => {
            ("plan", format!("{}@{}", plan, revision), None)
        }
    };
    let (producer_kind, gate, review_round) = match evidence.producer {
        thala_domain::evidence::EvidenceProducer::Gate { identity } => {
            ("gate", Some(identity.0.to_string()), None)
        }
        thala_domain::evidence::EvidenceProducer::Reviewer { round } => {
            ("reviewer", None, Some(round))
        }
    };
    let (verdict, findings, winner) = match &evidence.verdict {
        EvidenceVerdict::Pass => ("pass", "[]".to_owned(), None),
        EvidenceVerdict::Fail { findings } => ("fail", json(findings)?, None),
        EvidenceVerdict::Preferred { winner } => {
            ("preferred", "[]".to_owned(), Some(winner.as_ref()))
        }
    };
    witness_bump(tx, "evidence", tx.execute(
        "INSERT INTO evidence(evidence_id, claim_id, subject_kind, subject_id, subject_right_id, producer_kind, gate_identity, review_round, origin_job_id, origin_attempt, criteria_json, required_surfaces_json, verdict, winner_candidate_id, findings_json, provenance_json, freshness_json, accepted, created_seq, accepted_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)",
        params![evidence.id.as_ref(), evidence.claim.as_ref(), subject_kind, subject_id, subject_right_id, producer_kind, gate, review_round, evidence.origin.job.as_ref(), evidence.origin.attempt, json(&evidence.criteria)?, json(&evidence.required_surfaces)?, verdict, winner, findings, json(&evidence.provenance)?, evidence.freshness.as_ref().map(json).transpose()?, i64::from(evidence.accepted), created_seq, accepted_seq],
    )?)?;
    Ok(())
}

/// Accept previously unaccepted evidence exactly once.
pub fn accept_evidence(
    connection: &rusqlite::Connection,
    evidence: &EvidenceId,
) -> Result<(), StoreError> {
    immediate(connection, |tx| accept_evidence_tx(tx, evidence))
}

/// Accept staged fixture evidence at its reserved sequence, relying on the G1 trigger for the
/// applied/completed/terminal-exit invariant. Domain-level admissibility remains in
/// `accept_evidence` for production transitions.
#[cfg(feature = "fixtures")]
pub fn accept_evidence_g1_at_seq(
    connection: &rusqlite::Connection,
    evidence: &EvidenceId,
    accepted_seq: Seq,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        let producer_kind: String = tx.query_row(
            "SELECT producer_kind FROM evidence WHERE evidence_id = ?1",
            [evidence.as_ref()],
            |row| row.get(0),
        )?;
        if producer_kind != "gate" {
            return Err(StoreError::InvalidData(
                "G1 fixture acceptance 只適用於 gate evidence".into(),
            ));
        }
        let accepted_seq = sqlite_seq(accepted_seq)?;
        let changed = tx.execute(
            "UPDATE evidence SET accepted = 1, accepted_seq = ?1 WHERE evidence_id = ?2 AND accepted = 0",
            params![accepted_seq, evidence.as_ref()],
        )?;
        if changed != 1 {
            return Err(StoreError::InvalidData(format!(
                "evidence 不存在或已接受：{evidence}"
            )));
        }
        bump_sequence(tx, Seq(accepted_seq as u64))?;
        Ok(())
    })
}

fn accept_evidence_tx(tx: &Transaction<'_>, evidence: &EvidenceId) -> Result<(), StoreError> {
    let claim = claim_for_evidence_tx(tx, evidence)?;
    let value = crate::facts::load_evidence_by_id(tx, &claim, evidence)?
        .ok_or_else(|| StoreError::InvalidData(format!("evidence 不存在：{evidence}")))?;
    validate_evidence_admission_tx(tx, &value)?;
    let accepted_seq = allocate_seq(tx)?;
    let changed = tx.execute(
            "UPDATE evidence SET accepted = 1, accepted_seq = ?1 WHERE evidence_id = ?2 AND accepted = 0",
            params![accepted_seq, evidence.as_ref()],
        )?;
    if changed != 1 {
        return Err(StoreError::InvalidData(format!(
            "evidence 不存在或已接受：{evidence}"
        )));
    }
    Ok(())
}

fn validate_evidence_admission_tx(
    tx: &Transaction<'_>,
    evidence: &Evidence,
) -> Result<(), StoreError> {
    check_evidence_admission_tx(tx, evidence)?.map_err(StoreError::InvalidData)
}

fn evidence_origin_results_tx(
    tx: &Transaction<'_>,
    evidence: &Evidence,
) -> Result<Vec<(JobResult, ResultAcceptance)>, StoreError> {
    let mut statement = None;
    let mut paired_results = Vec::new();
    let mut classify = |result: JobResult| -> Result<(), StoreError> {
        let query = match &mut statement {
            Some(prepared) => prepared,
            None => statement.insert(tx.prepare(
                "SELECT acceptance, mismatch_json FROM job_results WHERE job_id = ?1 AND attempt = ?2 AND result_seq = ?3",
            )?),
        };
        let job = &result.binding.job;
        let (acceptance, mismatch): (String, Option<String>) = query.query_row(
            params![
                job.job.as_ref(),
                job.attempt,
                sqlite_seq(result.result_seq)?
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let acceptance = match acceptance.as_str() {
            "applied" => ResultAcceptance::Applied,
            "history_only" => ResultAcceptance::HistoryOnly(
                mismatch
                    .as_deref()
                    .map(serde_json::from_str)
                    .transpose()?
                    .unwrap_or_default(),
            ),
            other => {
                return Err(StoreError::InvalidData(format!(
                    "未知 job result acceptance：{other}"
                )))
            }
        };
        if *job == evidence.origin {
            paired_results.push((result, acceptance));
        }
        Ok(())
    };
    // 同一交易內逐筆核對 binding 指向的採信狀態。先記下第一個採信錯誤，
    // 仍解碼剩餘結果，讓後續 job result 的讀取失敗維持原本的優先順序。
    let mut status = Ok(());
    crate::facts::visit_job_results(tx, &evidence.claim, &mut |result| {
        if status.is_ok() {
            status = classify(result);
        }
    })?;
    status?;
    Ok(paired_results)
}

fn check_evidence_admission_tx(
    tx: &Transaction<'_>,
    evidence: &Evidence,
) -> Result<Result<(), String>, StoreError> {
    let Some(origin) = crate::facts::load_job(tx, &evidence.claim, &evidence.origin)? else {
        return Ok(Err("evidence origin job 不存在".into()));
    };
    let paired_results = evidence_origin_results_tx(tx, evidence)?;
    let repo = gate_scope::claim_repo(tx, &evidence.claim)?;
    let gate = crate::facts::load_repo_evidence_gate(tx, &repo, &evidence.producer)?;
    let candidates =
        crate::facts::load_matching_candidates(
            tx,
            &evidence.claim,
            &|id| match &evidence.subject {
                EvidenceSubject::Candidate(candidate) => candidate == id,
                EvidenceSubject::CandidatePair { left, right } => left == id || right == id,
                EvidenceSubject::ShipCandidate(_)
                | EvidenceSubject::Spec(_)
                | EvidenceSubject::Plan { .. } => false,
            },
        )?;
    Ok(evidence_admissible(
        evidence,
        &origin,
        &paired_results,
        gate.as_slice(),
        &candidates,
    )
    .map_err(|error| error.to_string()))
}

fn claim_for_evidence_tx(
    tx: &Transaction<'_>,
    evidence: &EvidenceId,
) -> Result<ClaimId, StoreError> {
    let claim: String = tx.query_row(
        "SELECT claim_id FROM evidence WHERE evidence_id = ?1",
        [evidence.as_ref()],
        |row| row.get(0),
    )?;
    Ok(ClaimId::from(claim))
}

/// Insert a preparation row; M1 stores only the immutable spec draft.
pub fn insert_preparation(
    connection: &rusqlite::Connection,
    preparation: &Preparation,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        let seq = allocate_seq(tx)?;
        witness_bump(tx, "preparations", tx.execute(
            "INSERT INTO preparations(preparation_id, spec_draft_json, created_seq) VALUES (?1, ?2, ?3)",
            params![preparation.id.as_ref(), json(&preparation.spec_draft)?, seq],
        )?)?;
        Ok(())
    })
}

/// Insert one judgment row using the schema's typed outcome columns.
pub fn insert_judgment(
    connection: &rusqlite::Connection,
    judgment: &Judgment,
) -> Result<(), StoreError> {
    immediate(connection, |tx| insert_judgment_tx(tx, judgment))
}

pub(crate) fn insert_judgment_tx(
    tx: &Transaction<'_>,
    judgment: &Judgment,
) -> Result<(), StoreError> {
    use thala_domain::judgment::{AskReason, JudgmentOutcome, JudgmentReply};
    let (reply_kind, answer_json, qualification_json) = match &judgment.reply {
        JudgmentReply::Answer {
            value,
            qualification,
        } => ("answer", Some(json(value)?), Some(json(qualification)?)),
        JudgmentReply::Unavailable => ("unavailable", None, None),
        JudgmentReply::NotQualified => ("not_qualified", None, None),
    };
    let (outcome, ask_reason) = match &judgment.outcome {
        JudgmentOutcome::Adopted => ("adopted", None),
        JudgmentOutcome::Fallback => ("fallback", None),
        JudgmentOutcome::AskMainAgent(reason) => {
            let tag = match reason {
                AskReason::Unavailable => "unavailable",
                AskReason::NotQualified => "not_qualified",
                AskReason::KeyMismatch { .. } => "key_mismatch",
                AskReason::NotAuthorized => "not_authorized",
                AskReason::NoDeterministicRule => "no_deterministic_rule",
            };
            ("ask_main_agent", Some(tag))
        }
    };
    // KeyMismatch carries two qualification keys; retain both in the otherwise optional column.
    let qualification_json = match &judgment.outcome {
        JudgmentOutcome::AskMainAgent(AskReason::KeyMismatch { .. }) => {
            Some(json(&judgment.outcome)?)
        }
        _ => qualification_json,
    };
    let seq = sqlite_seq(judgment.seq)?;
    bump_sequence(tx, judgment.seq)?;
    witness_bump(tx, "judgements", tx.execute(
        "INSERT INTO judgements(judgment_id, claim_id, point, request_json, reply_kind, answer_json, qualification_json, outcome, ask_reason, created_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![judgment.id.as_ref(), judgment.request.claim.as_ref().map(ClaimId::as_ref), enum_tag(&judgment.request.point)?, json(&judgment.request)?, reply_kind, answer_json, qualification_json, outcome, ask_reason, seq],
    )?)?;
    Ok(())
}

/// Insert one immutable main-agent decision. Derived approvals are validated by SQLite's P4 guards.
pub fn insert_decision(
    connection: &rusqlite::Connection,
    decision: &Decision,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        insert_decision_with_origin_tx(tx, decision, Some("core"))?;
        insert_notification_tx(
            tx,
            decision.claim.as_ref(),
            NotificationKind::DecisionRecorded,
            current_facts_seq(tx)?,
            current_unix_seconds(),
        )
    })
}

pub(crate) fn insert_decision_tx(
    tx: &Transaction<'_>,
    decision: &Decision,
) -> Result<(), StoreError> {
    insert_decision_with_origin_tx(tx, decision, Some("core"))
}

fn insert_decision_with_origin_tx(
    tx: &Transaction<'_>,
    decision: &Decision,
    origin: Option<&str>,
) -> Result<(), StoreError> {
    // 附說明的裁定仍是 finding 處置，駁回衝突解法仍是駁回。沿用既有 kind，不需更新 schema。
    let kind = match &decision.kind {
        DecisionKind::FindingRuling(_) => "finding_disposition_override".to_owned(),
        DecisionKind::ConflictResolutionRejected { .. } => "reject".to_owned(),
        kind => enum_tag(kind)?,
    };
    let (
        original,
        source,
        resolution_digest,
        reviewer_evidence,
        judgment,
        auth_version,
        not_retained_commit,
        not_retained_job,
        not_retained_attempt,
    ) = match &decision.kind {
        DecisionKind::FinalApproval(value) => (
            None,
            Some(value.source_candidate.as_ref()),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        ),
        DecisionKind::DerivedApproval {
            original,
            new_source,
            resolution_diff,
            reviewer_evidence,
            judgment,
            authorization_version,
        } => (
            Some(original.as_ref()),
            Some(new_source.as_ref()),
            Some(resolution_diff.to_string()),
            Some(reviewer_evidence.as_ref()),
            Some(judgment.as_ref()),
            Some(*authorization_version),
            None,
            None,
            None,
        ),
        DecisionKind::PlanAdopted { plan_review, .. } => (
            None,
            None,
            None,
            plan_review.as_ref().map(EvidenceId::as_ref),
            None,
            None,
            None,
            None,
            None,
        ),
        DecisionKind::CandidateSelected { selected, .. } => (
            None,
            Some(selected.as_ref()),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        ),
        DecisionKind::CandidateNotRetained { commit, job, .. } => (
            None,
            None,
            None,
            None,
            None,
            None,
            Some(commit.to_string()),
            Some(job.job.as_ref()),
            Some(job.attempt),
        ),
        _ => (None, None, None, None, None, None, None, None, None),
    };
    bump_sequence(tx, decision.seq)?;
    let content = match &decision.kind {
        DecisionKind::Reject { reason } => json(&serde_json::json!({"reason": reason.as_str()}))?,
        DecisionKind::ConflictResolutionRejected { resolution, reason } => {
            json(&serde_json::json!({"reason": reason.as_str(), "resolution": resolution}))?
        }
        _ => json(&decision.kind)?,
    };
    witness_bump(tx, "decisions", tx.execute(
        "INSERT INTO decisions(decision_id, claim_id, kind, content_json, original_decision_id, source_candidate_id, resolution_diff_digest, reviewer_evidence_id, judgment_id, authorization_version, not_retained_commit, not_retained_job_id, not_retained_attempt, origin, created_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        params![decision.id.as_ref(), decision.claim.as_ref().map(ClaimId::as_ref), kind, content, original, source, resolution_digest, reviewer_evidence, judgment, auth_version, not_retained_commit, not_retained_job, not_retained_attempt, origin, sqlite_seq(decision.seq)?],
    )?)?;
    insert_decision_clock_tx(tx, &decision.id)?;
    if let DecisionKind::CandidateSelected {
        selected,
        considered,
        ..
    } = &decision.kind
    {
        for candidate in considered.iter().filter(|candidate| *candidate != selected) {
            witness_bump(tx, "candidate_edges", tx.execute(
                "INSERT INTO candidate_edges(parent_candidate_id, child_candidate_id, kind) VALUES (?1, ?2, 'selection')",
                params![candidate.as_ref(), selected.as_ref()],
            )?)?;
        }
    }
    Ok(())
}

/// Insert an immutable git operation request and, when supplied, its definitive result.
pub fn insert_git_operation(
    connection: &rusqlite::Connection,
    operation: &GitOperation,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        insert_git_operation_tx(tx, operation)?;
        insert_notification_tx(
            tx,
            Some(&operation.claim),
            NotificationKind::NextStepChanged,
            current_facts_seq(tx)?,
            current_unix_seconds(),
        )
    })
}

pub(crate) fn insert_git_operation_tx(
    tx: &Transaction<'_>,
    operation: &GitOperation,
) -> Result<(), StoreError> {
    let target = operation.expected_target.as_ref();
    let (expected_result_kind, expected_result_id) = match &operation.expected_result {
        Some(thala_domain::git_operation::ExpectedResult::MergeCommit(commit)) => {
            (Some("merge_commit"), Some(commit.to_string()))
        }
        Some(thala_domain::git_operation::ExpectedResult::ResultTree(tree)) => {
            (Some("result_tree"), Some(tree.to_string()))
        }
        None => (None, None),
    };
    witness_bump(tx, "git_operations", tx.execute(
        "INSERT INTO git_operations(operation_id, claim_id, kind, repo, target_branch, expected_source_commit, expected_target_commit, strategy, expected_result_kind, expected_result_id, ship_candidate_id, candidate_id, child_candidate_id, requested_seq, result_kind, completed_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, NULL, NULL)",
        // `ship_candidate_id` has an immediate FK to the result fact in the frozen M1 schema.
        // Keep the complete deterministic intent inputs in this row and link the candidate only
        // from the result, in the same transaction that inserts its fact.
        params![operation.id.as_ref(), operation.claim.as_ref(), enum_tag(&operation.kind)?, target.map(|value| value.repo.as_ref()), target.map(|value| value.branch.as_ref()), operation.expected_source.as_ref().map(ToString::to_string), target.map(|value| value.commit.to_string()), operation.strategy.map(|value| enum_tag(&value)).transpose()?, expected_result_kind, expected_result_id, if operation.kind == thala_domain::git_operation::GitOperationKind::FormShipCandidate && operation.result.is_none() { None } else { operation.ship_candidate.as_ref().map(|id| id.as_ref()) }, operation.candidate.as_ref().map(|id| id.as_ref()), operation.child_candidate.as_ref().map(CandidateId::as_ref), sqlite_seq(operation.requested_seq)?],
    )?)?;
    bump_sequence(tx, operation.requested_seq)?;
    if let Some(result) = &operation.result {
        record_git_operation_result_tx(tx, &operation.id, result)?;
    }
    Ok(())
}

/// Record a provider receipt or definitive failure once. Ambiguous outcomes have no type-level representation.
pub fn record_git_operation_result(
    connection: &rusqlite::Connection,
    operation: &OperationId,
    result: &GitOperationResult,
) -> Result<(), StoreError> {
    record_git_operation_result_with_ship_candidate(connection, operation, result, None)
}

struct FormShipCandidateResultIntentRow {
    claim: ClaimId,
    kind: String,
    target_repo: Option<String>,
    target_branch: Option<String>,
    target_commit: Option<String>,
    strategy: Option<String>,
    expected_kind: Option<String>,
    expected_value: Option<String>,
    source_candidate: Option<String>,
}

/// Persist a FormShipCandidate fact with its definitive operation result in one transaction.
/// A candidate may be supplied for a clean success or a conflict preview. Pending intents do not
/// publish ShipCandidate facts.
pub fn record_git_operation_result_with_ship_candidate(
    connection: &rusqlite::Connection,
    operation: &OperationId,
    result: &GitOperationResult,
    ship_candidate: Option<&ShipCandidate>,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        record_git_operation_result_with_ship_candidate_tx(tx, operation, result, ship_candidate)
    })
}

/// Persist a successful or conflicting FormShipCandidate result, its ShipCandidate, and ref record
/// in one transaction so a crash cannot leave only one of the two facts.
pub fn record_git_operation_result_with_ship_candidate_and_ref(
    connection: &rusqlite::Connection,
    operation: &OperationId,
    result: &GitOperationResult,
    ship_candidate: &ShipCandidate,
    ship_ref: &thala_domain::ship_candidate::ShipRefRecord,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        if ship_ref.ship_candidate != ship_candidate.id || ship_ref.claim != ship_candidate.claim {
            return Err(StoreError::InvalidData(
                "ShipRef 必須綁定同一個 ShipCandidate".into(),
            ));
        }
        if !matches!(
            result,
            GitOperationResult::Succeeded { .. }
                | GitOperationResult::Failed {
                    failure: thala_domain::git_operation::GitOperationFailure::Conflict,
                    ..
                }
        ) {
            return Err(StoreError::InvalidData(
                "只有成功或衝突的 FormShipCandidate 可建立 ship ref".into(),
            ));
        }
        record_git_operation_result_with_ship_candidate_tx(
            tx,
            operation,
            result,
            Some(ship_candidate),
        )?;
        record_ship_ref_tx(tx, ship_ref)
    })
}

fn record_git_operation_result_with_ship_candidate_tx(
    tx: &Transaction<'_>,
    operation: &OperationId,
    result: &GitOperationResult,
    ship_candidate: Option<&ShipCandidate>,
) -> Result<(), StoreError> {
    let intent: FormShipCandidateResultIntentRow = tx.query_row(
            "SELECT claim_id, kind, repo, target_branch, expected_target_commit, strategy, expected_result_kind, expected_result_id, candidate_id FROM git_operations WHERE operation_id = ?1",
            [operation.as_ref()],
            |row| Ok(FormShipCandidateResultIntentRow {
                claim: ClaimId::from(row.get::<_, String>(0)?),
                kind: row.get(1)?,
                target_repo: row.get(2)?,
                target_branch: row.get(3)?,
                target_commit: row.get(4)?,
                strategy: row.get(5)?,
                expected_kind: row.get(6)?,
                expected_value: row.get(7)?,
                source_candidate: row.get(8)?,
            }),
        )?;
    if let Some(candidate) = ship_candidate {
        if intent.kind != "form_ship_candidate" || candidate.claim != intent.claim {
            return Err(StoreError::InvalidData(
                "ShipCandidate facts 只可隨相同 claim 的 FormShipCandidate 結果寫入".into(),
            ));
        }
        let expected_target = match (
            intent.target_repo,
            intent.target_branch,
            intent.target_commit,
        ) {
            (Some(repo), Some(branch), Some(commit)) => TargetTip {
                repo: RepoId::from(repo),
                branch: BranchName::from(branch),
                commit: CommitId::from(commit),
            },
            _ => {
                return Err(StoreError::InvalidData(
                    "FormShipCandidate intent 缺少 expected target".into(),
                ));
            }
        };
        let expected_id = ShipCandidate::new(
            intent.claim.clone(),
            candidate.source.clone(),
            expected_target.clone(),
            candidate.strategy,
            candidate.result_tree.clone(),
            candidate.conflict.clone(),
            candidate.created_seq,
        )
        .id;
        let expected_strategy = enum_tag(&candidate.strategy)?;
        if intent.source_candidate.as_deref() != Some(candidate.source.as_ref())
            || candidate.expected_target != expected_target
            || intent.strategy.as_deref() != Some(expected_strategy.as_str())
            || candidate.id != expected_id
        {
            return Err(StoreError::InvalidData(
                "ShipCandidate facts 與 FormShipCandidate intent 身分不一致".into(),
            ));
        }
        let expected_id = match result {
            GitOperationResult::Succeeded {
                ship_candidate: Some(id),
                ..
            } if id == &candidate.id
                && intent.expected_kind.as_deref() == Some("result_tree")
                && intent.expected_value.as_deref() == Some(candidate.result_tree.as_ref())
                && candidate.conflict.is_none() =>
            {
                true
            }
            GitOperationResult::Failed {
                failure: thala_domain::git_operation::GitOperationFailure::Conflict,
                ..
            } => candidate.conflict.is_some(),
            _ => false,
        };
        if !expected_id {
            return Err(StoreError::InvalidData(
                "ShipCandidate facts 與 FormShipCandidate 終態結果不一致".into(),
            ));
        }
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM ship_candidates WHERE ship_candidate_id = ?1)",
            [candidate.id.as_ref()],
            |row| row.get(0),
        )?;
        if !exists {
            insert_ship_candidate_tx(tx, candidate)?;
        }
    }
    record_git_operation_result_tx(tx, operation, result)?;
    if let GitOperationResult::Succeeded { .. } = result {
        let create_candidate: Option<(String, String)> = tx
            .query_row(
                "SELECT claim_id, candidate_id FROM git_operations
                     WHERE operation_id = ?1 AND kind = 'create_candidate_ref'",
                [operation.as_ref()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((claim_id, candidate_id)) = create_candidate {
            let claim = ClaimId::from(claim_id);
            let candidate = CandidateId::from(candidate_id);
            if !candidate_ref_already_registered_for_operation_tx(
                tx, operation, &claim, &candidate,
            )? {
                insert_candidate_ref_tx(
                    tx,
                    &CandidateRefRecord {
                        claim: claim.clone(),
                        candidate: candidate.clone(),
                        ref_name: format!("refs/thala/candidates/{claim}/{candidate}"),
                        created_by: operation.clone(),
                        recycled_by: None,
                        retain_until_unix: None,
                    },
                )?;
            }
        }
    }
    insert_notification_tx(
        tx,
        Some(&intent.claim),
        NotificationKind::NextStepChanged,
        current_facts_seq(tx)?,
        current_unix_seconds(),
    )
}

pub(crate) fn record_git_operation_result_tx(
    tx: &Transaction<'_>,
    operation: &OperationId,
    result: &GitOperationResult,
) -> Result<(), StoreError> {
    use thala_domain::git_operation::GitOperationResult as ResultValue;
    let (operation_kind, claim, expected_source, expected_target, child_candidate): (
        String,
        ClaimId,
        Option<CommitId>,
        Option<CommitId>,
        Option<CandidateId>,
    ) = tx.query_row(
        "SELECT kind, claim_id, expected_source_commit, expected_target_commit, child_candidate_id
         FROM git_operations WHERE operation_id = ?1 AND result_kind IS NULL",
        [operation.as_ref()],
        |row| {
            Ok((
                row.get(0)?,
                ClaimId::from(row.get::<_, String>(1)?),
                row.get::<_, Option<String>>(2)?.map(CommitId::from),
                row.get::<_, Option<String>>(3)?.map(CommitId::from),
                row.get::<_, Option<String>>(4)?.map(CandidateId::from),
            ))
        },
    )?;
    let mut result_candidate = None;
    let mut result_tree = None;
    let mut result_work_diff = None;
    if let ResultValue::Succeeded {
        receipt,
        resync,
        archive,
        completed_seq,
        ..
    } = result
    {
        if operation_kind == "archive" {
            if receipt.is_some() || resync.is_some() {
                return Err(StoreError::InvalidData(
                    "Archive 結果不可攜帶 merge／Resync receipt".into(),
                ));
            }
            if let Some(archive_receipt) = archive {
                let source_commit = expected_source.as_ref().ok_or_else(|| {
                    StoreError::InvalidData("Archive operation 缺少 source commit".into())
                })?;
                let source_id = candidate_for_operation_source_tx(tx, &claim, source_commit)?;
                let source =
                    crate::facts::load_matching_candidates(tx, &claim, &|id| *id == source_id)?
                        .into_iter()
                        .next()
                        .ok_or_else(|| {
                            StoreError::InvalidData("Archive source candidate 不存在".into())
                        })?;
                let (source_tree, source_base) = match &source.identity {
                    CandidateIdentity::Git { tree, base, .. } => (tree, base),
                    CandidateIdentity::Blob { .. } => {
                        return Err(StoreError::InvalidData(
                            "Archive source candidate 必須是 Git candidate".into(),
                        ))
                    }
                };
                if &archive_receipt.tree == source_tree {
                    return Err(StoreError::InvalidData(
                        "Archive receipt tree 未改變".into(),
                    ));
                }
                let checks = source
                    .accepted
                    .as_ref()
                    .ok_or_else(|| {
                        StoreError::InvalidData("Archive source candidate 尚未採信".into())
                    })?
                    .checks
                    .clone();
                let candidate = Candidate::new(
                    claim.clone(),
                    CandidateIdentity::Git {
                        tree: archive_receipt.tree.clone(),
                        base: source_base.clone(),
                        work_diff: archive_receipt.work_diff.clone(),
                    },
                    source.spec_version,
                    thala_domain::candidate::Lineage {
                        parent: Some(source.id.clone()),
                        origin: CandidateOrigin::Archive {
                            from: source.id.clone(),
                        },
                    },
                    Some(
                        thala_domain::candidate::AcceptanceRecord::new(
                            None,
                            Some(operation.clone()),
                            *completed_seq,
                            checks,
                        )
                        .map_err(|error| StoreError::InvalidData(error.to_string()))?,
                    ),
                );
                insert_candidate_with_touched_paths_tx(
                    tx,
                    &candidate,
                    Some(&archive_receipt.touched_paths),
                )?;
                result_candidate = Some(candidate.id.to_string());
                result_tree = Some(archive_receipt.tree.to_string());
                result_work_diff = Some(archive_receipt.work_diff.to_string());
            }
        } else if archive.is_some() {
            return Err(StoreError::InvalidData(
                "非 Archive 操作不可帶 ArchiveReceipt".into(),
            ));
        }
        match (operation_kind.as_str(), resync) {
            ("resync", Some(receipt)) => {
                let source_commit = expected_source.as_ref().ok_or_else(|| {
                    StoreError::InvalidData("Resync operation 缺少 source commit".into())
                })?;
                let base = expected_target.as_ref().ok_or_else(|| {
                    StoreError::InvalidData("Resync operation 缺少 target commit".into())
                })?;
                let source_id = candidate_for_operation_source_tx(tx, &claim, source_commit)?;
                let source =
                    crate::facts::load_matching_candidates(tx, &claim, &|id| *id == source_id)?
                        .into_iter()
                        .next()
                        .ok_or_else(|| {
                            StoreError::InvalidData("Resync source candidate 不存在".into())
                        })?;
                let source_work_diff = match &source.identity {
                    CandidateIdentity::Git { work_diff, .. } => work_diff,
                    CandidateIdentity::Blob { .. } => {
                        return Err(StoreError::InvalidData(
                            "Resync source candidate 必須是 Git candidate".into(),
                        ))
                    }
                };
                if source_work_diff != &receipt.work_diff {
                    return Err(StoreError::InvalidData(
                        "Resync work_diff 與 source candidate 不一致".into(),
                    ));
                }
                let checks = source
                    .accepted
                    .as_ref()
                    .ok_or_else(|| {
                        StoreError::InvalidData("Resync source candidate 尚未採信".into())
                    })?
                    .checks
                    .clone();
                let candidate = Candidate::new(
                    claim.clone(),
                    CandidateIdentity::Git {
                        tree: receipt.tree.clone(),
                        base: base.clone(),
                        work_diff: receipt.work_diff.clone(),
                    },
                    source.spec_version,
                    thala_domain::candidate::Lineage {
                        parent: Some(source.id.clone()),
                        origin: CandidateOrigin::Resync {
                            from: source.id,
                            new_base: base.clone(),
                        },
                    },
                    Some(
                        thala_domain::candidate::AcceptanceRecord::new(
                            None,
                            Some(operation.clone()),
                            *completed_seq,
                            checks,
                        )
                        .map_err(|error| StoreError::InvalidData(error.to_string()))?,
                    ),
                );
                if child_candidate
                    .as_ref()
                    .is_some_and(|requested| requested != &candidate.id)
                {
                    return Err(StoreError::InvalidData(
                        "Resync child_candidate id 與 receipt 推導的 candidate 不一致".into(),
                    ));
                }
                insert_candidate_with_touched_paths_tx(
                    tx,
                    &candidate,
                    Some(&receipt.touched_paths),
                )?;
                result_candidate = Some(candidate.id.to_string());
                result_tree = Some(receipt.tree.to_string());
                result_work_diff = Some(receipt.work_diff.to_string());
            }
            ("resync", None) => {
                return Err(StoreError::InvalidData(
                    "Resync 成功結果缺少 ResyncReceipt".into(),
                ))
            }
            (_, Some(_)) => {
                return Err(StoreError::InvalidData(
                    "非 Resync 操作不可帶 ResyncReceipt".into(),
                ))
            }
            (_, None) => {}
        }
    }
    let (kind, commit, tree, strategy, ship_candidate, pr_number, failure, completed) = match result
    {
        ResultValue::Succeeded {
            receipt,
            ship_candidate,
            pr_number,
            completed_seq,
            ..
        } => {
            let (commit, tree, strategy) = match receipt {
                Some(receipt) => (
                    Some(receipt.commit.to_string()),
                    Some(receipt.tree.to_string()),
                    Some(enum_tag(&receipt.strategy_used)?),
                ),
                None => (None, None, None),
            };
            let pr_number = match pr_number {
                Some(value) => Some(i64::try_from(*value).map_err(|_| {
                    StoreError::InvalidData("PR number 超出 SQLite INTEGER 範圍".into())
                })?),
                None => None,
            };
            (
                "succeeded",
                commit,
                tree,
                strategy,
                ship_candidate.as_ref().map(|id| id.as_ref()),
                pr_number,
                None,
                *completed_seq,
            )
        }
        ResultValue::Failed {
            failure,
            completed_seq,
        } => (
            "failed",
            None,
            None,
            None,
            None,
            None,
            Some(json(failure)?),
            *completed_seq,
        ),
    };
    let commit = if operation_kind == "resync" {
        match result {
            ResultValue::Succeeded {
                resync: Some(receipt),
                ..
            } => Some(receipt.commit.to_string()),
            _ => None,
        }
    } else if operation_kind == "archive" {
        match result {
            ResultValue::Succeeded {
                archive: Some(receipt),
                ..
            } => Some(receipt.commit.to_string()),
            _ => None,
        }
    } else {
        commit
    };
    let changed = tx.execute(
        "UPDATE git_operations SET result_kind = ?1, receipt_commit = ?2, receipt_tree = ?3, receipt_strategy = ?4, result_ship_candidate_id = ?5, result_pr_number = ?6, failure_json = ?7, completed_seq = ?8, result_candidate_id = ?9, result_tree = ?10, result_work_diff_id = ?11 WHERE operation_id = ?12 AND result_kind IS NULL",
        params![kind, commit, tree, strategy, ship_candidate, pr_number, failure, sqlite_seq(completed)?, result_candidate, result_tree, result_work_diff, operation.as_ref()],
    )?;
    if changed != 1 {
        return Err(StoreError::InvalidData(format!(
            "git operation 不存在或已有結果：{operation}"
        )));
    }
    if operation_kind == "resync" {
        if let (Some(_), Some(child_candidate)) = (result_candidate, child_candidate) {
            let ref_name = format!("refs/thala/candidates/{claim}/{child_candidate}");
            witness_bump(tx, "candidate_refs", tx.execute(
                "INSERT INTO candidate_refs(ref_name, claim_id, candidate_id, created_by, recycled_by, retain_until_unix)
                 VALUES (?1, ?2, ?3, ?4, NULL, NULL)",
                params![ref_name, claim.as_ref(), child_candidate.as_ref(), operation.as_ref()],
            )?)?;
        }
    }
    bump_sequence(tx, completed)
}

fn candidate_for_operation_source_tx(
    tx: &Transaction<'_>,
    claim: &ClaimId,
    source_commit: &CommitId,
) -> Result<CandidateId, StoreError> {
    let mut statement = tx.prepare(
        "SELECT DISTINCT r.candidate_id FROM candidate_refs r
         JOIN git_operations o ON o.operation_id = r.created_by
         WHERE r.claim_id = ?1 AND r.recycled_by IS NULL AND o.result_kind = 'succeeded'
           AND ((o.kind = 'create_candidate_ref' AND o.expected_source_commit = ?2)
             OR (o.kind = 'resync' AND o.receipt_commit = ?2
                 AND o.result_candidate_id = r.candidate_id))
         ORDER BY r.candidate_id",
    )?;
    let rows = statement.query_map(params![claim.as_ref(), source_commit.to_string()], |row| {
        row.get::<_, String>(0)
    })?;
    let candidates = rows.collect::<Result<Vec<_>, _>>()?;
    match candidates.as_slice() {
        [candidate] => Ok(CandidateId::from(candidate.as_str())),
        [] => Err(StoreError::InvalidData(format!(
            "source commit {source_commit} 沒有對應的 live candidate ref"
        ))),
        _ => Err(StoreError::InvalidData(format!(
            "source commit {source_commit} 對應多個 candidate ref"
        ))),
    }
}

/// Insert a job result and classify it as applied or history-only in that same transaction.
pub fn accept_job_result(
    connection: &rusqlite::Connection,
    job: &Job,
    result: &JobResult,
) -> Result<ResultAcceptance, StoreError> {
    immediate(connection, |tx| {
        accept_job_result_tx(tx, &job.r#ref, result)
    })
}

pub(crate) fn accept_job_result_tx(
    tx: &Transaction<'_>,
    job_ref: &thala_domain::job::JobRef,
    result: &JobResult,
) -> Result<ResultAcceptance, StoreError> {
    let claim_id: String = tx.query_row(
        "SELECT claim_id FROM jobs WHERE job_id = ?1 AND attempt = ?2",
        params![job_ref.job.as_ref(), job_ref.attempt],
        |row| row.get(0),
    )?;
    let claim_id = ClaimId::from(claim_id);
    let stored_job = crate::facts::load_job(tx, &claim_id, job_ref)?
        .ok_or_else(|| StoreError::InvalidData("job 不存在".into()))?;
    let acceptance = compare_job_result(&stored_job, result);
    insert_job_result_record_tx(tx, job_ref, result, &acceptance, None)?;
    Ok(acceptance)
}

/// Collect a terminal result, optional output records, budget settlement, and the hint atomically.
pub fn harvest_job_result(
    connection: &rusqlite::Connection,
    record: &HarvestRecord,
    now_unix: u64,
) -> Result<HarvestOutcome, StoreError> {
    harvest_job_result_with_capability(connection, record, None, now_unix)
}

/// Collect a terminal result and persist observed usage with API settlement in the same transaction.
/// A missing observation is represented as `unobservable` and conservatively settles the full
/// API reservation.
pub fn harvest_job_result_with_usage(
    connection: &rusqlite::Connection,
    record: &HarvestRecord,
    usage: Option<&thala_domain::budget::UsageRecord>,
    now_unix: u64,
) -> Result<HarvestOutcome, StoreError> {
    harvest_job_result_with_capability_before_commit_and_touched_paths_and_usage(
        connection,
        record,
        None,
        None,
        usage,
        now_unix,
        || {},
    )
}

/// Collect a terminal result and an optional Core-produced capability snapshot atomically.
pub fn harvest_job_result_with_capability(
    connection: &rusqlite::Connection,
    record: &HarvestRecord,
    capability: Option<&SnapshotBody>,
    now_unix: u64,
) -> Result<HarvestOutcome, StoreError> {
    harvest_job_result_with_capability_before_commit(
        connection,
        record,
        capability,
        now_unix,
        || {},
    )
}

/// Collect a terminal result and invoke a caller-owned hook after all transaction writes but
/// before commit. Core uses this boundary for deterministic crash recovery injection.
pub fn harvest_job_result_with_capability_before_commit<F>(
    connection: &rusqlite::Connection,
    record: &HarvestRecord,
    capability: Option<&SnapshotBody>,
    now_unix: u64,
    before_commit: F,
) -> Result<HarvestOutcome, StoreError>
where
    F: FnOnce(),
{
    harvest_job_result_with_capability_before_commit_and_touched_paths(
        connection,
        record,
        capability,
        None,
        now_unix,
        before_commit,
    )
}

/// Collect a terminal result and preserve an optional trusted changed-path observation for a
/// Core-produced candidate in the same transaction.
pub fn harvest_job_result_with_capability_before_commit_and_touched_paths<F>(
    connection: &rusqlite::Connection,
    record: &HarvestRecord,
    capability: Option<&SnapshotBody>,
    candidate_touched_paths: Option<BTreeSet<String>>,
    now_unix: u64,
    before_commit: F,
) -> Result<HarvestOutcome, StoreError>
where
    F: FnOnce(),
{
    harvest_job_result_with_capability_before_commit_and_touched_paths_and_usage(
        connection,
        record,
        capability,
        candidate_touched_paths,
        None,
        now_unix,
        before_commit,
    )
}

pub fn harvest_job_result_with_capability_before_commit_and_touched_paths_and_usage<F>(
    connection: &rusqlite::Connection,
    record: &HarvestRecord,
    capability: Option<&SnapshotBody>,
    candidate_touched_paths: Option<BTreeSet<String>>,
    usage: Option<&thala_domain::budget::UsageRecord>,
    now_unix: u64,
    before_commit: F,
) -> Result<HarvestOutcome, StoreError>
where
    F: FnOnce(),
{
    harvest_job_result_with_diagnostic(
        connection,
        record,
        capability,
        candidate_touched_paths,
        (usage, None),
        now_unix,
        before_commit,
    )
}

/// 收取時與結果原子保存經淨化的 planner 輸出診斷。
pub fn harvest_job_result_with_diagnostic<F>(
    connection: &rusqlite::Connection,
    record: &HarvestRecord,
    capability: Option<&SnapshotBody>,
    candidate_touched_paths: Option<BTreeSet<String>>,
    usage_and_path: (Option<&thala_domain::budget::UsageRecord>, Option<&str>),
    now_unix: u64,
    before_commit: F,
) -> Result<HarvestOutcome, StoreError>
where
    F: FnOnce(),
{
    let (usage, diagnostic_path) = usage_and_path;
    immediate(connection, move |tx| {
        let claim_text: String = tx.query_row(
            "SELECT claim_id FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            params![record.job.job.as_ref(), record.job.attempt],
            |row| row.get(0),
        )?;
        let claim = ClaimId::from(claim_text);
        let stored = crate::facts::load_job(tx, &claim, &record.job)?
            .ok_or_else(|| StoreError::InvalidData("job 不存在".into()))?;
        if matches!(
            stored.state,
            thala_domain::job::JobState::Terminal { collected: true }
        ) {
            if let Some(replayed_usage) = usage {
                let persisted_usage =
                    crate::facts::load_job_usage(tx, &record.job)?.ok_or_else(|| {
                        StoreError::InvalidData(
                            "已收取的 job 缺少持久化 usage，無法驗證 harvest 重放".into(),
                        )
                    })?;
                if replayed_usage != &persisted_usage {
                    return Err(StoreError::InvalidData(
                        "harvest usage 重放內容與已收取值不同".into(),
                    ));
                }
            }
            return Ok(HarvestOutcome::AlreadyCollected);
        }
        if !matches!(stored.state, thala_domain::job::JobState::Launched(_)) {
            return Err(StoreError::InvalidData(
                "只有已 launch 且尚未收取的 job 可 harvest".into(),
            ));
        }
        if record.result.binding.job != record.job {
            return Err(StoreError::InvalidData(
                "harvest result binding 與 job 不一致".into(),
            ));
        }
        let usage = match usage {
            Some(usage) => usage.clone(),
            None => crate::facts::load_job_usage(tx, &record.job)?.unwrap_or_else(|| {
                thala_domain::budget::UsageRecord {
                    job: record.job.clone(),
                    agent_model: stored.agent_model.clone(),
                    source: thala_domain::budget::UsageSourceKind::Unobservable,
                    input_tokens: 0,
                    output_tokens: 0,
                    cache_read_tokens: 0,
                    cache_write_tokens: 0,
                    cost_micros: None,
                }
            }),
        };
        if usage.job != record.job || usage.agent_model != stored.agent_model {
            return Err(StoreError::InvalidData(
                "harvest usage job/model 與 job binding 不一致".into(),
            ));
        }
        if record
            .evidence
            .as_ref()
            .is_some_and(|evidence| !evidence_representable(evidence))
        {
            return Err(StoreError::InvalidData(
                "harvest evidence 無法由 M2 schema 表示".into(),
            ));
        }

        let acceptance = thala_domain::agent::harvest_acceptance(&stored, &record.result);
        let mut result = record.result.clone();
        result.result_seq = Seq(allocate_seq(tx)? as u64);
        insert_job_result_record_tx(
            tx,
            &record.job,
            &result,
            &acceptance,
            Some(record.isolation),
        )?;

        if let Some(path) = diagnostic_path {
            tx.execute(
                "INSERT INTO planner_output_diagnostics(job_id, attempt, path, recorded_seq) VALUES (?1, ?2, ?3, ?4)",
                params![record.job.job.as_ref(), record.job.attempt, path, sqlite_seq(result.result_seq)?],
            )?;
        }

        if let Some(candidate) = &record.candidate {
            if candidate.claim != claim {
                return Err(StoreError::InvalidData(
                    "harvest candidate claim 不一致".into(),
                ));
            }
            let mut candidate = candidate.clone();
            let checks_pass = candidate.accepted.as_ref().is_some_and(|accepted| {
                let checks = &accepted.checks;
                checks.commit_exists
                    && checks.lineage_ok
                    && checks.within_allowed_scope
                    && checks.branch_rules_ok
                    && checks.terminal_collected
            });
            if !matches!(acceptance, ResultAcceptance::Applied) || !checks_pass {
                candidate.accepted = None;
            }
            if let Some(accepted) = &mut candidate.accepted {
                if accepted.by_job.as_ref() != Some(&record.job) {
                    return Err(StoreError::InvalidData(
                        "harvest candidate acceptance 必須綁定目前 job".into(),
                    ));
                }
                accepted.seq = Seq(current_facts_seq(tx)?.0.saturating_add(2));
            }
            insert_candidate_with_touched_paths_tx(
                tx,
                &candidate,
                candidate_touched_paths.as_ref(),
            )?;
        }
        if let Some(evidence) = &record.evidence {
            if evidence.claim != claim || evidence.origin != record.job {
                return Err(StoreError::InvalidData(
                    "harvest evidence origin 不一致".into(),
                ));
            }
            let mut evidence = evidence.clone();
            if evidence.accepted && check_evidence_admission_tx(tx, &evidence)?.is_err() {
                evidence.accepted = false;
            }
            insert_evidence_tx(tx, &evidence)?;
        }
        if let Some(quality) = &record.quality {
            let evidence_id = record.evidence.as_ref().map(|evidence| &evidence.id);
            if evidence_id != Some(&quality.evidence) || quality.claim != claim {
                return Err(StoreError::InvalidData(
                    "harvest quality 必須綁定同 claim 的同一份 reviewer evidence".into(),
                ));
            }
            record_review_quality_tx(tx, quality)?;
        }

        tx.execute(
            "UPDATE jobs SET state = 'terminal', terminal_collected = 1
             WHERE job_id = ?1 AND attempt = ?2 AND state = 'launched' AND terminal_collected = 0",
            params![record.job.job.as_ref(), record.job.attempt],
        )?;
        release_subscription_reservation_tx(tx, &record.job)?;

        let entries = crate::facts::load_reservation_ledger(tx, &claim, &stored.reservation)?;
        let last = entries.last();
        let reservation_open = last.is_some_and(|entry| {
            matches!(
                entry.kind,
                thala_domain::budget::LedgerKind::Bind | thala_domain::budget::LedgerKind::Usage
            )
        });
        match (reservation_open, &record.settle, &record.release) {
            (true, Some(settle), Some(release)) => {
                let budget = crate::facts::load_budgets(tx, &claim)?
                    .into_iter()
                    .find(|budget| Some(&budget.id) == last.map(|entry| &entry.budget))
                    .ok_or_else(|| {
                        StoreError::InvalidData("harvest reservation budget 不存在".into())
                    })?;
                let expected_key = format!("{}:{}:terminal", record.job.job, record.job.attempt);
                if settle.kind != thala_domain::budget::LedgerKind::Settle
                    || settle.job.as_ref() != Some(&record.job)
                    || settle.reservation != stored.reservation
                    || settle.settlement_key.as_ref().map(|key| key.as_str())
                        != Some(expected_key.as_str())
                    || release.kind != thala_domain::budget::LedgerKind::Release
                    || release.reservation != stored.reservation
                    || settle.budget != budget.id
                    || release.budget != budget.id
                {
                    return Err(StoreError::InvalidData(
                        "harvest Settle／Release 欄位不一致".into(),
                    ));
                }
                let mut current_history = SettlementLedgerFacts::new(
                    &budget.id,
                    &stored.reservation,
                    [
                        settle.settlement_key.as_ref(),
                        release.settlement_key.as_ref(),
                    ],
                );
                let mut settle = settle.clone();
                settle.seq = Seq(allocate_seq(tx)? as u64);
                crate::facts::visit_ledger(tx, &claim, None, &mut |entry| {
                    current_history.push_ref(entry)
                })?;
                current_history
                    .check(&budget, &settle)
                    .map_err(|error| ledger_store_error("Settle", error))?;
                insert_ledger_entry_tx(tx, &settle)?;
                current_history.push(settle);

                let mut release = release.clone();
                release.seq = Seq(allocate_seq(tx)? as u64);
                current_history
                    .check(&budget, &release)
                    .map_err(|error| ledger_store_error("Release", error))?;
                insert_ledger_entry_tx(tx, &release)?;
            }
            (true, _, _) => {
                return Err(StoreError::InvalidData(
                    "open harvest reservation 必須提供 Settle 與 Release".into(),
                ));
            }
            (false, None, None) => {}
            (false, _, _) => {
                return Err(StoreError::InvalidData(
                    "closed harvest reservation 不可再寫 Settle／Release".into(),
                ));
            }
        }

        let api_settlement = settle_api_reservation_tx(tx, &claim, &record.job, &usage)?;
        if api_settlement.is_none() {
            let outcome = job_usage_settlement_tx(tx, &usage)?;
            record_job_usage_tx(tx, &usage, outcome.settle, outcome.overrun)?;
        }

        if let Some(quota) = &record.quota {
            insert_snapshot_if_changed_tx(
                tx,
                thala_domain::snapshot::SnapshotKind::Quota,
                SnapshotBody::Quota(quota.clone()),
                now_unix,
            )?;
        }
        if let Some(capability) = capability {
            insert_snapshot_if_changed_tx(
                tx,
                thala_domain::snapshot::SnapshotKind::AgentCapability,
                capability.clone(),
                now_unix,
            )?;
        }
        insert_notification_tx(
            tx,
            Some(&claim),
            NotificationKind::JobTerminalCollected,
            current_facts_seq(tx)?,
            now_unix,
        )?;
        before_commit();
        Ok(HarvestOutcome::Collected(acceptance))
    })
}

fn settle_api_reservation_tx(
    tx: &Transaction<'_>,
    claim: &ClaimId,
    job: &JobRef,
    usage: &thala_domain::budget::UsageRecord,
) -> Result<Option<thala_domain::budget::SettlementOutcome>, StoreError> {
    let reservation: Option<(String, String)> = tx
        .query_row(
            "SELECT budget_id, reservation_id FROM job_api_reservations
             WHERE job_id = ?1 AND attempt = ?2",
            params![job.job.as_ref(), job.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((budget_id, reservation_id)) = reservation else {
        return Ok(None);
    };
    let budget_id = thala_domain::ids::BudgetId::from(budget_id);
    let reservation_id = thala_domain::ids::ReservationId::from(reservation_id);
    let key = thala_domain::budget::SettlementKey::new(format!(
        "{}:{}:terminal:api",
        job.job, job.attempt
    ));
    let mut current_history =
        SettlementLedgerFacts::new(&budget_id, &reservation_id, [Some(&key), None]);
    crate::facts::visit_ledger(tx, claim, None, &mut |entry| {
        current_history.push_ref(entry)
    })?;
    let last = current_history
        .last()
        .ok_or_else(|| StoreError::InvalidData("API reservation 缺少 ledger 歷程".into()))?;
    if !matches!(
        last.kind,
        thala_domain::budget::LedgerKind::Bind | thala_domain::budget::LedgerKind::Usage
    ) {
        return Err(StoreError::InvalidData(
            "harvest API reservation 必須已由 launch 綁定".into(),
        ));
    }
    let budget = crate::facts::load_budgets(tx, claim)?
        .into_iter()
        .find(|budget| budget.id == budget_id)
        .ok_or_else(|| StoreError::InvalidData("API reservation budget 不存在".into()))?;
    if budget.scope != thala_domain::budget::BudgetScope::Api {
        return Err(StoreError::InvalidData(
            "API reservation 指向非 API budget".into(),
        ));
    }
    let outcome = job_usage_settlement_tx(tx, usage)?;
    if let Some(observed) = outcome.usage {
        let observed_usage = LedgerEntry {
            id: LedgerEntryId::from(format!("{}:{}:api-usage", job.job, job.attempt)),
            budget: budget_id.clone(),
            reservation: reservation_id.clone(),
            kind: thala_domain::budget::LedgerKind::Usage,
            amount: observed,
            job: Some(job.clone()),
            settlement_key: None,
            seq: Seq(allocate_seq(tx)? as u64),
        };
        current_history
            .check(&budget, &observed_usage)
            .map_err(|error| ledger_store_error("API Usage", error))?;
        insert_ledger_entry_tx(tx, &observed_usage)?;
        current_history.push(observed_usage);
    }
    let settlement = LedgerEntry {
        id: LedgerEntryId::from(format!("{}:{}:api-settle", job.job, job.attempt)),
        budget: budget_id.clone(),
        reservation: reservation_id.clone(),
        kind: thala_domain::budget::LedgerKind::Settle,
        amount: outcome.settle,
        job: Some(job.clone()),
        settlement_key: Some(key.clone()),
        seq: Seq(allocate_seq(tx)? as u64),
    };
    current_history
        .check(&budget, &settlement)
        .map_err(|error| ledger_store_error("API Settle", error))?;
    insert_ledger_entry_tx(tx, &settlement)?;
    current_history.push(settlement);
    let release = LedgerEntry {
        id: LedgerEntryId::from(format!("{}:{}:api-release", job.job, job.attempt)),
        budget: budget_id.clone(),
        reservation: reservation_id.clone(),
        kind: thala_domain::budget::LedgerKind::Release,
        amount: outcome.release,
        job: None,
        settlement_key: None,
        seq: Seq(allocate_seq(tx)? as u64),
    };
    current_history
        .check(&budget, &release)
        .map_err(|error| ledger_store_error("API Release", error))?;
    insert_ledger_entry_tx(tx, &release)?;
    record_job_usage_tx(tx, usage, outcome.settle, outcome.overrun)?;
    Ok(Some(outcome))
}

fn insert_job_result_record_tx(
    tx: &Transaction<'_>,
    job_ref: &JobRef,
    result: &JobResult,
    acceptance: &ResultAcceptance,
    isolation: Option<JobIsolation>,
) -> Result<(), StoreError> {
    let (outcome, payload, failure) = match &result.outcome {
        JobOutcome::Completed { payload } => ("completed", Some(json(payload)?), None),
        JobOutcome::Failed(class) => ("failed", None, Some(enum_tag(class)?)),
    };
    let (acceptance_tag, mismatch) = match &acceptance {
        ResultAcceptance::Applied => ("applied", None),
        ResultAcceptance::HistoryOnly(mismatches) => ("history_only", Some(json(mismatches)?)),
    };
    bump_sequence(tx, result.result_seq)?;
    witness_bump(tx, "job_results", tx.execute(
        "INSERT INTO job_results(job_id, attempt, result_seq, binding_json, outcome, payload_json, failure_class, used_skills_json, acceptance, mismatch_json, actual_build_id, terminal_exit, isolation) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![job_ref.job.as_ref(), job_ref.attempt, sqlite_seq(result.result_seq)?, json(&result.binding)?, outcome, payload, failure, json(&result.used_skills)?, acceptance_tag, mismatch, result.binding.actual_build.map(|build| build.0.to_string()), result.terminal_exit, isolation.as_ref().map(enum_tag).transpose()?],
    )?)?;
    insert_job_result_clock_tx(tx, job_ref)?;
    Ok(())
}

/// §4.13 同步清單 6：`decision_clock`（daemon 時鐘）；`op_id`＝寫入程序環境變數 `THALA_OP_ID` 的值（無則 NULL）。
fn insert_decision_clock_tx(tx: &Transaction<'_>, decision: &DecisionId) -> Result<(), StoreError> {
    if !state_witness_exists(tx)? {
        return Ok(());
    }
    let op_id = std::env::var("THALA_OP_ID")
        .ok()
        .filter(|value| !value.trim().is_empty());
    let inserted = tx.execute(
        "INSERT INTO decision_clock(decision_id, decided_unix, op_id) VALUES (?1, ?2, ?3)",
        params![
            decision.as_ref(),
            sqlite_units(current_unix_seconds().max(1), "decided_unix")?,
            op_id
        ],
    )?;
    witness_bump(tx, "decision_clock", inserted)
}

/// §4.13 同步清單 6：`job_results` 唯一 INSERT 點同交易寫 `job_result_clock`（daemon 時鐘）。
fn insert_job_result_clock_tx(tx: &Transaction<'_>, job: &JobRef) -> Result<(), StoreError> {
    if !state_witness_exists(tx)? {
        return Ok(());
    }
    let inserted = tx.execute(
        "INSERT INTO job_result_clock(job_id, attempt, terminal_unix) VALUES (?1, ?2, ?3)",
        params![
            job.job.as_ref(),
            job.attempt,
            sqlite_units(current_unix_seconds().max(1), "terminal_unix")?
        ],
    )?;
    witness_bump(tx, "job_result_clock", inserted)
}

/// §13.4 掛點「`insert_ledger_entry_tx` 分流」：hold 類寫 `budget_holds`（child_claim_id 由 "hold:<child>" 取出）。
fn insert_hold_entry_tx(tx: &Transaction<'_>, entry: &LedgerEntry) -> Result<(), StoreError> {
    let child = entry
        .reservation
        .as_ref()
        .strip_prefix(thala_domain::budget::HOLD_RESERVATION_PREFIX)
        .ok_or_else(|| StoreError::InvalidData("hold 類 reservation 必須以 hold: 開頭".into()))?;
    if entry.job.is_some() {
        return Err(StoreError::InvalidData("hold 類 ledger 不得綁 job".into()));
    }
    let inserted = tx.execute(
        "INSERT INTO budget_holds(entry_id, budget_id, reservation_id, child_claim_id, kind, amount, settlement_key, seq)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            entry.id.as_ref(),
            entry.budget.as_ref(),
            entry.reservation.as_ref(),
            child,
            enum_tag(&entry.kind)?,
            sqlite_units(entry.amount.0, "ledger amount")?,
            entry.settlement_key.as_ref().map(|key| key.as_str()),
            sqlite_seq(entry.seq)?,
        ],
    )?;
    witness_bump(tx, "budget_holds", inserted)?;
    bump_sequence(tx, entry.seq)
}

/// Insert an immutable ledger entry.
pub fn insert_ledger_entry(
    connection: &rusqlite::Connection,
    entry: &LedgerEntry,
) -> Result<(), StoreError> {
    immediate(connection, |tx| insert_ledger_entry_tx(tx, entry))
}

pub(crate) fn insert_ledger_entry_tx(
    tx: &Transaction<'_>,
    entry: &LedgerEntry,
) -> Result<(), StoreError> {
    if matches!(
        entry.kind,
        thala_domain::budget::LedgerKind::Hold
            | thala_domain::budget::LedgerKind::HoldSettle
            | thala_domain::budget::LedgerKind::HoldRelease
    ) {
        return insert_hold_entry_tx(tx, entry);
    }
    let (job_id, attempt) = entry
        .job
        .as_ref()
        .map(|job| (Some(job.job.as_ref()), Some(job.attempt)))
        .unwrap_or((None, None));
    witness_bump(tx, "budget_ledger", tx.execute(
        "INSERT INTO budget_ledger(entry_id, budget_id, reservation_id, kind, amount, job_id, attempt, settlement_key, seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![entry.id.as_ref(), entry.budget.as_ref(), entry.reservation.as_ref(), enum_tag(&entry.kind)?, i64::try_from(entry.amount.0).map_err(|_| StoreError::InvalidData("ledger amount 超出 SQLite INTEGER 範圍".into()))?, job_id, attempt, entry.settlement_key.as_ref().map(|key| key.as_str()), sqlite_seq(entry.seq)?],
    )?)?;
    bump_sequence(tx, entry.seq)
}

/// Close an open claim exactly once.
pub fn close_claim(
    connection: &rusqlite::Connection,
    claim: &ClaimId,
    closure: &Closure,
    closure_unix: i64,
    retention_secs: i64,
) -> Result<(), StoreError> {
    close_claim_with_retention(connection, claim, closure, closure_unix, retention_secs)
}

/// Close a claim and set its live candidate-ref retention deadline using caller-supplied time.
pub fn close_claim_with_retention(
    connection: &rusqlite::Connection,
    claim: &ClaimId,
    closure: &Closure,
    closure_unix: i64,
    retention_secs: i64,
) -> Result<(), StoreError> {
    let retain_until = candidate_ref_deadline(closure_unix, retention_secs)?;
    immediate(connection, |tx| {
        close_claim_tx(tx, claim, closure, closure_unix, retain_until)
    })
}

fn candidate_ref_deadline(closure_unix: i64, retention_secs: i64) -> Result<i64, StoreError> {
    if retention_secs < 0 {
        return Err(StoreError::InvalidData(
            "candidate ref retention_secs 不可為負值".into(),
        ));
    }
    closure_unix
        .checked_add(retention_secs)
        .ok_or_else(|| StoreError::InvalidData("candidate ref retain_until_unix 溢位".into()))
}

fn close_claim_tx(
    tx: &Transaction<'_>,
    claim: &ClaimId,
    closure: &Closure,
    closure_unix: i64,
    retain_until: i64,
) -> Result<(), StoreError> {
    let (kind, value) = match closure {
        Closure::Done(_) => ("done", closure_json(closure)?),
        Closure::Reject { .. } => ("reject", closure_json(closure)?),
    };
    let seq = allocate_seq(tx)?;
    let changed = tx.execute(
            "UPDATE claims SET closure_kind = ?1, closure_json = ?2, closure_seq = ?3, closure_unix = ?4 WHERE claim_id = ?5 AND closure_kind IS NULL",
            params![kind, value, seq, closure_unix, claim.as_ref()],
        )?;
    if changed != 1 {
        return Err(StoreError::InvalidData(format!(
            "claim 不存在或已結案：{claim}"
        )));
    }
    pauses::close_claim(tx, claim, seq)?;
    let (repo, branch) = tx.query_row(
        "SELECT repo, target_branch FROM claims WHERE claim_id = ?1",
        [claim.as_ref()],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    )?;
    merge_queue::apply(
        tx,
        &merge_queue::key_for(RepoId::from(repo), BranchName::from(branch)),
        &thala_domain::merge_queue::MergeQueueEvent::ClaimClosed(claim.clone()),
    )?;
    tx.execute(
            "UPDATE candidate_refs SET retain_until_unix = ?1 WHERE claim_id = ?2 AND recycled_by IS NULL",
            params![retain_until, claim.as_ref()],
        )?;
    let decision_origin = match closure {
        Closure::Done(_) => None,
        Closure::Reject { decided_by, .. } => tx
            .query_row(
                "SELECT origin FROM decisions WHERE decision_id = ?1",
                [decided_by.as_ref()],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten(),
    }
    .unwrap_or_else(|| "core".to_owned());
    let mut statement = tx.prepare(
        "SELECT job_id, attempt, state FROM jobs
         WHERE claim_id = ?1 AND ((state = 'ready' AND is_current = 1)
           OR (state = 'launched' AND terminal_collected = 0))
         ORDER BY job_id, attempt",
    )?;
    let rows = statement.query_map([claim.as_ref()], |row| {
        Ok((
            JobRef {
                job: thala_domain::ids::JobId::from(row.get::<_, String>(0)?),
                attempt: row.get(1)?,
            },
            row.get::<_, String>(2)?,
        ))
    })?;
    let jobs = rows.collect::<Result<Vec<_>, _>>()?;
    drop(statement);
    for (job, state) in jobs {
        if state == "ready" {
            supersede_ready_job_tx(tx, &job, closure_unix.max(0) as u64)?;
        } else {
            tx.execute(
                "UPDATE jobs SET is_current = 0 WHERE job_id = ?1 AND attempt = ?2",
                params![job.job.as_ref(), job.attempt],
            )?;
            match closure {
                Closure::Reject { reason, .. } => insert_cancel_request_tx(
                    tx,
                    &job,
                    "claim_rejected",
                    reason.as_str(),
                    &decision_origin,
                )?,
                Closure::Done(_) => {
                    insert_cancel_request_tx(tx, &job, "stale_attempt", "claim closed", "core")?
                }
            };
        }
    }
    tx.execute(
        "UPDATE answer_requests SET outcome = 'claim_closed', processed_seq = ?1
         WHERE claim_id = ?2 AND outcome IS NULL",
        params![seq, claim.as_ref()],
    )?;
    match closure {
        // §13.4「父 reject 級聯」掛點：同一結案交易處理 Core 建立的未結案子 claim。
        Closure::Reject { .. } => {
            m5::cascade_parent_reject_tx(tx, claim, closure_unix, retain_until)?
        }
        // §13.4「父 done 級聯」掛點（m5-owner-64）：同一結案交易分區結案 Core 建立的未結案子 claim。
        Closure::Done(done) => {
            m5::cascade_parent_done_tx(tx, claim, done, closure_unix, retain_until)?
        }
    }
    insert_notification_tx(
        tx,
        Some(claim),
        NotificationKind::ClaimClosed,
        current_facts_seq(tx)?,
        closure_unix.max(0) as u64,
    )?;
    Ok(())
}

/// Reject a claim as the CLI actor and close it atomically with all cancellation work.
pub fn cancel_claim(
    connection: &rusqlite::Connection,
    claim: &ClaimId,
    reason: &str,
    now_unix: i64,
    retention_secs: i64,
) -> Result<(), StoreError> {
    let reason =
        NonEmptyString::new(reason).map_err(|error| StoreError::InvalidData(error.to_string()))?;
    let retain_until = candidate_ref_deadline(now_unix, retention_secs)?;
    immediate(connection, |tx| {
        require_no_release_switch(tx)?;
        let seq = allocate_seq(tx)?;
        let decision_id = DecisionId::from(format!("cancel-{}-{seq}", claim.as_ref()));
        let decision = Decision {
            id: decision_id.clone(),
            claim: Some(claim.clone()),
            kind: DecisionKind::Reject {
                reason: reason.clone(),
            },
            seq: facts_seq_from_sql(seq)?,
        };
        insert_decision_with_origin_tx(tx, &decision, Some("main_agent_cli"))?;
        close_claim_tx(
            tx,
            claim,
            &Closure::Reject {
                reason: reason.clone(),
                decided_by: decision_id,
            },
            now_unix,
            retain_until,
        )
    })
}

/// Notifications are disposable hints; cursor_seq points back to authoritative facts.
pub fn insert_notification(
    connection: &rusqlite::Connection,
    claim: Option<&ClaimId>,
    kind: &str,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        let kind: NotificationKind =
            serde_json::from_value(serde_json::Value::String(kind.into()))?;
        insert_notification_tx(
            tx,
            claim,
            kind,
            current_facts_seq(tx)?,
            current_unix_seconds(),
        )
    })
}

/// 通知 compaction（m4 §11.3；m4-g4-r1-rulings (d)）：刪除 `notification_seq` 小於保護起點
/// `protect_from`（daemon 內 monitor 目前連線訂閱 cursor 的最小值；`None`＝沒有有效訂閱，只依保留期）
/// 且 `created_at_core` 早於 `created_before_unix` 的通知。`created_at_core` 為 NULL 者無法判定年齡，保留。
/// 通知是提示而非 authority（V7）；被刪掉的 cursor 之後由 `events_after` 回 `CursorExpired`（M3 規則）。
/// 回傳刪除的列數。
pub fn compact_notifications(
    connection: &rusqlite::Connection,
    protect_from: Option<MonitorCursor>,
    created_before_unix: u64,
) -> Result<usize, StoreError> {
    let cutoff = sqlite_units(created_before_unix, "notification retention cutoff")?;
    let bound = protect_from.map(|cursor| cursor.0);
    immediate(connection, |tx| {
        Ok(tx.execute(
            "DELETE FROM notifications
             WHERE created_at_core IS NOT NULL AND created_at_core < ?1
               AND (?2 IS NULL OR notification_seq < ?2)",
            params![cutoff, bound],
        )?)
    })
}

pub(crate) fn insert_notification_tx(
    tx: &Transaction<'_>,
    claim: Option<&ClaimId>,
    kind: NotificationKind,
    facts_seq: Seq,
    created_at_core: u64,
) -> Result<(), StoreError> {
    let prev_cursor = tx.query_row(
        "SELECT coalesce((SELECT seq FROM sqlite_sequence WHERE name = 'notifications'), 0)",
        [],
        |row| row.get::<_, i64>(0),
    )?;
    let event_id = notification_event_id(
        kind,
        claim.cloned(),
        facts_seq,
        0,
        MonitorCursor(prev_cursor),
    );
    let kind = enum_tag(&kind)?;
    let created_at_core = i64::try_from(created_at_core)
        .map_err(|_| StoreError::InvalidData("notification 時間超出 SQLite INTEGER 範圍".into()))?;
    tx.execute(
        "INSERT INTO notifications(claim_id, kind, cursor_seq, event_id, created_at_core)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            claim.map(ClaimId::as_ref),
            kind,
            sqlite_seq(facts_seq)?,
            event_id,
            created_at_core
        ],
    )?;
    Ok(())
}

fn current_facts_seq(tx: &Transaction<'_>) -> Result<Seq, StoreError> {
    let value: i64 = tx.query_row(
        "SELECT next - 1 FROM sequence WHERE name = 'facts'",
        [],
        |row| row.get(0),
    )?;
    facts_seq_from_sql(value)
}

fn facts_seq_from_sql(value: i64) -> Result<Seq, StoreError> {
    u64::try_from(value)
        .map(Seq)
        .map_err(|_| StoreError::InvalidData("facts 序號為負值".into()))
}

fn current_unix_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

/// Admit a projected action, then atomically apply the derivation's queue event and derived approval.
pub fn admit(
    connection: &rusqlite::Connection,
    facts: &ClaimFacts,
    step: &thala_domain::next_step::NextStep,
    requested: &thala_domain::projection::RequestedAction,
) -> Result<(), StoreError> {
    thala_domain::projection::admit(step, requested)
        .map_err(|error| StoreError::InvalidData(error.to_string()))?;
    immediate(connection, |tx| {
        if let Some(event) = &step.trace.queue_event {
            let key =
                merge_queue::key_for(facts.claim.repo.clone(), facts.claim.target_branch.clone());
            merge_queue::apply(tx, &key, event)?;
            insert_notification_tx(
                tx,
                Some(&facts.claim.id),
                NotificationKind::NextStepChanged,
                current_facts_seq(tx)?,
                current_unix_seconds(),
            )?;
        }
        if let Some(kind) = &step.trace.derived_approval {
            let seq = Seq(allocate_seq(tx)? as u64);
            let decision = Decision {
                id: DecisionId::from(format!("derived-approval-{}", seq.0)),
                claim: Some(facts.claim.id.clone()),
                kind: kind.clone(),
                seq,
            };
            insert_decision_tx(tx, &decision)?;
            insert_notification_tx(
                tx,
                Some(&facts.claim.id),
                NotificationKind::DecisionRecorded,
                current_facts_seq(tx)?,
                current_unix_seconds(),
            )?;
        }
        Ok(())
    })
}

/// Persist a main-agent answer request with a deterministic id for idempotent retries.
pub fn request_answer(
    connection: &rusqlite::Connection,
    request: &thala_domain::decision::AnswerRequest,
) -> Result<String, StoreError> {
    immediate(connection, |tx| {
        require_no_release_switch(tx)?;
        let question_json = json(&request.question)?;
        let answer_json = json(&request.answer)?;
        let origin = enum_tag(&request.origin)?;
        let pending: Option<String> = tx
            .query_row(
                "SELECT request_id FROM answer_requests
                 WHERE claim_id = ?1 AND question_json = ?2 AND answer_json = ?3
                   AND origin = ?4 AND outcome IS NULL
                 ORDER BY requested_seq DESC LIMIT 1",
                params![request.claim.as_ref(), question_json, answer_json, origin],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(pending) = pending {
            return Ok(pending);
        }
        let requested_seq: i64 = tx.query_row(
            "SELECT coalesce((SELECT seq FROM sqlite_sequence WHERE name = 'notifications'), 0) + 1",
            [],
            |row| row.get(0),
        )?;
        let digest = Digest::of(&(
            request.claim.as_ref(),
            question_json.as_str(),
            answer_json.as_str(),
            requested_seq,
        ))
        .to_string();
        let request_id = format!("ar-{}", &digest[..16]);
        witness_bump(tx, "answer_requests", tx.execute(
            "INSERT INTO answer_requests(request_id, claim_id, question_json, answer_json, origin, requested_seq)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                request_id,
                request.claim.as_ref(),
                question_json,
                answer_json,
                origin,
                requested_seq,
            ],
        )?)?;
        insert_notification_tx(
            tx,
            Some(&request.claim),
            NotificationKind::AnswerRequested,
            current_facts_seq(tx)?,
            current_unix_seconds(),
        )?;
        Ok(request_id)
    })
}

/// Apply an answer exactly once; a valid decision is inserted through the same guarded writer.
pub fn apply_answer_request(
    connection: &rusqlite::Connection,
    request_id: &str,
    step: &thala_domain::next_step::NextStep,
) -> Result<(), StoreError> {
    apply_answer_request_with_child_allowance_cap(connection, request_id, step, None)
}

/// §11.2 第 2 點（m5-owner-26）：同 [`apply_answer_request`]；`ApproveChildClaim` 的 approve 答覆在同一交易依 cap
/// 補父授權 allowance（cap 取父授權綁定凍結的 `child_allowance_cap`，無凍結時取本參數＝daemon 設定）。
/// §6.2（I-IN2）：一般 decide 入口帶 `manual_recovery` origin → 不寫 decision、結果 `unsupported`。
pub fn apply_answer_request_with_child_allowance_cap(
    connection: &rusqlite::Connection,
    request_id: &str,
    step: &thala_domain::next_step::NextStep,
    child_allowance_cap: Option<&thala_domain::child_claim::ChildClaimAllowanceRecord>,
) -> Result<(), StoreError> {
    // 未提供 daemon 設定的入口沿用重構計畫 §17F.7 的 90 天保留期。
    apply_answer_request_for_tick(
        connection,
        request_id,
        step,
        child_allowance_cap,
        current_unix_seconds(),
        90 * 86_400,
    )
    .map(|_| ())
}

/// 依本輪下一步套用回答。回傳 true 表示此交易已將最終核准的拒絕決策與結案一起寫入。
pub fn apply_answer_request_for_tick(
    connection: &rusqlite::Connection,
    request_id: &str,
    step: &thala_domain::next_step::NextStep,
    child_allowance_cap: Option<&thala_domain::child_claim::ChildClaimAllowanceRecord>,
    now: u64,
    retention_secs: u64,
) -> Result<bool, StoreError> {
    immediate(connection, |tx| {
        let row: (String, String, String, String, Option<String>) = tx.query_row(
            "SELECT claim_id, question_json, answer_json, origin, outcome
             FROM answer_requests WHERE request_id = ?1",
            [request_id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )?;
        let (claim_text, question_json, answer_json, origin_text, prior_outcome) = row;
        if prior_outcome.is_some() {
            return Ok(false);
        }
        let claim = ClaimId::from(claim_text);
        let origin: DecisionOrigin =
            serde_json::from_value(serde_json::Value::String(origin_text.clone()))?;
        let question: thala_domain::next_step::Question =
            serde_json::from_slice(question_json.as_bytes())?;
        let answer: AnswerRecord = serde_json::from_str(&answer_json)?;
        let facts = crate::facts::load_claim_facts_in_transaction(tx, &claim)?;
        let mut final_rejection = None;
        let computed_outcome = if facts.claim.closure.is_some() {
            "claim_closed"
        } else if origin == DecisionOrigin::ManualRecovery {
            "unsupported"
        } else {
            let stale_conflict_scope_approval = matches!(
                (&question, &answer),
                (
                    thala_domain::next_step::Question::ConflictScopeNeedsApproval {
                        ship_candidate_id: bound_ship_candidate,
                        resolution_candidate: bound_resolution_candidate,
                    },
                    AnswerRecord::Approve
                ) if step.actions().iter().any(|action| matches!(
                    action,
                    thala_domain::next_step::NextAction::AskMainAgent(
                        thala_domain::next_step::Question::ConflictScopeNeedsApproval {
                            ship_candidate_id: current_ship_candidate,
                            resolution_candidate: current_resolution_candidate,
                        }
                    ) if current_ship_candidate == bound_ship_candidate
                        && current_resolution_candidate != bound_resolution_candidate
                ))
            );
            if stale_conflict_scope_approval {
                "answer_not_applicable"
            } else {
                let requested = Ok(Box::new(thala_domain::next_step::NextAction::AskMainAgent(
                    question.clone(),
                )));
                if thala_domain::projection::admit(step, &requested).is_err() {
                    "question_not_open"
                } else {
                    match decision_for_answer(&question, &answer, &facts) {
                        Ok(kind) => {
                            let approved_child = match (&question, &kind) {
                                (
                                    thala_domain::next_step::Question::ApproveChildClaim(name),
                                    DecisionKind::ChildClaimAuthorized { .. },
                                ) => Some(name.clone()),
                                _ => None,
                            };
                            let decision = Decision {
                                id: DecisionId::from(format!("answer-{request_id}")),
                                claim: Some(claim.clone()),
                                kind,
                                seq: Seq(allocate_seq(tx)? as u64),
                            };
                            insert_decision_with_origin_tx(
                                tx,
                                &decision,
                                Some(&enum_tag(&origin)?),
                            )?;
                            // 只有通過本輪 admission 的回答能結案。歷史 reject 決策沒有題目身分。
                            if let (
                                thala_domain::next_step::Question::FinalApproval(_),
                                DecisionKind::Reject { reason },
                            ) = (&question, decision.kind)
                            {
                                final_rejection = Some(Closure::Reject {
                                    reason,
                                    decided_by: decision.id,
                                });
                            }
                            if let Some(name) = approved_child {
                                m5::supplement_child_allowance_tx(
                                    tx,
                                    &claim,
                                    &name,
                                    &enum_tag(&origin)?,
                                    request_id,
                                    child_allowance_cap,
                                )?;
                            }
                            insert_notification_tx(
                                tx,
                                Some(&claim),
                                NotificationKind::DecisionRecorded,
                                current_facts_seq(tx)?,
                                current_unix_seconds(),
                            )?;
                            "applied"
                        }
                        Err(AnswerError::QuestionNotOpen) => "question_not_open",
                        // CLI 送出前已說明原因。這裡只會在送出後條件又改變時發生。
                        Err(
                            AnswerError::AnswerNotApplicable
                            | AnswerError::RetryCountOutOfRange
                            | AnswerError::ModelNotAllowed,
                        ) => "answer_not_applicable",
                        Err(AnswerError::Unsupported) => "unsupported",
                    }
                }
            }
        };
        let processed_seq = current_facts_seq(tx)?;
        let changed = tx.execute(
            "UPDATE answer_requests SET outcome = ?1, processed_seq = ?2
             WHERE request_id = ?3 AND outcome IS NULL",
            params![computed_outcome, sqlite_seq(processed_seq)?, request_id],
        )?;
        if changed != 1 {
            return Err(StoreError::InvalidData(
                "answer request 已處理或不存在".into(),
            ));
        }
        // 先保留這筆回答的 applied。結案會把同一 claim 其他待處理回答標成 claim_closed。
        if let Some(closure) = final_rejection {
            let closure_unix = sqlite_units(now, "結案時間")?;
            let retain_until = candidate_ref_deadline(
                closure_unix,
                sqlite_units(retention_secs, "候選保留秒數")?,
            )?;
            close_claim_tx(tx, &claim, &closure, closure_unix, retain_until)?;
            return Ok(true);
        }
        if computed_outcome == "applied"
            && matches!(
                question,
                thala_domain::next_step::Question::FinalApproval(_)
            )
        {
            // 核准與同題其餘回答的失效必須一起提交。Core 即使已讀入這批回答，
            // 逐筆查回 outcome 時也不會拿舊的下一步再套用一次。其他問題照常處理。
            tx.execute(
                "UPDATE answer_requests SET outcome = 'question_not_open', processed_seq = ?1
                 WHERE claim_id = ?2 AND question_json = ?3 AND outcome IS NULL
                   AND origin <> 'manual_recovery'",
                params![sqlite_seq(processed_seq)?, claim.as_ref(), question_json],
            )?;
        }
        Ok(false)
    })
}

/// Upsert daemon launch refusals without emitting duplicate hints for identical content.
pub fn record_launch_refusals(
    connection: &rusqlite::Connection,
    job: &JobRef,
    refusals: &[LaunchRefusal],
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        let encoded = json(&refusals.to_vec())?;
        let previous: Option<String> = tx
            .query_row(
                "SELECT refusals_json FROM launch_refusals WHERE job_id = ?1 AND attempt = ?2",
                params![job.job.as_ref(), job.attempt],
                |row| row.get(0),
            )
            .optional()?;
        if previous.as_deref() == Some(encoded.as_str()) {
            return Ok(());
        }
        let observed_seq = sqlite_seq(current_facts_seq(tx)?)?;
        tx.execute(
            "INSERT INTO launch_refusals(job_id, attempt, refusals_json, observed_seq)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(job_id, attempt) DO UPDATE SET refusals_json = excluded.refusals_json,
               observed_seq = excluded.observed_seq",
            params![job.job.as_ref(), job.attempt, encoded, observed_seq],
        )?;
        let claim: String = tx.query_row(
            "SELECT claim_id FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            params![job.job.as_ref(), job.attempt],
            |row| row.get(0),
        )?;
        insert_notification_tx(
            tx,
            Some(&ClaimId::from(claim)),
            NotificationKind::LaunchRefused,
            current_facts_seq(tx)?,
            current_unix_seconds(),
        )?;
        Ok(())
    })
}

/// Store a cleanup failure as an observation, without adding a worktree lifecycle event.
pub fn record_worktree_cleanup_failed(
    connection: &rusqlite::Connection,
    worktree: &WorktreeId,
    reason: &str,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        let claim: String = tx.query_row(
            "SELECT claim_id FROM worktrees WHERE worktree_id = ?1",
            [worktree.0.as_str()],
            |row| row.get(0),
        )?;
        let attempt: i64 = tx.query_row(
            "SELECT coalesce(max(attempt_no), 0) + 1 FROM worktree_cleanup_failures WHERE worktree_id = ?1",
            [worktree.0.as_str()],
            |row| row.get(0),
        )?;
        let observed_seq = allocate_seq(tx)?;
        tx.execute(
            "INSERT INTO worktree_cleanup_failures(worktree_id, attempt_no, reason, observed_seq)
             VALUES (?1, ?2, ?3, ?4)",
            params![worktree.0, attempt, reason, observed_seq],
        )?;
        insert_notification_tx(
            tx,
            Some(&ClaimId::from(claim)),
            NotificationKind::WorktreeCleanupFailed,
            current_facts_seq(tx)?,
            current_unix_seconds(),
        )?;
        Ok(())
    })
}

/// Isolate a malformed snapshot so subsequent loaders can fall back to the preceding valid row.
pub fn isolate_snapshot(
    connection: &rusqlite::Connection,
    snapshot: &SnapshotId,
    reason: &str,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM isolated_snapshots WHERE snapshot_id = ?1)",
            [snapshot.as_ref()],
            |row| row.get(0),
        )?;
        if exists {
            return Ok(());
        }
        let isolated_seq = allocate_seq(tx)?;
        witness_bump(tx, "isolated_snapshots", tx.execute(
            "INSERT INTO isolated_snapshots(snapshot_id, reason, isolated_seq) VALUES (?1, ?2, ?3)",
            params![snapshot.as_ref(), reason, isolated_seq],
        )?)?;
        insert_notification_tx(
            tx,
            None,
            NotificationKind::SnapshotChanged,
            current_facts_seq(tx)?,
            current_unix_seconds(),
        )?;
        Ok(())
    })
}

/// Persist the latest projection; only a rendered digest change emits a monitor hint.
pub fn persist_derived_view(
    connection: &rusqlite::Connection,
    record: &DerivedViewRecord,
) -> Result<bool, StoreError> {
    immediate(connection, |tx| persist_derived_view_tx(tx, record))
}

fn persist_derived_view_tx(
    tx: &Transaction<'_>,
    record: &DerivedViewRecord,
) -> Result<bool, StoreError> {
    let rendered_digest = Digest::of(&record.rendered).to_string();
    let previous: Option<String> = tx
        .query_row(
            "SELECT rendered_digest FROM derived_views WHERE claim_id = ?1",
            [record.claim.as_ref()],
            |row| row.get(0),
        )
        .optional()?;
    let changed = previous.as_deref() != Some(rendered_digest.as_str());
    tx.execute(
        "INSERT INTO derived_views(claim_id, facts_seq, view_json, rendered_digest, derived_unix)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(claim_id) DO UPDATE SET facts_seq = excluded.facts_seq,
               view_json = excluded.view_json, rendered_digest = excluded.rendered_digest,
               derived_unix = excluded.derived_unix",
        params![
            record.claim.as_ref(),
            sqlite_seq(record.facts_seq)?,
            json(record)?,
            rendered_digest,
            i64::try_from(record.derived_unix)
                .map_err(|_| StoreError::InvalidData("derived view 時間超出範圍".into()))?,
        ],
    )?;
    if changed {
        insert_notification_tx(
            tx,
            Some(&record.claim),
            NotificationKind::NextStepChanged,
            current_facts_seq(tx)?,
            record.derived_unix,
        )?;
    }
    Ok(changed)
}

/// Insert a snapshot only when the latest non-isolated body for its key differs.
pub fn insert_snapshot_if_changed(
    connection: &rusqlite::Connection,
    kind: thala_domain::snapshot::SnapshotKind,
    body: SnapshotBody,
    now_unix: u64,
) -> Result<bool, StoreError> {
    immediate(connection, |tx| {
        insert_snapshot_if_changed_tx(tx, kind, body, now_unix)
    })
}

/// 將免費額度觀測套用到盤點中的每個模型。
pub fn record_free_quota_windows(
    connection: &rusqlite::Connection,
    discovery: &thala_domain::agent::DiscoveryRecord,
    windows: &[thala_domain::resource::QuotaWindowRecord],
    now_unix: u64,
    ttl: u64,
) -> Result<(), StoreError> {
    if windows.is_empty() {
        return Ok(());
    }
    immediate(connection, |tx| {
        let harness = crate::facts::harness_name(discovery.harness);
        for model in &discovery.available_models {
            let body: Option<String> = tx.query_row(
                "SELECT s.body_json FROM snapshots s WHERE s.kind = 'quota' AND s.body_json IS NOT NULL
                 AND NOT EXISTS (SELECT 1 FROM isolated_snapshots i WHERE i.snapshot_id = s.snapshot_id)
                 AND json_extract(s.body_json, '$.quota.subscription') = ?1
                 AND json_extract(s.body_json, '$.quota.agent_model.harness') = ?1
                 AND json_extract(s.body_json, '$.quota.agent_model.model') = ?2
                 ORDER BY s.observed_seq DESC LIMIT 1", params![harness, model], |row| row.get(0),
            ).optional()?;
            let previous = body
                .map(|body| -> Result<SubscriptionAvailability, StoreError> {
                    match serde_json::from_str::<SnapshotBody>(&body)
                        .map_err(|error| StoreError::InvalidData(error.to_string()))?
                    {
                        SnapshotBody::Quota(quota) => Ok(quota),
                        _ => Err(StoreError::InvalidData("額度快照格式錯誤".into())),
                    }
                })
                .transpose()?;
            let base = previous.clone().unwrap_or_else(|| {
                thala_domain::agent::availability_inputs(discovery, harness, model, None)
            });
            let updated =
                thala_domain::resource::merge_free_quota_windows(&base, windows, now_unix, ttl);
            if let Some(old) = &previous {
                let mut lhs = old.clone();
                let mut rhs = updated.clone();
                lhs.observed_unix = None;
                rhs.observed_unix = None;
                lhs.weekly_observed_unix = None;
                rhs.weekly_observed_unix = None;
                lhs.five_hour_observed_unix = None;
                rhs.five_hour_observed_unix = None;
                lhs.valid_until_unix = None;
                rhs.valid_until_unix = None;
                if lhs == rhs
                    && old
                        .valid_until_unix
                        .is_some_and(|until| until > now_unix.saturating_add(ttl / 2))
                {
                    continue;
                }
            }
            insert_snapshot_if_changed_tx(
                tx,
                thala_domain::snapshot::SnapshotKind::Quota,
                SnapshotBody::Quota(updated),
                now_unix,
            )?;
        }
        Ok(())
    })
}

/// Persist discovery and its optional quota observation as one atomic snapshot batch.
pub fn persist_discovery_batch(
    connection: &rusqlite::Connection,
    agent_capability: &SnapshotBody,
    quota: Option<&SubscriptionAvailability>,
    now_unix: u64,
) -> Result<(bool, bool), StoreError> {
    if !matches!(agent_capability, SnapshotBody::AgentCapability { .. }) {
        return Err(StoreError::InvalidData(
            "discovery batch 必須包含 AgentCapability snapshot".into(),
        ));
    }
    immediate(connection, |tx| {
        let agent_changed = insert_snapshot_if_changed_tx(
            tx,
            thala_domain::snapshot::SnapshotKind::AgentCapability,
            agent_capability.clone(),
            now_unix,
        )?;
        let quota_changed = quota
            .map(|quota| {
                insert_snapshot_if_changed_tx(
                    tx,
                    thala_domain::snapshot::SnapshotKind::Quota,
                    SnapshotBody::Quota(quota.clone()),
                    now_unix,
                )
            })
            .transpose()?
            .unwrap_or(false);
        Ok((agent_changed, quota_changed))
    })
}

fn insert_snapshot_if_changed_tx(
    tx: &Transaction<'_>,
    kind: thala_domain::snapshot::SnapshotKind,
    body: SnapshotBody,
    now_unix: u64,
) -> Result<bool, StoreError> {
    if !matches!(
        kind,
        thala_domain::snapshot::SnapshotKind::AgentCapability
            | thala_domain::snapshot::SnapshotKind::Quota
            | thala_domain::snapshot::SnapshotKind::SkillList
            | thala_domain::snapshot::SnapshotKind::GitTargetTip
    ) {
        return Err(StoreError::InvalidData(
            "insert_snapshot_if_changed 只接受 agent capability、quota、skill list、git target tip"
                .into(),
        ));
    }
    body.validate_kind(kind)
        .map_err(|error| StoreError::InvalidData(error.to_string()))?;
    if kind == thala_domain::snapshot::SnapshotKind::SkillList {
        let observed_unix = i64::try_from(now_unix).map_err(|_| {
            StoreError::InvalidData("skill scan 時間超出 SQLite INTEGER 範圍".into())
        })?;
        tx.execute(
            "INSERT INTO scan_freshness(kind, observed_unix) VALUES ('skill_list', ?1)
             ON CONFLICT(kind) DO UPDATE SET observed_unix = excluded.observed_unix",
            [observed_unix],
        )?;
    }
    let wanted_digest = body.body_digest().to_string();
    let existing: Option<String> = match &body {
        // Target tips are keyed by (repo, branch): several claims on different branches share the
        // kind, so the latest row of the kind alone would flip between them every tick.
        SnapshotBody::GitTargetTip(tip) => tx
            .query_row(
                "SELECT s.body_digest FROM snapshots s
                 WHERE s.kind = 'git_target_tip' AND s.body_json IS NOT NULL
                   AND NOT EXISTS (SELECT 1 FROM isolated_snapshots i WHERE i.snapshot_id = s.snapshot_id)
                   AND json_extract(s.body_json, '$.git_target_tip.repo') = ?1
                   AND json_extract(s.body_json, '$.git_target_tip.branch') = ?2
                 ORDER BY s.observed_seq DESC LIMIT 1",
                params![tip.repo.to_string(), tip.branch.to_string()],
                |row| row.get(0),
            )
            .optional()?,
        SnapshotBody::Quota(quota) => tx
            .query_row(
                "SELECT s.body_digest FROM snapshots s
                 WHERE s.kind = 'quota' AND s.body_json IS NOT NULL
                   AND NOT EXISTS (SELECT 1 FROM isolated_snapshots i WHERE i.snapshot_id = s.snapshot_id)
                   AND json_extract(s.body_json, '$.quota.subscription') = ?1
                   AND json_extract(s.body_json, '$.quota.agent_model.harness') = ?2
                   AND json_extract(s.body_json, '$.quota.agent_model.model') = ?3
                 ORDER BY s.observed_seq DESC LIMIT 1",
                params![quota.subscription, quota.agent_model.harness, quota.agent_model.model],
                |row| row.get(0),
            )
            .optional()?,
        _ => tx
            .query_row(
                "SELECT s.body_digest FROM snapshots s
                 WHERE s.kind = ?1
                   AND NOT EXISTS (SELECT 1 FROM isolated_snapshots i WHERE i.snapshot_id = s.snapshot_id)
                 ORDER BY s.observed_seq DESC LIMIT 1",
                [enum_tag(&kind)?],
                |row| row.get(0),
            )
            .optional()?,
    };
    if existing.as_deref() == Some(wanted_digest.as_str()) {
        return Ok(false);
    }
    let observed = Seq(allocate_seq(tx)? as u64);
    let snapshot = Snapshot::new(kind, observed, body)
        .map_err(|error| StoreError::InvalidData(error.to_string()))?;
    insert_snapshot_tx(tx, &snapshot)?;
    let _ = snapshot;
    insert_notification_tx(
        tx,
        None,
        NotificationKind::SnapshotChanged,
        current_facts_seq(tx)?,
        now_unix,
    )?;
    Ok(true)
}

// ---- §4.13 同步清單 10：judgment provider／shadow worker 專用 store API（WP3）----
// shadow worker 的 store 連線只使用以下六個 API（寫輸入、寫代理事件、讀未收斂輸入、寫呼叫、同交易寫最後呼叫與結果、
// 查詢上限用量）；表名只出現在 write.rs／facts.rs（§10.3 第 6 點 lint）。

// 同一連線會反覆寫入相同四種紀錄。先驗證參數再準備 SQL，保留寫入失敗的先後順序。
fn insert_judgment_row(
    tx: &Transaction<'_>,
    sql: &'static str,
    params: &[&dyn rusqlite::ToSql],
) -> rusqlite::Result<usize> {
    tx.prepare_cached(sql)?.execute(params)
}

// 在交易內驗證回傳序號，失敗仍回滾。提交後才複製回傳的紀錄，縮短持有寫鎖的時間。
fn insert_judgment_provider_call_tx(
    tx: &Transaction<'_>,
    record: &thala_domain::judgment_provider::JudgmentProviderCallRecord,
) -> Result<(String, Seq), StoreError> {
    let seq = allocate_seq(tx)?;
    let call_id = format!("jpc-{seq}");
    let inserted = insert_judgment_row(
        tx,
        "INSERT INTO judgment_provider_calls(call_id, provider_id, provider_kind, shadow_id, attempt, outcome, http_status,
           started_unix_ms, finished_unix_ms, local_addr, proxy_event_id, endpoint_host, model, input_tokens,
           output_tokens, cost_micros, cost_estimated, deferral, recorded_seq)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
        params![
            call_id,
            record.provider_id,
            enum_tag(&record.kind)?,
            record.shadow,
            record.attempt,
            enum_tag(&record.outcome)?,
            record.http_status,
            sqlite_units(record.started_unix_ms, "started_unix_ms")?,
            sqlite_units(record.finished_unix_ms, "finished_unix_ms")?,
            record.local_addr,
            record.proxy_event,
            record.endpoint_host,
            record.model,
            record.input_tokens.map(|value| sqlite_units(value, "input_tokens")).transpose()?,
            record.output_tokens.map(|value| sqlite_units(value, "output_tokens")).transpose()?,
            sqlite_units(record.cost_micros, "cost_micros")?,
            record.cost_estimated,
            record.deferral.as_ref().map(enum_tag).transpose()?,
            seq,
        ],
    )?;
    witness_bump(tx, "judgment_provider_calls", inserted)?;
    Ok((call_id, facts_seq_from_sql(seq)?))
}

/// 同步清單 10 ①：寫佇列交來的 shadow 輸入（r5，finding 24：由 worker 自己的交易寫入）。同一
/// (claim, point, request_digest) 已存在 → 回 None、不重寫。id 與 recorded_seq 由 store 指派。
pub fn record_shadow_input(
    connection: &rusqlite::Connection,
    record: &thala_domain::capability::ShadowInputRecord,
) -> Result<Option<thala_domain::capability::ShadowInputRecord>, StoreError> {
    let (request, digest) = canonical_json_with_digest(&record.request);
    if digest != record.request_digest {
        return Err(StoreError::InvalidData(
            "shadow request_digest 與 request 不符".into(),
        ));
    }
    // 與資料庫無關的編碼先算好，仍在原來的位置檢查錯誤。
    let request = json_text(request);
    let actual = serde_json::to_string(&record.actual);
    let saved = immediate(connection, |tx| {
        let seq = allocate_seq(tx)?;
        let id = format!("shadow-{seq}");
        let inserted = insert_judgment_row(
            tx,
            "INSERT OR IGNORE INTO judgment_shadow_inputs(shadow_id, claim_id, job_id, attempt, point, request_json,
               request_digest, actual_json, feature_schema_revision, recorded_unix, recorded_seq)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                id,
                record.claim.as_ref(),
                record.job.as_ref().map(|job| job.job.as_ref()),
                record.job.as_ref().map(|job| job.attempt),
                enum_tag(&record.request.point)?,
                request?,
                record.request_digest.to_string(),
                actual?,
                record.feature_schema_revision,
                sqlite_units(record.recorded_unix, "recorded_unix")?,
                seq,
            ],
        )?;
        witness_bump(tx, "judgment_shadow_inputs", inserted)?;
        if inserted == 0 {
            return Ok(None);
        }
        Ok(Some((id, facts_seq_from_sql(seq)?)))
    })?;
    Ok(saved.map(
        |(id, recorded_seq)| thala_domain::capability::ShadowInputRecord {
            id,
            recorded_seq,
            ..record.clone()
        },
    ))
}

/// 同步清單 10 ②：寫代理事件（讀代理 pipe 並驗證後）；event_id 與 recorded_seq 由 store 指派。
pub fn record_judgment_proxy_event(
    connection: &rusqlite::Connection,
    record: &thala_domain::judgment_provider::JudgmentProxyEventRecord,
) -> Result<thala_domain::judgment_provider::JudgmentProxyEventRecord, StoreError> {
    let (event_id, recorded_seq) = immediate(connection, |tx| {
        let seq = allocate_seq(tx)?;
        let event_id = format!("jpx-{seq}");
        let inserted = insert_judgment_row(
            tx,
            "INSERT INTO judgment_proxy_events(event_id, peer_addr, peer_uid, target, refusal, upstream_local_addr,
               upstream_remote_addr, opened_unix_ms, closed_unix_ms, bytes_up, bytes_down, recorded_seq)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                event_id,
                record.peer_addr,
                record.peer_uid,
                record.target,
                record.refusal.as_ref().map(enum_tag).transpose()?,
                record.upstream_local_addr,
                record.upstream_remote_addr,
                sqlite_units(record.opened_unix_ms, "opened_unix_ms")?,
                sqlite_units(record.closed_unix_ms, "closed_unix_ms")?,
                sqlite_units(record.bytes_up, "bytes_up")?,
                sqlite_units(record.bytes_down, "bytes_down")?,
                seq,
            ],
        )?;
        witness_bump(tx, "judgment_proxy_events", inserted)?;
        Ok((event_id, facts_seq_from_sql(seq)?))
    })?;
    Ok(thala_domain::judgment_provider::JudgmentProxyEventRecord {
        event_id,
        recorded_seq,
        ..record.clone()
    })
}

/// 同步清單 10 ④：寫一列未收斂的 provider 呼叫（連網嘗試）；`(shadow, provider, attempt)` 重複被 UNIQUE 拒。
pub fn record_judgment_provider_call(
    connection: &rusqlite::Connection,
    record: &thala_domain::judgment_provider::JudgmentProviderCallRecord,
) -> Result<thala_domain::judgment_provider::JudgmentProviderCallRecord, StoreError> {
    let (call_id, recorded_seq) = immediate(connection, |tx| {
        insert_judgment_provider_call_tx(tx, record)
    })?;
    Ok(
        thala_domain::judgment_provider::JudgmentProviderCallRecord {
            call_id,
            recorded_seq,
            ..record.clone()
        },
    )
}

/// 同步清單 10 ⑤：收斂時在同一交易寫最後一列呼叫與 `judgment_shadow_results`；`final_call` 由 store 填入；
/// `agrees` 由 `shadow_agreement` 依輸入的 actual 重算（provider 的任何「一致」宣告被忽略，I-SH4）。
pub fn record_judgment_shadow_result(
    connection: &rusqlite::Connection,
    call: &thala_domain::judgment_provider::JudgmentProviderCallRecord,
    result: &thala_domain::capability::ShadowResultRecord,
) -> Result<
    (
        thala_domain::judgment_provider::JudgmentProviderCallRecord,
        thala_domain::capability::ShadowResultRecord,
    ),
    StoreError,
> {
    if call.shadow != result.shadow || call.provider_id != result.provider_id {
        return Err(StoreError::InvalidData(
            "shadow 結果與最後呼叫的 shadow／provider 不符".into(),
        ));
    }
    let (reply_kind, answer) = match &result.reply {
        thala_domain::judgment::JudgmentReply::Answer { value, .. } => {
            ("answer", Some((value, serde_json::to_string(value))))
        }
        thala_domain::judgment::JudgmentReply::Unavailable => ("unavailable", None),
        thala_domain::judgment::JudgmentReply::NotQualified => ("not_qualified", None),
    };
    let requested = json(&result.requested);
    let (call_id, call_seq, agrees, recorded_seq) = immediate(connection, |tx| {
        let (call_id, call_seq) = insert_judgment_provider_call_tx(tx, call)?;
        let (point, actual) = {
            let mut stmt = tx.prepare_cached(
                "SELECT point, actual_json FROM judgment_shadow_inputs WHERE shadow_id = ?1",
            )?;
            let mut rows = stmt.query([&result.shadow])?;
            let row = rows.next()?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
            let point = row.get(0)?;
            let actual = crate::facts::text_column(row, 1)?;
            (
                serde_json::from_value(serde_json::Value::String(point))?,
                serde_json::from_str(&actual)?,
            )
        };
        let (answer, agrees) = match answer {
            Some((value, encoded)) => (
                Some(encoded?),
                thala_domain::capability::shadow_agreement(point, &actual, value),
            ),
            None => (None, None),
        };
        let seq = allocate_seq(tx)?;
        let inserted = insert_judgment_row(
            tx,
            "INSERT INTO judgment_shadow_results(shadow_id, provider_id, final_call_id, qualification_json, reply_kind,
               answer_json, agrees, evaluated_unix, recorded_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                result.shadow,
                result.provider_id,
                call_id,
                requested?,
                reply_kind,
                answer,
                agrees,
                sqlite_units(result.evaluated_unix, "evaluated_unix")?,
                seq,
            ],
        )?;
        witness_bump(tx, "judgment_shadow_results", inserted)?;
        Ok((call_id, call_seq, agrees, facts_seq_from_sql(seq)?))
    })?;
    let result = thala_domain::capability::ShadowResultRecord {
        final_call: call_id.clone(),
        agrees,
        recorded_seq,
        ..result.clone()
    };
    let call = thala_domain::judgment_provider::JudgmentProviderCallRecord {
        call_id,
        recorded_seq: call_seq,
        ..call.clone()
    };
    Ok((call, result))
}

#[cfg(test)]
mod release_promotion_backup_tests {
    use super::*;
    use thala_domain::digest::Digest;
    use thala_domain::ids::Seq;
    use thala_domain::release::{
        DispatchGateReason, PromotionEvent, PromotionId, PromotionStateKind, ReleaseId,
        ReleasePromotionRecord,
    };

    fn current_schema() -> u32 {
        crate::migrate::MIGRATIONS.last().unwrap().0
    }

    fn database() -> rusqlite::Connection {
        crate::connection::open_in_memory().unwrap()
    }

    fn release(connection: &rusqlite::Connection, id: &str, schema: u32) {
        connection
            .execute(
                "INSERT INTO release_records(release_id, manifest_json, binary_sha256, installed_seq)
                 VALUES (?1, ?2, 'approved', 1)",
                params![id, format!(r#"{{"schema_version":{schema}}}"#)],
            )
            .unwrap();
    }

    fn requested(id: &str, from: Option<&str>, to: &str) -> ReleasePromotionRecord {
        ReleasePromotionRecord {
            id: PromotionId(id.into()),
            from: from.map(|release| ReleaseId(release.into())),
            to: ReleaseId(to.into()),
            approved_sha256: Digest::of(b"approved"),
            origin: "test".into(),
            state: PromotionStateKind::Requested,
            backup: None,
            backup_sha256: None,
            reason: None,
            requested_seq: Seq(0),
            updated_seq: Seq(0),
        }
    }

    fn facts_seq(connection: &rusqlite::Connection) -> i64 {
        connection
            .query_row(
                "SELECT next FROM sequence WHERE name = 'facts'",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn state_of(connection: &rusqlite::Connection, id: &str) -> String {
        connection
            .query_row(
                "SELECT state FROM release_promotions WHERE promotion_id = ?1",
                [id],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn gate_notifications(connection: &rusqlite::Connection) -> i64 {
        connection
            .query_row(
                "SELECT count(*) FROM notifications WHERE kind = 'dispatch_gate_changed'",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }

    #[test]
    fn same_schema_switch_does_not_require_backup() {
        let connection = database();
        release(&connection, "from-5", current_schema());
        release(&connection, "to-5", current_schema());
        release(&connection, "first-5", current_schema());
        let promotion = insert_release_promotion(
            &connection,
            &requested("same-schema", Some("from-5"), "to-5"),
        )
        .unwrap();
        let (switched, _) = advance_release_promotion(
            &connection,
            &promotion.id,
            &PromotionEvent::CurrentSwitched,
            None,
        )
        .unwrap();
        assert_eq!(switched.state, PromotionStateKind::Switched);
        assert!(switched.backup.is_none());
        assert!(switched.backup_sha256.is_none());

        let first =
            insert_release_promotion(&connection, &requested("first-adopt", None, "first-5"))
                .unwrap();
        assert_eq!(
            advance_release_promotion(
                &connection,
                &first.id,
                &PromotionEvent::CurrentSwitched,
                None
            )
            .unwrap()
            .0
            .state,
            PromotionStateKind::Switched
        );
    }

    #[test]
    fn migration_switch_without_backup_is_rejected_and_keeps_sequence() {
        let connection = database();
        release(&connection, "from-5", current_schema());
        release(&connection, "to-6", current_schema() + 1);
        release(&connection, "ahead-6", current_schema() + 1);
        let migration = insert_release_promotion(
            &connection,
            &requested("needs-backup", Some("from-5"), "to-6"),
        )
        .unwrap();
        let before = facts_seq(&connection);
        assert!(advance_release_promotion(
            &connection,
            &migration.id,
            &PromotionEvent::CurrentSwitched,
            None,
        )
        .is_err());
        assert_eq!(state_of(&connection, "needs-backup"), "requested");
        assert_eq!(facts_seq(&connection), before);

        let ahead = insert_release_promotion(
            &connection,
            &requested("target-ahead", Some("ahead-6"), "to-6"),
        )
        .unwrap();
        assert!(advance_release_promotion(
            &connection,
            &ahead.id,
            &PromotionEvent::CurrentSwitched,
            None,
        )
        .is_err());
        assert_eq!(state_of(&connection, "target-ahead"), "requested");

        let digest = Digest::of(b"verified backup");
        advance_release_promotion(
            &connection,
            &migration.id,
            &PromotionEvent::BackupWritten {
                path: "backups/migration.sqlite".into(),
            },
            Some(&digest),
        )
        .unwrap();
        let (switched, _) = advance_release_promotion(
            &connection,
            &migration.id,
            &PromotionEvent::CurrentSwitched,
            None,
        )
        .unwrap();
        assert_eq!(switched.state, PromotionStateKind::Switched);
        assert_eq!(switched.backup_sha256, Some(digest));
    }

    #[test]
    fn healthy_promotion_preserves_upgrade_drain_but_closes_other_origins() {
        for origin in ["upgrade", "operator", "release", "down", "test"] {
            let connection = database();
            release(&connection, "from-5", current_schema());
            release(&connection, "to-5", current_schema());
            let promotion = insert_release_promotion(
                &connection,
                &requested("healthy-drain", Some("from-5"), "to-5"),
            )
            .unwrap();
            set_dispatch_gate(&connection, DispatchGateReason::Drain, origin, "open", true)
                .unwrap();
            set_dispatch_gate(
                &connection,
                DispatchGateReason::ReleaseSwitch,
                "release",
                "open",
                true,
            )
            .unwrap();
            for event in [
                PromotionEvent::CurrentSwitched,
                PromotionEvent::CoreHealthy { build: None },
            ] {
                advance_release_promotion(&connection, &promotion.id, &event, None).unwrap();
            }
            assert_eq!(state_of(&connection, "healthy-drain"), "healthy");
            let gates = crate::facts::load_dispatch_gates(&connection).unwrap();
            assert!(gates
                .iter()
                .all(|gate| gate.reason != DispatchGateReason::ReleaseSwitch
                    || gate.closed_seq.is_some()));
            assert_eq!(
                gates
                    .iter()
                    .any(|gate| gate.reason == DispatchGateReason::Drain
                        && gate.closed_seq.is_none()),
                origin != "release",
                "Healthy must close only the release Drain: {origin}: {gates:?}"
            );
            // Terminal replay must also leave the upgrade gate untouched.
            let notifications = gate_notifications(&connection);
            advance_release_promotion(
                &connection,
                &promotion.id,
                &PromotionEvent::CoreHealthy { build: None },
                None,
            )
            .unwrap();
            assert_eq!(
                crate::facts::load_dispatch_gates(&connection).unwrap(),
                gates
            );
            assert_eq!(gate_notifications(&connection), notifications);
        }
    }

    /// R101 F3：把一道 Drain 與（可選）包絡待覆核標記備妥後，走完 Healthy promotion。
    fn healthy_with_open_drain(
        connection: &rusqlite::Connection,
        id: &str,
        origin: &str,
        envelope_marker: bool,
    ) {
        release(connection, &format!("{id}-from"), current_schema());
        release(connection, &format!("{id}-to"), current_schema());
        let promotion = insert_release_promotion(
            connection,
            &requested(id, Some(&format!("{id}-from")), &format!("{id}-to")),
        )
        .unwrap();
        set_dispatch_gate(connection, DispatchGateReason::Drain, origin, "open", true).unwrap();
        if envelope_marker {
            // 包絡閘門與既有 Drain 同 reason：標記併入既有 detail，不另開第二道。
            set_dispatch_gate(
                connection,
                DispatchGateReason::Drain,
                "trial_envelope",
                "envelope",
                true,
            )
            .unwrap();
        }
        set_dispatch_gate(
            connection,
            DispatchGateReason::ReleaseSwitch,
            "release",
            "open",
            true,
        )
        .unwrap();
        for event in [
            PromotionEvent::CurrentSwitched,
            PromotionEvent::CoreHealthy { build: None },
        ] {
            advance_release_promotion(connection, &promotion.id, &event, None).unwrap();
        }
        assert_eq!(state_of(connection, id), "healthy");
    }

    fn open_drain_origins(connection: &rusqlite::Connection) -> Vec<String> {
        let mut statement = connection
            .prepare(
                "SELECT origin FROM dispatch_gates
                 WHERE reason = 'drain' AND closed_seq IS NULL ORDER BY gate_id",
            )
            .unwrap();
        let rows = statement.query_map([], |row| row.get(0)).unwrap();
        rows.map(|row| row.unwrap()).collect()
    }

    #[test]
    fn r101_f3_healthy_promotion_keeps_every_foreign_drain_open() {
        for origin in [
            "trial_envelope",
            "operator",
            "host-disk",
            "down",
            "upgrade",
            "daemon",
            "core-provider-throttle",
        ] {
            let connection = database();
            healthy_with_open_drain(&connection, "f3-foreign", origin, false);
            assert_eq!(
                open_drain_origins(&connection),
                vec![origin.to_owned()],
                "Healthy 不得解除非 release 來源的 Drain：{origin}"
            );
            let gates = crate::facts::load_dispatch_gates(&connection).unwrap();
            assert!(gates
                .iter()
                .all(|gate| gate.reason != DispatchGateReason::ReleaseSwitch
                    || gate.closed_seq.is_some()));
        }
    }

    #[test]
    fn r101_f3_healthy_promotion_closes_its_own_release_drain() {
        let connection = database();
        healthy_with_open_drain(&connection, "f3-own", "release", false);
        assert!(open_drain_origins(&connection).is_empty());
    }

    #[test]
    fn r101_f3_release_drain_with_envelope_pending_marker_survives_healthy() {
        let connection = database();
        healthy_with_open_drain(&connection, "f3-marker", "release", true);
        assert_eq!(open_drain_origins(&connection), vec!["release".to_owned()]);
        let detail: String = connection
            .query_row(
                "SELECT detail FROM dispatch_gates WHERE reason='drain' AND closed_seq IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(detail.contains(ENVELOPE_PENDING), "{detail:?}");
    }

    #[test]
    fn r101_f3_release_drain_with_envelope_intake_gate_survives_healthy() {
        let connection = database();
        release(&connection, "f3-in-from", current_schema());
        release(&connection, "f3-in-to", current_schema());
        let promotion = insert_release_promotion(
            &connection,
            &requested("f3-intake", Some("f3-in-from"), "f3-in-to"),
        )
        .unwrap();
        set_dispatch_gate(
            &connection,
            DispatchGateReason::Drain,
            "release",
            "open",
            true,
        )
        .unwrap();
        set_dispatch_gate(
            &connection,
            DispatchGateReason::IntakeClosed,
            "trial_envelope",
            "envelope",
            true,
        )
        .unwrap();
        for event in [
            PromotionEvent::CurrentSwitched,
            PromotionEvent::CoreHealthy { build: None },
        ] {
            advance_release_promotion(&connection, &promotion.id, &event, None).unwrap();
        }
        assert_eq!(state_of(&connection, "f3-intake"), "healthy");
        assert_eq!(open_drain_origins(&connection), vec!["release".to_owned()]);
    }

    #[test]
    fn terminal_gate_close_notifies_once_and_replay_is_idempotent() {
        let connection = database();
        release(&connection, "from-5", current_schema());
        release(&connection, "to-5", current_schema());
        let image = "ab".repeat(32);
        let promotion = ReleasePromotionRecord {
            id: PromotionId(format!("image-{image}-once")),
            origin: "image-builtin".into(),
            ..requested("unused", Some("from-5"), "to-5")
        };
        let promotion = insert_release_promotion(&connection, &promotion).unwrap();
        set_dispatch_gate(
            &connection,
            DispatchGateReason::ReleaseSwitch,
            "test",
            "open",
            true,
        )
        .unwrap();
        set_dispatch_gate(
            &connection,
            DispatchGateReason::Drain,
            "release",
            "open",
            true,
        )
        .unwrap();
        let opened = gate_notifications(&connection);
        advance_release_promotion(
            &connection,
            &promotion.id,
            &PromotionEvent::CurrentSwitched,
            None,
        )
        .unwrap();
        assert_eq!(gate_notifications(&connection), opened);
        advance_release_promotion(
            &connection,
            &promotion.id,
            &PromotionEvent::CoreHealthy { build: None },
            None,
        )
        .unwrap();
        assert_eq!(gate_notifications(&connection), opened + 2);
        assert_eq!(
            connection
                .query_row(
                    "SELECT count(*) FROM dispatch_gates WHERE closed_seq IS NULL
                     AND reason IN ('release_switch', 'drain')",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap(),
            0
        );
        assert_eq!(
            connection
                .query_row(
                    "SELECT count(*) FROM image_adoptions WHERE promotion_id = ?1",
                    [promotion.id.0.as_str()],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap(),
            1
        );
        advance_release_promotion(
            &connection,
            &promotion.id,
            &PromotionEvent::CoreHealthy { build: None },
            None,
        )
        .unwrap();
        assert_eq!(
            gate_notifications(&connection),
            opened + 2,
            "replaying CoreHealthy must not emit another DispatchGateChanged"
        );
        assert_eq!(
            connection
                .query_row(
                    "SELECT count(*) FROM image_adoptions WHERE promotion_id = ?1",
                    [promotion.id.0.as_str()],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap(),
            1
        );
    }
}

#[cfg(test)]
mod m5_wp7_provider_tests {
    use super::*;
    use thala_domain::job::SlotUsage;
    use thala_domain::resource::ConcurrencyLimitRecord;
    use thala_domain::trial::ProviderKind;
    use thala_testkit::builders::ClaimFactsBuilder;

    fn facts_with(per_provider: &[(ProviderKind, u32)]) -> ClaimFacts {
        let mut facts = ClaimFactsBuilder::development_m3().build();
        facts.authorization.max_concurrent_jobs_global = 9;
        facts.authorization.max_concurrent_jobs_per_subscription = 9;
        facts.resources.concurrency_limits = Some(ConcurrencyLimitRecord {
            global: 9,
            default_per_subscription: 9,
            per_subscription: BTreeMap::new(),
            per_provider: per_provider.iter().copied().collect(),
        });
        facts
    }

    fn usage_per_provider(pending: &[(ProviderKind, u32)]) -> SlotUsage {
        SlotUsage {
            pending_ready_global: pending.iter().map(|(_, count)| count).sum(),
            pending_ready_per_provider: pending.iter().copied().collect(),
            ..Default::default()
        }
    }

    #[test]
    fn s12a_store_dispatch_refuses_codex_job_at_per_provider_limit() {
        // F-LIM6 store 半邊：OpenAi 上限 2、已有兩個 codex pending → 第 3 個 codex 不派；
        // Anthropic 的 claude job 不受影響；pi（store 不計 provider）不受影響。
        let facts = facts_with(&[(ProviderKind::OpenAi, 2)]);
        let full = usage_per_provider(&[(ProviderKind::OpenAi, 2)]);
        assert!(!dispatch_capacity_ok_tx(
            &full,
            &facts,
            None,
            Some("codex"),
            Some(ProviderKind::OpenAi),
            true,
            64
        ));
        assert!(dispatch_capacity_ok_tx(
            &full,
            &facts,
            None,
            Some("claude"),
            Some(ProviderKind::Anthropic),
            true,
            64
        ));
        assert!(dispatch_capacity_ok_tx(
            &full,
            &facts,
            None,
            Some("pi"),
            None,
            true,
            64
        ));
        // 只佔一個 OpenAi 名額：仍可派（1 + 1 ≤ 2）。
        let one = usage_per_provider(&[(ProviderKind::OpenAi, 1)]);
        assert!(dispatch_capacity_ok_tx(
            &one,
            &facts,
            None,
            Some("codex"),
            Some(ProviderKind::OpenAi),
            true,
            64
        ));
    }

    #[test]
    fn s12a_store_dispatch_without_configured_per_provider_is_m4_compatible() {
        // 未設定 per_provider（M4 相容）：同樣的用量不因 provider 而拒絕。
        let facts = facts_with(&[]);
        let full = usage_per_provider(&[(ProviderKind::OpenAi, 5)]);
        assert!(dispatch_capacity_ok_tx(
            &full,
            &facts,
            None,
            Some("codex"),
            Some(ProviderKind::OpenAi),
            true,
            64
        ));
    }
}

#[cfg(test)]
mod r102_fix_f21_refusal_tests {
    use super::subscription_refusal_text;
    use thala_domain::authorization::AgentModel;
    use thala_domain::ids::{JobId, Seq};
    use thala_domain::job::JobRef;
    use thala_domain::resource::{
        SubscriptionAvailability, SubscriptionReservationError, SubscriptionReservationRecord,
    };

    fn observed(weekly: Option<u8>) -> SubscriptionAvailability {
        SubscriptionAvailability {
            subscription: "claude".into(),
            agent_model: AgentModel {
                harness: "claude".into(),
                model: "claude-sonnet-5-5".into(),
            },
            weekly_remaining_pct: weekly,
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: None,
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: Some(1_795_381_200),
            five_hour_reset_unix: None,
            observed_unix: Some(1_795_314_184),
            valid_until_unix: Some(1_795_335_784),
            weekly_observed_unix: Some(1_795_314_184),
            five_hour_observed_unix: None,
        }
    }

    fn reservation(job: &str, pct: u8, released: Option<u64>) -> SubscriptionReservationRecord {
        SubscriptionReservationRecord {
            subscription: "claude".into(),
            job: JobRef {
                job: JobId::from(job),
                attempt: 1,
            },
            slot: true,
            quota_pct: pct,
            reserved_seq: Seq(1),
            released_seq: released.map(Seq),
        }
    }

    #[test]
    fn weekly_threshold_refusal_names_subscription_remaining_threshold_and_times() {
        let text = subscription_refusal_text(
            &SubscriptionReservationError::QuotaRefused {
                subscription: "claude".into(),
                refusal: thala_domain::resource::QuotaRefusalReason {
                    kind: thala_domain::resource::QuotaRefusalKind::BelowReserveFloor,
                    remaining_pct: 11,
                    reserved_pct: 5,
                    quota_pct: 3,
                    max_used_pct: None,
                    remaining_after_pct: 3,
                    used_after_pct: 97,
                },
            },
            &[
                reservation("open", 5, None),
                reservation("done", 5, Some(9)),
            ],
            &observed(Some(11)),
            3,
        );
        for expected in [
            "週額度低於保留門檻",
            "claude",
            "claude-sonnet-5-5",
            "觀測剩餘 11%",
            "進行中預留 5%",
            "本 job 預留 3%",
            "10%",
            "快照到期 unix 1795335784",
            "週重置 unix 1795381200",
            "預留釋放、額度觀測更新、快照到期或週重置後重新判定",
        ] {
            assert!(text.contains(expected), "缺 {expected}：{text}");
        }
        assert!(
            !text.contains("slot"),
            "週額度拒絕不得混入 slot 字樣：{text}"
        );
    }

    #[test]
    fn slot_refusal_names_open_slots_and_limit_only() {
        let text = subscription_refusal_text(
            &SubscriptionReservationError::SlotsFull {
                subscription: "claude".into(),
                limit: 1,
            },
            &[
                reservation("open", 5, None),
                reservation("done", 5, Some(9)),
            ],
            &observed(Some(80)),
            3,
        );
        assert!(text.contains("並行 slot 已滿"), "{text}");
        assert!(text.contains("進行中 1 個"), "{text}");
        assert!(text.contains("上限 1"), "{text}");
        assert!(
            !text.contains("週額度"),
            "slot 拒絕不得混入週額度字樣：{text}"
        );
    }
}
