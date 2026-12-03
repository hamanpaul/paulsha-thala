//! M5 WP4-2：`thala trial freeze install --file F` 的離線檢查與寫入（規格 §5.1 第 3 點、§4.14）。
//!
//! 離線檢查（只看凍結檔與同目錄檔案）：(a)(b)(c)(d)(e)(k)(l)(m)，以及同目錄最新的 J13 preflight 證據
//! （§5.2、J14；實作期修訂，WP4 review7 #4）。
//! 外部事實檢查（WP4-3）：(f) RC build-id＝目前 Core release、(g) 路由、(i) 目標分支與 base commit、
//! (j) tier 表綁定；這些在寫入前於同一連線上讀取 store 與受管 repo，不呼叫 docker。
//! 任一不符 → `REFUSED`（退出 3）且不寫任何列。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::time::Duration;

use rusqlite::Connection;
use serde::de::DeserializeOwned;
use thala_domain::agent::{DiscoveryRecord, DiscoverySignalKind, HarnessKind, LoginState};
use thala_domain::digest::Digest;
use thala_domain::ids::BuildId;
use thala_domain::intervention::counted_intervention_kinds;
use thala_domain::measurement::{
    freeze_digest, MeasurementFreezeRecord, OwnerSignoffRecord, PriceTableRecord,
    RegisteredIssueRecord, RouteVersionKind, SignoffSubjectKind, TAXONOMY_REVISION,
};
use thala_domain::trial::{evaluate_readiness, ReadinessView};
use thala_git::cli::GitCli;
use thala_store::connection::StoreError;

use super::trial::{now_unix, open_write, refuse};
use crate::cli::CliError;
use crate::config::DaemonConfig;

const PRICE_TABLE_FILE: &str = "price-table.json";
const ISSUE_REGISTRY_FILE: &str = "issues.json";
const SIGNOFF_FILE: &str = "signoffs.json";
/// J13 證據檔名 `preflight-YYYYMMDDTHHMMSSZ.json`（m5.sh 的 `date -u +%Y%m%dT%H%M%SZ`）的前後綴。
const PREFLIGHT_PREFIX: &str = "preflight-";
const PREFLIGHT_SUFFIX: &str = ".json";
/// preflight 證據不合格時的補救（J13）。
const PREFLIGHT_REMEDY: &str = "先在 host 執行 J13 `thala-ctl m5 preflight` 至全項 PASS，再安裝";
/// §5.1 第 3 點 (f)：目前 Core release 的連結（`release_root/current` → `build-<release>`）。
const CURRENT_RELEASE_LINK: &str = "current";
/// §5.1 第 3 點 (i)：RC image 的 source tree（Dockerfile 的 `THALA_BUILD_SOURCE_TREE`，與 revision label 同源）。
const IMAGE_SOURCE_TREE_ENV: &str = "THALA_BUILD_SOURCE_TREE";
/// §5.1 第 3 點 (i)：受管 repo 的 git 指令逾時。
const GIT_TIMEOUT: Duration = Duration::from_secs(30);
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
    "exec trial envelope suspend",
    "exec trial envelope resume",
    "exec intervene record",
    "exec intervene unclassified",
    "exec intervene follow-up",
    "exec intervene confirm-witness",
    "exec intervene retract",
    "exec trial lane open",
    "exec trial issue",
    "exec trial freeze",
    "exec report",
    "m5 pair-run",
    "m5 egress-capture start",
    "m5 egress-capture stop",
];

