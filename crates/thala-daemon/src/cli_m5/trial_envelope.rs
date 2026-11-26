//! M5 WP4-10／WP4-11：試跑額度包絡觀測與 `thala trial envelope`（規格 §9.6、§5.6、§4.14）。
//!
//! 每個 tick（daemon 或 CLI 呼叫）依序做：
//! 1. 以凍結後試跑 job 的 `job_usage` 累計算每個 `per_harness` 列的**試跑自身**占比（§9.6 r2）；
//!    帳號層級耗盡訊號不併入占比；僅凍結路由的全部 builder 耗盡時才硬停止（m5-owner-39）。
//!    對照臂（`DirectSubagent`）併入**同一列**，不另開包絡。
//! 2. 任一列 `Suspended` 時：關閉 intake 與派工（`IntakeClosed` 與 `Drain` 閘門，I-ENV、§9.6(4)），
//!    再於尚無未結束 span 時開 `suspension_spans`（試跑自身 ≥100% → `envelope_trial_usage`；未達但帳號耗盡 → `external_exhaustion`）。
//!    已在跑的 job 不取消（不寫 `job_cancel_requests`）。手動暫停同樣關 intake 與派工，cause 為 `manual`（不扣 wall time）。
//! 3. 觀測列每 300 秒寫一次（F-ENV5：一小時約 12 列），不是每 tick 一列。
//!    累計用量以下限保護：本 tick 的占比不得低於凍結後已寫入觀測的高水位（對照臂暫時消失也不回跌），
//!    這個下限每 tick 都影響回傳值與暫停判定。用量上升本身不另寫列。
//!
//! `resume` 不接受修改凍結的參數；覆核凍結、span、狀態版本後，同交易重算用量並更新 span 與閘門。
//! 錯誤回 `StoreError`（tick）或 `CliError`（命令）；退出碼對應由 CLI 決定。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use thala_domain::agent::HarnessKind;
use thala_domain::authorization::AgentModel;
use thala_domain::budget::{usage_units, BudgetUnitKind, UsageRecord, UsageSourceKind};
use thala_domain::ids::{JobId, Seq};
use thala_domain::job::JobRef;
use thala_domain::measurement::{
    ArmKind, ControlSampleRecord, MeasurementFreezeRecord, RouteVersionKind,
};
use thala_domain::release::DispatchGateReason;
use thala_domain::snapshot::SnapshotBody;
use thala_domain::trial::{
    envelope_condition, EnvelopeCondition, EnvelopeLimitKind, EnvelopeUsageView,
    HarnessEnvelopeRecord, SuspensionCauseKind, TrialEnvelopeRecord,
};
use thala_store::connection::StoreError;

use super::trial::{now_unix, open_write, refuse};
use crate::cli::CliError;
use crate::config::DaemonConfig;

/// 觀測列的最短間隔（秒）：§9.6 第 4 點「每 5 分鐘」。
pub const OBSERVATION_INTERVAL_SECS: u64 = 300;

/// 暫停閘門（`IntakeClosed`／`Drain`）與暫停時段的來源標記。
const GATE_ORIGIN: &str = "trial_envelope";

/// 用量讀取、驗證或寫入失敗時關閉閘門的原因（I-ENV、§9.6 第 4 點：無法核算共池用量就不得派工）。
/// resume 覆核失敗建立的 gate detail 前綴；`status` 的 fail_closed_count 與 FAIL_CLOSED_REASON 並列計入。
const RESUME_FAIL_PREFIX: &str = "包絡 resume 覆核失敗，維持 intake 與派工關閉：";
const FAIL_CLOSED_REASON: &str = "包絡用量無法讀取或驗證，維持 intake 與派工關閉";

/// 一列包絡的試跑臂、對照臂與判定。`trial_over` 只看用量（不含帳號耗盡硬停止）。
struct EnvelopeRowUsage {
    view: EnvelopeUsageView,
    thala_used: u64,
    control_used: u64,
    trial_estimated_jobs: usize,
    trial_over: bool,
}

/// 一次包絡觀測 tick。
///
/// - `account_exhausted`：帳號層級額度來源回報耗盡的 `(harness, api profile)`；
///   單一帳號不可用交由選模降級，全部凍結 builder 帳號耗盡才產生硬停止觀測。
/// - `extra_usage_kilo_tokens`：尚未歸到單一列的額外千 token，加到**每一個** token 計量列（fail-closed）。
/// - `control_samples`：對照臂樣本。只計 `DirectSubagent`，且必須恰對到一列（harness，以及列有 model 時的 model）。
///   樣本沒有 profile；對到 0 列或多列 → `REFUSED`。對照臂 `Unobservable` 用配對 issue 的持久預留上限估計；缺預留 → `REFUSED`。
/// - 試跑臂 `Unobservable` 依持久訂閱／API reserve 估算；Requests 按 frozen jobs 計。
///
/// 回傳本 tick 算出的每列觀測；節流未到期時不寫列，但仍回傳算出的值，且暫停判定每 tick 都執行。
/// 無 active 凍結 → 回空（沒有包絡可觀測）。對照臂歸屬先於任何寫入。
pub fn envelope_observe_tick(
    conn: &Connection,
    now_unix: u64,
    account_exhausted: &[(HarnessKind, Option<String>)],
    extra_usage_kilo_tokens: u64,
    control_samples: &[ControlSampleRecord],
) -> Result<Vec<EnvelopeUsageView>, StoreError> {
    Ok(observe(
        conn,
        now_unix,
        account_exhausted,
        extra_usage_kilo_tokens,
        control_samples,
    )?
    .into_iter()
    .map(|row| row.view)
    .collect())
}

/// 偵測帳號層級額度耗盡訊號（§9.6 第 2 點）：
/// - claude：harvest 解析的 rate_limit_event（Quota 快照 weekly_remaining_pct == Some(0) 或 job_results weekly_quota_exhausted）；
///   失敗標記只採最近一次 Quota 快照之後的終止 job，快照已顯示恢復時較早的標記以快照為準（審查 #3a）
/// - pi / anthropic profile：pi_dispatchable_remaining（budget.rs:431）為 0
/// - pi / google-vertex profile：per-profile API budget 為 0 或 Vertex 配額耗盡
/// - copilot：copilot 回報額度耗盡 marker
pub fn detect_account_exhausted(
    conn: &Connection,
    config: &DaemonConfig,
) -> Result<Vec<(HarnessKind, Option<String>)>, StoreError> {
    let mut exhausted = Vec::new();

    // 1. Pi 各 profile 的 API budget 剩餘檢測
    let api_remaining = thala_store::facts::load_api_budget_remaining_by_profile(conn)?;
    for (profile, remaining) in &api_remaining {
        let configured_reserve = config
            .api_profiles
            .iter()
            .find(|p| &p.profile == profile)
            .map(|p| p.reserve_units_per_job);
        let is_exhausted = match configured_reserve {
            Some(reserve) => {
                thala_domain::budget::pi_dispatchable_remaining(*remaining, reserve).0 == 0
            }
            None => remaining.0 == 0,
        };
        if is_exhausted {
            exhausted.push((HarnessKind::Pi, Some(profile.clone())));
        }
    }

    // 2. Claude 配額快照（harvest 的 rate_limit_event）與其後的失敗檢查
    let mut claude_exhausted = false;
    let mut claude_snapshot_unix: Option<i64> = None;
    {
        let mut statement = conn.prepare(
            "SELECT body_json FROM snapshots WHERE kind = 'quota' ORDER BY observed_seq DESC",
        )?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let body_str: String = row.get(0)?;
            if let Ok(SnapshotBody::Quota(q)) = serde_json::from_str(&body_str) {
                if q.agent_model.harness == "claude" {
                    if q.weekly_remaining_pct == Some(0) || q.five_hour_exhausted {
                        claude_exhausted = true;
                    }
                    claude_snapshot_unix =
                        q.observed_unix.and_then(|unix| i64::try_from(unix).ok());
                    break;
                }
            }
        }
    }

    if !claude_exhausted {
        // 只採最近一次快照之後終止的 job（審查 #3a）；終止時間未知或快照無時間時不過濾（fail-closed）。
        let mut job_stmt = conn.prepare(
            "SELECT r.failure_class FROM job_results r
             JOIN jobs j ON r.job_id = j.job_id AND r.attempt = j.attempt
             LEFT JOIN job_result_clock k ON k.job_id = j.job_id AND k.attempt = j.attempt
             WHERE j.agent_harness = 'claude'
               AND (?1 IS NULL OR k.terminal_unix IS NULL OR k.terminal_unix > ?1)
             ORDER BY r.rowid DESC LIMIT 1",
        )?;
        let mut job_rows = job_stmt.query([claude_snapshot_unix])?;
        if let Some(row) = job_rows.next()? {
            let failure: Option<String> = row.get(0)?;
            if failure.as_deref() == Some("weekly_quota_exhausted") {
                claude_exhausted = true;
            }
        }
    }

    if claude_exhausted {
        exhausted.push((HarnessKind::Claude, None));
    }

    // 3. Copilot 額度耗盡訊號；不單獨觸發全域暫停（m5-owner-39）。
    let mut copilot_stmt = conn.prepare(
        "SELECT r.failure_class FROM job_results r
         JOIN jobs j ON r.job_id = j.job_id AND r.attempt = j.attempt
         WHERE j.agent_harness = 'copilot'
         ORDER BY r.rowid DESC LIMIT 1",
    )?;
    let mut copilot_rows = copilot_stmt.query([])?;
    if let Some(row) = copilot_rows.next()? {
        let failure: Option<String> = row.get(0)?;
        if failure.as_deref() == Some("weekly_quota_exhausted") {
            exhausted.push((HarnessKind::Copilot, None));
        }
    }

    // 4. Vertex / Pi profile 最近失敗檢查
    let mut pi_stmt = conn.prepare(
        "SELECT res.profile, r.failure_class FROM job_results r
         JOIN jobs j ON r.job_id = j.job_id AND r.attempt = j.attempt
         LEFT JOIN job_api_reservations res ON j.job_id = res.job_id AND j.attempt = res.attempt
         WHERE j.agent_harness = 'pi'
         ORDER BY r.rowid DESC LIMIT 1",
    )?;
    let mut pi_rows = pi_stmt.query([])?;
    if let Some(row) = pi_rows.next()? {
        let profile: Option<String> = row.get(0)?;
        let failure: Option<String> = row.get(1)?;
        if failure.as_deref() == Some("weekly_quota_exhausted")
            && !exhausted
                .iter()
                .any(|(h, p)| *h == HarnessKind::Pi && *p == profile)
        {
            exhausted.push((HarnessKind::Pi, profile));
        }
    }

    Ok(exhausted)
}

