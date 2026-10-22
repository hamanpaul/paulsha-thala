//! M5 WP4-2：`thala trial freeze install --file F` 的離線檢查與寫入（規格 §5.1 第 3 點、§4.14）。
//!
//! 本檔只做「依凍結檔與同目錄檔案內容即可判定」的檢查：(a)(b)(c)(d)(e)(h)(k)(l)(m)。
//! RC build-id、路由、分支、base commit 與 tier 綁定（(f)(g)(i)(j)）由 WP4-3 在寫入前插入。
//! 任一不符 → `REFUSED`（退出 3）且不寫任何列。

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde::de::DeserializeOwned;
use thala_domain::digest::Digest;
use thala_domain::intervention::counted_intervention_kinds;
use thala_domain::measurement::{
    freeze_digest, MeasurementFreezeRecord, PriceTableRecord, RegisteredIssueRecord,
    TAXONOMY_REVISION,
};
use thala_store::connection::StoreError;

use super::trial::{now_unix, open_write, refuse};
use crate::cli::CliError;
use crate::config::DaemonConfig;

const PRICE_TABLE_FILE: &str = "price-table.json";
const ISSUE_REGISTRY_FILE: &str = "issues.json";
/// §5.1 第 3 點 (e)：登記清單至少 12 筆（含 50% 備援）。
const ISSUE_REGISTRY_MIN: usize = 12;
/// §5.1 第 3 點 (l)：skip 上限。
const SKIP_CAP_MAX: u32 = 1;
/// §5.1 第 3 點 (m)、§1.7 第 18 項：follow-up 讀回新鮮度（秒）。
const FOLLOW_UP_MAX_AGE_RANGE: (u64, u64) = (3_600, 604_800);
/// §5.1 第 3 點 (m)、§1.7 第 18 項：break-glass 事件間隔（秒）。
const BREAK_GLASS_GAP_RANGE: (u64, u64) = (60, 86_400);
/// GitHub login 的長度上限（§5.1 (m)：`^[A-Za-z0-9]([A-Za-z0-9-]{0,38})$`）。
const GITHUB_LOGIN_MAX_LEN: usize = 39;
/// §6.4 第 4 點列出的變更型命令名；command_map 未涵蓋者只印提醒（§5.1 (k)），執行期仍預設計入。
const MUTATING_COMMANDS: &[&str] = &[
    "exec submit",
    "exec decide",
    "exec cancel",
    "exec refresh",
    "sync-creds",
    "exec release install",
    "exec release promote",
    "exec reconcile",
    "up",
    "down",
    "restart",
    "exec trial suspend",
    "exec trial resume",
    "exec intervene",
    "exec trial lane open",
    "exec trial issue",
    "exec trial freeze",
    "exec report",
    "m5 pair-run",
    "m5 egress-capture start",
    "m5 egress-capture stop",
];

/// 安裝凍結（J14）：通過全部離線檢查才寫入一列 `measurement_freezes`。
pub(crate) fn install(config: &DaemonConfig, file: &Path) -> Result<String, CliError> {
    let freeze = read_freeze(file)?;
    let dir = file
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    check_digest(&freeze)?;
    check_counted_kinds(&freeze)?;
    check_taxonomy(&freeze)?;
    let price: PriceTableRecord = read_sibling(dir, PRICE_TABLE_FILE)?;
    check_price_table(&freeze, &price)?;
    let issues: Vec<RegisteredIssueRecord> = read_sibling(dir, ISSUE_REGISTRY_FILE)?;
    check_issue_registry(&freeze, &issues)?;
    check_command_map(&freeze);
    check_caps(&freeze)?;
    let violations = follow_up_policy_violations(&freeze);
    if !violations.is_empty() {
        return Err(refuse(&violations.join("；")));
    }

    let connection = open_write(config)?;
    let active = thala_store::facts::load_active_measurement_freeze(&connection)
        .map_err(|_| CliError::Store)?;
    if active.is_some() {
        return Err(refuse("已有 active 凍結；須先 supersede 才能再安裝"));
    }
    thala_store::write::install_measurement_freeze(&connection, &freeze, now_unix())
        .map_err(map_install_error)?;
    Ok(format!(
        "OK freeze={} taxonomy={} price={}",
        freeze.freeze_digest, freeze.taxonomy_revision, freeze.price_table_digest
    ))
}

/// follow-up 讀回口徑的離線檢查（§5.1 第 3 點 (m)）；與 WP4-9 的 preflight 第 18 項共用。
/// 回傳空陣列＝合格；每項說明不含白名單的實際值（避免把誤填的內容印出）。
pub(crate) fn follow_up_policy_violations(freeze: &MeasurementFreezeRecord) -> Vec<String> {
    let mut violations = Vec::new();
    if freeze.follow_up_issue_authors.is_empty() {
        violations.push("follow_up_issue_authors 不可為空".to_owned());
    }
    for (index, login) in freeze.follow_up_issue_authors.iter().enumerate() {
        if !is_github_login_shape(login) {
            violations.push(format!(
                "follow_up_issue_authors 第 {} 筆不是合格的 GitHub login",
                index + 1
            ));
        }
    }
    let (low, high) = FOLLOW_UP_MAX_AGE_RANGE;
    if !(low..=high).contains(&freeze.follow_up_check_max_age_secs) {
        violations.push(format!(
            "follow_up_check_max_age_secs 須在 {low}～{high} 秒之間"
        ));
    }
    let (low, high) = BREAK_GLASS_GAP_RANGE;
    if !(low..=high).contains(&freeze.break_glass_event_gap_secs) {
        violations.push(format!(
            "break_glass_event_gap_secs 須在 {low}～{high} 秒之間"
        ));
    }
    violations
}