/// 安裝凍結（J14）：通過全部離線檢查才寫入一列 `measurement_freezes`。
pub(crate) fn install(
    config: &DaemonConfig,
    file: &Path,
    environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    let freeze = read_freeze(file)?;
    let dir = file
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    check_digest(&freeze)?;
    thala_domain::measurement::measurement_input(&freeze).map_err(|e| refuse(&e))?;
    if let Some(error) = super::trial_preflight::input_config_violation(config, &freeze) {
        return Err(refuse(&error));
    }
    check_counted_kinds(&freeze)?;
    check_taxonomy(&freeze)?;
    let price: PriceTableRecord = read_sibling(dir, PRICE_TABLE_FILE)?;
    check_price_table(&freeze, &price)?;
    let issues: Vec<RegisteredIssueRecord> = read_sibling(dir, ISSUE_REGISTRY_FILE)?;
    check_issue_registry(&freeze, &issues)?;
    check_command_map(&freeze);
    check_caps(&freeze)?;
    if let Some(violation) = super::trial_preflight::route_envelope_violation(&freeze) {
        return Err(refuse(&violation));
    }
    let violations = follow_up_policy_violations(&freeze);
    if !violations.is_empty() {
        return Err(refuse(&violations.join("；")));
    }
    check_preflight(&freeze, dir)?;

    let connection = open_write(config)?;
    let active = thala_store::facts::load_active_measurement_freeze(&connection)
        .map_err(|_| CliError::Store)?;
    if active.is_some() {
        return Err(refuse("已有 active 凍結；須先 supersede 才能再安裝"));
    }
    check_rc_build(&freeze, current_core_build(config, &connection)?)?;
    check_route(&freeze, dir, &connection)?;
    let acceptance = fs::read(dir.join("codex-acceptance.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
    let (outcome, detail) = crate::harness_config::codex_container_dispatch_readiness(
        config,
        Some(&freeze),
        acceptance.as_ref(),
    );
    if outcome == thala_domain::trial::ReadinessOutcomeKind::Fail {
        return Err(refuse(&detail));
    }
    check_target_branches(
        config,
        &freeze,
        environment.get(IMAGE_SOURCE_TREE_ENV).map(String::as_str),
    )?;
    check_tier_binding(&freeze, &connection, config)?;
    check_measurement_routes(&freeze, dir)?;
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

/// §5.2、J14（實作期修訂，WP4 review7 #4）：同目錄最新的 preflight 證據（檔名字典序最大者，與 ops hook 計算
/// `preflight_digest` 同一選法）必須 ready（且與其 checks 一致），build-id 等於凍結的 `rc_build_id`。
fn check_preflight(freeze: &MeasurementFreezeRecord, dir: &Path) -> Result<(), CliError> {
    let latest = fs::read_dir(dir)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| is_preflight_evidence_name(name))
        .max()
        .ok_or_else(|| refuse(&format!("凍結目錄沒有 preflight 證據；{PREFLIGHT_REMEDY}")))?;
    let view: ReadinessView = fs::read(dir.join(&latest))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or_else(|| refuse(&format!("{latest} 無法讀取或格式錯誤；{PREFLIGHT_REMEDY}")))?;
    let build_id = view.build_id;
    if !view.ready || !evaluate_readiness(view.checks).ready {
        return Err(refuse(&format!(
            "最新 preflight 證據 {latest} 未就緒；{PREFLIGHT_REMEDY}"
        )));
    }
    if view.freeze_digest != Some(freeze.freeze_digest) {
        return Err(refuse(&format!(
            "preflight freeze_digest 與凍結不符；{PREFLIGHT_REMEDY}"
        )));
    }
    if build_id != Some(freeze.rc_build_id) {
        return Err(refuse(&format!(
            "最新 preflight 證據 {latest} 的 build-id 與凍結 rc_build_id 不符；{PREFLIGHT_REMEDY}"
        )));
    }
    Ok(())
}

/// `preflight-YYYYMMDDTHHMMSSZ.json`：中段恰為 8 位數字、`T`、6 位數字、`Z`。
fn is_preflight_evidence_name(name: &str) -> bool {
    let Some(stamp) = name
        .strip_prefix(PREFLIGHT_PREFIX)
        .and_then(|rest| rest.strip_suffix(PREFLIGHT_SUFFIX))
    else {
        return false;
    };
    let bytes = stamp.as_bytes();
    bytes.len() == 16
        && bytes[8] == b'T'
        && bytes[15] == b'Z'
        && bytes[..8]
            .iter()
            .chain(&bytes[9..15])
            .all(u8::is_ascii_digit)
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

/// 登記清單的下限＝凍結的 `min_cohort_items`＋`skip_cap`（§5.1 第 3 點 (e)；實作期修訂，m5-owner-43 連帶，
/// WP4 review7）；與 preflight 第 10 項共用。
pub(crate) fn issue_registry_minimum(freeze: &MeasurementFreezeRecord) -> u64 {
    u64::from(freeze.min_cohort_items) + u64::from(freeze.skip_cap)
}

/// (e) 登記筆數 ≥ [`issue_registry_minimum`]；digest 等於凍結；每筆 base_commit 等於凍結的 base_commit。
/// reproduction 非空由 `NonEmptyString` 的反序列化保證。
fn check_issue_registry(
    freeze: &MeasurementFreezeRecord,
    issues: &[RegisteredIssueRecord],
) -> Result<(), CliError> {
    let minimum = issue_registry_minimum(freeze);
    if u64::try_from(issues.len()).unwrap_or(u64::MAX) < minimum {
        return Err(refuse(&format!(
            "issues 登記少於 min_cohort_items＋skip_cap（{minimum} 筆）"
        )));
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

/// (f) rc_build_id 必須等於目前 Core release 的 build-id。
fn check_rc_build(
    freeze: &MeasurementFreezeRecord,
    current: Option<BuildId>,
) -> Result<(), CliError> {
    if current != Some(freeze.rc_build_id) {
        return Err(refuse(
            "rc_build_id 與目前 Core release 的 build-id 不符（或無法判定目前 release）",
        ));
    }
    Ok(())
}

/// 目前 Core release 的 build-id：`release_root/current` 指向的 release 之 manifest source_tree。
/// 連結缺失、名稱不合格或 release 未登錄 → `None`（與凍結不符，由呼叫端 REFUSED）。
fn current_core_build(
    config: &DaemonConfig,
    connection: &Connection,
) -> Result<Option<BuildId>, CliError> {
    let Ok(target) =
        fs::read_link(Path::new(&config.paths.release_root).join(CURRENT_RELEASE_LINK))
    else {
        return Ok(None);
    };
    let Some(release) = target.to_str().and_then(|text| text.strip_prefix("build-")) else {
        return Ok(None);
    };
    let manifests =
        thala_store::facts::load_release_manifests(connection).map_err(|_| CliError::Store)?;
    Ok(manifests
        .into_iter()
        .find(|manifest| manifest.release.0 == release)
        .and_then(|manifest| manifest.source_tree))
}

/// (g) 路由：`Full` 需 copilot 已可非互動且有 F-COP8 紀錄；`NoCopilot` 需同目錄 `signoffs.json`
/// 內的 `CopilotRouteWaiver` 列（commit 作者由報表階段驗證，這裡只檢查列存在）。
fn check_route(
    freeze: &MeasurementFreezeRecord,
    dir: &Path,
    connection: &Connection,
) -> Result<(), CliError> {
    let input = thala_domain::measurement::measurement_input(freeze).map_err(|e| refuse(&e))?;
    if input
        .required_routes
        .iter()
        .any(|model| model.harness == "copilot")
    {
        let (observations, _) = thala_store::facts::load_runtime_agent_observations(connection)
            .map_err(|_| CliError::Store)?;
        if !copilot_ready(&observations) {
            return Err(refuse(
                "route_version=full 但 copilot 尚無非互動且 F-COP8 的紀錄",
            ));
        }
    }
    if freeze.route_version == RouteVersionKind::NoCopilot {
        let signoffs: Vec<OwnerSignoffRecord> = read_sibling(dir, SIGNOFF_FILE)?;
        if !signoffs
            .iter()
            .any(|signoff| signoff.subject == SignoffSubjectKind::CopilotRouteWaiver)
        {
            return Err(refuse(
                "route_version=no_copilot 需要 owner 的 CopilotRouteWaiver 簽註",
            ));
        }
    }
    Ok(())
}

/// copilot 可用的證據：最新非隔離 discovery 紀錄為已安裝、已登入，且有一次真實 job 完成（RealJobResult）。
fn copilot_ready(observations: &[DiscoveryRecord]) -> bool {
    observations
        .iter()
        .rfind(|record| record.harness == HarnessKind::Copilot)
        .is_some_and(|record| {
            record.cli_present
                && record.login == LoginState::LoggedIn
                && record.signals.contains(&DiscoverySignalKind::RealJobResult)
        })
}

/// (i) base_commit 必須是完整 commit id，且其 tree 等於 RC image 的 source tree；受管 repo 的
/// `trial_branch`、`inject_branch` 皆存在且 tip 等於 base_commit；三分支互不相同（F-FRZ7）。
fn check_target_branches(
    config: &DaemonConfig,
    freeze: &MeasurementFreezeRecord,
    image_tree: Option<&str>,
) -> Result<(), CliError> {
    if freeze.trial_branch == freeze.inject_branch
        || freeze.inject_branch == freeze.evidence_branch
        || freeze.trial_branch == freeze.evidence_branch
    {
        return Err(refuse("trial、inject、evidence 三分支必須互不相同"));
    }
    if !is_full_commit_id(&freeze.base_commit) {
        return Err(refuse("base_commit 必須是 40 位小寫十六進位的 commit id"));
    }
    let image_tree = image_tree
        .filter(|tree| !tree.is_empty())
        .ok_or_else(|| refuse("無法取得 RC image 的 source tree"))?;
    let git = GitCli::open(&config.repo_dir).map_err(|_| refuse("受管 repo 無法開啟"))?;
    let tree_spec = format!("{}^{{tree}}", freeze.base_commit);
    let base_tree = git
        .run_with_timeout(
            ["rev-parse", "--verify", "--quiet", tree_spec.as_str()],
            GIT_TIMEOUT,
        )
        .map_err(|_| refuse("base_commit 在受管 repo 中不存在"))?;
    if String::from_utf8_lossy(&base_tree.stdout).trim() != image_tree {
        return Err(refuse(
            "base_commit 的 tree 與 RC image 的 source tree 不符",
        ));
    }
    for branch in [&freeze.trial_branch, &freeze.inject_branch] {
        let tip = git
            .resolve_ref(&format!("refs/heads/{branch}"))
            .map_err(|_| refuse("受管 repo 分支無法讀取"))?;
        if tip.as_ref().map(AsRef::as_ref) != Some(freeze.base_commit.as_str()) {
            return Err(refuse(&format!(
                "分支 {branch} 不存在，或 tip 不等於 base_commit"
            )));
        }
    }
    Ok(())
}

fn is_full_commit_id(text: &str) -> bool {
    text.len() == 40
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// (j) tier_set_revision 與 tier_set_digest 必須等於已載入的 `capability_tier_sets` 列（digest＝Digest::of(entries)）。
fn check_tier_binding(
    freeze: &MeasurementFreezeRecord,
    connection: &Connection,
    config: &DaemonConfig,
) -> Result<(), CliError> {
    let input = thala_domain::measurement::measurement_input(freeze).map_err(|e| refuse(&e))?;
    if config.capability_tiers.as_ref() != Some(&input.tier_set)
        || crate::tier_set::active_tier_set(connection, config)
            .map_err(|_| CliError::Store)?
            .as_ref()
            != Some(&input.tier_set)
    {
        return Err(refuse("config／input／有效 tier 不等"));
    }
    Ok(())
}

fn check_measurement_routes(freeze: &MeasurementFreezeRecord, dir: &Path) -> Result<(), CliError> {
    let signoffs: Vec<OwnerSignoffRecord> = read_sibling(dir, "signoffs.json")?;
    if !signoffs.iter().any(|s| {
        s.subject == thala_domain::measurement::SignoffSubjectKind::MeasurementRoutes
            && s.subject_ref == freeze.freeze_digest.to_string()
            && !s.signed_date.trim().is_empty()
    }) {
        return Err(refuse(
            "缺少本次完整 freeze digest 的 MeasurementRoutes 簽註",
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

#[cfg(test)]
mod tests {
    use super::MUTATING_COMMANDS;
    use std::collections::BTreeSet;

    /// 凍結範本（docs/m5-measurement-freeze.md）的 command_map JSON 區塊。
    fn template_commands() -> BTreeSet<String> {
        let text = include_str!("../../../../docs/m5-measurement-freeze.md");
        let start = text.find("```json\n[").expect("範本缺 command_map JSON");
        let body = &text[start + "```json\n".len()..];
        let end = body.find("\n```").expect("command_map JSON 未結尾");
        let rows: Vec<serde_json::Value> =
            serde_json::from_str(&body[..end]).expect("command_map JSON 可解析");
        rows.iter()
            .map(|row| row["command"].as_str().expect("command 為字串").to_owned())
            .collect()
    }

    #[test]
    fn mutating_commands_all_exist_in_command_map() {
        let map = template_commands();
        for command in MUTATING_COMMANDS {
            assert!(
                map.contains(*command),
                "MUTATING_COMMANDS 的 {command} 不在 command_map"
            );
        }
    }

    #[test]
    fn mutating_commands_reject_legacy_names() {
        for legacy in ["exec trial suspend", "exec trial resume", "exec intervene"] {
            assert!(
                !MUTATING_COMMANDS.contains(&legacy),
                "仍含舊命令名 {legacy}"
            );
        }
    }
}