/// active 凍結安裝後有 1200 秒時間等待首次成功回報；daemon 寫列不能代替回報。
fn require_control_group_report(conn: &Connection, now: u64) -> Result<(), StoreError> {
    let Some((_, installed_unix)) = thala_store::facts::load_active_measurement_freeze(conn)?
    else {
        return Ok(());
    };
    let last = thala_store::facts::latest_control_group_report_unix(conn)?;
    let expired = match last {
        Some(last) => now.saturating_sub(last) > 1_200,
        None => now.saturating_sub(installed_unix) > 1_200,
    };
    if expired {
        return Err(StoreError::InvalidData(
            "REFUSED：對照臂回報缺少或已超過 1200 秒".into(),
        ));
    }
    Ok(())
}

/// 每次 stdin 回報先驗證並獨立寫入；resume 的 measure callback 保持唯讀。
fn read_control_group_report(
    conn: &mut Connection,
    freeze: &MeasurementFreezeRecord,
    now: u64,
) -> Result<Vec<ControlSampleRecord>, StoreError> {
    let samples: Vec<ControlSampleRecord> = serde_json::from_reader(std::io::stdin().lock())
        .map_err(|_| StoreError::InvalidData("REFUSED：對照臂 stdin JSON 無法讀取或解析".into()))?;
    let rows = calculate_rows(conn, freeze, now, &[], 0, &samples)?;
    let mut used_bp = 0;
    for row in &rows {
        let limit = freeze
            .envelope
            .per_harness
            .iter()
            .find(|limit| {
                limit.harness == row.view.harness
                    && limit.profile == row.view.profile
                    && limit.model == row.view.model
            })
            .ok_or_else(|| StoreError::InvalidData("REFUSED：對照臂包絡列不存在".into()))?;
        let (_, limit) = usage_and_limit(limit, &[], 0)?;
        used_bp = used_bp.max(basis_points(row.control_used, limit)?);
    }
    thala_store::write::record_control_group_report(
        conn,
        used_bp,
        envelope_condition(used_bp, &freeze.envelope),
        now,
    )?;
    Ok(samples)
}

/// R105-F6：daemon 包絡 tick 遇到 SQLite 寫鎖競爭（BUSY／LOCKED）時可容忍的最長時間，以距上次成功的
/// tick 計；等於觀測間隔（§9.6 第 4 點每 5 分鐘觀測一次）。超過上限，或本行程從未成功過，才 fail-closed。
pub const TRANSIENT_LOCK_TOLERANCE: Duration = Duration::from_secs(OBSERVATION_INTERVAL_SECS);

/// daemon 包絡 tick 上次成功的單調時刻（R105-F6；Core 行程內，None＝本行程尚未成功）。期限在操作結束後以
/// `Instant` 判斷，等待寫鎖的時間算在內，也不受牆鐘回跳影響；Core 重啟即歸零（第一次寫鎖競爭就 fail-closed）。
static DAEMON_TICK_LAST_OK: Mutex<Option<Instant>> = Mutex::new(None);

/// 跨行程的 launch 屏障檔（R105-F6）：包絡 tick 在 Core 執行，launch 在 daemon 執行，兩者不共用記憶體。
/// 放在 state_dir（daemon 與 Core 共用、job 不可讀寫；core-stop 旗標同處）。需要 fail-closed 時 Core 建立，
/// intake／派工 gate 寫進 store 後才刪除；Core 重啟後仍在，下一輪補寫 gate。
pub const ENVELOPE_FAIL_CLOSED_MARKER: &str = "envelope-fail-closed.pending";

/// 本部署的 launch 屏障檔路徑。
pub fn envelope_fail_closed_marker(config: &DaemonConfig) -> PathBuf {
    Path::new(&config.paths.state_dir).join(ENVELOPE_FAIL_CLOSED_MARKER)
}

/// launch 屏障（daemon 的 launcher 在準備任何 worktree 前呼叫）：屏障檔存在，或無法確認是否存在 → true。
pub fn envelope_fail_closed_pending(config: &DaemonConfig) -> bool {
    marker_present(&envelope_fail_closed_marker(config))
}

fn marker_present(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(_) => true,
        Err(error) => error.kind() != io::ErrorKind::NotFound,
    }
}

fn write_marker(path: &Path) {
    let record = serde_json::json!({ "reason": FAIL_CLOSED_REASON, "unix": now_unix() });
    if let Err(error) = crate::envelope_io::write_json_atomic(path, &record) {
        eprintln!("warn envelope fail-closed marker write failed: {error}");
    }
}

fn remove_marker(path: &Path) {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => eprintln!("warn envelope fail-closed marker removal failed: {error}"),
    }
}

/// daemon 週期性執行的試跑包絡自動觀測與暫停（規格 §9.6 第 4 點）。
pub fn daemon_envelope_tick(
    conn: &Connection,
    config: &DaemonConfig,
    now_unix: u64,
) -> Result<Vec<EnvelopeUsageView>, StoreError> {
    daemon_envelope_tick_with_state(
        conn,
        config,
        now_unix,
        &DAEMON_TICK_LAST_OK,
        &envelope_fail_closed_marker(config),
    )
}

/// 同 [`daemon_envelope_tick`]；上次成功時刻與屏障檔路徑可注入，測試以獨立狀態驗證容忍上限與屏障。
pub fn daemon_envelope_tick_with_state(
    conn: &Connection,
    config: &DaemonConfig,
    now_unix: u64,
    last_ok: &Mutex<Option<Instant>>,
    marker: &Path,
) -> Result<Vec<EnvelopeUsageView>, StoreError> {
    let result = daemon_envelope_tick_once(conn, config, now_unix);
    settle_daemon_tick(conn, last_ok, marker, TRANSIENT_LOCK_TOLERANCE, result)
}

/// 依本次 tick 結果決定是否 fail-closed，並把關閘持久化：
/// - 寫鎖競爭：距上次成功（操作結束後量測）不超過 `tolerance` 時只回傳原錯誤，下一輪重試；超過或從未成功 → 關閘。
/// - 其他錯誤：一律關閘（[`close_gates_on_error`] 已試過一次，這裡確認寫入成功）。
/// - 需要關閘時先建立屏障檔（跨行程擋 launch），gate 寫入成功才刪除；屏障檔存在時每一輪（含成功的 tick）
///   都先補寫 gate。
fn settle_daemon_tick<T>(
    conn: &Connection,
    last_ok: &Mutex<Option<Instant>>,
    marker: &Path,
    tolerance: Duration,
    result: Result<T, StoreError>,
) -> Result<T, StoreError> {
    let now = Instant::now();
    let must_close = match &result {
        Ok(_) => false,
        Err(error) if error.is_busy_or_locked() => {
            let last = *last_ok.lock().unwrap_or_else(PoisonError::into_inner);
            last.map_or(true, |last| now.saturating_duration_since(last) > tolerance)
        }
        Err(_) => true,
    };
    if must_close {
        write_marker(marker);
    }
    if must_close || marker_present(marker) {
        match close_gates_if_frozen(conn, FAIL_CLOSED_REASON) {
            Ok(()) => remove_marker(marker),
            // 寫不進 gate：屏障檔保留；成功的 tick 也回報這個錯誤，讓呼叫端知道尚未持久化。
            Err(close_error) if result.is_ok() => return Err(close_error),
            Err(_) => {}
        }
    }
    if result.is_ok() {
        *last_ok.lock().unwrap_or_else(PoisonError::into_inner) = Some(now);
    }
    result
}

/// 測試入口：以合成的 tick 結果與容忍上限驗證 [`settle_daemon_tick`]。
#[cfg(any(test, feature = "test-support"))]
pub fn settle_daemon_tick_for_test(
    conn: &Connection,
    last_ok: &Mutex<Option<Instant>>,
    marker: &Path,
    tolerance: Duration,
    result: Result<(), StoreError>,
) -> Result<(), StoreError> {
    settle_daemon_tick(conn, last_ok, marker, tolerance, result)
}

fn daemon_envelope_tick_once(
    conn: &Connection,
    config: &DaemonConfig,
    now_unix: u64,
) -> Result<Vec<EnvelopeUsageView>, StoreError> {
    let account_exhausted = close_gates_on_error(
        conn,
        FAIL_CLOSED_REASON,
        detect_account_exhausted(conn, config),
    )?;
    close_gates_on_error(
        conn,
        FAIL_CLOSED_REASON,
        require_control_group_report(conn, now_unix),
    )?;
    envelope_observe_tick(conn, now_unix, &account_exhausted, 0, &[])
}

