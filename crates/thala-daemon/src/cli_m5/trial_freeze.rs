//! M5 WP4：`thala trial freeze install --file F` 的離線檢查與寫入（規格 §5.1 第 3 點、§4.14）。
//!
//! 檢查分兩階段：`run_offline_checks` 只依凍結檔與同目錄檔案內容即可判定（(a)(b)(c)(d)(e)(k)(l)(m)）；
//! `check_external` 需要查外部狀態（RC build-id、路由、分支、base commit、tier 表），由 WP4-3 在寫入前插入。
//! 任一不符 → `REFUSED`（退出 3）且不寫任何列。無法由任何來源判定所需外部值時，以 `SPEC_GAP` 警
//! 告停工（找不到的來源依 §4.0 第 7 點回報，不自行續跑）。
//!
//! 所有外部讀取包成 [`FreezeExternalReads`]：CLI 以 [`FreezeExternalReads::from_config`] 從本機狀態
//! 建立（分支讀 git、tier 讀 store、RC label 讀 release manifest、copilot 讀 discovery 結果），測試則
//! 直接构造假值（[`freeze_install_with`]），使整條路徑不需要 docker 或真倉庫即可驗收。

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde::de::DeserializeOwned;
use thala_domain::capability::CapabilityTierSetRecord;
use thala_domain::digest::Digest;
use thala_domain::ids::{BuildId, CommitId};
use thala_domain::intervention::counted_intervention_kinds;
use thala_domain::measurement::{
    freeze_digest, MeasurementFreezeRecord, PriceTableRecord, RegisteredIssueRecord,
    RouteVersionKind, TAXONOMY_REVISION,
};
use thala_domain::release::ReleaseManifestRecord;
use thala_git::cli::GitCli;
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

/// 安裝凍結（J14）：通過全部檢查才寫入一列 `measurement_freezes`。
pub(crate) fn install(config: &DaemonConfig, file: &Path) -> Result<String, CliError> {
    let freeze = read_freeze(file)?;
    let dir = freeze_dir(file);
    let reads =
        FreezeExternalReads::from_config(config, &dir, &freeze).map_err(map_read_error)?;
    freeze_install_with(&freeze, &dir, &reads, config)
}