/// `^[A-Za-z0-9]([A-Za-z0-9-]{0,38})$` 且不以 `-` 結尾。
fn is_github_login_shape(login: &str) -> bool {
    let bytes = login.as_bytes();
    (1..=GITHUB_LOGIN_MAX_LEN).contains(&bytes.len())
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
        && !login.ends_with('-')
}

/// 凍結檔本身讀不到 → 用法錯（退出 2）；內容解析失敗 → REFUSED。
fn read_freeze(file: &Path) -> Result<MeasurementFreezeRecord, CliError> {
    let bytes = fs::read(file).map_err(|_| CliError::Input("凍結檔無法讀取"))?;
    serde_json::from_slice(&bytes).map_err(|_| refuse("凍結檔格式錯誤"))
}

/// 同目錄的價格表、issues 登記：讀不到或解析失敗一律 REFUSED（缺檔即不符 §5.1 第 3 點）。
fn read_sibling<T: DeserializeOwned>(dir: &Path, name: &str) -> Result<T, CliError> {
    let bytes = fs::read(dir.join(name)).map_err(|_| refuse(&format!("{name} 無法讀取")))?;
    serde_json::from_slice(&bytes).map_err(|_| refuse(&format!("{name} 格式錯誤")))
}

/// (a) 凍結 digest 必須等於內容重算值。
fn check_digest(freeze: &MeasurementFreezeRecord) -> Result<(), CliError> {
    if freeze_digest(freeze) != freeze.freeze_digest {
        return Err(refuse("凍結 digest 與內容不符"));
    }
    Ok(())
}

/// (b) counted_kinds 必須與領域的計入類別集合相等，且不得重複。
fn check_counted_kinds(freeze: &MeasurementFreezeRecord) -> Result<(), CliError> {
    let expected: BTreeSet<_> = counted_intervention_kinds().into_iter().collect();
    let actual: BTreeSet<_> = freeze.counted_kinds.iter().copied().collect();
    if actual != expected || actual.len() != freeze.counted_kinds.len() {
        return Err(refuse(
            "counted_kinds 必須等於領域的計入類別集合（不得缺少或重複）",
        ));
    }
    Ok(())
}

/// (c) taxonomy_revision 必須等於本程式的 TAXONOMY_REVISION。
fn check_taxonomy(freeze: &MeasurementFreezeRecord) -> Result<(), CliError> {
    if freeze.taxonomy_revision != TAXONOMY_REVISION {
        return Err(refuse("taxonomy_revision 與本版本不符"));
    }
    Ok(())
}

/// (d) price_table_digest 必須等於同目錄 price-table.json 解析後的 Digest::of。
fn check_price_table(
    freeze: &MeasurementFreezeRecord,
    price: &PriceTableRecord,
) -> Result<(), CliError> {
    if Digest::of(price) != freeze.price_table_digest {
        return Err(refuse("price-table.json 的 digest 與凍結不符"));
    }
    Ok(())
}

/// (e) 登記清單至少 12 筆；digest 等於凍結；每筆 base_commit 等於凍結的 base_commit。
/// reproduction 非空由 `NonEmptyString` 的反序列化保證。
fn check_issue_registry(
    freeze: &MeasurementFreezeRecord,
    issues: &[RegisteredIssueRecord],
) -> Result<(), CliError> {
    if issues.len() < ISSUE_REGISTRY_MIN {
        return Err(refuse("issues 登記少於 12 筆"));
    }
    if Digest::of(issues) != freeze.issue_registry_digest {
        return Err(refuse("issues.json 的 digest 與凍結不符"));
    }
    if issues
        .iter()
        .any(|issue| issue.base_commit != freeze.base_commit)
    {
        return Err(refuse(
            "issues 登記的 base_commit 與凍結的 base_commit 不符",
        ));
    }
    Ok(())
}

/// (k) command_map 未涵蓋的變更型命令只印提醒、不拒。
fn check_command_map(freeze: &MeasurementFreezeRecord) {
    let covered: BTreeSet<&str> = freeze
        .command_map
        .iter()
        .map(|class| class.command.as_str())
        .collect();
    for command in MUTATING_COMMANDS
        .iter()
        .filter(|command| !covered.contains(**command))
    {
        eprintln!("提醒：command_map 未涵蓋變更型命令 {command}（執行期仍預設計入）");
    }
}

/// (l) skip_cap ≤ 1；approval_wait_cap ≤ deduction_total_cap < wall_limit。
fn check_caps(freeze: &MeasurementFreezeRecord) -> Result<(), CliError> {
    if freeze.skip_cap > SKIP_CAP_MAX {
        return Err(refuse("skip_cap 不得超過 1"));
    }
    if freeze.approval_wait_cap_secs > freeze.deduction_total_cap_secs
        || freeze.deduction_total_cap_secs >= freeze.wall_limit_secs
    {
        return Err(refuse(
            "扣除上限須滿足 approval_wait_cap_secs ≤ deduction_total_cap_secs < wall_limit_secs",
        ));
    }
    Ok(())
}

/// 安裝階段的寫入錯誤：store 的 REFUSED 原樣回報（退出 3），其餘為 store 錯誤（退出 4）。
fn map_install_error(error: StoreError) -> CliError {
    match error {
        StoreError::InvalidData(message) if message.starts_with("REFUSED") => refuse(&message),
        _ => CliError::Store,
    }
}