/// `thala trial envelope status`。可選對照臂目錄與試跑臂共用同一包絡（F-ENV4）。
pub(crate) fn status(
    config: &DaemonConfig,
    control_group: Option<&Path>,
    control_group_stdin: bool,
) -> Result<String, CliError> {
    let mut connection = open_write(config)?;
    let now = now_unix();
    let loaded =
        thala_store::facts::load_active_measurement_freeze(&connection).map_err(map_store)?;
    let Some((freeze, _)) = loaded else {
        return Ok("沒有 active 凍結".to_string());
    };
    // (是否為暫時性寫鎖競爭, 錯誤)：寫鎖競爭不關閘（R105-F6），回報失敗交由下一輪重試；持續失敗由
    // daemon tick 的對照臂 1200 秒期限關閘。
    let loaded_samples = if control_group_stdin {
        read_control_group_report(&mut connection, &freeze, now)
            .map_err(|error| (error.is_busy_or_locked(), map_store(error)))
    } else {
        control_group
            .map_or_else(|| Ok(Vec::new()), load_control_samples)
            .map_err(|error| (false, error))
    };
    let samples = match loaded_samples {
        Ok(samples) => samples,
        Err((transient, error)) => {
            if !transient {
                close_gates_if_frozen(&connection, FAIL_CLOSED_REASON).map_err(map_store)?;
            }
            return Err(error);
        }
    };
    close_gates_on_error(
        &connection,
        FAIL_CLOSED_REASON,
        require_control_group_report(&connection, now),
    )
    .map_err(map_store)?;
    let account_exhausted = close_gates_on_error(
        &connection,
        FAIL_CLOSED_REASON,
        detect_account_exhausted(&connection, config),
    )
    .map_err(map_store)?;
    let rows = observe(&connection, now, &account_exhausted, 0, &samples).map_err(map_store)?;
    let spans = thala_store::facts::load_suspension_spans(&connection, &freeze.freeze_digest)
        .map_err(map_store)?;
    let mut text = format_status(
        &rows,
        &active_span_label(&spans),
        &expand_control_reviews(&freeze, &samples).map_err(map_store)?,
    )
    .map_err(map_store)?;
    let (count, first, last): (u64, Option<u64>, Option<u64>) = connection.query_row(
        "SELECT count(*), min(g.opened_seq), max(coalesce(g.closed_seq,g.opened_seq)) FROM dispatch_gates g JOIN measurement_freezes f ON f.active=1
         WHERE g.origin='trial_envelope' AND g.reason='drain'
           AND (g.detail=?1 OR substr(g.detail,1,length(?2))=?2) AND g.opened_seq>f.installed_seq",
        [FAIL_CLOSED_REASON, RESUME_FAIL_PREFIX], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).map_err(|_| CliError::Store)?;
    if count > 0 {
        text.push_str(&format!("\nfail_closed_count={count} observed_seq_range={first:?}..{last:?} duration_seconds=unknown"));
    }
    Ok(text)
}

/// `thala trial envelope suspend --reason`：開 `manual` span（不扣 wall time）並關閉 intake。
pub(crate) fn suspend(config: &DaemonConfig, reason: &str) -> Result<String, CliError> {
    if reason.trim().is_empty() {
        return Err(refuse("REFUSED：暫停原因不可為空"));
    }
    let connection = open_write(config)?;
    let now = now_unix();
    let loaded =
        thala_store::facts::load_active_measurement_freeze(&connection).map_err(map_store)?;
    if loaded.is_none() {
        return Err(refuse("REFUSED：沒有 active 凍結"));
    }
    // 先關 intake 與派工：後續開 span 失敗時仍不收新工作、不派新 job（I-ENV、§9.6(4)）。
    // 「已有未結束的暫停」改由 store 同一交易內判定，避免兩個程序同時通過檢查（第五次審查 #4）。
    let span = thala_store::write::start_suspension_if_none(
        &connection,
        SuspensionCauseKind::Manual,
        reason,
        now,
    )
    .map_err(map_store)?;
    Ok(format!("OK span={span} cause=manual intake=closed"))
}

/// `thala trial envelope resume --note [--signoff]`。
///
/// note 必填（空白 → REFUSED）。未附或空白的 `--signoff` 存 NULL。沒有任何參數能改凍結上限；
/// 恢復前先重新載入完整共池用量（含對照臂）與帳號耗盡訊號，無法取得時保持關閉；
/// store 在同一交易覆核凍結／span／狀態版本、重算用量，並結束 span 與更新閘門；仍越線則續開自動暫停。
pub(crate) fn resume(
    config: &DaemonConfig,
    note: &str,
    signoff: Option<&str>,
    control_group_stdin: bool,
) -> Result<String, CliError> {
    if note.trim().is_empty() {
        return Err(refuse("REFUSED：恢復註記不可為空"));
    }
    // 空白簽註視同未附，存 NULL；有內容則原樣寫入（不查 signoffs.json，那是 WP6）。
    let signoff = signoff.filter(|value| !value.trim().is_empty());
    let mut connection = open_write(config)?;
    let now = now_unix();
    let loaded =
        thala_store::facts::load_active_measurement_freeze(&connection).map_err(map_store)?;
    let Some((freeze, _)) = loaded else {
        return Err(refuse("REFUSED：沒有 active 凍結"));
    };
    let spans = thala_store::facts::load_suspension_spans(&connection, &freeze.freeze_digest)
        .map_err(map_store)?;
    let open: Vec<_> = spans
        .iter()
        .filter(|(_, _, _, ended)| ended.is_none())
        .collect();
    let (span_id, cause) = match open.as_slice() {
        [span] => (span.0.clone(), span.1),
        [] => (String::new(), SuspensionCauseKind::Manual),
        _ => return Err(refuse("REFUSED：多筆未結束的暫停")),
    };
    if cause == SuspensionCauseKind::IsolationIncident {
        return Err(refuse(
            "REFUSED：isolation_incident 暫停只能透過 trial isolation resolve 結束",
        ));
    }

    // R101 F5：沒有未結束的 span，也沒有任何包絡閘門時無物可恢復；只回 REFUSED，
    // 不得寫入 gate、span 或 notification（也不先讀對照臂回報）。
    if open.is_empty()
        && !thala_store::write::has_open_envelope_gate(&connection).map_err(map_store)?
    {
        return Err(refuse("REFUSED：沒有包絡驗證失敗閘門"));
    }

    if !control_group_stdin {
        ensure_gates_closed(&connection, "恢復必須經 stdin 提供對照臂回報").map_err(map_store)?;
        return Err(refuse("REFUSED：恢復必須提供 --control-group-stdin"));
    }
    let report = read_control_group_report(&mut connection, &freeze, now);
    let control_samples = close_gates_on_resume_error(&connection, report).map_err(map_store)?;
    // 回報交易完成後取版本；resume 交易仍覆核凍結、span 與後續狀態前進。
    let expected_seq = connection
        .query_row(
            "SELECT next - 1 FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get::<_, u64>(0).map(Seq),
        )
        .map_err(StoreError::from)
        .map_err(map_store)?;
    let resumed = thala_store::write::resume_suspension(
        &connection,
        (&freeze.freeze_digest, &span_id, expected_seq),
        note,
        signoff,
        now,
        |tx, freeze| {
            require_control_group_report(tx, now)?;
            let account_exhausted = detect_account_exhausted(tx, config)?;
            Ok(
                calculate_rows(tx, freeze, now, &account_exhausted, 0, &control_samples)?
                    .into_iter()
                    .map(|row| row.view)
                    .collect(),
            )
        },
    );
    close_gates_on_resume_error(&connection, resumed).map_err(map_store)?;
    let intake = if intake_closed(&connection).map_err(map_store)? {
        "closed"
    } else {
        "open"
    };
    let signoff_label = signoff.unwrap_or("none");
    Ok(format!(
        "OK span={span_id} ended signoff={signoff_label} intake={intake}"
    ))
}

/// 任何用量讀取、驗證或寫入失敗都先關閉 intake 與派工，再回傳原錯誤。
fn close_gates_on_error<T>(
    conn: &Connection,
    reason: &str,
    result: Result<T, StoreError>,
) -> Result<T, StoreError> {
    match result {
        Ok(value) => Ok(value),
        // R105-F6：SQLite 寫鎖競爭是暫時性錯誤，不等於用量無法讀取或驗證：不關閘、原錯誤交回呼叫端，
        // 下一輪重試。持續失敗由 daemon tick 的 TRANSIENT_LOCK_TOLERANCE 上限與對照臂 1200 秒期限關閘。
        Err(error) if error.is_busy_or_locked() => Err(error),
        Err(error) => {
            close_gates_if_frozen(conn, reason)?;
            Err(error)
        }
    }
}

/// resume 覆核失敗：維持 fail-closed，detail 寫明是 resume 覆核失敗及其原因（R101 F5），
/// 不沿用「用量無法讀取」的通用說明。
fn close_gates_on_resume_error<T>(
    conn: &Connection,
    result: Result<T, StoreError>,
) -> Result<T, StoreError> {
    match result {
        Ok(value) => Ok(value),
        Err(error) => {
            let reason = format!("{RESUME_FAIL_PREFIX}{error}");
            close_gates_if_frozen(conn, &reason)?;
            Err(error)
        }
    }
}

/// 有 active 凍結（或凍結狀態本身無法讀取，fail-closed）時關閉兩個閘門；確定沒有凍結時不動閘門。
fn close_gates_if_frozen(conn: &Connection, reason: &str) -> Result<(), StoreError> {
    if matches!(
        thala_store::facts::load_active_measurement_freeze(conn),
        Ok(None)
    ) {
        return Ok(());
    }
    ensure_gates_closed(conn, reason)
}

fn ensure_gates_closed(conn: &Connection, reason: &str) -> Result<(), StoreError> {
    thala_store::write::set_dispatch_gate_checked(
        conn,
        DispatchGateReason::IntakeClosed,
        GATE_ORIGIN,
        reason,
        true,
    )?;
    thala_store::write::set_dispatch_gate_checked(
        conn,
        DispatchGateReason::Drain,
        GATE_ORIGIN,
        reason,
        true,
    )
}

