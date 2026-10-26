//! M5 WP4-12：試跑報表與唯讀檢視 CLI（規格 §5.8、§4.14）。
//!
//! 包括：
//! - `freeze status`：印出 active 凍結資訊（無 active 印 "none"）；
//! - `freeze supersede`：將 active 凍結由 1 改為 0（作廢）；無 active 時 REFUSED；
//! - `throttle status`：計算各 provider 依 429 事件算出的 ThrottleCondition（確定性排序）；
//! - `parallel-window certify`：印出 ParallelWindowView 清單（JSON 格式，確定性排序）；
//! - `reservation audit`：印出 ReservationAuditView 清單（JSON 格式，確定性排序）。
//!
//! 唯讀命令皆不寫庫（使用唯讀連線）。

use std::collections::BTreeMap;

use thala_domain::agent::ApiEndpointKind;
use thala_domain::measurement::ParallelWindowView;
use thala_domain::trial::{
    ProviderKind, ProviderThrottleRecord, ThrottleCondition, TrialEnvelopeRecord,
};
use thala_store::connection::StoreError;

use super::trial::{now_unix, open_read, open_write, refuse};
use crate::cli::CliError;
use crate::config::DaemonConfig;

/// `thala trial freeze status`。印出 active 凍結資訊，若無 active 則回傳 "none"。
pub(crate) fn freeze_status(config: &DaemonConfig) -> Result<String, CliError> {
    let connection = open_read(config)?;
    let loaded =
        thala_store::facts::load_active_measurement_freeze(&connection).map_err(map_store)?;
    let Some((freeze, installed_unix)) = loaded else {
        return Ok("none".to_string());
    };
    Ok(format!(
        "freeze={} rc_build_id={} trial_branch={} inject_branch={} evidence_branch={} installed_unix={}",
        freeze.freeze_digest,
        freeze.rc_build_id.0,
        freeze.trial_branch,
        freeze.inject_branch,
        freeze.evidence_branch,
        installed_unix,
    ))
}

/// `thala trial freeze supersede --reason R`。將有效凍結作廢（active 1 -> 0）。
pub(crate) fn freeze_supersede(config: &DaemonConfig, reason: &str) -> Result<String, CliError> {
    if reason.trim().is_empty() {
        eprintln!("reason 不得為空");
        return Err(CliError::Input("用法錯誤"));
    }
    let connection = open_write(config)?;
    let digest =
        thala_store::write::supersede_measurement_freeze(&connection, reason).map_err(map_store)?;
    Ok(format!("OK superseded freeze={digest} reason={reason}"))
}

/// `thala trial throttle status`。計算各 provider 的 ThrottleCondition 並輸出。
pub(crate) fn throttle_status(config: &DaemonConfig) -> Result<String, CliError> {
    let connection = open_read(config)?;
    let loaded =
        thala_store::facts::load_active_measurement_freeze(&connection).map_err(map_store)?;
    let Some((freeze, installed_unix)) = loaded else {
        return Ok("none".to_string());
    };
    let events =
        thala_store::facts::load_provider_throttle_events(&connection).map_err(map_store)?;
    let now = now_unix();
    let successes =
        provider_successes(&connection, config, installed_unix, now).map_err(map_store)?;

    // 確定性排序：5 個已知 provider 按固定順序輸出
    let providers = [
        (ProviderKind::Anthropic, "anthropic"),
        (ProviderKind::Copilot, "copilot"),
        (ProviderKind::Github, "github"),
        (ProviderKind::GoogleVertex, "google_vertex"),
        (ProviderKind::OpenAi, "open_ai"),
    ];

    let mut lines = Vec::with_capacity(providers.len());
    for (provider, name) in providers {
        let (consecutive_429, cooling_secs_total) = throttle_counts(
            events.iter().filter(|event| event.provider == provider),
            successes.get(&provider).map(Vec::as_slice).unwrap_or(&[]),
            &freeze.envelope,
            installed_unix,
            now,
        );
        let condition = thala_domain::trial::throttle_condition(
            consecutive_429,
            cooling_secs_total,
            &freeze.envelope,
        );
        lines.push(format!(
            "provider={name} condition={} consecutive_429={consecutive_429} cooling_secs_total={cooling_secs_total}",
            condition_name(condition)
        ));
    }

    Ok(lines.join("\n"))
}