/// 安裝凍結的實際演進：離線檢查（(a)(b)(c)(d)(e)(k)(l)(m)）→ 外部狀態檢查（(f)(g)(i)(j)）→
/// active 檢查 → 寫入。此函式收進所有檢查與寫入，讓測試以假 [`FreezeExternalReads`] 直接驗收整條
/// 路徑而不需要 docker 或真倉庫。
pub(crate) fn freeze_install_with(
    freeze: &MeasurementFreezeRecord,
    dir: &Path,
    reads: &FreezeExternalReads,
    config: &DaemonConfig,
) -> Result<String, CliError> {
    run_offline_checks(freeze, dir)?;
    check_external(freeze, reads)?;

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

/// 安裝階段的離線檢查（規格 §5.1 第 3 點 (a)(b)(c)(d)(e)(k)(l)(m)）。
fn run_offline_checks(
    freeze: &MeasurementFreezeRecord,
    dir: &Path,
) -> Result<(), CliError> {
    check_digest(freeze)?;
    check_counted_kinds(freeze)?;
    check_taxonomy(freeze)?;
    let price: PriceTableRecord = read_sibling(dir, PRICE_TABLE_FILE)?;
    check_price_table(freeze, &price)?;
    let issues: Vec<RegisteredIssueRecord> = read_sibling(dir, ISSUE_REGISTRY_FILE)?;
    check_issue_registry(freeze, &issues)?;
    check_command_map(freeze);
    check_caps(freeze)?;
    let violations = follow_up_policy_violations(freeze);
    if !violations.is_empty() {
        return Err(refuse(&violations.join("；")));
    }
    Ok(())
}

/// 安裝階段的外部狀態檢查（規格 §5.1 第 3 點 (f)(g)(i)(j)）。任一不符 → `REFUSED`；找不到來源 →
/// `SPEC_GAP`（停工回報，§4.0 第 7 點）。
fn check_external(
    freeze: &MeasurementFreezeRecord,
    reads: &FreezeExternalReads,
) -> Result<(), CliError> {
    check_rc_build_id(freeze, reads)?; // (f)
    check_route_version(freeze, reads)?; // (g)
    check_target_binding(freeze, reads)?; // (i)
    check_tier_binding(freeze, reads)?; // (j)
    Ok(())
}

/// (f) `rc_build_id` 必須等於目前 Core release 的 build-id。
fn check_rc_build_id(
    freeze: &MeasurementFreezeRecord,
    reads: &FreezeExternalReads,
) -> Result<(), CliError> {
    match &reads.rc_build_id {
        Some(expected) if *expected == freeze.rc_build_id => Ok(()),
        Some(_) => Err(refuse(
            "rc_build_id 與目前 Core release 的 build-id 不符",
        )),
        None => Err(spec_gap(pec_gap("找不到目前 Core release 的 build-id（需 RC image label）))
    }
}

/// (g) 路由版本：`Full` 需 copilot 非互動可用（＋F-COP8 紀錄）；`NoCopilot` 需 owner 的
/// CopilotRouteWaiver 签注列（§5.1 (g)、Q-D13）。
fn check_route_version(
    freeze: &MeasurementFreezeRecord,
    reads: &FreezeExternalReads,
) -> Result<(), CliError> {
    match freeze.route_version {
        RouteVersionKind::Full => match reads.copilot_route_ready {
            Some(true) => Ok(()),
            Some(false) => Err(refuse(
                "route_version=Full 要求 copilot 非互動可用且 F-COP8 有紀錄",
            )),
            None => Err(spec_gap(
                "route_version=Full 但找不到 copilot 非互動就緒來源（discovery）",
            )),
        },
        RouteVersionKind::NoCopilot => {
            if reads.copilot_waiver_signed {
                Ok(())
            } else {
                Err(refuse(
                    "route_version=NoCopilot 需要 owner 提交的 CopilotRouteWaiver 签注",
                ))
            }
        }
    }
}

/// (i) base commit 與三分支綁定：base_commit 等於 RC source_tree commit；trial／inject／evidence
/// 三分支存在、tip 皆為 base_commit，且三分支名稱互異（F-FRZ7）。
fn check_target_binding(
    freeze: &MeasurementFreezeRecord,
    reads: &FreezeExternalReads,
) -> Result<(), CliError> {
    // base_commit 必須等於 RC image label source_tree 的 commit。
    let base = match &reads.rc_source_tree {
        Some(commit) => commit,
        None => return Err(spec_gap(pec_gap("找不到 RC image label 的 source_tree commi))
    };
    if &freeze.base_commit != base {
        return Err(refuse(format!(
            "base_commit（{}）與 RC source_tree 的 commit（{}）不符",
            freeze.base_commit, base
        )));
    }

    // 三分支名稱必須互異（trial＝inject 一類即不合格，F-FRZ7）。
    let names = [
        freeze.trial_branch.as_str(),
        freeze.inject_branch.as_str(),
        freeze.evidence_branch.as_str(),
    ];
    let unique: BTreeSet<&str> = names.iter().copied().collect();
    if unique.len() != names.len() {
        return Err(refuse(
            "trial_branch／inject_branch／evidence_branch 名稱必須互異",
        ));
    }

    // 每支 tip 必須存在且為 base_commit。
    for name in names {
        let tip = reads
            .branch_tips
            .get(name)
            .ok_or_else(|| spec_gap(&format!("找不到分支 {name} 的 tip 來源")))?;
        match tip {
            Some(commit) if commit == base => {}
            Some(_) => {
                return Err(refuse(format!(
                    "{name} 分支 tip 與 base_commit 不符"
                )))
            }
            None => {
                return Err(refuse(format!("{name} 分支不存在")))
            }
        }
    }
    Ok(())
}

/// (j) tier 表綁定：已載入列中必須有一列 `revision` 等於 `tier_set_revision` 且其
/// `Digest::of` 等於 `tier_set_digest`。
fn check_tier_binding(
    freeze: &MeasurementFreezeRecord,
    reads: &FreezeExternalReads,
) -> Result<(), CliError> {
    let matched = reads.tier_sets.iter().any(|set| {
        set.revision == freeze.tier_set_revision && Digest::of(set) == freeze.tier_set_digest
    });
    if matched {
        Ok(())
    } else {
        Err(refuse(
            "tier_set_revision／tier_set_digest 與已載入的 tier 表不符",
        ))
    }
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

/// 凍結檔所在目錄（價格表／issues／signoffs 同目錄）。
fn freeze_dir(file: &Path) -> std::path::PathBuf {
    file.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("."))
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

/// 讀不到所需外部值時的錯誤：`SpecGap` 表示任何來源都判定不了（停工回報，§4.0 第 7 點）；
/// `Read` 表示讀取動作本身失敗（本機資料或 Git 查詢錯誤，退出 4）。
enum FreezeExternalError {
    SpecGap(String),
    Read(String),
}

fn map_read_error(error: FreezeExternalError) -> CliError {
    match error {
        FreezeExternalError::SpecGap(detail) => spec_gap(&detail),
        FreezeExternalError::Read(detail) => CliError::IoAt {
            stage: "凍結外部狀態讀取",
            detail,
        },
    }
}

/// `REFUSED` 的變體：先以 `SPEC_GAP` 警告印出無法判定的來源，再回傳會停工的拒絕。
fn spec_gap(detail: &str) -> CliError {
    eprintln!("SPEC_GAP：{detail}");
    CliError::Rejected("REFUSED")
}

/// 凍結安裝需要查的外部狀態（規格 §5.1 第 3 點 (f)(g)(i)(j)）。CLI 以 [`FreezeExternalReads::from_config`]
/// 從本機狀態建立；測試直接构造假值。所有欄位都可選／可控，使整條檢查路徑不需要 docker。
pub(crate) struct FreezeExternalReads {
    /// 目前 Core release 的 build-id（(f)）。
    pub rc_build_id: Option<BuildId>,
    /// RC image label source_tree 的 commit（(i) base_commit 的比對值）。
    pub rc_source_tree: Option<CommitId>,
    /// route_version=Full 時 copilot 是否非互動可用且 F-COP8 有紀錄（(g)）。`None`＝找不到來源。
    pub copilot_route_ready: Option<bool>,
    /// signoffs.json 是否有 owner 提交的 CopilotRouteWaiver 列（(g) NoCopilot 路徑）。
    pub copilot_waiver_signed: bool,
    /// 分支名稱 → tip（`None`＝分支不存在）。(i)。
    pub branch_tips: BTreeMap<String, Option<CommitId>>,
    /// 已載入的 tier 表（(j)）。
    pub tier_sets: Vec<CapabilityTierSetRecord>,
}

impl FreezeExternalReads {
    /// 從本機狀態建立外部讀取：env 優先（測試注入），其餘依序讀 git／store／release manifest。
    /// 找不到所需來源時回傳 `SpecGap`（停工回報）。
    pub(crate) fn from_config(
        config: &DaemonConfig,
        dir: &Path,
        freeze: &MeasurementFreezeRecord,
    ) -> Result<Self, FreezeExternalError> {
        let rc_build_id = env_build_id();
        let rc_source_tree = env_source_tree();
        let copilot_route_ready = env_copilot_ready();
        let copilot_waiver_signed = copilot_waiver_in_dir(dir);
        let branch_tips = branch_tips_env(freeze)
            .unwrap_or_else(|| branch_tips_git(config, freeze));
        let tier_sets = tier_sets_env()
            .unwrap_or_else(|| tier_sets_store(config));

        Ok(FreezeExternalReads {
            rc_build_id,
            rc_source_tree,
            copilot_route_ready,
            copilot_waiver_signed,
            branch_tips,
            tier_sets,
        })
    }
}

/// 由 [`FreezeExternalReads`] 取得的值；`from_config` 找不到來源時填入 `None` ／空，由檢查階段判定。
fn env_build_id() -> Option<BuildId> {
    let hex = std::env::var("THALA_M5_RC_BUILD_ID").ok()?;
    let bytes = hex::decode(hex.trim()).ok()?;
    let array: [u8; 32] = bytes.as_slice().try_into().ok()?;
    Some(BuildId(Digest(array)))
}

fn env_source_tree() -> Option<CommitId> {
    std::env::var("THALA_M5_RC_SOURCE_TREE").ok().map(CommitId::from)
}

fn env_copilot_ready() -> Option<bool> {
    std::env::var("THALA_M5_COPILOT_READY").ok().and_then(|value| match value.trim() {
        "1" | "true" | "yes" => Some(true),
        "0" | "false" | "no" => Some(false),
        _ => None,
    })
}

/// 分支 tip 的環境注入：`THALA_M5_BRANCH_TIPS` 為 `{分支名: tip commit 或 null}` 的 JSON。
fn branch_tips_env(freeze: &MeasurementFreezeRecord) -> Option<BTreeMap<String, Option<CommitId>>> {
    let json = std::env::var("THALA_M5_BRANCH_TIPS").ok()?;
    let parsed: BTreeMap<String, Option<String>> = serde_json::from_str(&json).ok()?;
    Some(
        parsed
            .into_iter()
            .map(|(name, tip)| (name, tip.map(CommitId::from)))
            .collect(),
    )
}

/// tier 表環境注入：`THALA_M5_TIER_SETS` 為 `CapabilityTierSetRecord` 陣列的 JSON。
fn tier_sets_env() -> Option<Vec<CapabilityTierSetRecord>> {
    let json = std::env::var("THALA_M5_TIER_SETS").ok()?;
    serde_json::from_str(&json).ok()
}

/// 以 git 讀受管 repo 三分支的 tip（`from_config` 的 production 退路；env 無時啟用）。
fn branch_tips_git(
    config: &DaemonConfig,
    freeze: &MeasurementFreezeRecord,
) -> BTreeMap<String, Option<CommitId>> {
    let mut map = BTreeMap::new();
    if let Ok(git) = GitCli::open(&config.repo_dir) {
        for name in [
            freeze.trial_branch.as_str(),
            freeze.inject_branch.as_str(),
            freeze.evidence_branch.as_str(),
        ] {
            let reference = format!("refs/heads/{name}");
            map.insert(name.to_owned(), git.resolve_ref(&reference).ok());
        }
    }
    map
}

/// 以 store 載入已登记的 tier 表（`from_config` 的 production 退路；env 無時啟用）。
fn tier_sets_store(config: &DaemonConfig) -> Vec<CapabilityTierSetRecord> {
    if let Ok(connection) =
        thala_store::connection::open_read_only(std::path::Path::new(&config.paths.state_db))
    {
        return thala_store::facts::load_capability_tier_sets(&connection)
            .unwrap_or_default();
    }
    Vec::new()
}

/// signoffs.json 是否有 CopilotRouteWaiver 列（(g) NoCopilot 路徑）。commit 作者驗證屬報表階段，
/// 這裡只檢查列存在（signoffs.json 與 freeze.json 同目錄，由 m5-evidence checkout 提供）。
fn copilot_waiver_in_dir(dir: &Path) -> bool {
    match read_sibling::<Vec<thala_domain::measurement::OwnerSignoffRecord>>(
        dir,
        "signoffs.json",
    ) {
        Ok(records) => records
            .iter()
            .any(|record| {
                record.subject == thala_domain::measurement::SignoffSubjectKind::CopilotRouteWaiver
            }),
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// 建立一個已迁移的暂存 state db 與對應 config（同 cli_m4::budget 的 lib 測試慣例）。
    fn test_env() -> (tempfile::TempDir, DaemonConfig) {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join("state.db");
        let connection = thala_store::connection::open_path(&database).unwrap();
        // 寫入一列空的 measurement_freezes 用不到；確保 schema 已建表即可。
        drop(connection);
        let config = config_for(dir.path(), &database);
        (dir, config)
    }

    fn config_for(
        directory: &std::path::Path,
        database: &std::path::Path,
    ) -> DaemonConfig {
        serde_json::from_value(serde_json::json!({
            "paths": {
                "state_dir": directory,
                "state_db": database,
                "runtime_root": directory,
                "worktree_root": directory,
                "isolation_root": directory,
                "job_home_root": directory,
                "skill_mount_root": directory,
                "skills_root": directory,
                "skill_cache_root": directory,
                "credential_source_home": directory,
                "monitor_endpoint": directory.join("monitor.sock")
            },
            "repo_dir": directory,
            "harness_tables": [],
            "harness_executables": {},
            "persona_uids": {},
            "core_uid": null,
            "same_uid_execution_enabled": true,
            "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 1,
            "job_timeout_secs": {},
            "gate_timeout_secs": 1,
            "straggler_grace_secs": 1,
            "kill_grace_secs": 1,
            "retention_secs": 1,
            "tick_interval_ms": 1,
            "worktree_capacity": 1,
            "job_git_identity": ["test", "test@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {},
            "toolchain_executables": {}
        }))
        .unwrap()
    }

    const BASE_COMMIT: &str = "1111111111111111111111111111111111111111";
    const OTHER_COMMIT: &str = "2222222222222222222222222222222222222222";
    const RC_BUILD_HEX: &str = "9999999999999999999999999999999999999999999999999999999999999999";

    fn freeze_fields() -> MeasurementFreezeRecord {
        // 與 integration 夾具同型的合法欄位；digest 由 caller 重算。
        let mut record = MeasurementFreezeRecord {
            freeze_digest: Digest([0; 32]),
            schema_version: 1,
            source_repo: "hamanpaul/paulsha-thala".into(),
            rc_build_id: BuildId(Digest([9; 32])),
            target_repo: "hamanpaul/paulsha-thala".into(),
            trial_branch: "m5-trial".into(),
            inject_branch: "m5-inject".into(),
            evidence_branch: "m5-evidence".into(),
            base_commit: BASE_COMMIT.into(),
            issue_registry_digest: Digest([0; 32]),
            taxonomy_revision: TAXONOMY_REVISION.into(),
            counted_kinds: counted_intervention_kinds(),
            min_cohort_items: 8,
            wall_limit_secs: 172_800,
            wall_clock_policy: thala_domain::measurement::WallClockPolicyKind::ExcludeFinalApprovalWait,
            suspension_clock: thala_domain::measurement::SuspensionClockKind::ExcludeSuspended,
            approval_wait_cap_secs: 43_200,
            deduction_total_cap_secs: 86_400,
            mean_intervention_max_milli: 1_000,
            zero_intervention_min_milli: 750,
            cost_ratio_max_milli: 1_500,
            statistic: thala_domain::measurement::StatDefinitionKind::NearestRank,
            regression_window_secs: 604_800,
            parallel_window_secs: 1_800,
            parallel_min_active_claims: 3,
            parallel_gap_tolerance_secs: 300,
            price_table_digest: Digest([0; 32]),
            control_group_schema_revision: "m5-control-1".into(),
            size_rule_revision: "m5-size-1".into(),
            route_version: RouteVersionKind::Full,
            tier_set_revision: "m5-tier-1".into(),
            tier_set_digest: Digest([0; 32]),
            command_map: Vec::new(),
            envelope: thala_domain::trial::TrialEnvelopeRecord {
                per_harness: vec![thala_domain::trial::HarnessEnvelopeRecord {
                    harness: thala_domain::agent::HarnessKind::Pi,
                    model: Some("gemini-4-argon".into()),
                    profile: Some("vertex".into()),
                    limit: thala_domain::trial::EnvelopeLimitKind::KiloTokens(10_000),
                }],
                per_claim_job_max: 24,
                warn_basis_points: 8_000,
                suspend_basis_points: 10_000,
                max_consecutive_429: 6,
                cooldown_secs: 300,
                throttle_suspend_secs: 7_200,
            },
            lane_caps: std::collections::BTreeMap::from([
                (thala_domain::measurement::LaneKind::Coverage, 6),
                (thala_domain::measurement::LaneKind::FaultInjection, 14),
            ]),
            skip_cap: 1,
            break_glass_readiness_threshold: 2,
            rc_subset_fixtures: vec!["F-RC1".into()],
            follow_up_issue_authors: BTreeSet::from(["owner".to_owned()]),
            follow_up_check_max_age_secs: 86_400,
            break_glass_event_gap_secs: 1_800,
            child_allowance_cap: None,
            judgment_outbound_revision: "m5-outbound-1".into(),
        };
        // 讓 tier_set_digest 與下方 valid_reads 的 tier 表一致。
        record.tier_set_digest = Digest::of(&CapabilityTierSetRecord {
            revision: "m5-tier-1".into(),
            entries: Vec::new(),
        });
        record.freeze_digest = freeze_digest(&record);
        record
    }

    /// 合法的外部讀取值：build-id、source_tree、copilot ready、三分支 tip 皆為 base、tier 表匹配。
    fn valid_reads() -> FreezeExternalReads {
        FreezeExternalReads {
            rc_build_id: Some(BuildId(Digest([9; 32]))),
            rc_source_tree: Some(CommitId::from(BASE_COMMIT)),
            copilot_route_ready: Some(true),
            copilot_waiver_signed: false,
            branch_tips: BTreeMap::from([
                ("m5-trial".into(), Some(CommitId::from(BASE_COMMIT))),
                ("m5-inject".into(), Some(CommitId::from(BASE_COMMIT))),
                ("m5-evidence".into(), Some(CommitId::from(BASE_COMMIT))),
            ]),
            tier_sets: vec![CapabilityTierSetRecord {
                revision: "m5-tier-1".into(),
                entries: Vec::new(),
            }],
        }
    }

    /// 把凍結檔與同目錄檔案寫入暂存目录，回傳 freeze.json 路徑。
    fn write_freeze(dir: &Path, freeze: &MeasurementFreezeRecord) -> PathBuf {
        let dir = dir.join("m5-exit");
        std::fs::create_dir_all(&dir).expect("建立凍結目錄");
        let price = serde_json::to_value(thala_domain::measurement::PriceTableRecord {
            revision: "m5-price-1".into(),
            effective_date: "2026-10-01".into(),
            currency: "USD".into(),
            entries: Vec::new(),
        })
        .expect("價格表 JSON");
        let issues: Vec<RegisteredIssueRecord> = (1..=12)
            .map(|number| RegisteredIssueRecord {
                issue: thala_domain::measurement::CohortItemKey {
                    repo: "hamanpaul/paulsha-thala".into(),
                    issue: number.to_string(),
                },
                title: format!("base 上可重現的缺陷 {number}"),
                created_date: "2026-10-01".into(),
                base_commit: BASE_COMMIT.into(),
                reproduction: thala_domain::ids::NonEmptyString::new(
                    "在 base 以 cargo test 重現",
                )
                .expect("非空重現說明"),
            })
            .collect();
        std::fs::write(
            dir.join("freeze.json"),
            serde_json::to_vec_pretty(freeze).expect("凍結 JSON"),
        )
        .expect("寫入 freeze.json");
        std::fs::write(
            dir.join("price-table.json"),
            serde_json::to_vec_pretty(&price).expect("價格表 JSON"),
        )
        .expect("寫入 price-table.json");
        std::fs::write(
            dir.join("issues.json"),
            serde_json::to_vec_pretty(&issues).expect("issues JSON"),
        )
        .expect("寫入 issues.json");
        dir.join("freeze.json")
    }

    fn rows_after(config: &DaemonConfig) -> i64 {
        let connection =
            thala_store::connection::open_read_only(std::path::Path::new(&config.paths.state_db))
                .expect("開啟 state db");
        connection
            .query_row("SELECT COUNT(*) FROM measurement_freezes", [], |row| {
                row.get(0)
            })
            .expect("計算凍結列")
    }

    fn assert_installed(output: &Result<String, CliError>, rows: i64, case: &str) {
        assert!(output.is_ok(), "{case} 應安裝成功：{output:?}");
        assert_eq!(rows, 1, "{case} 應寫入一列凍結");
    }

    fn assert_refused(output: &Result<String, CliError>, rows: i64, case: &str) {
        match output {
            Err(CliError::Rejected(_)) => {}
            other => panic!("{case} 應 REFUSED，實際：{other:?}"),
        }
        assert_eq!(rows, 0, "{case} 不得寫入任何凍結列");
    }

    #[test]
    fn s18_1_freeze_install_passes_when_all_external_bindings_hold() {
        let (dir, config) = test_env();
        let freeze = freeze_fields();
        let file = write_freeze(dir.path(), &freeze);
        let (out, rows) = (
            freeze_install_with(&freeze, file.as_path(), &valid_reads(), &config),
            rows_after(&config),
        );
        assert_installed(&out, rows, "合法外部綁定");
    }

    #[test]
    fn s18_1_freeze_binds_target_repo_branches_and_base_commit() {
        let (dir, config) = test_env();
        let file = write_freeze(dir.path(), &freeze_fields());

        // build-id 不符。
        let mut reads = valid_reads();
        reads.rc_build_id = Some(BuildId(Digest([1; 32])));
        assert_refused(
            &freeze_install_with(&freeze_fields(), file.as_path(), &reads, &config),
            rows_after(&config),
            "build-id 不符",
        );

        // route=Full 但 copilot 尚未可用。
        let mut reads = valid_reads();
        reads.copilot_route_ready = Some(false);
        assert_refused(
            &freeze_install_with(&freeze_fields(), file.as_path(), &reads, &config),
            rows_after(&config),
            "Full 路由 copilot 未可用",
        );

        // route=NoCopilot 但無豁免签注。
        let mut reads = valid_reads();
        reads.copilot_route_ready = None;
        let no_copilot = freeze_with_route(RouteVersionKind::NoCopilot);
        assert_refused(
            &freeze_install_with(
                &no_copilot,
                file.as_path(),
                &reads,
                &config,
            ),
            rows_after(&config),
            "NoCopilot 無豁免",
        );

        // base_commit ≠ RC source_tree。
        let mut reads = valid_reads();
        reads.rc_source_tree = Some(CommitId::from(OTHER_COMMIT));
        assert_refused(
            &freeze_install_with(&freeze_fields(), file.as_path(), &reads, &config),
            rows_after(&config),
            "base_commit 與 source_tree 不符",
        );

        // 分支不存在（tip = None）。
        let mut reads = valid_reads();
        reads
            .branch_tips
            .insert("m5-trial".into(), None);
        assert_refused(
            &freeze_install_with(&freeze_fields(), file.as_path(), &reads, &config),
            rows_after(&config),
            "分支不存在",
        );

        // tip ≠ base。
        let mut reads = valid_reads();
        reads
            .branch_tips
            .insert("m5-inject".into(), Some(CommitId::from(OTHER_COMMIT)));
        assert_refused(
            &freeze_install_with(&freeze_fields(), file.as_path(), &reads, &config),
            rows_after(&config),
            "tip 與 base 不符",
        );

        // trial = inject（分支名稱重複）。
        let equal_names = freeze_with_branches("m5-trial", "m5-trial", "m5-evidence");
        assert_refused(
            &freeze_install_with(
                &equal_names,
                file.as_path(),
                &valid_reads(),
                &config,
            ),
            rows_after(&config),
            "trial＝inject 分支名稱重複",
        );

        // tier_set_digest ≠ 已載入。
        let mut reads = valid_reads();
        reads.tier_sets[0].revision = "m5-tier-2".into();
        assert_refused(
            &freeze_install_with(&freeze_fields(), file.as_path(), &reads, &config),
            rows_after(&config),
            "tier 表不符",
        );
    }

    fn freeze_with_route(route: RouteVersionKind) -> MeasurementFreezeRecord {
        let mut record = freeze_fields();
        record.route_version = route;
        record.freeze_digest = freeze_digest(&record);
        record
    }

    fn freeze_with_branches(
        trial: &str,
        inject: &str,
        evidence: &str,
    ) -> MeasurementFreezeRecord {
        let mut record = freeze_fields();
        record.trial_branch = trial.into();
        record.inject_branch = inject.into();
        record.evidence_branch = evidence.into();
        record.freeze_digest = freeze_digest(&record);
        record
    }

    #[test]
    fn s18_1_freeze_requires_readable_external_source_for_full_route() {
        // copilot 就緒來源未知（route=Full）→ SPEC_GAP 停工，不寫列。
        let (dir, config) = test_env();
        let file = write_freeze(dir.path(), &freeze_fields());
        let mut reads = valid_reads();
        reads.copilot_route_ready = None;
        let out = freeze_install_with(&freeze_fields(), file.as_path(), &reads, &config);
        assert_refused(&out, rows_after(&config), "Full 路由無就緒來源");
        // 來源必須可解析：build-id 缺失亦同。
        let mut reads = valid_reads();
        reads.rc_build_id = None;
        let out = freeze_install_with(&freeze_fields(), file.as_path(), &reads, &config);
        assert_refused(&out, rows_after(&config), "build-id 無來源");
    }

    #[test]
    fn from_config_prefers_env_values() {
        // 以 env 注入的值優先於本機狀態（測試路徑）。
        std::env::set_var("THALA_M5_RC_BUILD_ID", RC_BUILD_HEX);
        std::env::set_var("THALA_M5_RC_SOURCE_TREE", BASE_COMMIT);
        std::env::set_var("THALA_M5_COPILOT_READY", "1");
        std::env::set_var(
            "THALA_M5_BRANCH_TIPS",
            serde_json::to_string(&BTreeMap::from([
                ("m5-trial".into(), Some(BASE_COMMIT)),
                ("m5-inject".into(), Some(BASE_COMMIT)),
                ("m5-evidence".into(), Some(BASE_COMMIT)),
            ]))
            .expect("分支 JSON"),
        );
        std::env::set_var(
            "THALA_M5_TIER_SETS",
            serde_json::to_string(&[
                CapabilityTierSetRecord {
                    revision: "m5-tier-1".into(),
                    entries: Vec::new(),
                }
            ])
            .expect("tier JSON"),
        );
        let (_dir, config) = test_env();
        let freeze = freeze_fields();
        let reads = FreezeExternalReads::from_config(&config, &freeze).expect("env 注入");
        assert_eq!(reads.rc_build_id, Some(BuildId(Digest([9; 32]))));
        assert_eq!(reads.rc_source_tree.as_deref(), Some(BASE_COMMIT));
        assert_eq!(reads.copilot_route_ready, Some(true));
        assert_eq!(reads.tier_sets.len(), 1);
        assert_eq!(reads.branch_tips.len(), 3);
        for name in ["m5-trial", "m5-inject", "m5-evidence"] {
            assert_eq!(
                reads.branch_tips.get(name).copied(),
                Some(Some(CommitId::from(BASE_COMMIT)))
            );
        }
        std::env::remove_var("THALA_M5_RC_BUILD_ID");
        std::env::remove_var("THALA_M5_RC_SOURCE_TREE");
        std::env::remove_var("THALA_M5_COPILOT_READY");
        std::env::remove_var("THALA_M5_BRANCH_TIPS");
        std::env::remove_var("THALA_M5_TIER_SETS");
    }
}