/// 同一包絡列的歷史最大比例（審查 #4）：依 harness、profile 與 model 分列，不得借用同 harness／profile 的其他 model 列。
fn max_observed_bp_since_freeze(
    conn: &Connection,
    harness: HarnessKind,
    profile: Option<&str>,
    model: Option<&str>,
) -> Result<u32, StoreError> {
    let tag = harness_tag(harness)?;
    let max_bp: Option<u32> = conn.query_row(
        "SELECT MAX(o.trial_used_basis_points)
         FROM envelope_observations o
         JOIN measurement_freezes f ON f.active = 1
         WHERE o.harness <> 'control_group'
           AND o.harness = ?1 AND o.profile IS ?2 AND o.model IS ?3
           AND CAST(substr(o.observation_id, 5) AS INTEGER) > f.installed_seq",
        rusqlite::params![tag, profile, model],
        |row| row.get(0),
    )?;
    Ok(max_bp.unwrap_or(0))
}

/// 觀測一次包絡。任何失敗（用量不可觀測、對照臂無法歸屬或驗證、凍結換算基準缺漏、狀態讀寫失敗）
/// 都先關閉 intake 與派工，再回傳原錯誤；不寫入低估的觀測列。
fn observe(
    conn: &Connection,
    now_unix: u64,
    account_exhausted: &[(HarnessKind, Option<String>)],
    extra_usage_kilo_tokens: u64,
    control_samples: &[ControlSampleRecord],
) -> Result<Vec<EnvelopeRowUsage>, StoreError> {
    let result = observe_frozen(
        conn,
        now_unix,
        account_exhausted,
        extra_usage_kilo_tokens,
        control_samples,
    );
    close_gates_on_error(conn, FAIL_CLOSED_REASON, result)
}

fn observe_frozen(
    conn: &Connection,
    now_unix: u64,
    account_exhausted: &[(HarnessKind, Option<String>)],
    extra_usage_kilo_tokens: u64,
    control_samples: &[ControlSampleRecord],
) -> Result<Vec<EnvelopeRowUsage>, StoreError> {
    let Some((freeze, _)) = thala_store::facts::load_active_measurement_freeze(conn)? else {
        return Ok(Vec::new());
    };
    // 歸屬錯誤不寫列；其他不可觀測用量維持原有 fail-closed 行為（閘門由 observe 統一關閉）。
    validate_control_samples(&freeze.envelope.per_harness, control_samples)?;
    let rows = calculate_rows(
        conn,
        &freeze,
        now_unix,
        account_exhausted,
        extra_usage_kilo_tokens,
        control_samples,
    )?;

    // 暫停判定先於寫列：越線時 intake 先關，再開 span。
    let trial_over = rows.iter().any(|row| row.trial_over);
    let external = rows.iter().any(|row| row.view.account_exhausted);
    let decision = if trial_over {
        Some((
            SuspensionCauseKind::EnvelopeTrialUsage,
            "試跑自身用量達包絡上限，自動暫停",
        ))
    } else if external {
        Some((
            SuspensionCauseKind::ExternalExhaustion,
            "帳號層級額度耗盡（試跑自身未達上限），自動暫停",
        ))
    } else {
        None
    };
    if let Some((cause, reason)) = decision {
        // 暫停中 intake 必須關閉且派工阻擋（I-ENV、§9.6(4)）；閘門設定為冪等，每個越線 tick 都確認。
        ensure_gates_closed(conn, reason)?;
        // 已有未結束 span（含並行程序剛開）時 store 回 REFUSED，視為已暫停，不重開。
        match thala_store::write::start_suspension_if_none(conn, cause, reason, now_unix) {
            Ok(_) => {}
            Err(StoreError::InvalidData(message)) if message.contains("已有未結束的暫停") =>
                {}
            Err(error) => return Err(error),
        }
    } else if thala_store::facts::load_suspension_spans(conn, &freeze.freeze_digest)?
        .iter()
        .any(|(_, cause, _, ended)| {
            ended.is_none() && *cause != SuspensionCauseKind::IsolationIncident
        })
    {
        // 尚有包絡暫停時段（如手動暫停或外部耗盡尚未 resume）時維持包絡閘門；隔離事故 span 只計時。
        ensure_gates_closed(conn, "試跑暫停中")?;
    }

    // 在 SQL 讀取端先過濾保留列，避免把 control_group 解析成 HarnessKind。
    let last: Option<u64> = conn.query_row(
        "SELECT MAX(observed_unix) FROM envelope_observations WHERE harness <> 'control_group'",
        [],
        |row| row.get(0),
    )?;
    // 寫列只看間隔（§9.6(4)、F-ENV5）。高水位下限已在 calculate_rows 套用，與是否寫列無關。
    let due = match last {
        None => true,
        Some(last) => now_unix.saturating_sub(last) >= OBSERVATION_INTERVAL_SECS,
    };
    if due {
        for row in &rows {
            thala_store::write::record_envelope_observation(conn, &row.view)?;
        }
    }
    Ok(rows)
}

/// 僅讀取同一 SQLite snapshot；恢復時由 store 的單一寫入交易呼叫。
fn calculate_rows(
    conn: &Connection,
    freeze: &MeasurementFreezeRecord,
    now_unix: u64,
    account_exhausted: &[(HarnessKind, Option<String>)],
    extra_usage_kilo_tokens: u64,
    control_samples: &[ControlSampleRecord],
) -> Result<Vec<EnvelopeRowUsage>, StoreError> {
    // 舊凍結可讀，但未校準的 Claude 週額度不可當成 0 或略過；即使還沒有 job 也須關 intake。
    let rates = freeze
        .envelope
        .per_harness
        .iter()
        .map(|row| {
            if matches!(row.limit, EnvelopeLimitKind::WeeklyQuotaBasisPoints(_)) {
                claude_basis_rate(&freeze.envelope, row).map(Some)
            } else {
                Ok(None)
            }
        })
        .collect::<Result<Vec<_>, StoreError>>();
    let rates = rates?;
    // 歸屬失敗不得先寫暫停或觀測列。
    let expanded = expand_control_reviews(freeze, control_samples)?;
    let control_samples = expanded.as_slice();
    validate_control_samples(&freeze.envelope.per_harness, control_samples)?;
    // 只在計量用副本填入預留上限；原樣本仍為 Unobservable，raw digest 與報表估計標記不變。
    let estimated = estimate_control_samples(conn, freeze, control_samples)?;
    let control_samples = estimated.as_slice();
    let usage = thala_store::facts::trial_job_usage_since_freeze(conn, &freeze.freeze_digest)?;
    if freeze.route_version == RouteVersionKind::NoCopilot
        && usage
            .iter()
            .any(|((harness, _), records)| harness == "copilot" && !records.is_empty())
    {
        return Err(StoreError::InvalidData(
            "REFUSED：NoCopilot 路由出現 Copilot 試跑 job 用量".into(),
        ));
    }
    let builders_exhausted = all_frozen_builders_exhausted(freeze, account_exhausted)?;

    let mut rows = Vec::with_capacity(freeze.envelope.per_harness.len());
    for (row, rate) in freeze.envelope.per_harness.iter().zip(rates) {
        // 已確認沒有 Copilot job 用量時，NoCopilot 路由略過不適用的 Copilot 列；Full 路由上限 0 仍由 basis_points 判錯。
        if freeze.route_version == RouteVersionKind::NoCopilot
            && row.harness == HarnessKind::Copilot
        {
            continue;
        }
        let records = usage_records_for(&usage, row, &freeze.envelope.per_harness)?;
        let measured: Vec<_> = records
            .iter()
            .map(|record| {
                let mut record = (*record).clone();
                if record.source == UsageSourceKind::Unobservable
                    && !matches!(row.limit, EnvelopeLimitKind::Requests(_))
                {
                    let upper =
                        reservation_units(conn, freeze, row, &record.job, &record.agent_model)?;
                    record.input_tokens = upper.checked_mul(1_000).ok_or_else(|| {
                        StoreError::InvalidData("REFUSED：預留 token 換算溢位".into())
                    })?;
                    record.output_tokens = 0;
                    record.cache_read_tokens = 0;
                    record.cache_write_tokens = 0;
                    record.source = UsageSourceKind::HarnessEvents;
                }
                Ok(record)
            })
            .collect::<Result<Vec<_>, StoreError>>()?;
        let measured_refs: Vec<_> = measured.iter().collect();
        let (mut thala_used, limit) = usage_and_limit(row, &measured_refs, 0)?;
        let trial_estimated_jobs = if matches!(
            row.limit,
            EnvelopeLimitKind::KiloTokens(_) | EnvelopeLimitKind::WeeklyQuotaBasisPoints(_)
        ) {
            records
                .iter()
                .filter(|record| record.source == UsageSourceKind::Unobservable)
                .count()
        } else {
            0
        };
        // §9.6：Requests 以凍結後的試跑 job 數計，每 job 以預留上限（1 request）計，
        // 與 preflight 估算同口徑；已派出但未收取、沒有 usage 列的 job 也要計入。
        if matches!(row.limit, EnvelopeLimitKind::Requests(_)) {
            thala_used = frozen_job_requests(conn, &freeze.freeze_digest, row.harness)?;
        }
        let extra = match row.limit {
            EnvelopeLimitKind::KiloTokens(_) | EnvelopeLimitKind::WeeklyQuotaBasisPoints(_) => {
                extra_usage_kilo_tokens
            }
            EnvelopeLimitKind::Requests(_) => 0,
        };
        let control_used = control_used_for(row, control_samples)?;
        let used = thala_used
            .saturating_add(extra)
            .saturating_add(control_used);
        // 與 pi 相同，逐 job 先算千 token；兩臂共池合計後才按該模型的凍結基準向上取整。
        let (used, thala_used, control_used) = match rate {
            Some(rate) if row.model.is_none() => {
                let (used, thala, control) =
                    claude_model_units(&freeze.envelope, row, &measured_refs, control_samples)?;
                (used.saturating_add(extra.div_ceil(rate)), thala, control)
            }
            Some(rate) => (
                used.div_ceil(rate),
                thala_used.div_ceil(rate),
                control_used.div_ceil(rate),
            ),
            None => (used, thala_used, control_used),
        };
        // 已寫入觀測的高水位是下限。本 tick 不寫列時，下限仍保住，避免對照臂消失把占比打回較低值。
        let prev_max_bp = max_observed_bp_since_freeze(
            conn,
            row.harness,
            row.profile.as_deref(),
            row.model.as_deref(),
        )?;
        let used_bp = basis_points(used, limit)?.max(prev_max_bp);
        let account = builders_exhausted
            && account_exhausted
                .iter()
                .any(|(harness, profile)| *harness == row.harness && *profile == row.profile);
        let base = envelope_condition(used_bp, &freeze.envelope);
        let trial_over = base == EnvelopeCondition::Suspended;
        let view = EnvelopeUsageView {
            harness: row.harness,
            profile: row.profile.clone(),
            model: row.model.clone(),
            trial_used_basis_points: used_bp,
            account_exhausted: account,
            condition: if account {
                EnvelopeCondition::Suspended
            } else {
                base
            },
            observed_unix: now_unix,
        };
        rows.push(EnvelopeRowUsage {
            view,
            thala_used,
            control_used,
            trial_estimated_jobs,
            trial_over,
        });
    }

    Ok(rows)
}

