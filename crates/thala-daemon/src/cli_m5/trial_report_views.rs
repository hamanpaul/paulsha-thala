//! M5 WP4-12：試跑報表與唯讀檢視 CLI（規格 §5.8、§4.14）。
//!
//! 包括：
//! - `freeze status`：印出 active 凍結資訊（無 active 印 "none"）；含 hot upgrade 後必重跑的
//!   `rc_subset_fixtures`（§5.7 (f)，rc-subset 的清單來源）；
//! - `freeze supersede`：將 active 凍結由 1 改為 0（作廢）；無 active 時 REFUSED；
//! - `throttle status`：以 Core 的冷卻推導印出各 provider 的 ThrottleCondition 與冷卻窗（確定性排序）；
//! - `parallel-window certify`：印出 ParallelWindowView 清單（JSON 格式，確定性排序）；
//! - `reservation audit`：印出 ReservationAuditView 清單（JSON 格式，確定性排序）。
//!
//! 唯讀命令皆不寫庫（使用唯讀連線）。

use thala_domain::measurement::{MeasurementFreezeRecord, ParallelWindowView};
use thala_domain::trial::{ProviderKind, ThrottleCondition, TrialEnvelopeRecord};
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
    Ok(freeze_status_line(&freeze, installed_unix))
}

/// Host control 使用產品驗證後的 DB 快照，不在 shell 重作 canonical hash。
pub(crate) fn freeze_input(config: &DaemonConfig) -> Result<String, CliError> {
    let connection = open_read(config)?;
    let (freeze, _) = thala_store::facts::load_active_measurement_freeze(&connection)
        .map_err(map_store)?
        .ok_or_else(|| super::trial::refuse("沒有 active 凍結"))?;
    thala_domain::measurement::measurement_input(&freeze).map_err(|e| super::trial::refuse(&e))?;
    serde_json::to_string(&freeze).map_err(|_| CliError::Store)
}

/// 空白分隔的 key=value；`rc_subset_fixtures` 以逗號分隔，放最後一欄。
fn freeze_status_line(freeze: &MeasurementFreezeRecord, installed_unix: u64) -> String {
    format!(
        "freeze={} rc_build_id={} trial_branch={} inject_branch={} evidence_branch={} installed_unix={} rc_subset_fixtures={}",
        freeze.freeze_digest,
        freeze.rc_build_id.0,
        freeze.trial_branch,
        freeze.inject_branch,
        freeze.evidence_branch,
        installed_unix,
        freeze.rc_subset_fixtures.join(","),
    )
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

/// `thala trial throttle status`。各 provider 的 ThrottleCondition 與 Core 的派工過濾、試跑暫停同源：
/// 事件範圍、成功（`provider_of` 解析）與冷卻推導都直接沿用 `harvest` 的 WP9 函式，不另行重播。
pub(crate) fn throttle_status(config: &DaemonConfig) -> Result<String, CliError> {
    let connection = open_read(config)?;
    let loaded =
        thala_store::facts::load_active_measurement_freeze(&connection).map_err(map_store)?;
    let Some((freeze, installed_unix)) = loaded else {
        return Ok("none".to_string());
    };
    let now = now_unix();
    // 與 Core 相同：只取本次凍結安裝後的事件；now 以後的事件由推導函式排除。
    let events: Vec<_> = thala_store::facts::load_provider_throttle_events(&connection)
        .map_err(map_store)?
        .into_iter()
        .filter(|event| event.observed_unix >= installed_unix)
        .collect();
    let successes = crate::harvest::provider_successes(&connection, config, installed_unix, now)
        .map_err(map_store)?;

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
        let provider_events: Vec<_> = events
            .iter()
            .filter(|event| event.provider == provider)
            .cloned()
            .collect();
        let (consecutive_429, cooling_secs_total, cooling_until) =
            crate::harvest::derive_throttle_state(
                &provider_events,
                successes.get(&provider).map_or(&[], Vec::as_slice),
                now,
                &freeze.envelope,
            );
        let condition = provider_condition(
            consecutive_429,
            cooling_secs_total,
            cooling_until,
            now,
            &freeze.envelope,
        );
        lines.push(format!(
            "provider={name} condition={} consecutive_429={consecutive_429} cooling_until_unix={cooling_until} cooling_secs_total={cooling_secs_total}",
            condition_name(condition)
        ));
    }

    Ok(lines.join("\n"))
}

/// Core 以 `cooling_until` 判定 provider 是否冷卻中：派工過濾在 `now < cooling_until` 時排除，
/// 暫停規則把 `now >= cooling_until` 視為未冷卻；成功只歸零連續數，不提前結束已開的冷卻窗。
/// 冷卻中是否已達暫停門檻沿用 domain `throttle_condition`。
fn provider_condition(
    consecutive_429: u32,
    cooling_secs_total: u64,
    cooling_until: u64,
    now: u64,
    envelope: &TrialEnvelopeRecord,
) -> ThrottleCondition {
    if now >= cooling_until {
        return ThrottleCondition::Open;
    }
    match thala_domain::trial::throttle_condition(consecutive_429, cooling_secs_total, envelope) {
        ThrottleCondition::SuspendThresholdReached => ThrottleCondition::SuspendThresholdReached,
        ThrottleCondition::Open | ThrottleCondition::Cooling => ThrottleCondition::Cooling,
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn template() -> MeasurementFreezeRecord {
        serde_json::from_str(include_str!(
            "../../../../docker/tests/fixtures/m5-fault-gate/freeze-template.json"
        ))
        .unwrap()
    }

    #[test]
    fn m5_rc4_freeze_status_ends_with_the_frozen_subset() {
        let mut freeze = template();
        freeze.rc_subset_fixtures = vec!["F-CT6".into(), "F-SEC2".into(), "F-EGR8".into()];
        let line = freeze_status_line(&freeze, 1_700_000_000);
        assert_eq!(
            line,
            format!(
                "freeze={} rc_build_id={} trial_branch=m5-trial inject_branch=m5-inject \
                 evidence_branch=m5-evidence installed_unix=1700000000 \
                 rc_subset_fixtures=F-CT6,F-SEC2,F-EGR8",
                freeze.freeze_digest, freeze.rc_build_id.0
            )
        );
    }

    #[test]
    fn m5_rc4_freeze_status_keeps_the_field_for_an_empty_subset() {
        let mut freeze = template();
        freeze.rc_subset_fixtures.clear();
        assert!(freeze_status_line(&freeze, 1).ends_with(" installed_unix=1 rc_subset_fixtures="));
    }
}
