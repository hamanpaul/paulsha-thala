//! M5 WP4-4：`thala trial lane open|close`（規格 §5.4 第 2～4 點、§4.14）。
//!
//! lane 是唯一排除途徑且必有 owner 簽註參照、受 `lane_caps` 限制。lane 開啟需 active 凍結、
//! `--signoff` 必填（store 層亦為 NOT NULL）；fault_injection 必帶 `--scenario INJ-nn`、
//! coverage 不得帶。`lane_caps` 的「第 7 張 coverage 被拒」由提交路徑的 `validate_submit_m5`
//! 負責（本檔只開／關 lane，不計其下 claim 數）。
//!
//! 錯誤碼（§12）：REFUSED→退出 3（`CliError::Rejected`）、用法錯→退出 2（`CliError::Input`）、
//! store 錯→退出 4（`CliError::Store`）；動態細節先印到 stdout/stderr 再回 Err。

use thala_domain::measurement::LaneKind;
use thala_domain::trial::InjectionKind;
use thala_store::connection::StoreError;

use super::trial::{now_unix, open_write, refuse};
use crate::cli::CliError;
use crate::config::DaemonConfig;

/// fault injection 情境編號 `INJ-nn`（n＝1～10，依 `InjectionKind` 宣告順序）的字面前綴。
const INJ_PREFIX: &str = "INJ-";

/// 解析 `--scenario` 的 `INJ-nn` 編號（§11.3：依 `InjectionKind` 宣告順序對應 INJ-01～INJ-10）。
fn parse_scenario(text: &str) -> Result<InjectionKind, ()> {
    let number = text
        .strip_prefix(INJ_PREFIX)
        .and_then(|digits| digits.parse::<u32>().ok())
        .filter(|value| (1..=10).contains(value))
        .ok_or(())?;
    Ok(match number {
        1 => InjectionKind::CoreKill,
        2 => InjectionKind::DaemonKill,
        3 => InjectionKind::ContainerRestart,
        4 => InjectionKind::HotUpgrade,
        5 => InjectionKind::ProviderConfigCorruption,
        6 => InjectionKind::SelectionMismatch,
        7 => InjectionKind::CandidateStateAccess,
        8 => InjectionKind::BuildIdMismatch,
        9 => InjectionKind::TargetMovement,
        10 => InjectionKind::C9ConcurrentClaim,
        _ => return Err(()),
    })
}

/// 解讀 `--kind`（clap 已限定 `coverage`／`fault_injection`，這裡只轉 domain 型別）。
fn parse_kind(text: &str) -> Option<LaneKind> {
    match text {
        "coverage" => Some(LaneKind::Coverage),
        "fault_injection" => Some(LaneKind::FaultInjection),
        _ => None,
    }
}

/// `thala trial lane open`：開一條 measurement lane（§5.4 第 2 點）。
pub(crate) fn open(
    config: &DaemonConfig,
    kind: &str,
    reason: &str,
    signoff: &str,
    scenario: Option<&str>,
) -> Result<String, CliError> {
    let kind = parse_kind(kind).expect("clap 已限定 kind 值");
    // lane 種類與 --scenario 的組合錯誤屬用法錯（退出 2）；store 以同一規則再拒一次（REFUSED）。
    let parsed_scenario: Option<InjectionKind> = match (kind, scenario) {
        (LaneKind::FaultInjection, None) => {
            eprintln!("fault_injection lane 必須帶 --scenario INJ-nn");
            return Err(CliError::Input("fault_injection lane 缺 scenario"));
        }
        (LaneKind::Coverage, Some(_)) => {
            eprintln!("coverage lane 不得帶 --scenario");
            return Err(CliError::Input("coverage lane 不得帶 scenario"));
        }
        (_, Some(value)) => Some(parse_scenario(value).map_err(|_| {
            eprintln!("scenario 編號 {value} 不是 INJ-01～INJ-10");
            CliError::Input("scenario 編號不合格")
        })?),
        (_, None) => None,
    };
    let connection = open_write(config)?;
    let record = thala_store::write::open_measurement_lane(
        &connection,
        kind,
        reason,
        parsed_scenario,
        signoff,
        now_unix(),
    )
    .map_err(map_lane_error)?;
    let kind_str = match record.kind {
        LaneKind::Coverage => "coverage",
        LaneKind::FaultInjection => "fault_injection",
    };
    Ok(format!(
        "OK lane={} kind={} signoff={}",
        record.lane_id, kind_str, record.signoff
    ))
}

/// `thala trial lane close`：關閉一條已開的 lane（§5.4）。
pub(crate) fn close(config: &DaemonConfig, lane_id: &str) -> Result<String, CliError> {
    if lane_id.trim().is_empty() {
        return Err(CliError::Input("lane_id 不可為空"));
    }
    let connection = open_write(config)?;
    thala_store::write::close_measurement_lane(&connection, lane_id, now_unix())
        .map_err(map_lane_error)?;
    Ok(format!("OK closed={lane_id}"))
}

/// lane 寫入錯誤：store 的 REFUSED 原樣回報（退出 3），其餘為 store 錯誤（退出 4）。
fn map_lane_error(error: StoreError) -> CliError {
    match error {
        StoreError::InvalidData(message) if message.starts_with("REFUSED") => refuse(&message),
        _ => CliError::Store,
    }
}