/// m5-owner-39：覆核完整凍結路由 roster，包絡列不得縮小 builder 候選集合。
/// reviewer-only 模型與 NoCopilot 的 Copilot 不算 builder；同模型的多個 profile 逐一覆核。
/// 單點耗盡保留原始來源供選模降級，不轉成會關閉全域閘門的 account_exhausted 觀測。
fn all_frozen_builders_exhausted(
    freeze: &MeasurementFreezeRecord,
    exhausted: &[(HarnessKind, Option<String>)],
) -> Result<bool, StoreError> {
    let (builders, _) = super::trial_preflight::route_roster(freeze.route_version);
    for builder in &builders {
        let mut covered = false;
        for row in &freeze.envelope.per_harness {
            if harness_tag(row.harness)? != builder.harness
                || row
                    .model
                    .as_ref()
                    .is_some_and(|model| *model != builder.model)
            {
                continue;
            }
            covered = true;
            if !exhausted
                .iter()
                .any(|(harness, profile)| *harness == row.harness && *profile == row.profile)
            {
                return Ok(false);
            }
        }
        // 未列用量的訂閱候選仍須有自身帳號耗盡訊號。
        // Pi 依 profile 計量，缺列時無法證明是哪個候選帳號，不得借用其他 profile 的訊號。
        if !covered
            && (builder.harness == "pi"
                || !exhausted.iter().any(|(harness, profile)| {
                    profile.is_none()
                        && harness_tag(*harness).is_ok_and(|tag| tag == builder.harness)
                }))
        {
            return Ok(false);
        }
    }
    Ok(!builders.is_empty())
}

/// 只讀目錄下一層的 `*.json`（檔名排序）。解析失敗只報檔名。
fn load_control_samples(dir: &Path) -> Result<Vec<ControlSampleRecord>, CliError> {
    let read = match std::fs::read_dir(dir) {
        Ok(read) => read,
        Err(_) => return Err(refuse("REFUSED：對照臂目錄不存在或無法讀取")),
    };
    let mut paths = Vec::new();
    for entry in read {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => return Err(refuse("REFUSED：對照臂目錄無法讀取")),
        };
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        // 懸空符號連結或無法 stat 的 `.json` 是讀取失敗，不得靜默略過（否則少算對照臂用量）。
        match std::fs::metadata(&path) {
            Ok(meta) if meta.is_file() => paths.push(path),
            Ok(_) => {}
            Err(_) => {
                let name = path
                    .file_name()
                    .map(|file_name| file_name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "sample.json".to_string());
                eprintln!("REFUSED：對照臂樣本 {name} 無法讀取");
                return Err(CliError::Rejected("REFUSED"));
            }
        }
    }
    paths.sort();
    let mut samples = Vec::with_capacity(paths.len());
    for path in paths {
        let name = path
            .file_name()
            .map(|file_name| file_name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "sample.json".to_string());
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(_) => {
                eprintln!("REFUSED：對照臂樣本 {name} 無法讀取");
                return Err(CliError::Rejected("REFUSED"));
            }
        };
        match serde_json::from_slice::<ControlSampleRecord>(&bytes) {
            Ok(sample) => samples.push(sample),
            Err(_) => {
                eprintln!("REFUSED：對照臂樣本 {name} 無法解析");
                return Err(CliError::Rejected("REFUSED"));
            }
        }
    }
    Ok(samples)
}

/// 每筆 `DirectSubagent` 必須恰對到一列，且用量可觀測。`Thala` 臂已在 `job_usage`，不計入。
fn validate_control_samples(
    rows: &[HarnessEnvelopeRecord],
    samples: &[ControlSampleRecord],
) -> Result<(), StoreError> {
    for sample in samples
        .iter()
        .filter(|sample| sample.arm == ArmKind::DirectSubagent)
    {
        let mut matches = 0_usize;
        for row in rows {
            if row_matches_sample(row, sample)? {
                matches += 1;
            }
        }
        if matches != 1 {
            return Err(StoreError::InvalidData(
                "REFUSED：對照臂樣本無法對到唯一包絡列（樣本無 profile，同 harness 與 model 的多列無法歸屬）"
                    .into(),
            ));
        }
    }
    Ok(())
}

/// 編排者 r32(a)：未知用量以配對 Thala issue 的已持久化預留計入共池。
/// claim 的 job_units 不是 token；API 只讀該 profile 的 kilo_tokens Reserve，
/// Claude 只讀週額度 quota_pct × 100 bp，乘該模型凍結換算值後交原有共池換算。
fn estimate_control_samples(
    conn: &Connection,
    freeze: &MeasurementFreezeRecord,
    samples: &[ControlSampleRecord],
) -> Result<Vec<ControlSampleRecord>, StoreError> {
    let mut estimated = samples.to_vec();
    for sample in &mut estimated {
        if sample.arm != ArmKind::DirectSubagent
            || sample.usage_source != UsageSourceKind::Unobservable
        {
            continue;
        }
        let row = freeze
            .envelope
            .per_harness
            .iter()
            .find(|row| row_matches_sample(row, sample).unwrap_or(false))
            .ok_or_else(|| StoreError::InvalidData("REFUSED：對照臂包絡列不存在".into()))?;
        let upper = paired_reserve_units(conn, freeze, row, sample)?;
        sample.input_tokens = match row.limit {
            EnvelopeLimitKind::Requests(_) => 0,
            _ => upper.checked_mul(1_000).ok_or_else(|| {
                StoreError::InvalidData("REFUSED：對照臂預留 token 換算溢位".into())
            })?,
        };
        sample.output_tokens = 0;
        sample.cache_read_tokens = 0;
        sample.cache_write_tokens = 0;
        if matches!(row.limit, EnvelopeLimitKind::Requests(_)) {
            sample.requests = upper;
        }
        sample.usage_source = UsageSourceKind::HarnessEvents;
    }
    Ok(estimated)
}

fn paired_reserve_units(
    conn: &Connection,
    freeze: &MeasurementFreezeRecord,
    row: &HarnessEnvelopeRecord,
    sample: &ControlSampleRecord,
) -> Result<u64, StoreError> {
    let missing =
        || StoreError::InvalidData("REFUSED：不可觀測對照臂缺少配對 issue 的同模型預留上限".into());
    // 第一份授權與凍結提交時窗決定 cohort；子 claim／重開的預留歸同一根 item。
    // 已釋放的 reservation 仍是該次 job 的上限，不拿目前設定重算歷史。
    let mut statement = conn.prepare(
        "SELECT root.repo, root.issue_ref,
                r.profile, r.budget_id, r.reservation_id, s.quota_pct, j.job_id, j.attempt
         FROM jobs j JOIN claims c ON c.claim_id = j.claim_id
         JOIN claims root ON root.claim_id = c.root_claim_id
         JOIN authorization a ON a.claim_id = root.claim_id
           AND a.version = (SELECT MIN(version) FROM authorization WHERE claim_id = root.claim_id)
         JOIN claim_clock clock ON clock.claim_id = root.claim_id
         JOIN measurement_freezes f ON f.freeze_digest = ?1
         LEFT JOIN job_api_reservations r USING(job_id, attempt)
         LEFT JOIN subscription_reservations s USING(job_id, attempt)
         WHERE json_extract(a.content_json, '$.measurement_freeze') = f.freeze_digest
           AND clock.submitted_unix >= f.installed_unix AND j.created_seq > f.installed_seq
           AND NOT EXISTS (SELECT 1 FROM claim_lanes l WHERE l.claim_id = root.claim_id)
           AND j.agent_harness = ?2 AND j.agent_model = ?3
         ORDER BY j.created_seq, j.job_id, j.attempt",
    )?;
    let jobs = statement.query_map(
        rusqlite::params![
            freeze.freeze_digest.to_string(),
            sample.agent_model.harness,
            sample.agent_model.model,
        ],
        |record| {
            Ok((
                record.get::<_, String>(0)?,
                record.get::<_, Option<String>>(1)?,
                record.get::<_, Option<String>>(2)?,
                record.get::<_, Option<String>>(3)?,
                record.get::<_, Option<String>>(4)?,
                record.get::<_, Option<u64>>(5)?,
                JobRef {
                    job: JobId::from(record.get::<_, String>(6)?),
                    attempt: record.get(7)?,
                },
            ))
        },
    )?;
    let mut total = 0_u64;
    for job in jobs {
        let (repo, issue, profile, budget, reservation, quota_pct, job_ref) = job?;
        if issue
            .as_deref()
            .and_then(|issue| thala_domain::measurement::cohort_item_key(&repo, issue))
            .as_ref()
            != Some(&sample.pair)
        {
            continue;
        }
        let _ = (profile, budget, reservation, quota_pct);
        let upper = reservation_units(conn, freeze, row, &job_ref, &sample.agent_model)?;
        total = total.checked_add(upper).ok_or_else(missing)?;
    }
    if total == 0 {
        return Err(missing());
    }
    Ok(total)
}

