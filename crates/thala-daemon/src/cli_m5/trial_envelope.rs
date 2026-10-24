//! M5 WP4-10：試跑額度包絡觀測 tick（規格 §9.6 第 4 點、I-ENV；F-ENV2、F-ENV5～F-ENV7）。
//!
//! 每個 tick（daemon 或 CLI 呼叫）依序做：
//! 1. 以凍結後試跑 job 的 `job_usage` 累計算每個 `per_harness` 列的**試跑自身**占比（§9.6 r2，finding 19）；
//!    帳號層級耗盡訊號只作硬停止，不併入占比。
//! 2. 任一列 `Suspended` 時：先關閉 intake（`IntakeClosed` 閘門），再於尚無未結束 span 時開
//!    `suspension_spans`（試跑自身 ≥100% → `envelope_trial_usage`；未達但帳號耗盡 → `external_exhaustion`）。
//!    已在跑的 job 不取消（不寫 `job_cancel_requests`）。
//! 3. 觀測列每 300 秒寫一次（F-ENV5：一小時約 12 列），不是每 tick 一列。
//!
//! 本函式只接受 store 連線與注入的 `now_unix`，不讀系統時鐘、不讀 `$HOME`。
//! 錯誤回 `StoreError`；退出碼對應由呼叫端（WP4-11 的 CLI、WP8 的 tick）決定。

use std::collections::BTreeMap;

use rusqlite::Connection;
use thala_domain::agent::HarnessKind;
use thala_domain::budget::{usage_units, BudgetUnitKind, UsageRecord};
use thala_domain::release::DispatchGateReason;
use thala_domain::trial::{
    envelope_condition, EnvelopeCondition, EnvelopeLimitKind, EnvelopeUsageView,
    HarnessEnvelopeRecord, SuspensionCauseKind,
};
use thala_store::connection::StoreError;

/// 觀測列的最短間隔（秒）：§9.6 第 4 點「每 5 分鐘」。
pub const OBSERVATION_INTERVAL_SECS: u64 = 300;

/// `IntakeClosed` 閘門與暫停時段的來源標記。
const GATE_ORIGIN: &str = "trial_envelope";

/// 一次包絡觀測 tick。
///
/// - `account_exhausted`：帳號層級額度來源回報耗盡的 `(harness, api profile)`（claude 的 `rate_limit_event`、
///   pi 的 `pi_dispatchable_remaining == 0`、Vertex 配額耗盡、copilot 耗盡 marker；訂閱型 profile 為 `None`）。
/// - `extra_usage_kilo_tokens`：對照臂等不在 `job_usage` 內的額外用量（千 token），加到**每一個** KiloTokens 列
///   （保守、fail-closed；對應歸屬待規格裁定，見回報）。
///
/// 回傳本 tick 算出的每列觀測；節流未到期時不寫列，但仍回傳算出的值，且暫停判定每 tick 都執行。
/// 無 active 凍結 → 回空（沒有包絡可觀測）。
pub fn envelope_observe_tick(
    conn: &Connection,
    now_unix: u64,
    account_exhausted: &[(HarnessKind, Option<String>)],
    extra_usage_kilo_tokens: u64,
) -> Result<Vec<EnvelopeUsageView>, StoreError> {
    let Some((freeze, _)) = thala_store::facts::load_active_measurement_freeze(conn)? else {
        return Ok(Vec::new());
    };
    let usage = thala_store::facts::trial_job_usage_since_freeze(conn, &freeze.freeze_digest)?;

    let mut rows = Vec::with_capacity(freeze.envelope.per_harness.len());
    for row in &freeze.envelope.per_harness {
        let records = usage_records_for(&usage, row)?;
        let (used, limit) = usage_and_limit(row, &records, extra_usage_kilo_tokens)?;
        let used_bp = basis_points(used, limit)?;
        let account = account_exhausted
            .iter()
            .any(|(harness, profile)| *harness == row.harness && *profile == row.profile);
        let base = envelope_condition(used_bp, &freeze.envelope);
        let trial_over = base == EnvelopeCondition::Suspended;
        let view = EnvelopeUsageView {
            harness: row.harness,
            profile: row.profile.clone(),
            trial_used_basis_points: used_bp,
            account_exhausted: account,
            condition: if account {
                EnvelopeCondition::Suspended
            } else {
                base
            },
            observed_unix: now_unix,
        };
        rows.push((view, trial_over));
    }

    // 暫停判定先於寫列：越線時 intake 先關，再開 span。
    let trial_over = rows.iter().any(|(_, over)| *over);
    let external = rows.iter().any(|(view, _)| view.account_exhausted);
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
        // 暫停中 intake 必須關閉（I-ENV）；閘門設定為冪等，每個越線 tick 都確認。
        thala_store::write::set_dispatch_gate_checked(
            conn,
            DispatchGateReason::IntakeClosed,
            GATE_ORIGIN,
            reason,
            true,
        )?;
        let spans = thala_store::facts::load_suspension_spans(conn, &freeze.freeze_digest)?;
        if spans.iter().all(|(_, _, _, ended)| ended.is_some()) {
            thala_store::write::start_suspension(conn, cause, reason, now_unix)?;
        }
    }

    let views: Vec<EnvelopeUsageView> = rows.into_iter().map(|(view, _)| view).collect();
    let last = thala_store::facts::load_envelope_observations(conn)?
        .iter()
        .map(|view| view.observed_unix)
        .max();
    let due = match last {
        None => true,
        Some(last) => now_unix.saturating_sub(last) >= OBSERVATION_INTERVAL_SECS,
    };
    if due {
        for view in &views {
            thala_store::write::record_envelope_observation(conn, view)?;
        }
    }
    Ok(views)
}

/// 試跑自身 usage 中屬於此包絡列（harness 與 api profile 相符；列指定 model 時也須相符）的紀錄。
fn usage_records_for<'a>(
    usage: &'a BTreeMap<(String, Option<String>), Vec<UsageRecord>>,
    row: &HarnessEnvelopeRecord,
) -> Result<Vec<&'a UsageRecord>, StoreError> {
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

/// 試跑自身用量與上限，依列的單位換算（KiloTokens：千 token；Requests：job 數）。
fn usage_and_limit(
    row: &HarnessEnvelopeRecord,
    records: &[&UsageRecord],
    extra_usage_kilo_tokens: u64,
) -> Result<(u64, u64), StoreError> {
    match row.limit {
        EnvelopeLimitKind::KiloTokens(limit) => {
            let used = records
                .iter()
                .filter_map(|record| usage_units(BudgetUnitKind::KiloTokens, record))
                .map(|units| units.0)
                .fold(extra_usage_kilo_tokens, u64::saturating_add);
            Ok((used, limit))
        }
        EnvelopeLimitKind::Requests(limit) => Ok((records.len() as u64, limit)),
        // 週額度 basis points 沒有 token→占比的換算基準（preflight 同樣 FAIL）；不猜測，fail-closed。
        EnvelopeLimitKind::WeeklyQuotaBasisPoints(_) => Err(StoreError::InvalidData(
            "WeeklyQuotaBasisPoints 缺 token 換算基準，無法觀測試跑自身用量".into(),
        )),
    }
}

/// 試跑自身占比（basis points＝用量 ÷ 上限 × 10000，飽和至 `u32::MAX`）；上限為 0 → 不合法凍結。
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