/// 只以已套用的成功結果中斷同 provider 的序列；history-only 與他 provider 不算。
fn provider_successes(
    connection: &rusqlite::Connection,
    config: &DaemonConfig,
    installed_unix: u64,
    now: u64,
) -> Result<BTreeMap<ProviderKind, Vec<u64>>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT DISTINCT j.agent_harness, a.profile, k.terminal_unix
         FROM jobs j JOIN job_results r ON r.job_id = j.job_id AND r.attempt = j.attempt
         JOIN job_result_clock k ON k.job_id = j.job_id AND k.attempt = j.attempt
         LEFT JOIN job_api_reservations a ON a.job_id = j.job_id AND a.attempt = j.attempt
         WHERE r.outcome = 'completed' AND r.acceptance = 'applied'
           AND k.terminal_unix >= ?1 AND k.terminal_unix <= ?2",
    )?;
    let rows = statement.query_map(rusqlite::params![installed_unix, now], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, u64>(2)?,
        ))
    })?;
    let mut successes: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for row in rows {
        let (harness, profile, at) = row?;
        let provider = match harness.as_str() {
            "claude" => Some(ProviderKind::Anthropic),
            "codex" => Some(ProviderKind::OpenAi),
            "copilot" => Some(ProviderKind::Copilot),
            "pi" => config
                .api_profiles
                .iter()
                .find(|entry| Some(entry.profile.as_str()) == profile.as_deref())
                .and_then(|entry| match entry.endpoint {
                    ApiEndpointKind::Anthropic => Some(ProviderKind::Anthropic),
                    ApiEndpointKind::GoogleVertex => Some(ProviderKind::GoogleVertex),
                    ApiEndpointKind::AzureOpenAi => Some(ProviderKind::OpenAi),
                    ApiEndpointKind::LiteLlm => None,
                }),
            _ => None, // local gate 等未呼叫 provider 的 job 不得清除限流。
        };
        if let Some(provider) = provider {
            successes.entry(provider).or_default().push(at);
        }
    }
    // forge 沒有 agent job；沿用既有成功回應的持久化時刻。
    for record in thala_store::facts::load_forge_etags(connection)? {
        if matches!(
            record.last_response,
            thala_domain::forge::ForgeResponseKind::Fresh
                | thala_domain::forge::ForgeResponseKind::NotModified
        ) && (installed_unix..=now).contains(&record.fetched_unix)
        {
            successes
                .entry(ProviderKind::Github)
                .or_default()
                .push(record.fetched_unix);
        }
    }
    Ok(successes)
}

/// 重播凍結期間的成功／429；每個冷卻窗只累計已經過的時間，到期後重新計數。
fn throttle_counts<'a>(
    events: impl Iterator<Item = &'a ProviderThrottleRecord>,
    successes: &[u64],
    envelope: &TrialEnvelopeRecord,
    installed_unix: u64,
    now: u64,
) -> (u32, u64) {
    let mut timeline: Vec<_> = events
        .filter(|event| (installed_unix..=now).contains(&event.observed_unix))
        .map(|event| {
            (
                event.observed_unix,
                Some(event.retry_after_secs.map(u64::from).unwrap_or(0)),
            )
        })
        .chain(successes.iter().map(|at| (*at, None)))
        .collect();
    // 時鐘只有秒精度；同秒的成功排在 429 前，避免以無法證明較晚的成功清除限流。
    timeline.sort_unstable();
    let (mut consecutive, mut total) = (0_u32, 0_u64);
    let mut cooling: Option<(u64, u64)> = None;
    for (at, retry_after) in timeline {
        if let Some((start, end)) = cooling {
            if at >= end || retry_after.is_none() {
                total = total.saturating_add(at.min(end).saturating_sub(start));
                cooling = None;
                consecutive = 0;
            }
        }
        if let Some(retry_after) = retry_after {
            consecutive = consecutive.saturating_add(1);
            if cooling.is_none() && consecutive >= envelope.max_consecutive_429 {
                cooling = Some((
                    at,
                    at.saturating_add(envelope.cooldown_secs.max(retry_after)),
                ));
            }
        } else {
            consecutive = 0;
        }
    }
    if let Some((start, end)) = cooling {
        total = total.saturating_add(now.min(end).saturating_sub(start));
        if now >= end {
            consecutive = 0;
        }
    }
    (consecutive, total)
}

/// `thala trial parallel-window certify`。印出 ParallelWindowView 清單。
pub(crate) fn parallel_window_certify(config: &DaemonConfig) -> Result<String, CliError> {
    let connection = open_read(config)?;
    let loaded =
        thala_store::facts::load_active_measurement_freeze(&connection).map_err(map_store)?;
    let Some((freeze, _)) = loaded else {
        let empty: Vec<ParallelWindowView> = Vec::new();
        return serde_json::to_string_pretty(&empty).map_err(|_| CliError::Store);
    };
    let mut windows = thala_store::facts::load_parallel_windows(&connection, &freeze, now_unix())
        .map_err(map_store)?;
    windows.sort_by(|a, b| {
        (&a.repo, a.start_unix, a.end_unix).cmp(&(&b.repo, b.start_unix, b.end_unix))
    });
    serde_json::to_string_pretty(&windows).map_err(|_| CliError::Store)
}

/// `thala trial reservation audit`。印出 ReservationAuditView 清單。
pub(crate) fn reservation_audit(config: &DaemonConfig) -> Result<String, CliError> {
    let connection = open_read(config)?;
    let mut views =
        thala_store::facts::load_reservation_audit(&connection, now_unix()).map_err(map_store)?;
    views.sort_by(|a, b| a.scope.cmp(&b.scope));
    serde_json::to_string_pretty(&views).map_err(|_| CliError::Store)
}

fn condition_name(condition: ThrottleCondition) -> &'static str {
    match condition {
        ThrottleCondition::Open => "open",
        ThrottleCondition::Cooling => "cooling",
        ThrottleCondition::SuspendThresholdReached => "suspend_threshold_reached",
    }
}

fn map_store(err: StoreError) -> CliError {
    match err {
        StoreError::InvalidData(message) if message.starts_with("REFUSED") => refuse(&message),
        StoreError::InvalidData(message) => {
            eprintln!("{message}");
            CliError::Input("用法錯誤")
        }
        _ => CliError::Store,
    }
}