/// Both arms resolve historical, immutable reservations through this path.
fn reservation_units(
    conn: &Connection,
    freeze: &MeasurementFreezeRecord,
    row: &HarnessEnvelopeRecord,
    job: &JobRef,
    model: &AgentModel,
) -> Result<u64, StoreError> {
    let missing = || {
        StoreError::InvalidData(
            "REFUSED：不可觀測用量缺少同模型／profile 的非零持久預留上限".into(),
        )
    };
    let units: Option<u64> = match row.limit {
        EnvelopeLimitKind::WeeklyQuotaBasisPoints(_) if model.harness == "claude" => {
            let quota: Option<u64> = conn.query_row(
                "SELECT MAX(quota_pct) FROM subscription_reservations WHERE job_id=?1 AND attempt=?2 AND subscription='claude'",
                rusqlite::params![job.job.as_ref(), job.attempt], |r| r.get(0))?;
            let mut specific = row.clone();
            specific.model = Some(model.model.clone());
            quota
                .and_then(|n| n.checked_mul(100))
                .and_then(|n| n.checked_mul(claude_basis_rate(&freeze.envelope, &specific).ok()?))
        }
        EnvelopeLimitKind::KiloTokens(_) if model.harness == "pi" => conn.query_row(
            "SELECT SUM(l.amount) FROM job_api_reservations r JOIN budgets b USING(budget_id)
             JOIN budget_ledger l ON l.budget_id=r.budget_id AND l.reservation_id=r.reservation_id
             WHERE r.job_id=?1 AND r.attempt=?2 AND r.profile IS ?3
               AND b.scope='api' AND b.unit_kind='kilo_tokens' AND l.kind='reserve'",
            rusqlite::params![job.job.as_ref(), job.attempt, row.profile],
            |r| r.get(0),
        )?,
        EnvelopeLimitKind::Requests(_) => Some(1),
        _ => None,
    };
    units.filter(|n| *n > 0).ok_or_else(missing)
}

fn expand_control_reviews(
    freeze: &MeasurementFreezeRecord,
    samples: &[ControlSampleRecord],
) -> Result<Vec<ControlSampleRecord>, StoreError> {
    let mut expanded = Vec::new();
    for sample in samples {
        if !sample.evidence_contract_valid(&freeze.control_group_schema_revision) {
            return Err(StoreError::InvalidData(
                "REFUSED：對照臂 review 證據不完整".into(),
            ));
        }
        expanded.push(sample.clone());
        if let Some(review) = &sample.review {
            let mut reviewer = sample.clone();
            reviewer.review = None;
            reviewer.agent_model = sample.reviewer.clone();
            reviewer.usage_source = review.usage_source;
            reviewer.raw_usage_digest = review.raw_usage_digest.clone();
            reviewer.input_tokens = review.input_tokens;
            reviewer.output_tokens = review.output_tokens;
            reviewer.cache_read_tokens = review.cache_read_tokens;
            reviewer.cache_write_tokens = review.cache_write_tokens;
            reviewer.requests = review.requests;
            expanded.push(reviewer);
        }
    }
    Ok(expanded)
}

fn control_used_for(
    row: &HarnessEnvelopeRecord,
    samples: &[ControlSampleRecord],
) -> Result<u64, StoreError> {
    let mut used = 0_u64;
    for sample in samples {
        if sample.arm != ArmKind::DirectSubagent || !row_matches_sample(row, sample)? {
            continue;
        }
        used = used.saturating_add(control_units(row, sample)?);
    }
    Ok(used)
}

/// harness 相符；列指定 model 時 model 也須相符。profile 不參與（樣本沒有該欄）。
fn row_matches_sample(
    row: &HarnessEnvelopeRecord,
    sample: &ControlSampleRecord,
) -> Result<bool, StoreError> {
    if sample.agent_model.harness != harness_tag(row.harness)? {
        return Ok(false);
    }
    Ok(match row.model.as_deref() {
        Some(model) => sample.agent_model.model == model,
        None => true,
    })
}

fn control_units(
    row: &HarnessEnvelopeRecord,
    sample: &ControlSampleRecord,
) -> Result<u64, StoreError> {
    match row.limit {
        EnvelopeLimitKind::KiloTokens(_) | EnvelopeLimitKind::WeeklyQuotaBasisPoints(_) => {
            // 與 `usage_units` 同一口徑（四欄 token 合計、千 token 無條件進位；不可觀測 → None）。
            let usage = UsageRecord {
                job: JobRef {
                    job: JobId::from("control-sample"),
                    attempt: 1,
                },
                agent_model: sample.agent_model.clone(),
                source: sample.usage_source,
                input_tokens: sample.input_tokens,
                output_tokens: sample.output_tokens,
                cache_read_tokens: sample.cache_read_tokens,
                cache_write_tokens: sample.cache_write_tokens,
                cost_micros: None,
            };
            usage_units(BudgetUnitKind::KiloTokens, &usage)
                .map(|units| units.0)
                .ok_or_else(|| {
                    StoreError::InvalidData(
                        "REFUSED：對照臂用量不可觀測，規格未給包絡預留上限".into(),
                    )
                })
        }
        EnvelopeLimitKind::Requests(_) => Ok(sample.requests),
    }
}

fn format_status(
    rows: &[EnvelopeRowUsage],
    active: &str,
    samples: &[ControlSampleRecord],
) -> Result<String, StoreError> {
    let mut lines = Vec::with_capacity(rows.len().saturating_mul(3));
    for row in rows {
        let harness = harness_tag(row.view.harness)?;
        let profile = row.view.profile.as_deref().unwrap_or("-");
        lines.push(format!(
            "harness={harness} profile={profile} used_bp={} condition={} active_span={active}",
            row.view.trial_used_basis_points,
            condition_label(row.view.condition),
        ));
        if let Some(model) = &row.view.model {
            lines.push(format!("model={model}"));
        }
        lines.push(format!("arm=thala used={}", row.thala_used));
        if row.trial_estimated_jobs > 0 {
            lines.push(format!(
                "arm=thala estimated_jobs={} source=persisted_subscription_or_api_reserve",
                row.trial_estimated_jobs
            ));
        }
        lines.push(format!("arm=control used={}", row.control_used));
        let estimated = samples
            .iter()
            .filter(|sample| {
                sample.arm == ArmKind::DirectSubagent
                    && sample.usage_source == UsageSourceKind::Unobservable
                    && sample.agent_model.harness == harness
                    && row
                        .view
                        .model
                        .as_ref()
                        .map_or(true, |model| model == &sample.agent_model.model)
            })
            .count();
        if estimated > 0 {
            lines.push(format!("arm=control estimated_jobs={estimated} source=persisted_subscription_or_api_reserve"));
        }
    }
    // 呼叫端 `writeln!` 會再補結尾換行；這裡不要多一個空白行。
    Ok(lines.join("\n"))
}

fn active_span_label(spans: &[(String, SuspensionCauseKind, u64, Option<u64>)]) -> String {
    let open: Vec<_> = spans
        .iter()
        .filter(|(_, cause, _, ended)| {
            ended.is_none() && *cause != SuspensionCauseKind::IsolationIncident
        })
        .map(|(id, cause, _, _)| format!("{id}:{}", cause_label(*cause)))
        .collect();
    if open.is_empty() {
        "none".to_string()
    } else {
        open.join(",")
    }
}

fn condition_label(condition: EnvelopeCondition) -> &'static str {
    match condition {
        EnvelopeCondition::Within => "within",
        EnvelopeCondition::Warn => "warn",
        EnvelopeCondition::Suspended => "suspended",
    }
}

fn cause_label(cause: SuspensionCauseKind) -> &'static str {
    match cause {
        SuspensionCauseKind::EnvelopeTrialUsage => "envelope_trial_usage",
        SuspensionCauseKind::ExternalExhaustion => "external_exhaustion",
        SuspensionCauseKind::ProviderThrottle => "provider_throttle",
        SuspensionCauseKind::Manual => "manual",
        SuspensionCauseKind::IsolationIncident => "isolation_incident",
    }
}

fn intake_closed(conn: &Connection) -> Result<bool, StoreError> {
    Ok(thala_store::facts::load_dispatch_gates(conn)?
        .iter()
        .any(|gate| gate.reason == DispatchGateReason::IntakeClosed && gate.closed_seq.is_none()))
}

fn map_store(error: StoreError) -> CliError {
    match error {
        StoreError::InvalidData(message) if message.starts_with("REFUSED") => refuse(&message),
        _ => CliError::Store,
    }
}

/// 試跑自身 usage 中屬於此包絡列（harness 與 api profile 相符；列指定 model 時也須相符）的紀錄。
/// 任一筆 job 用量若對不到 `rows` 中的任何列（harness／profile／model）→ REFUSED，不靜默丟棄（審查 #6）。
fn usage_records_for<'a>(
    usage: &'a std::collections::BTreeMap<(String, Option<String>), Vec<UsageRecord>>,
    row: &HarnessEnvelopeRecord,
    rows: &[HarnessEnvelopeRecord],
) -> Result<Vec<&'a UsageRecord>, StoreError> {
    for ((harness, profile), records) in usage {
        for record in records {
            // Local gates have the reserved local/gate identity and never invoke
            // a metered harness. Their zero-valued Unobservable accounting row
            // is bookkeeping, not trial usage; any nonzero or observed local
            // gate usage remains invalid and fail-closed.
            if record.agent_model == AgentModel::local_gate() {
                if record.source == UsageSourceKind::Unobservable
                    && record.input_tokens == 0
                    && record.output_tokens == 0
                    && record.cache_read_tokens == 0
                    && record.cache_write_tokens == 0
                {
                    continue;
                }
                return Err(StoreError::InvalidData(
                    "REFUSED：local gate 不得產生可計量的試跑用量".into(),
                ));
            }
            let mut attributed = false;
            for candidate in rows {
                let model_matches = match candidate.model.as_deref() {
                    None => true,
                    Some(model) => record.agent_model.model == model,
                };
                if harness_tag(candidate.harness)? == *harness
                    && candidate.profile == *profile
                    && model_matches
                {
                    attributed = true;
                    break;
                }
            }
            if !attributed {
                return Err(StoreError::InvalidData(
                    "REFUSED：試跑 job 用量無法歸屬到任何包絡列（harness／profile／model 不符）"
                        .into(),
                ));
            }
        }
    }
    let tag = harness_tag(row.harness)?;
    Ok(usage
        .iter()
        .filter(|((harness, profile), _)| *harness == tag && *profile == row.profile)
        .flat_map(|(_, records)| records.iter())
        .filter(|record| match row.model.as_deref() {
            None => true,
            Some(model) => record.agent_model.model == model,
        })
        .collect())
}

