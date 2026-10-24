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

use thala_domain::measurement::ParallelWindowView;
use thala_domain::trial::{ProviderKind, ThrottleCondition};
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
    let Some((freeze, _)) = loaded else {
        return Ok("none".to_string());
    };
    let events =
        thala_store::facts::load_provider_throttle_events(&connection).map_err(map_store)?;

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
        let prov_events: Vec<_> = events.iter().filter(|e| e.provider == provider).collect();
        let consecutive_429 = prov_events.len() as u32;
        let cooling_secs_total: u64 = prov_events
            .iter()
            .map(|e| {
                e.retry_after_secs
                    .map(u64::from)
                    .unwrap_or(freeze.envelope.cooldown_secs)
            })
            .sum();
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