/// 凍結安裝後建立的該 harness job 數（含未收取者）；每 job 以預留上限 1 request 計。
fn frozen_job_requests(
    conn: &Connection,
    freeze: &thala_domain::digest::Digest,
    harness: HarnessKind,
) -> Result<u64, StoreError> {
    let installed_seq: i64 = conn
        .query_row(
            "SELECT installed_seq FROM measurement_freezes WHERE freeze_digest = ?1",
            [freeze.to_string()],
            |row| row.get(0),
        )
        .map_err(StoreError::from)?;
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM jobs WHERE created_seq > ?1 AND agent_harness = ?2",
        rusqlite::params![installed_seq, harness_tag(harness)?],
        |row| row.get(0),
    )?;
    Ok(count.max(0) as u64)
}

/// 試跑自身用量與上限（token 計量列先回千 token；Claude 的週額度換算在兩臂合計後執行）。
/// `extra_usage_kilo_tokens` 為 0 時即試跑臂本身，不含對照臂。
fn usage_and_limit(
    row: &HarnessEnvelopeRecord,
    records: &[&UsageRecord],
    extra_usage_kilo_tokens: u64,
) -> Result<(u64, u64), StoreError> {
    if !matches!(row.limit, EnvelopeLimitKind::Requests(_))
        && records
            .iter()
            .any(|record| record.source == UsageSourceKind::Unobservable)
    {
        return Err(StoreError::InvalidData(
            "REFUSED：試跑臂用量不可觀測，已關閉 IntakeClosed 與 Drain 閘門".into(),
        ));
    }
    let limit = match row.limit {
        EnvelopeLimitKind::KiloTokens(limit) | EnvelopeLimitKind::Requests(limit) => limit,
        EnvelopeLimitKind::WeeklyQuotaBasisPoints(limit) => u64::from(limit),
    };
    let used = match row.limit {
        EnvelopeLimitKind::KiloTokens(_) | EnvelopeLimitKind::WeeklyQuotaBasisPoints(_) => records
            .iter()
            .try_fold(extra_usage_kilo_tokens, |used, record| {
                trial_units(record).map(|units| used.saturating_add(units))
            })?,
        EnvelopeLimitKind::Requests(_) => records.len() as u64,
    };
    Ok((used, limit))
}

fn trial_units(record: &UsageRecord) -> Result<u64, StoreError> {
    if record.source == UsageSourceKind::Unobservable {
        return Err(StoreError::InvalidData(
            "REFUSED：試跑臂用量不可觀測，已關閉 IntakeClosed 與 Drain 閘門".into(),
        ));
    }
    usage_units(BudgetUnitKind::KiloTokens, record)
        .map(|units| units.0)
        .ok_or_else(|| {
            StoreError::InvalidData(
                "REFUSED：試跑臂用量不可觀測，已關閉 IntakeClosed 與 Drain 閘門".into(),
            )
        })
}

/// 指定模型時精確查表；共用包絡以最保守的非零基準做可行性估計。
/// 執行期的共用包絡仍須按每個實際模型分別換算，不能借用其他模型的基準。
pub(super) fn claude_basis_rate(
    envelope: &TrialEnvelopeRecord,
    row: &HarnessEnvelopeRecord,
) -> Result<u64, StoreError> {
    let missing = || {
        StoreError::InvalidData(
        "envelope WeeklyQuotaBasisPoints 缺少該 Claude 模型的非零 claude_kilo_tokens_per_basis_point 凍結基準".into()
    )
    };
    if row.harness != HarnessKind::Claude {
        return Err(missing());
    }
    let mut minimum = None;
    for (model, rate) in &envelope.claude_kilo_tokens_per_basis_point {
        if model.harness != "claude" || row.model.as_ref().is_some_and(|name| name != &model.model)
        {
            continue;
        }
        if *rate == 0 {
            return Err(missing());
        }
        minimum = Some(minimum.map_or(*rate, |previous: u64| previous.min(*rate)));
    }
    minimum.ok_or_else(missing)
}

/// 未指定 model 的 Claude 共用包絡：兩臂的千 token 先按模型合計，再各自向上換算週額度。
fn claude_model_units(
    envelope: &TrialEnvelopeRecord,
    row: &HarnessEnvelopeRecord,
    records: &[&UsageRecord],
    samples: &[ControlSampleRecord],
) -> Result<(u64, u64, u64), StoreError> {
    let mut pools: std::collections::BTreeMap<AgentModel, (u64, u64)> = Default::default();
    for record in records {
        let pool = pools.entry(record.agent_model.clone()).or_default();
        pool.0 = pool.0.saturating_add(trial_units(record)?);
    }
    for sample in samples {
        if sample.arm == ArmKind::DirectSubagent && row_matches_sample(row, sample)? {
            let pool = pools.entry(sample.agent_model.clone()).or_default();
            pool.1 = pool.1.saturating_add(control_units(row, sample)?);
        }
    }
    let (mut total, mut thala, mut control) = (0_u64, 0_u64, 0_u64);
    for (model, (trial_tokens, control_tokens)) in pools {
        let mut model_row = row.clone();
        model_row.model = Some(model.model);
        let rate = claude_basis_rate(envelope, &model_row)?;
        total = total.saturating_add(trial_tokens.saturating_add(control_tokens).div_ceil(rate));
        thala = thala.saturating_add(trial_tokens.div_ceil(rate));
        control = control.saturating_add(control_tokens.div_ceil(rate));
    }
    Ok((total, thala, control))
}

/// 用量占比（basis points＝用量 ÷ 上限 × 10000，飽和至 `u32::MAX`）；上限為 0 → 不合法凍結。
fn basis_points(used: u64, limit: u64) -> Result<u32, StoreError> {
    if limit == 0 {
        return Err(StoreError::InvalidData("包絡上限為 0".into()));
    }
    let bp = u128::from(used) * 10_000 / u128::from(limit);
    Ok(u32::try_from(bp).unwrap_or(u32::MAX))
}

/// `HarnessKind` 在 `job_usage.agent_harness` 的字面值（serde snake_case，與 `HarnessKind::as_str` 相同）。
/// 無法得到字串 → 錯誤（不得回空字串，否則會靜默漏算用量）。
fn harness_tag(harness: HarnessKind) -> Result<String, StoreError> {
    match serde_json::to_value(harness)? {
        serde_json::Value::String(tag) => Ok(tag),
        other => Err(StoreError::InvalidData(format!(
            "HarnessKind 序列化非字串：{other}"
        ))),
    }
}

#[cfg(test)]
mod usage_attribution_tests {
    use std::collections::BTreeMap;

    use thala_domain::budget::UsageSourceKind;

    use super::*;

    fn record(harness: &str, model: &str) -> UsageRecord {
        UsageRecord {
            job: JobRef {
                job: JobId::from("job-attribution"),
                attempt: 1,
            },
            agent_model: AgentModel {
                harness: harness.into(),
                model: model.into(),
            },
            source: UsageSourceKind::HarnessEvents,
            input_tokens: 1_000,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            cost_micros: None,
        }
    }

    fn row(
        harness: HarnessKind,
        model: Option<&str>,
        profile: Option<&str>,
    ) -> HarnessEnvelopeRecord {
        HarnessEnvelopeRecord {
            harness,
            model: model.map(str::to_string),
            profile: profile.map(str::to_string),
            limit: EnvelopeLimitKind::KiloTokens(10_000),
            share_basis_points: None,
        }
    }

    /// 依 (harness, profile) 分組，與 `trial_job_usage_since_freeze` 的回傳形狀相同。
    fn usage_of(
        entries: Vec<((&str, Option<&str>), UsageRecord)>,
    ) -> BTreeMap<(String, Option<String>), Vec<UsageRecord>> {
        let mut map: BTreeMap<_, Vec<UsageRecord>> = BTreeMap::new();
        for ((harness, profile), usage) in entries {
            map.entry((harness.to_string(), profile.map(str::to_string)))
                .or_default()
                .push(usage);
        }
        map
    }

    fn is_refused(result: &Result<Vec<&UsageRecord>, StoreError>) -> bool {
        matches!(result, Err(StoreError::InvalidData(message)) if message.starts_with("REFUSED"))
    }

    #[test]
    fn usage_from_harness_without_envelope_row_is_refused() {
        let usage = usage_of(vec![(("codex", None), record("codex", "gpt-x"))]);
        let rows = [row(HarnessKind::Claude, None, None)];

        let result = usage_records_for(&usage, &rows[0], &rows);

        assert!(is_refused(&result), "未歸屬用量不得靜默丟棄");
    }

    #[test]
    fn usage_from_profile_without_envelope_row_is_refused() {
        let usage = usage_of(vec![(("claude", Some("p2")), record("claude", "m1"))]);
        let rows = [row(HarnessKind::Claude, None, Some("p1"))];

        let result = usage_records_for(&usage, &rows[0], &rows);

        assert!(is_refused(&result), "profile 不符的用量不得靜默丟棄");
    }

    #[test]
    fn usage_from_model_without_envelope_row_is_refused() {
        let usage = usage_of(vec![(("claude", None), record("claude", "m2"))]);
        let rows = [row(HarnessKind::Claude, Some("m1"), None)];

        let result = usage_records_for(&usage, &rows[0], &rows);

        assert!(is_refused(&result), "model 不符的用量不得靜默丟棄");
    }

    #[test]
    fn zero_unobservable_local_gate_bookkeeping_is_not_trial_usage() {
        let mut gate = record("local", "gate");
        gate.source = UsageSourceKind::Unobservable;
        gate.input_tokens = 0;
        gate.output_tokens = 0;
        gate.cache_read_tokens = 0;
        gate.cache_write_tokens = 0;
        let usage = usage_of(vec![(("local", None), gate)]);
        let rows = [row(HarnessKind::Claude, Some("m1"), None)];

        let result = usage_records_for(&usage, &rows[0], &rows);

        assert!(matches!(result, Ok(records) if records.is_empty()));
    }

    #[test]
    fn nonzero_local_gate_usage_is_refused() {
        let gate = record("local", "gate");
        let usage = usage_of(vec![(("local", None), gate)]);
        let rows = [row(HarnessKind::Claude, Some("m1"), None)];

        let result = usage_records_for(&usage, &rows[0], &rows);

        assert!(is_refused(&result), "非零 local gate 用量仍須拒絕");
    }

    #[test]
    fn unobservable_trial_usage_is_refused_even_with_frozen_p90() {
        let mut usage = record("claude", "m1");
        usage.source = UsageSourceKind::Unobservable;
        let result = trial_units(&usage);
        assert!(
            matches!(result, Err(StoreError::InvalidData(message)) if message.starts_with("REFUSED"))
        );
    }

    #[test]
    fn requests_unobservable_usage_is_counted() {
        let mut usage = record("claude", "m1");
        usage.source = UsageSourceKind::Unobservable;
        let records = [&usage];
        let mut envelope_row = row(HarnessKind::Claude, Some("m1"), None);
        envelope_row.limit = EnvelopeLimitKind::Requests(10);

        let result = usage_and_limit(&envelope_row, &records, 0);

        assert_eq!(result.unwrap(), (1, 10));
    }

    #[test]
    fn per_model_rows_attribute_usage_to_matching_model_only() {
        let rows = [
            row(HarnessKind::Claude, Some("m1"), None),
            row(HarnessKind::Claude, Some("m2"), None),
        ];
        let usage = usage_of(vec![
            (("claude", None), record("claude", "m1")),
            (("claude", None), record("claude", "m2")),
        ]);

        match usage_records_for(&usage, &rows[0], &rows) {
            Ok(records) => {
                assert_eq!(records.len(), 1);
                assert_eq!(records[0].agent_model.model, "m1");
            }
            Err(error) => panic!("已歸屬用量不應回錯誤：{error:?}"),
        }
    }

    #[test]
    fn shared_row_without_model_accepts_every_model_of_its_harness() {
        let rows = [row(HarnessKind::Claude, None, None)];
        let usage = usage_of(vec![
            (("claude", None), record("claude", "m1")),
            (("claude", None), record("claude", "m2")),
        ]);

        match usage_records_for(&usage, &rows[0], &rows) {
            Ok(records) => assert_eq!(records.len(), 2),
            Err(error) => panic!("共用列應接受同 harness 的所有模型：{error:?}"),
        }
    }
}

#[cfg(test)]
mod active_span_label_tests {
    use super::*;

    #[test]
    fn m5_iso12_active_span_label_excludes_isolation_incident() {
        let spans = [(
            "incident-1".to_string(),
            SuspensionCauseKind::IsolationIncident,
            10,
            None,
        )];

        assert_eq!(active_span_label(&spans), "none");
    }

    #[test]
    fn m5_iso12_active_span_label_preserves_envelope_causes() {
        let cases = [
            (SuspensionCauseKind::Manual, "manual"),
            (SuspensionCauseKind::ProviderThrottle, "provider_throttle"),
            (
                SuspensionCauseKind::ExternalExhaustion,
                "external_exhaustion",
            ),
            (
                SuspensionCauseKind::EnvelopeTrialUsage,
                "envelope_trial_usage",
            ),
        ];

        for (index, (cause, label)) in cases.into_iter().enumerate() {
            let id = format!("span-{index}");
            let open = [(id.clone(), cause, 10, None)];
            assert_eq!(active_span_label(&open), format!("{id}:{label}"));

            let ended = [(id, cause, 10, Some(11))];
            assert_eq!(active_span_label(&ended), "none");
        }

        let mixed = [
            (
                "incident".to_string(),
                SuspensionCauseKind::IsolationIncident,
                10,
                None,
            ),
            ("manual".to_string(), SuspensionCauseKind::Manual, 10, None),
            (
                "provider".to_string(),
                SuspensionCauseKind::ProviderThrottle,
                10,
                None,
            ),
            (
                "external".to_string(),
                SuspensionCauseKind::ExternalExhaustion,
                10,
                None,
            ),
            (
                "envelope".to_string(),
                SuspensionCauseKind::EnvelopeTrialUsage,
                10,
                None,
            ),
            (
                "ended".to_string(),
                SuspensionCauseKind::ProviderThrottle,
                10,
                Some(11),
            ),
        ];
        assert_eq!(
            active_span_label(&mixed),
            "manual:manual,provider:provider_throttle,external:external_exhaustion,envelope:envelope_trial_usage"
        );
    }
}

#[cfg(test)]
mod transient_lock_tests {
    use super::*;

    fn busy() -> StoreError {
        StoreError::Sqlite(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error {
                code: rusqlite::ErrorCode::DatabaseBusy,
                extended_code: rusqlite::ffi::SQLITE_BUSY,
            },
            None,
        ))
    }

    /// R105-F6：寫鎖競爭不嘗試關閘、原錯誤原樣交回。空的記憶體資料庫沒有閘門表，若嘗試關閘會改回
    /// 結構錯誤，因此回傳仍是 BUSY 即證明沒有關閘。
    #[test]
    fn r105_f6_close_gates_on_error_leaves_gates_alone_for_lock_contention() {
        let conn = Connection::open_in_memory().expect("in-memory db");
        let error = close_gates_on_error(&conn, FAIL_CLOSED_REASON, Err::<(), _>(busy()))
            .expect_err("BUSY 仍是錯誤");
        assert!(error.is_busy_or_locked(), "{error}");
        let error = close_gates_on_error(
            &conn,
            FAIL_CLOSED_REASON,
            Err::<(), _>(StoreError::InvalidData("unobservable".into())),
        )
        .expect_err("其他錯誤仍是錯誤");
        assert!(!error.is_busy_or_locked(), "其他錯誤必須嘗試關閘：{error}");
    }

    /// R105-F6：寫鎖競爭的容忍上限與跨行程屏障檔。記憶體資料庫沒有 gate 表，關閘寫入一定失敗，
    /// 正好代表「gate 寫不進 store」的情況。
    #[test]
    fn r105_f6_settle_keeps_the_launch_barrier_until_the_gate_is_persisted() {
        let conn = Connection::open_in_memory().expect("in-memory db");
        let dir = tempfile::tempdir().expect("tempdir");
        let marker = dir.path().join(ENVELOPE_FAIL_CLOSED_MARKER);
        let long = Duration::from_secs(3_600);

        // 從未成功 → 必須關閘；寫不進 gate → 屏障檔保留，回傳原 BUSY。
        let last_ok = Mutex::new(None);
        let error = settle_daemon_tick(&conn, &last_ok, &marker, long, Err::<(), _>(busy()))
            .expect_err("busy");
        assert!(error.is_busy_or_locked(), "{error}");
        assert!(marker_present(&marker), "gate 未持久化前屏障檔必須保留");

        // 之後即使 tick 成功，gate 仍寫不進去 → 回報關閘錯誤、屏障檔保留、不更新成功時刻。
        let error = settle_daemon_tick(&conn, &last_ok, &marker, long, Ok(()))
            .expect_err("gate 尚未持久化");
        assert!(!error.is_busy_or_locked(), "{error}");
        assert!(marker_present(&marker));
        assert!(last_ok.lock().unwrap().is_none());
        fs::remove_file(&marker).unwrap();

        // 上次成功在容忍上限內 → 只回傳 BUSY，不建屏障檔、不嘗試關閘。
        let last_ok = Mutex::new(Some(Instant::now()));
        let error = settle_daemon_tick(&conn, &last_ok, &marker, long, Err::<(), _>(busy()))
            .expect_err("busy");
        assert!(error.is_busy_or_locked(), "{error}");
        assert!(!marker_present(&marker), "上限內不得建屏障檔");

        // 超過上限（tolerance 0、量測在操作結束後）→ 建屏障檔。
        settle_daemon_tick(
            &conn,
            &last_ok,
            &marker,
            Duration::ZERO,
            Err::<(), _>(busy()),
        )
        .expect_err("busy");
        assert!(marker_present(&marker), "超過上限必須建屏障檔");
        fs::remove_file(&marker).unwrap();

        // 非寫鎖錯誤 → 一律建屏障檔。
        settle_daemon_tick(
            &conn,
            &Mutex::new(Some(Instant::now())),
            &marker,
            long,
            Err::<(), _>(StoreError::InvalidData("unobservable".into())),
        )
        .expect_err("invalid");
        assert!(marker_present(&marker));
        assert_eq!(TRANSIENT_LOCK_TOLERANCE, Duration::from_secs(300));
    }

    /// 屏障檔無法確認是否存在（例如上層目錄不可讀）時視為存在（fail-closed）。
    #[test]
    fn r105_f6_marker_presence_fails_closed_on_errors_other_than_not_found() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(!marker_present(&dir.path().join("absent")));
        let file = dir.path().join("file");
        fs::write(&file, b"x").unwrap();
        assert!(marker_present(&file));
        assert!(
            marker_present(&file.join("under-a-file")),
            "ENOTDIR 不是不存在"
        );
    }
}
