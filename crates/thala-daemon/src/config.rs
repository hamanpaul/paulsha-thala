use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use crate::agents::HarnessCommandTable;
use serde::{Deserialize, Serialize};
use thala_domain::agent::{api_profiles_config_error, ApiProfileRecord, HarnessKind};
use thala_domain::budget::Units;
use thala_domain::capability::{CapabilityTierSetRecord, ReviewerTierRuleKind};
use thala_domain::job::{LaunchRecord, UidPoolKind};
use thala_domain::judgment::JudgmentPoint;
use thala_domain::persona::Persona;
use thala_domain::resource::ConcurrencyLimitRecord;
use thala_domain::scheduling::SchedulingPolicyRecord;

/// All daemon paths are supplied by the caller; library code never consults HOME.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimePaths {
    pub state_dir: String,
    pub state_db: String,
    pub runtime_root: String,
    pub worktree_root: String,
    pub isolation_root: String,
    pub job_home_root: String,
    pub skill_mount_root: String,
    pub skills_root: String,
    pub skill_cache_root: String,
    pub credential_source_home: String,
    pub monitor_endpoint: String,
    // M4 additive（§4.11；容器路徑，Local 部署不使用；缺欄即採預設值）。
    #[serde(default = "default_release_root")]
    pub release_root: String,
    #[serde(default = "default_credential_source_dir")]
    pub credential_source_dir: String,
    #[serde(default = "default_credential_cache_dir")]
    pub credential_cache_dir: String,
    #[serde(default = "default_candidate_test_root")]
    pub candidate_test_root: String,
    #[serde(default = "default_job_tmp_root")]
    pub job_tmp_root: String,
    #[serde(default = "default_attempt_objects_root")]
    pub attempt_objects_root: String,
    #[serde(default = "default_release_probe_root")]
    pub release_probe_root: String,
    #[serde(default = "default_import_quarantine_root")]
    pub import_quarantine_root: String,
    // A2：Thala 程式根目錄（daemon、probe、builtin release、vendor 的共同前綴）；缺欄即採容器預設值。
    #[serde(default = "default_program_root")]
    pub program_root: String,
}

fn default_program_root() -> String {
    "/opt/thala".into()
}
fn default_release_root() -> String {
    "/releases".into()
}
fn default_credential_source_dir() -> String {
    "/run/thala-cred-src".into()
}
fn default_credential_cache_dir() -> String {
    "/run/thala/cred".into()
}
fn default_candidate_test_root() -> String {
    "/claim/candidate-test".into()
}
fn default_job_tmp_root() -> String {
    "/claim/tmp".into()
}
fn default_attempt_objects_root() -> String {
    "/claim/attempt-objects".into()
}
fn default_release_probe_root() -> String {
    "/claim/release-probe".into()
}
fn default_import_quarantine_root() -> String {
    "/git/.thala-import".into()
}

/// §4.11：部署種類。`Local` 為 M3 行為；`Container` 禁止退回同 UID（D-8）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeploymentKind {
    #[default]
    Local,
    Container,
}

/// §4.11：forge（GitHub）存取設定。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForgeAccessRecord {
    pub repo_slug: String,         // owner/repo
    pub token_file: String,        // 憑證來源目錄下相對路徑
    pub hourly_request_limit: u32, // O-06
    pub periodic_secs: u64,
}

/// §4.11：磁碟水位設定（O-19）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiskWatermarkRecord {
    pub warn_bytes: u64,              // O-19 預設 100 GiB
    pub critical_bytes: u64,          // 預設 10 GiB
    pub critical_pauses_launch: bool, // 預設 true；false＝只告警（O-19，評審三 blocker J3-C3）
}

impl Default for DiskWatermarkRecord {
    fn default() -> Self {
        Self {
            warn_bytes: 100 * 1024 * 1024 * 1024,
            critical_bytes: 10 * 1024 * 1024 * 1024,
            critical_pauses_launch: true,
        }
    }
}

/// 唯讀 monitor consumer 的入口與授權群組。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorConsumerRecord {
    pub endpoint: String,
    pub gid: u32,
}

/// 清單模式中的單一 repo。每筆只宣告該 repo 擁有的設定。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepoRegistrationRecord {
    pub repo_id: String,
    pub repo_dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forge: Option<ForgeAccessRecord>,
}

// 明寫空陣列或 null 不可退回舊版的無識別模式。
fn registered_repos<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Vec<RepoRegistrationRecord>, D::Error> {
    let repos = Vec::<RepoRegistrationRecord>::deserialize(d)?;
    if repos.is_empty() {
        return Err(serde::de::Error::custom("repos 至少要登記一個 repo"));
    }
    Ok(repos)
}

pub(crate) fn valid_repo_id(id: &str) -> bool {
    id.split('/').count() <= 2
        && id.split('/').all(|part| {
            !matches!(part, "" | "." | ".." | ".git")
                && !part.ends_with('.')
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        })
}

fn overlap(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

// 拒絕 .git 指標、共用的連結目錄與隱含跳脫。工作目錄可由派工流程稍後建立。
pub(crate) fn check_directory_chain(path: &Path, allow_missing: bool) -> io::Result<()> {
    for parent in path.ancestors() {
        if parent.as_os_str().is_empty() {
            break;
        }
        check_directory(parent, allow_missing)?;
    }
    Ok(())
}

fn check_directory(path: &Path, allow_missing: bool) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(info) if info.is_dir() && !info.file_type().is_symlink() => Ok(()),
        Ok(_) => Err(invalid_config("repo 或工作目錄經過連結或非目錄")),
        Err(error) if allow_missing && error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

// 尚未種入或啟動時，只有部分上層目錄存在。先解析連結，再依登記規則忽略大小寫。
fn resolved_repo_path(path: &Path) -> io::Result<PathBuf> {
    let resolved = crate::worktree::canonicalize_allow_missing(&std::path::absolute(path)?)?;
    #[cfg(windows)]
    let resolved = PathBuf::from(strip_verbatim_prefix(&resolved.to_string_lossy()));
    Ok(PathBuf::from(resolved.to_string_lossy().to_lowercase()))
}

impl DaemonConfig {
    // 與 seed-repo.py 同步。清單裡任何一筆 checkout 都不得占用全域可寫資料。
    fn managed_paths(&self) -> io::Result<BTreeSet<PathBuf>> {
        let paths = &self.paths;
        let mut roots = vec![
            &paths.state_dir,
            &paths.state_db,
            &paths.runtime_root,
            &paths.worktree_root,
            &paths.isolation_root,
            &paths.job_home_root,
            &paths.skill_mount_root,
            &paths.skill_cache_root,
            &paths.release_root,
            &paths.credential_cache_dir,
            &paths.candidate_test_root,
            &paths.job_tmp_root,
            &paths.attempt_objects_root,
            &paths.release_probe_root,
            &paths.import_quarantine_root,
        ];
        // 受管部署會建立憑證來源目錄。舊 Local 設定可直接讀取 home，不能保留整個 home。
        if self.seeds_builtin_release()
            || paths.credential_source_dir != paths.credential_source_home
        {
            roots.push(&paths.credential_source_dir);
        }
        #[cfg(unix)]
        {
            roots.push(&paths.monitor_endpoint);
            if let Some(consumer) = &self.monitor_consumer {
                roots.push(&consumer.endpoint);
            }
        }
        let mut reserved = BTreeSet::new();
        for root in roots {
            if root.trim().is_empty() {
                return Err(invalid_config("受管路徑不得為空"));
            }
            reserved.insert(PathBuf::from(root.to_lowercase()));
            reserved.insert(resolved_repo_path(Path::new(root))?);
        }
        Ok(reserved)
    }

    fn validate_repos(&self) -> io::Result<()> {
        if self.repos.is_empty() {
            if self.repo_dir.trim().is_empty() {
                return Err(invalid_config("repo_dir must not be empty"));
            }
            return Ok(());
        }
        if !self.repo_dir.is_empty() || !self.repo_id.is_empty() || self.forge.is_some() {
            return Err(invalid_config(
                "repos 不可與頂層 repo_id、repo_dir 或 forge 混用",
            ));
        }
        let reserved = self.managed_paths()?;
        let mut seen: Vec<(PathBuf, PathBuf)> = Vec::new();
        for repo in &self.repos {
            let id = repo.repo_id.to_ascii_lowercase();
            let dir = Path::new(&repo.repo_dir);
            if !valid_repo_id(&id)
                || !dir.is_absolute()
                || repo.repo_dir.contains(['\0', '\n', '\r'])
                || repo.repo_dir.starts_with("//")
                || dir.parent().is_none()
                || dir
                    .components()
                    .any(|c| c == std::path::Component::ParentDir)
                || repo
                    .target_branch
                    .as_deref()
                    .is_some_and(|branch| branch.trim().is_empty())
            {
                return Err(invalid_config(
                    "repos 的 repo_id、repo_dir 或 target_branch 無效",
                ));
            }
            // 讀不到的 checkout 由 scoped_repo 單獨拒絕，不能中斷其他 repo。
            let resolved = resolved_repo_path(dir).ok();
            let id = PathBuf::from(id);
            let dir = PathBuf::from(repo.repo_dir.to_lowercase());
            if reserved.iter().any(|root| {
                overlap(&dir, root) || resolved.as_ref().is_some_and(|path| overlap(path, root))
            }) {
                return Err(invalid_setting(
                    "repos.repo_dir",
                    format!("repo={} 的目錄不得與受管路徑重疊", repo.repo_id),
                ));
            }
            if seen
                .iter()
                .any(|(other_id, other_dir)| overlap(&id, other_id) || overlap(&dir, other_dir))
            {
                return Err(invalid_config("repos 的識別或目錄重複或互相包含"));
            }
            seen.push((id, dir));
        }
        Ok(())
    }

    /// 先以登記清單查找，再建立該 repo 的執行設定。舊版直接借用原設定。
    pub fn for_repo(&self, repo_id: &str) -> io::Result<std::borrow::Cow<'_, Self>> {
        if self.repos.is_empty() {
            if !self.repo_id.is_empty() && self.repo_id != repo_id {
                return Err(invalid_config("未登記的 repo"));
            }
            return Ok(std::borrow::Cow::Borrowed(self));
        }
        let repo = self
            .repos
            .iter()
            .find(|entry| entry.repo_id == repo_id)
            .ok_or_else(|| invalid_config("未登記的 repo"))?;
        self.scoped_repo(repo, false).map(std::borrow::Cow::Owned)
    }

    /// 種入前可尚無 checkout，已存在的每層目錄仍須與啟動時通過相同檢查。
    pub(crate) fn scoped_repo(
        &self,
        repo: &RepoRegistrationRecord,
        allow_missing: bool,
    ) -> io::Result<Self> {
        Self::check_git_dir(&Path::new(&repo.repo_dir).join(".git"), allow_missing)?;
        let mut scoped = self.clone();
        scoped.repos.clear();
        scoped.repo_id.clone_from(&repo.repo_id);
        scoped.repo_dir.clone_from(&repo.repo_dir);
        scoped.forge.clone_from(&repo.forge);
        for path in [
            &mut scoped.paths.worktree_root,
            &mut scoped.paths.isolation_root,
        ] {
            let target = Path::new(path).join(REPO_SUBDIR).join(&repo.repo_id);
            check_directory_chain(&target, true)?;
            *path = target.to_string_lossy().into_owned();
        }
        Ok(scoped)
    }

    pub(crate) fn check_git_dir(git: &Path, allow_missing: bool) -> io::Result<()> {
        check_directory_chain(&git.join("objects"), allow_missing)?;
        // Git 依需要建立這些目錄。按父子順序各檢查一次，避免 ref、reflog 或 worktree 寫到別處。
        for relative in [
            "objects/info",
            "objects/pack",
            "worktrees",
            "refs",
            "refs/heads",
            "refs/heads/thala",
            "refs/thala",
            "refs/thala/candidates",
            "refs/thala/ship",
            "logs",
            "logs/refs",
            "logs/refs/heads",
            "logs/refs/heads/thala",
            "logs/refs/thala",
            "logs/refs/thala/candidates",
            "logs/refs/thala/ship",
        ] {
            check_directory(&git.join(relative), true)?;
        }
        for relative in ["commondir", "objects/info/alternates"] {
            match std::fs::symlink_metadata(git.join(relative)) {
                Ok(_) => return Err(invalid_config("多 repo 需要各自獨立的 Git 物件庫")),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// 舊版沒有 repo_id 的設定維持既有行為。清單模式一律核對完整識別。
    pub fn accepts_target(&self, repo_id: &str, branch: &str) -> bool {
        if self.repos.is_empty() {
            self.repo_id.is_empty() || repo_id == self.repo_id
        } else {
            self.repos.iter().any(|repo| {
                repo.repo_id == repo_id
                    && repo
                        .target_branch
                        .as_deref()
                        .map_or(true, |target| target == branch)
            })
        }
    }
}

/// 舊版 claim 識別不能以點開頭，因此清單目錄不會與舊 claim 撞名。
pub(crate) const REPO_SUBDIR: &str = ".repos";

/// 清單執行入口只支援同 UID 直接部署，容器仍走原單 repo 的 UID 隔離。
pub fn load_runtime_config(path: impl AsRef<Path>) -> io::Result<DaemonConfig> {
    let config = load_config(path)?;
    if !config.repos.is_empty()
        && (config.deployment != DeploymentKind::Local || !config.same_uid_execution_enabled)
    {
        return Err(invalid_config("多 repo 僅支援同 UID 直接部署"));
    }
    Ok(config)
}

/// Fully injected daemon settings. Environment discovery belongs to bin main.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DaemonConfig {
    pub paths: RuntimePaths,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repo_dir: String,
    #[serde(
        default,
        deserialize_with = "registered_repos",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub repos: Vec<RepoRegistrationRecord>,
    pub harness_tables: Vec<HarnessCommandTable>,
    /// Resolved absolute harness executable paths selected by bin main.
    #[serde(default)]
    pub harness_executables: BTreeMap<HarnessKind, String>,
    pub persona_uids: BTreeMap<Persona, (u32, u32)>,
    pub core_uid: Option<(u32, u32)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitor_consumer: Option<MonitorConsumerRecord>,
    pub same_uid_execution_enabled: bool,
    pub discovery_concurrency: u32,
    pub launch_quota_max_age_secs: u64,
    pub job_timeout_secs: BTreeMap<Persona, u64>,
    pub gate_timeout_secs: u64,
    /// 每個租用 UID 的 job 行程與執行緒上限；未設定時不變。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_task_limit: Option<u64>,
    pub straggler_grace_secs: u64,
    pub kill_grace_secs: u64,
    pub retention_secs: u64,
    pub tick_interval_ms: u64,
    pub worktree_capacity: u32,
    pub job_git_identity: (String, String),
    pub powershell_bin: String,
    pub inherited_env: BTreeMap<String, String>,
    /// 行程啟動時注入的執行目錄，不寫入設定檔。
    #[serde(skip)]
    pub run_dir: Option<std::ffi::OsString>,
    /// 執行中程序持有的設定版本，不接受從 JSON 注入。
    #[serde(skip)]
    pub repo_reload: Option<crate::repo_reload::RepoReloadRecord>,
    pub toolchain_executables: BTreeMap<String, String>,
    // M4 additive（§4.11 的 DaemonConfig additive 清單）。每個欄位都有 serde 預設值，
    // 既有設定檔不需修改即可載入（`deny_unknown_fields` 下仍須逐欄宣告）。
    #[serde(default)]
    pub deployment: DeploymentKind,
    /// 正式直接部署（Local）明確要求種入 builtin release；預設 false，缺欄位時行為照舊。
    /// 為 false 時不序列化，既有設定檔與 golden 輸出不變。
    #[serde(default, skip_serializing_if = "is_false")]
    pub managed_release: bool,
    #[serde(default)]
    pub repo_id: String,
    #[serde(default = "default_discovery_interval_secs")]
    pub discovery_interval_secs: u64,
    #[serde(default = "default_skill_scan_interval_secs")]
    pub skill_scan_interval_secs: u64,
    #[serde(default = "default_credential_poll_secs")]
    pub credential_poll_secs: u64,
    #[serde(default)]
    pub discovery_uid: Option<(u32, u32)>,
    #[serde(default)]
    pub forge_uid: Option<(u32, u32)>,
    /// 判斷服務（judgment）UID／GID；缺欄位的處理見 [`resolve_judgment_uids`]。
    #[serde(default)]
    pub judgment_uid: Option<(u32, u32)>,
    /// 判斷代理（judgment-proxy）UID／GID；缺欄位的處理見 [`resolve_judgment_uids`]。
    #[serde(default)]
    pub judgment_proxy_uid: Option<(u32, u32)>,
    #[serde(default)]
    pub api_budget_limits: BTreeMap<String, Units>,
    #[serde(default)]
    pub docker_api_reachable_ack: bool,
    #[serde(default = "default_docker_probe_secs")]
    pub docker_probe_secs: u64,
    #[serde(default = "default_release_probe_uid")]
    pub release_probe_uid: Option<(u32, u32)>,
    #[serde(default = "default_release_probe_timeout_secs")]
    pub release_probe_timeout_secs: u64,
    #[serde(default = "default_storage_probe_secs")]
    pub storage_probe_secs: u64,
    #[serde(default = "default_quota_reservation_pct")]
    pub quota_reservation_pct: BTreeMap<Persona, u8>,
    #[serde(default = "default_weekly_quota_ttl_secs")]
    pub weekly_quota_ttl_secs: u64,
    #[serde(default)]
    pub forge: Option<ForgeAccessRecord>,
    #[serde(default)]
    pub disk: DiskWatermarkRecord,
    #[serde(default = "default_release_health_secs")]
    pub release_health_secs: u64,
    #[serde(default = "default_backup_keep")]
    pub backup_keep: u32,
    #[serde(default = "default_log_file_max_bytes")]
    pub log_file_max_bytes: u64,
    #[serde(default = "default_object_import_timeout_secs")]
    pub object_import_timeout_secs: u64,
    #[serde(default)]
    pub uid_pools: BTreeMap<UidPoolKind, Vec<(u32, u32)>>,
    #[serde(default)]
    pub api_profiles: Vec<ApiProfileRecord>,
    /// M5（§9.3 第 2 點）：試跑 harness 的外連主機名白名單；launch 時解析成 IP 並記錄。
    #[serde(default)]
    pub egress_allowlist: BTreeMap<HarnessKind, Vec<String>>,
    /// M5（§9.3 第 3 點）：容器內 `/proc/net` 取樣器開關；關閉時判定端得 `NoSamples`。
    #[serde(default)]
    pub egress_sampling: bool,
    // M5 additive（§4.12）。缺欄＝None；壞值 fail-closed：全維 0（禁止派工），daemon 仍可啟動（見 `tolerant_concurrency_limits`）。
    #[serde(default, deserialize_with = "tolerant_concurrency_limits")]
    pub concurrency_limits: Option<ConcurrencyLimitRecord>,
    // M5 first-review quality（§10.4）：build_prompt 的 quality 指示版本。Stage 不變，
    // 此值只寫進 review_quality.prompt_revision，不改 stage_contract_digest（F-RQ3）。
    #[serde(default = "default_quality_prompt_revision")]
    pub quality_prompt_revision: String,
    // M5 capability tier（§4.12、§10.1）。缺欄＝None／Disabled，既有設定檔與 Local 部署不變；
    // 容器預設值由 docker/generate-default-config.py 寫入（WP12-10）。
    #[serde(default)]
    pub capability_tiers: Option<CapabilityTierSetRecord>,
    /// 可選的調度策略；缺少時維持既有行為。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduling_policy: Option<SchedulingPolicyRecord>,
    #[serde(default)]
    pub reviewer_tier_rule: ReviewerTierRuleKind,
    /// M5 judgment shadow 開關；容器預設值由預設設定產生器提供。
    #[serde(default)]
    pub shadow_recording: bool,
    /// M5：保留 provider 設定列原始 JSON，由 provider table 逐列解析。
    #[serde(default)]
    pub judgment_providers: Vec<serde_json::Value>,
    /// M5：shadow 決策點至 provider id 的路由。
    #[serde(default)]
    pub shadow_routes: BTreeMap<JudgmentPoint, String>,
    #[serde(default = "default_shadow_poll_secs")]
    pub shadow_poll_secs: u64,
    #[serde(default = "default_shadow_result_deadline_secs")]
    pub shadow_result_deadline_secs: u64,
    #[serde(default = "default_judgment_proxy_port")]
    pub judgment_proxy_port: u16,
    #[serde(default = "default_shadow_queue_capacity")]
    pub shadow_queue_capacity: u32,
    /// M5 owner 裁決 6：價格表路徑由執行環境注入；缺省時不提供價格表。
    #[serde(default)]
    pub price_table_path: Option<PathBuf>,
    /// Owner commit author emails allowed to validate batched M5 signoffs.
    #[serde(default)]
    pub owner_git_identities: Vec<String>,
    // §11.2：無量測凍結時，approve 子 claim 補 allowance 的上限；Local 預設不補。
    #[serde(default)]
    pub child_allowance_cap: Option<thala_domain::child_claim::ChildClaimAllowanceRecord>,
}

/// §10.1 第 3 點：tier 表的結構驗證。revision 與每列 evidence_revision 去空白後非空、
/// entries 非空、agent_model 不得重複；不合格即拒絕整份設定（daemon 不啟動）。
fn validate_capability_tiers(tiers: &CapabilityTierSetRecord) -> io::Result<()> {
    if tiers.revision.trim().is_empty() {
        return Err(invalid_config(
            "capability_tiers.revision must not be empty",
        ));
    }
    if tiers.entries.is_empty() {
        return Err(invalid_config("capability_tiers.entries must not be empty"));
    }
    let mut seen = BTreeSet::new();
    for entry in &tiers.entries {
        let model = &entry.agent_model;
        if entry.evidence_revision.trim().is_empty() {
            return Err(invalid_setting(
                "capability_tiers.evidence_revision",
                format!(
                    "capability_tiers evidence_revision for {}:{} must not be empty",
                    model.harness, model.model
                ),
            ));
        }
        if !seen.insert(model) {
            return Err(invalid_setting(
                "capability_tiers.agent_model",
                format!(
                    "capability_tiers duplicate agent_model {}:{}",
                    model.harness, model.model
                ),
            ));
        }
    }
    Ok(())
}

/// §4.12：解析 `concurrency_limits`。型別不合、未知欄位、非物件，或任一上限為 0（與 `validate()` 對
/// 並行欄位的 positive 規則一致）皆為壞值，回 Err；`null` 等同未設定。
fn parse_concurrency_limits(
    raw: &serde_json::Value,
) -> Result<Option<ConcurrencyLimitRecord>, String> {
    if raw.is_null() {
        return Ok(None);
    }
    let record: ConcurrencyLimitRecord =
        serde_json::from_value(raw.clone()).map_err(|error| error.to_string())?;
    let zero_limit = record.global == 0
        || record.default_per_subscription == 0
        || record.per_subscription.values().any(|limit| *limit == 0)
        || record.per_provider.values().any(|limit| *limit == 0);
    if zero_limit {
        return Err("concurrency_limits 的上限必須為正整數".into());
    }
    Ok(Some(record))
}

/// 壞值的 fail-closed 替代：全維 0，`effective_concurrency_limit` 因此回 0、不派工。不得退回 None，
/// 否則授權上限會被整份放寬（例如設定 global 3 卻因 per_provider 壞值被丟棄，授權 9 即生效）。
fn fail_closed_concurrency_limits() -> ConcurrencyLimitRecord {
    ConcurrencyLimitRecord {
        global: 0,
        default_per_subscription: 0,
        per_subscription: BTreeMap::new(),
        per_provider: BTreeMap::new(),
    }
}

fn tolerant_concurrency_limits<'de, D>(
    deserializer: D,
) -> Result<Option<ConcurrencyLimitRecord>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = serde_json::Value::deserialize(deserializer)?;
    match parse_concurrency_limits(&raw) {
        Ok(limits) => Ok(limits),
        Err(_) => Ok(Some(fail_closed_concurrency_limits())),
    }
}

fn default_discovery_interval_secs() -> u64 {
    600
}
fn default_skill_scan_interval_secs() -> u64 {
    60
}
fn default_credential_poll_secs() -> u64 {
    30
}
fn default_docker_probe_secs() -> u64 {
    300
}
/// 容器 image 內的判斷服務帳號（`docker/uids.env`；單元測試核對產生器輸出）。
pub const CONTAINER_JUDGMENT_UID: (u32, u32) = (23_013, 23_013);
const CONTAINER_JUDGMENT_PROXY_UID: (u32, u32) = (23_014, 23_014);

/// 判斷服務與代理實際使用的帳號。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JudgmentUidRecord {
    pub judgment: (u32, u32),
    pub proxy: (u32, u32),
}

/// 判斷服務 UID 的決定規則（設計 A3-1 ①）：設定值優先；缺欄位時 Container 採容器值，
/// Local 以 root 執行（需要降權）明確失敗，Local 非 root 沿用本程序 UID／GID。
pub fn resolve_judgment_uids(
    deployment: DeploymentKind,
    is_root: bool,
    judgment_uid: Option<(u32, u32)>,
    judgment_proxy_uid: Option<(u32, u32)>,
    process_uid: (u32, u32),
) -> Result<JudgmentUidRecord, String> {
    let pick = |value: Option<(u32, u32)>, container: (u32, u32), name: &str| match value {
        Some(value) => Ok(value),
        None => match deployment {
            DeploymentKind::Container => Ok(container),
            DeploymentKind::Local if is_root => {
                Err(format!("Local 部署以 root 執行時設定缺少 {name}"))
            }
            DeploymentKind::Local => Ok(process_uid),
        },
    };
    Ok(JudgmentUidRecord {
        judgment: pick(judgment_uid, CONTAINER_JUDGMENT_UID, "judgment_uid")?,
        proxy: pick(
            judgment_proxy_uid,
            CONTAINER_JUDGMENT_PROXY_UID,
            "judgment_proxy_uid",
        )?,
    })
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl DaemonConfig {
    /// 是否在初始化時種入 builtin release 並寫入 release 紀錄（唯一判定處）：
    /// Container 恆為真；Local 只在 `managed_release` 為真時。
    pub fn seeds_builtin_release(&self) -> bool {
        match self.deployment {
            DeploymentKind::Container => true,
            DeploymentKind::Local => self.managed_release,
        }
    }

    /// 以目前程序身分決定判斷服務 UID（見 [`resolve_judgment_uids`]）。
    pub fn judgment_uids(&self) -> Result<JudgmentUidRecord, String> {
        #[cfg(unix)]
        let (root, process) = (
            crate::platform::unix::is_root(),
            crate::platform::unix::current_uid_gid(),
        );
        #[cfg(not(unix))]
        let (root, process) = (false, (0, 0));
        resolve_judgment_uids(
            self.deployment,
            root,
            self.judgment_uid,
            self.judgment_proxy_uid,
            process,
        )
    }

    /// 判斷服務 UID／GID（只取設定明列值，Container 缺欄位補容器值；不含本程序 UID）。
    pub fn configured_judgment_uid(&self) -> Option<(u32, u32)> {
        self.judgment_uid
            .or((self.deployment == DeploymentKind::Container).then_some(CONTAINER_JUDGMENT_UID))
    }

    /// 外連判定用的判斷服務 UID；未設定時用不可能存在的 UID，避免誤對到 root。
    pub fn egress_judgment_uid(&self) -> u32 {
        self.configured_judgment_uid()
            .map_or(u32::MAX, |(uid, _)| uid)
    }

    /// 判斷代理 UID／GID（規則同 [`Self::configured_judgment_uid`]）。
    pub fn configured_judgment_proxy_uid(&self) -> Option<(u32, u32)> {
        self.judgment_proxy_uid
            .or((self.deployment == DeploymentKind::Container)
                .then_some(CONTAINER_JUDGMENT_PROXY_UID))
    }

    /// 外連歸因用的服務 UID 集合：discovery、forge、release-probe、judgment、judgment-proxy 的設定值。
    pub fn service_uid_set(&self) -> std::collections::BTreeSet<u32> {
        [
            self.discovery_uid,
            self.forge_uid,
            self.release_probe_uid,
            self.configured_judgment_uid(),
            self.configured_judgment_proxy_uid(),
        ]
        .into_iter()
        .flatten()
        .map(|(uid, _)| uid)
        .collect()
    }
}

/// 容器預設的服務 UID 集合（無設定檔可讀的離線報告路徑使用）。
pub fn container_default_service_uids() -> std::collections::BTreeSet<u32> {
    [
        23_010,
        23_011,
        23_012,
        CONTAINER_JUDGMENT_UID.0,
        CONTAINER_JUDGMENT_PROXY_UID.0,
    ]
    .into_iter()
    .collect()
}

fn default_release_probe_uid() -> Option<(u32, u32)> {
    Some((23012, 23012))
}
fn default_release_probe_timeout_secs() -> u64 {
    10
}
fn default_storage_probe_secs() -> u64 {
    30
}
fn default_quota_reservation_pct() -> BTreeMap<Persona, u8> {
    BTreeMap::from([
        (Persona::Planner, 2),
        (Persona::Builder, 5),
        (Persona::Reviewer, 3),
    ])
}
fn default_weekly_quota_ttl_secs() -> u64 {
    21_600
}
fn default_quality_prompt_revision() -> String {
    "m5-quality-1".to_owned()
}
fn default_release_health_secs() -> u64 {
    120
}
fn default_backup_keep() -> u32 {
    3
}
fn default_log_file_max_bytes() -> u64 {
    50 * 1024 * 1024
}
fn default_object_import_timeout_secs() -> u64 {
    120
}
fn default_shadow_poll_secs() -> u64 {
    30
}
fn default_shadow_result_deadline_secs() -> u64 {
    21_600
}
fn default_judgment_proxy_port() -> u16 {
    39_443
}
fn default_shadow_queue_capacity() -> u32 {
    1024
}

impl RuntimePaths {
    pub fn validate(&self) -> io::Result<()> {
        let paths = [
            ("state_dir", &self.state_dir),
            ("state_db", &self.state_db),
            ("runtime_root", &self.runtime_root),
            ("worktree_root", &self.worktree_root),
            ("isolation_root", &self.isolation_root),
            ("job_home_root", &self.job_home_root),
            ("skill_mount_root", &self.skill_mount_root),
            ("skills_root", &self.skills_root),
            ("skill_cache_root", &self.skill_cache_root),
            ("credential_source_home", &self.credential_source_home),
            ("monitor_endpoint", &self.monitor_endpoint),
            ("program_root", &self.program_root),
        ];
        for (name, value) in paths {
            if value.trim().is_empty() {
                return Err(invalid_config(format!("paths.{name} must not be empty")));
            }
        }
        Ok(())
    }
}

impl DaemonConfig {
    /// 受管的同 UID 直接部署：隔離差異由 owner 接受，gate 證據與容器部署同樣採信（owner 2026-12-23 Q53）。
    /// 其他同 UID 模式（未受管 Local、開發與測試）不在此列。claim 的 opt-in 在派工與 launch 時判定，不在收取時重查。
    pub fn is_managed_same_uid(&self, isolation: thala_domain::job::JobIsolation) -> bool {
        self.deployment == DeploymentKind::Local
            && self.seeds_builtin_release()
            && isolation == thala_domain::job::JobIsolation::SameUidOptIn
    }

    /// 標示受管 Local 同 UID 模式由 owner 接受的隔離差異。
    pub fn same_uid_doctor_entry(
        &self,
        isolation: Option<thala_domain::job::JobIsolation>,
    ) -> Option<thala_domain::projection::DoctorEntry> {
        isolation
            .is_some_and(|isolation| self.is_managed_same_uid(isolation))
            .then(|| thala_domain::projection::DoctorEntry {
            kind: thala_domain::projection::DoctorKind::UidSeparationUnavailable,
            claim: None,
            job: None,
            detail: "accepted: 直接部署，隔離模式＝同 UID；owner 已接受的同 UID 隔離差異：daemon、Core、agent job 與 consumer 使用同一帳號，job 可讀取該帳號的憑證並修改正式狀態，包含 gate 結果；ship_required gate 的證據仍採信（Q53）；consumer 在 OS 層可直接讀 DB，唯讀由 consumer 入口保證（Q30 Q-D）；A-R4（必要三項除外）、A-R9、A-R10、A-R12 的隔離不適用（A-R2）；系統層 harness 政策檔改用逐 job 使用者層設定；必要三項另行處置，Docker API 見 DockerApiReachable 項。".into(),
        })
    }

    /// 壞的並行上限沿用設定類 doctor 項，提醒修正設定並重啟 daemon。
    pub fn concurrency_limits_doctor_entry(&self) -> Option<thala_domain::projection::DoctorEntry> {
        // 解析失敗已正規化為 global=0；缺欄與 null 則仍為 None。
        self.concurrency_limits
            .as_ref()
            .filter(|limits| limits.global == 0)
            .map(|_| thala_domain::projection::DoctorEntry {
                kind: thala_domain::projection::DoctorKind::HarnessConfigWriteFailed,
                claim: None,
                job: None,
                detail: "concurrency_limits 設定無效；實際並行上限為 0，停止派工；修正設定後請重啟 daemon。".into(),
            })
    }

    pub fn validate(&self) -> io::Result<()> {
        self.paths.validate()?;
        if let Some(consumer) = &self.monitor_consumer {
            self.validate_monitor_consumer(consumer)?;
        }
        if self.job_task_limit == Some(0) {
            return Err(invalid_config("job_task_limit must be positive"));
        }
        self.validate_repos()?;
        for (harness, executable) in &self.harness_executables {
            if !Path::new(executable).is_absolute() {
                return Err(invalid_config(format!(
                    "{harness:?} harness executable must have an absolute path"
                )));
            }
        }
        if self.discovery_concurrency == 0 || self.worktree_capacity == 0 {
            return Err(invalid_config(
                "discovery_concurrency and worktree_capacity must be positive",
            ));
        }
        for (name, path) in &self.toolchain_executables {
            if name.trim().is_empty() || !Path::new(path).is_absolute() {
                return Err(invalid_setting(
                    "toolchain_executables",
                    format!("toolchain executable {name:?} must have an absolute path"),
                ));
            }
        }
        #[cfg(windows)]
        self.validate_windows_toolchain_paths(&[])?;
        if let Some(reason) = api_profiles_config_error(&self.api_profiles) {
            return Err(invalid_config(reason));
        }
        if let Some(policy) = &self.scheduling_policy {
            policy
                .validate()
                .map_err(|error| invalid_setting("scheduling_policy", error.to_string()))?;
        }
        if let Some(tiers) = &self.capability_tiers {
            validate_capability_tiers(tiers)?;
        }
        Ok(())
    }

    #[cfg(unix)]
    fn validate_monitor_consumer(&self, consumer: &MonitorConsumerRecord) -> io::Result<()> {
        use std::path::Component;
        let endpoint = Path::new(&consumer.endpoint);
        if !endpoint.is_absolute() || endpoint.components().any(|c| c == Component::ParentDir) {
            return Err(invalid_config(
                "monitor_consumer.endpoint must be an absolute path without parent components",
            ));
        }
        let normalize = |path: &Path| {
            let mut result = PathBuf::new();
            for component in path.components() {
                match component {
                    Component::ParentDir => {
                        result.pop();
                    }
                    other => result.push(other.as_os_str()),
                }
            }
            result
        };
        let state = Path::new(&self.paths.state_dir);
        let main = Path::new(&self.paths.monitor_endpoint);
        if !state.is_absolute() || !main.is_absolute() {
            return Err(invalid_config(
                "monitor consumer requires absolute state directory and monitor endpoint paths",
            ));
        }
        let state = normalize(state);
        let main = normalize(main);
        if normalize(endpoint) == main || normalize(endpoint).starts_with(state) {
            return Err(invalid_config(
                "monitor_consumer.endpoint conflicts with monitor endpoint or state directory",
            ));
        }
        if consumer.gid == 0 || self.core_uid.is_some_and(|(_, gid)| gid == consumer.gid) {
            return Err(invalid_config(
                "monitor_consumer.gid must differ from root and core gid",
            ));
        }
        Ok(())
    }

    #[cfg(not(unix))]
    fn validate_monitor_consumer(&self, _consumer: &MonitorConsumerRecord) -> io::Result<()> {
        Err(invalid_config("monitor_consumer is only supported on unix"))
    }

    pub(crate) fn validate_for_launch(&self, launch: &LaunchRecord) -> io::Result<()> {
        self.validate()?;
        #[cfg(windows)]
        {
            let mut forbidden = vec![launch.job_home.as_str(), launch.skill_mount.as_str()];
            if let Some(worktree) = launch.worktree_path.as_deref() {
                forbidden.push(worktree);
            }
            self.validate_windows_toolchain_paths(&forbidden)?;
        }
        #[cfg(not(windows))]
        let _ = launch;
        Ok(())
    }

    #[cfg(windows)]
    fn validate_windows_toolchain_paths(&self, extra_forbidden: &[&str]) -> io::Result<()> {
        let mut forbidden = vec![
            self.paths.job_home_root.as_str(),
            self.paths.worktree_root.as_str(),
            self.paths.skill_mount_root.as_str(),
            self.paths.skills_root.as_str(),
        ];
        forbidden.extend(extra_forbidden.iter().copied());
        let forbidden = forbidden
            .into_iter()
            .map(|path| canonicalize_for_comparison(Path::new(path)))
            .collect::<io::Result<Vec<_>>>()?;

        for (name, executable) in &self.toolchain_executables {
            let executable = canonicalize_for_comparison(Path::new(executable))?;
            let directory = executable.parent().ok_or_else(|| {
                invalid_setting(
                    "toolchain_executables",
                    format!("toolchain executable {name:?} has no parent directory"),
                )
            })?;
            if has_cargo_bin_component(directory)
                || forbidden
                    .iter()
                    .any(|root| windows_path_is_within(directory, root))
            {
                return Err(invalid_setting("toolchain_executables", format!(
                    "toolchain executable {name:?} resolves inside a forbidden job, worktree, skill, or .cargo\\bin directory"
                )));
            }
        }
        Ok(())
    }
}

/// Resolve command-table executable overrides without reading process state.
/// Bin main passes its environment; test fixtures pass their temporary values.
pub fn resolve_harness_executables(
    harness_tables: &[HarnessCommandTable],
    environment: &BTreeMap<String, String>,
) -> io::Result<BTreeMap<HarnessKind, String>> {
    let path = environment
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("PATH"))
        .map(|(_, value)| value.as_str())
        .unwrap_or_default();
    let path_ext = environment
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("PATHEXT"))
        .map(|(_, value)| value.as_str())
        .unwrap_or(".COM;.EXE;.BAT;.CMD");
    let mut executables = BTreeMap::new();
    let mut configured = std::collections::BTreeSet::new();
    for table in harness_tables {
        if !configured.insert(table.harness) {
            return Err(invalid_config(format!(
                "duplicate executable configuration for {:?}",
                table.harness
            )));
        }
        let default = match table.harness {
            HarnessKind::Codex => "codex",
            HarnessKind::Claude => "claude",
            HarnessKind::Agy => "agy",
            HarnessKind::Pi => "pi",
            HarnessKind::Copilot => "copilot",
        };
        let requested = environment
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(&table.executable_env))
            .map(|(_, value)| value.as_str())
            .filter(|value| !value.trim().is_empty())
            .unwrap_or(default);
        let resolved = match resolve_executable(requested, path, path_ext) {
            Ok(resolved) => resolved,
            // FM-09 / m4-wp14b-rulings (b): discovery interprets a missing
            // entry as cli_present=false. Other harnesses and local gates keep
            // running; malformed paths and other I/O errors still refuse startup.
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        executables.insert(table.harness, resolved.to_string_lossy().into_owned());
    }
    Ok(executables)
}

pub(crate) fn canonical_paths_match(left: &Path, right: &Path) -> bool {
    #[cfg(windows)]
    {
        let (Ok(left), Ok(right)) = (
            canonical_windows_path_for_display(left),
            canonical_windows_path_for_display(right),
        ) else {
            return false;
        };
        left.to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        matches!((left.canonicalize(), right.canonicalize()), (Ok(left), Ok(right)) if left == right)
    }
}

fn resolve_executable(requested: &str, path: &str, path_ext: &str) -> io::Result<PathBuf> {
    let requested_path = Path::new(requested);
    if requested_path.is_absolute() {
        return canonical_executable(requested_path);
    }
    if requested_path.components().count() != 1 {
        return Err(invalid_config(format!(
            "harness executable must be absolute or a PATH command: {requested:?}"
        )));
    }

    #[cfg(windows)]
    let suffixes = {
        let extension = requested_path.extension().and_then(|value| value.to_str());
        if extension.is_some() {
            vec![String::new()]
        } else {
            path_ext
                .split(';')
                .filter(|suffix| !suffix.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        }
    };
    #[cfg(not(windows))]
    let suffixes = {
        let _ = path_ext;
        vec![String::new()]
    };

    for directory in std::env::split_paths(std::ffi::OsStr::new(path)) {
        for suffix in &suffixes {
            let candidate = directory.join(format!("{requested}{suffix}"));
            if candidate.is_file() {
                return canonical_executable(&candidate);
            }
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("harness executable was not found on PATH: {requested}"),
    ))
}

fn canonical_executable(path: &Path) -> io::Result<PathBuf> {
    let canonical = path.canonicalize()?;
    if !canonical.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("harness executable is not a file: {}", path.display()),
        ));
    }
    // On Windows, store the display form: `canonicalize` returns `\\?\` paths, which differ
    // textually from launch records and Cargo output (see canonical_windows_path_for_display).
    #[cfg(windows)]
    let canonical = PathBuf::from(strip_verbatim_prefix(&canonical.to_string_lossy()));
    Ok(canonical)
}

/// Load a JSON configuration without expanding or reading environment variables.
pub fn load_config(path: impl AsRef<Path>) -> io::Result<DaemonConfig> {
    let mut config: DaemonConfig =
        serde_json::from_reader(io::BufReader::new(File::open(path)?))
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if config.deployment == DeploymentKind::Local {
        if config.paths.credential_source_dir == default_credential_source_dir() {
            config.paths.credential_source_dir = config.paths.credential_source_home.clone();
        }
        if config.paths.credential_cache_dir == default_credential_cache_dir() {
            config.paths.credential_cache_dir = Path::new(&config.paths.state_dir)
                .join("cred-cache")
                .to_string_lossy()
                .into_owned();
        }
        if config.paths.job_tmp_root == default_job_tmp_root() {
            config.paths.job_tmp_root = Path::new(&config.paths.state_dir)
                .join("tmp")
                .to_string_lossy()
                .into_owned();
        }
    }
    config.validate()?;
    Ok(config)
}

/// Build the conventional paths from an explicitly supplied home and data root.
pub fn runtime_paths_from(home: &Path, data_root: &Path) -> RuntimePaths {
    let path = |name: &str| data_root.join(name).to_string_lossy().into_owned();
    RuntimePaths {
        state_dir: path("state"),
        state_db: data_root
            .join("state/state.sqlite")
            .to_string_lossy()
            .into_owned(),
        runtime_root: path("runtime"),
        worktree_root: path("worktrees"),
        isolation_root: path("isolation"),
        job_home_root: path("job-homes"),
        skill_mount_root: path("skill-mounts"),
        skills_root: home.join(".agents/skills").to_string_lossy().into_owned(),
        skill_cache_root: path("skill-cache"),
        credential_source_home: home.to_string_lossy().into_owned(),
        monitor_endpoint: data_root
            .join("state/monitor.sock")
            .to_string_lossy()
            .into_owned(),
        release_root: default_release_root(),
        credential_source_dir: default_credential_source_dir(),
        credential_cache_dir: default_credential_cache_dir(),
        candidate_test_root: default_candidate_test_root(),
        job_tmp_root: default_job_tmp_root(),
        attempt_objects_root: default_attempt_objects_root(),
        release_probe_root: default_release_probe_root(),
        import_quarantine_root: default_import_quarantine_root(),
        program_root: default_program_root(),
    }
}

fn invalid_config(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// 保留內部驗證的詳細錯誤。包含設定值的訊息，CLI 只顯示欄位。
#[derive(Debug, thiserror::Error)]
#[error("{detail}")]
pub(crate) struct InvalidSetting {
    pub(crate) field: &'static str,
    detail: String,
}

fn invalid_setting(field: &'static str, detail: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, InvalidSetting { field, detail })
}

#[cfg(windows)]
fn canonicalize_for_comparison(path: &Path) -> io::Result<std::path::PathBuf> {
    use std::ffi::OsString;

    let mut current = path;
    let mut missing = Vec::<OsString>::new();
    while !current.exists() {
        let component = current.file_name().ok_or_else(|| {
            invalid_setting(
                "paths",
                format!("path cannot be canonicalized: {}", path.display()),
            )
        })?;
        missing.push(component.to_owned());
        current = current.parent().ok_or_else(|| {
            invalid_setting(
                "paths",
                format!("path cannot be canonicalized: {}", path.display()),
            )
        })?;
    }
    let mut result = current.canonicalize()?;
    for component in missing.iter().rev() {
        result.push(component);
    }
    Ok(result)
}

/// Canonicalize a Windows path for serialized evidence and environment values.
/// Windows APIs may return extended-length `\\\\?\\` paths; those are useful
/// internally but differ textually from equivalent paths in Cargo output.
#[cfg(windows)]
pub fn canonical_windows_path_for_display(path: &Path) -> io::Result<std::path::PathBuf> {
    let canonical = canonicalize_for_comparison(path)?;
    Ok(std::path::PathBuf::from(strip_verbatim_prefix(
        &canonical.to_string_lossy(),
    )))
}

/// Remove the extended-length prefix from a canonical path: `\\?\UNC\srv\share` becomes
/// `\\srv\share` and `\\?\C:\x` becomes `C:\x`. Other values are returned unchanged.
#[cfg(any(windows, test))]
fn strip_verbatim_prefix(value: &str) -> String {
    if let Some(tail) = value.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{tail}")
    } else if let Some(tail) = value.strip_prefix(r"\\?\") {
        tail.to_owned()
    } else {
        value.to_owned()
    }
}

#[cfg(windows)]
fn windows_path_is_within(path: &Path, root: &Path) -> bool {
    let path = path
        .to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase();
    let root = root
        .to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase();
    path == root
        || path
            .strip_prefix(&root)
            .is_some_and(|tail| tail.starts_with('\\'))
}

#[cfg(windows)]
fn has_cargo_bin_component(path: &Path) -> bool {
    let parts = path
        .components()
        .map(|part| part.as_os_str().to_string_lossy().to_ascii_lowercase())
        .collect::<Vec<_>>();
    parts
        .windows(2)
        .any(|pair| pair[0] == ".cargo" && pair[1] == "bin")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use thala_domain::authorization::AgentModel;
    use thala_domain::capability::{
        CapabilityEvidenceKind, CapabilityTierKind, CapabilityTierSetRecord, ModelCapabilityRecord,
        ReviewerTierRuleKind,
    };
    use thala_domain::resource::ConcurrencyLimitRecord;
    use thala_domain::trial::ProviderKind;

    /// 不含 `concurrency_limits` 的最小 DaemonConfig JSON（即 M4 舊設定檔的形狀）。
    fn legacy_config_json() -> Value {
        json!({
            "paths": runtime_paths_from(Path::new("/home/thala-test"), Path::new("/data/thala-test")),
            "repo_dir": "/repo/thala-test",
            "harness_tables": [],
            "persona_uids": {},
            "same_uid_execution_enabled": false,
            "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 3600,
            "job_timeout_secs": {},
            "gate_timeout_secs": 60,
            "straggler_grace_secs": 1,
            "kill_grace_secs": 1,
            "retention_secs": 3600,
            "tick_interval_ms": 100,
            "worktree_capacity": 2,
            "job_git_identity": ["Test Agent", "agent@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {},
            "toolchain_executables": {}
        })
    }

    #[test]
    fn m7_repo_config_upgrade_and_two_repo_submit() {
        use crate::cli::{run_with_output, smoke_submit_record};
        use std::fs;
        use std::process::Command;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let paths = runtime_paths_from(root, root);
        let config = root.join("daemon.json");
        let input = root.join("claim.json");
        let alpha = root.join("git/repo");
        let beta = root.join("git/team/beta");
        for checkout in [&alpha, &beta] {
            fs::create_dir_all(checkout).unwrap();
            assert!(Command::new("git")
                .args(["init", "-q", "-b", "main"])
                .current_dir(checkout)
                .env("HOME", root)
                .env("XDG_CONFIG_HOME", root)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .status()
                .unwrap()
                .success());
        }
        fs::create_dir_all(&paths.state_dir).unwrap();
        let db = thala_store::connection::open_path(Path::new(&paths.state_db)).unwrap();
        let mut raw = legacy_config_json();
        raw["paths"] = json!(paths);
        raw["same_uid_execution_enabled"] = json!(true);
        raw["repo_id"] = json!("alpha");
        raw["repo_dir"] = json!(alpha);
        let submit = |id: &str, repo: &str, branch: &str| {
            let mut record = smoke_submit_record(repo, id, true).unwrap();
            record.spec.id = id.into();
            record.budget.id = id.into();
            record.target_branch = branch.to_owned();
            fs::write(&input, serde_json::to_vec(&record).unwrap()).unwrap();
            run_with_output(
                [
                    "submit".into(),
                    "--file".into(),
                    input.clone().into_os_string(),
                ],
                Some(config.clone().into_os_string()),
                BTreeMap::new(),
                &mut Vec::new(),
                &mut Vec::new(),
            )
        };
        fs::write(&config, raw.to_string()).unwrap();
        assert_eq!(submit("before", "alpha", "stable"), 0);
        assert_eq!(submit("unknown", "team/beta", "main"), 2);
        let old = load_config(&config).unwrap();
        assert_eq!(Path::new(&old.repo_dir), alpha);
        assert!(serde_json::to_value(old).unwrap().get("repos").is_none());
        raw.as_object_mut().unwrap().remove("repo_id");
        raw.as_object_mut().unwrap().remove("repo_dir");
        raw["repos"] = json!([
            {"repo_id":"alpha", "repo_dir":alpha},
            {"repo_id":"team/beta", "repo_dir":beta, "target_branch":"main"}
        ]);
        fs::write(&config, raw.to_string()).unwrap();
        let mut output = Vec::new();
        assert_eq!(
            run_with_output(
                ["admin".into(), "check-config".into()],
                Some(config.clone().into_os_string()),
                BTreeMap::new(),
                &mut output,
                &mut Vec::new(),
            ),
            0
        );
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "OK 設定可載入\nrepo=alpha\nrepo=team/beta\n"
        );
        assert_eq!(submit("after", "alpha", "stable"), 0);
        assert_eq!(submit("other", "team/beta", "main"), 0);
        assert_eq!(submit("wrong", "team/beta", "stable"), 2);
        assert_eq!(submit("unknown", "missing", "main"), 2);
        assert_eq!(submit("alias", "TEAM/BETA", "main"), 2);
        let stored: Vec<(String, String, String)> = db
            .prepare("SELECT claim_id, repo, target_branch FROM claims ORDER BY created_seq")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            stored,
            vec![
                ("before".into(), "alpha".into(), "stable".into()),
                ("after".into(), "alpha".into(), "stable".into()),
                ("other".into(), "team/beta".into(), "main".into()),
            ]
        );
    }

    #[test]
    fn m7_repo_config_rejects_ambiguous_or_unsafe_registration() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let config = root.join("daemon.json");
        let mut raw = legacy_config_json();
        raw["paths"] = json!(runtime_paths_from(root, root));
        raw.as_object_mut().unwrap().remove("repo_dir");
        let a = json!({"repo_id":"alpha", "repo_dir":root.join("a")});
        let b = json!({"repo_id":"beta", "repo_dir":root.join("b")});
        raw["repos"] = json!([a, b]);
        let load = |data: &Value| {
            std::fs::write(&config, data.to_string()).unwrap();
            load_config(&config)
        };
        assert!(load(&raw).is_ok());
        for invalid in [json!(null), json!([]), json!([a, a])] {
            let mut bad = raw.clone();
            bad["repos"] = invalid;
            assert!(load(&bad).is_err());
        }
        for id in [
            "",
            "alpha",
            "Alpha",
            "alpha/child",
            ".",
            "../b",
            "a//b",
            "a/b/c",
            "b\\a",
        ] {
            let mut bad = raw.clone();
            bad["repos"][1]["repo_id"] = json!(id);
            assert!(load(&bad).is_err(), "{id}");
        }
        for path in [
            root.join("a"),
            root.join("a/b"),
            root.join("../b"),
            PathBuf::from("b"),
        ] {
            let mut bad = raw.clone();
            bad["repos"][1]["repo_dir"] = json!(path);
            assert!(load(&bad).is_err(), "{path:?}");
        }
        for key in ["repo_id", "repo_dir"] {
            let mut bad = raw.clone();
            bad[key] = json!("alpha");
            assert!(load(&bad).is_err(), "{key}");
        }
        raw["repos"][1]["unknown"] = json!(true);
        assert!(load(&raw).is_err());
    }

    fn listed_roots(root: &Path) -> Value {
        let mut raw = legacy_config_json();
        raw["paths"] = json!(runtime_paths_from(root, root));
        raw["same_uid_execution_enabled"] = json!(true);
        raw.as_object_mut().unwrap().remove("repo_dir");
        raw["repos"] = json!([
            {"repo_id": "alpha", "repo_dir": root.join("git/repo")},
            {"repo_id": "beta", "repo_dir": root.join("git/team/beta")},
        ]);
        raw
    }

    #[test]
    fn m7_repo_config_rejects_overlapping_managed_paths_before_seed() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let checkout = root.join("git/team/beta");
        let mut raw = listed_roots(root);
        let config = root.join("daemon.json");
        let load = |data: &Value| {
            std::fs::write(&config, data.to_string()).unwrap();
            load_config(&config)
        };
        // 舊 Local 設定的憑證來源 home 可以是整個資料目錄，受管目錄與 repo 是相鄰目錄。
        assert!(load(&raw).is_ok());
        for key in [
            "state_dir",
            "state_db",
            "runtime_root",
            "worktree_root",
            "isolation_root",
            "job_home_root",
            "skill_mount_root",
            "skill_cache_root",
            "release_root",
            "credential_source_dir",
            "credential_cache_dir",
            "candidate_test_root",
            "job_tmp_root",
            "attempt_objects_root",
            "release_probe_root",
            "import_quarantine_root",
            #[cfg(unix)]
            "monitor_endpoint",
        ] {
            let mut data = raw.clone();
            for path in [
                checkout.clone(),
                checkout.parent().unwrap().to_owned(),
                checkout.join("child"),
                checkout.with_file_name("BETA"),
            ] {
                data["paths"][key] = json!(path);
                assert!(load(&data).is_err(), "{key}: {path:?}");
            }
            data["paths"][key] = json!(checkout.with_file_name("beta-data"));
            load(&data).unwrap();
        }
        // 受管直接部署的兩個憑證來源欄位都指向獨立目錄，不能當作舊版 home 略過。
        let mut managed = raw.clone();
        managed["managed_release"] = json!(true);
        for key in ["credential_source_dir", "credential_source_home"] {
            managed["paths"][key] = json!(root.join("credential-source"));
        }
        load(&managed).unwrap();
        managed["repos"][1]["repo_dir"] = json!(root.join("credential-source/beta"));
        assert!(load(&managed).is_err());
        assert!(!root.join("git").exists());
        // 舊單 repo 不套用清單的登記隔離規則。
        raw.as_object_mut().unwrap().remove("repos");
        raw["repo_dir"] = json!(checkout);
        raw["paths"]["state_dir"] = json!(checkout);
        load(&raw).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn m7_repo_config_rejects_managed_aliases_in_both_directions() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = root.join("git/team");
        std::fs::create_dir_all(&dir).unwrap();
        let alias = root.join("alias");
        symlink(&dir, &alias).unwrap();
        let check = |data: Value| {
            let config: DaemonConfig = serde_json::from_value(data).unwrap();
            assert!(config.validate().is_err());
        };
        let mut raw = listed_roots(root);
        raw["paths"]["state_db"] = json!(alias.join("beta/store.sqlite"));
        check(raw);
        let mut raw = listed_roots(root);
        raw["repos"][1]["repo_dir"] = json!(alias.join("cache/new"));
        raw["paths"]["credential_cache_dir"] = json!(dir.join("cache"));
        check(raw);
        let mut raw = listed_roots(root);
        raw["monitor_consumer"] = json!({"endpoint": alias.join("beta/consumer.sock"), "gid": 33});
        check(raw);
        assert!(!dir.join("beta").exists());
    }

    fn parse_with_limits(limits: Value) -> DaemonConfig {
        let mut raw = legacy_config_json();
        raw["concurrency_limits"] = limits;
        serde_json::from_value(raw).expect("壞值不得讓設定載入失敗")
    }

    #[test]
    fn job_task_limit_config_contract() {
        let raw = legacy_config_json();
        let config: DaemonConfig = serde_json::from_value(raw.clone()).unwrap();
        assert!(serde_json::to_value(config)
            .unwrap()
            .get("job_task_limit")
            .is_none());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(&path, serde_json::to_vec(&raw).unwrap()).unwrap();
        assert_eq!(load_config(&path).unwrap().job_task_limit, None);
        let mut positive = raw.clone();
        positive["job_task_limit"] = json!(16);
        assert!(serde_json::from_value::<DaemonConfig>(positive).is_ok());
        let mut zero = raw;
        zero["job_task_limit"] = json!(0);
        std::fs::write(&path, serde_json::to_vec(&zero).unwrap()).unwrap();
        assert!(load_config(&path)
            .unwrap_err()
            .to_string()
            .contains("job_task_limit"));
    }

    #[test]
    fn concurrency_limits_absent_in_legacy_file_is_none() {
        let config: DaemonConfig = serde_json::from_value(legacy_config_json()).unwrap();
        assert_eq!(config.concurrency_limits, None);
        assert_eq!(config.repo_dir, "/repo/thala-test");
    }

    #[test]
    fn program_root_missing_in_legacy_paths_gets_container_default() {
        let mut raw = legacy_config_json();
        raw["paths"].as_object_mut().unwrap().remove("program_root");
        let config: DaemonConfig = serde_json::from_value(raw).unwrap();
        assert_eq!(config.paths.program_root, "/opt/thala");
        config.paths.validate().unwrap();
    }

    #[test]
    fn program_root_empty_is_rejected_like_other_paths() {
        let mut paths = runtime_paths_from(Path::new("/synthetic/h"), Path::new("/synthetic/d"));
        paths.program_root = " ".into();
        let error = paths.validate().unwrap_err();
        assert!(error.to_string().contains("paths.program_root"));
    }

    #[test]
    fn owner_git_identities_load_with_deny_unknown_fields_and_default_empty() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("daemon.json");
        let mut value = legacy_config_json();
        value["owner_git_identities"] = json!(["owner@example.invalid"]);
        std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        let config = load_config(&path).expect("設定檔應接受授權欄位");
        assert_eq!(
            serde_json::to_value(&config).unwrap()["owner_git_identities"],
            json!(["owner@example.invalid"])
        );

        let absent: DaemonConfig = serde_json::from_value(legacy_config_json()).unwrap();
        assert_eq!(
            serde_json::to_value(absent).unwrap()["owner_git_identities"],
            json!([])
        );
    }

    #[test]
    fn concurrency_limits_legacy_file_loads_through_load_config() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("daemon.json");
        std::fs::write(&path, serde_json::to_vec(&legacy_config_json()).unwrap()).unwrap();
        let config = load_config(&path).expect("舊設定檔可讀");
        assert_eq!(config.concurrency_limits, None);
    }

    #[test]
    fn concurrency_limits_null_is_none() {
        assert_eq!(parse_with_limits(Value::Null).concurrency_limits, None);
    }

    #[test]
    fn concurrency_limits_valid_record_is_loaded_and_round_trips() {
        let config = parse_with_limits(json!({
            "global": 3,
            "default_per_subscription": 3,
            "per_provider": {"google_vertex": 2, "anthropic": 3}
        }));
        let expected = ConcurrencyLimitRecord {
            global: 3,
            default_per_subscription: 3,
            per_subscription: BTreeMap::new(),
            per_provider: BTreeMap::from([
                (ProviderKind::GoogleVertex, 2),
                (ProviderKind::Anthropic, 3),
            ]),
        };
        assert_eq!(config.concurrency_limits, Some(expected.clone()));
        let again: DaemonConfig =
            serde_json::from_value(serde_json::to_value(&config).unwrap()).unwrap();
        assert_eq!(again.concurrency_limits, Some(expected));
    }

    /// fail-closed 的期望值：全維 0（不派工）。
    fn fail_closed() -> ConcurrencyLimitRecord {
        ConcurrencyLimitRecord {
            global: 0,
            default_per_subscription: 0,
            per_subscription: BTreeMap::new(),
            per_provider: BTreeMap::new(),
        }
    }

    #[test]
    fn managed_same_uid_requires_all_conditions() {
        use thala_domain::job::JobIsolation;
        let mut config: DaemonConfig = serde_json::from_value(legacy_config_json()).unwrap();
        config.deployment = DeploymentKind::Local;
        config.managed_release = true;
        assert!(config.is_managed_same_uid(JobIsolation::SameUidOptIn));
        assert!(!config.is_managed_same_uid(JobIsolation::UidSeparated));
        config.managed_release = false;
        assert!(!config.is_managed_same_uid(JobIsolation::SameUidOptIn));
        config.deployment = DeploymentKind::Container;
        config.managed_release = true;
        assert!(!config.is_managed_same_uid(JobIsolation::SameUidOptIn));
    }

    #[test]
    fn managed_local_same_uid_doctor_conditions() {
        use thala_domain::job::JobIsolation;
        use thala_domain::projection::DoctorKind;
        let mut config: DaemonConfig = serde_json::from_value(legacy_config_json()).unwrap();
        config.deployment = DeploymentKind::Local;
        config.managed_release = true;
        let entry = config
            .same_uid_doctor_entry(Some(JobIsolation::SameUidOptIn))
            .unwrap();
        assert_eq!(entry.kind, DoctorKind::UidSeparationUnavailable);
        assert!(entry.claim.is_none() && entry.job.is_none());
        for text in [
            "accepted:",
            "同 UID",
            "consumer",
            "owner",
            "A-R4",
            "A-R9",
            "A-R10",
            "A-R12",
            "A-R2",
            "DockerApiReachable",
            "Q30",
            "Q53",
        ] {
            assert!(entry.detail.contains(text), "missing {text}");
        }
        assert!(entry.detail.starts_with("accepted:"));
        assert!(config
            .same_uid_doctor_entry(Some(JobIsolation::UidSeparated))
            .is_none());
        assert!(config.same_uid_doctor_entry(None).is_none());
        config.managed_release = false;
        assert!(config
            .same_uid_doctor_entry(Some(JobIsolation::SameUidOptIn))
            .is_none());
        config.deployment = DeploymentKind::Container;
        assert!(config
            .same_uid_doctor_entry(Some(JobIsolation::SameUidOptIn))
            .is_none());
    }

    #[test]
    fn concurrency_limits_bad_values_fail_closed_to_zero_limit() {
        let bad = [
            json!({"global": 3, "per_provider": {"anthropic": 0}}),
            json!({"global": -1, "default_per_subscription": 3}),
            json!({"global": 0, "default_per_subscription": 3}),
            json!({"global": 3, "default_per_subscription": 0}),
            json!({"global": 3, "default_per_subscription": 3, "per_provider": {"google_vertex": 0}}),
            json!({"global": 3, "default_per_subscription": 3, "per_provider": {"anthropic": 0}}),
            json!({"global": 3, "default_per_subscription": 3, "per_subscription": {"x": 0}}),
            json!({"global": "3", "default_per_subscription": 3}),
            json!({"global": 3, "default_per_subscription": 3, "unknown": 1}),
            json!({"global": 3, "default_per_subscription": 3, "per_provider": {"no_such_provider": 2}}),
            json!(5),
        ];
        for limits in bad {
            let config = parse_with_limits(limits.clone());
            assert_eq!(
                config.concurrency_limits,
                Some(fail_closed()),
                "壞值必須 fail-closed（全維 0），不得放寬或停用：{limits}"
            );
            assert_eq!(
                config.repo_dir, "/repo/thala-test",
                "其他欄位不受影響：{limits}"
            );
            let entry = config
                .concurrency_limits_doctor_entry()
                .expect("壞設定必須產生 doctor 診斷");
            assert_eq!(
                entry.kind,
                thala_domain::projection::DoctorKind::HarnessConfigWriteFailed
            );
            assert!(entry.claim.is_none() && entry.job.is_none());
            assert!(entry.detail.contains("concurrency_limits"));
            assert!(entry.detail.contains('0'));
        }
    }

    #[test]
    fn concurrency_limits_absent_null_or_valid_have_no_config_doctor_entry() {
        let absent: DaemonConfig = serde_json::from_value(legacy_config_json()).unwrap();
        for config in [
            absent,
            parse_with_limits(Value::Null),
            parse_with_limits(json!({
                "global": 3,
                "default_per_subscription": 3,
                "per_provider": {"anthropic": 2}
            })),
        ] {
            assert_eq!(config.concurrency_limits_doctor_entry(), None);
        }
    }

    #[test]
    fn concurrency_limits_bad_provider_value_keeps_global_limit_at_zero() {
        // 壞的 per_provider 不得讓 global 3 被丟棄後放寬（finding：fail-closed）。
        let config = parse_with_limits(json!({
            "global": 3,
            "default_per_subscription": 3,
            "per_provider": {"anthropic": 0}
        }));
        let limits = config
            .concurrency_limits
            .expect("壞值保留為 fail-closed 紀錄");
        assert_eq!(limits.global, 0);
        assert_eq!(limits.default_per_subscription, 0);
    }

    #[test]
    fn concurrency_limits_bad_value_does_not_block_load_config() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("daemon.json");
        let mut raw = legacy_config_json();
        raw["concurrency_limits"] = json!({"global": -1, "default_per_subscription": 3});
        std::fs::write(&path, serde_json::to_vec(&raw).unwrap()).unwrap();
        let config = load_config(&path).expect("壞值不得讓 daemon 啟動失敗");
        assert_eq!(config.concurrency_limits, Some(fail_closed()));
        assert!(config.concurrency_limits_doctor_entry().is_some());
    }

    fn valid_config() -> DaemonConfig {
        let temp = if cfg!(windows) {
            r"C:\Windows\Temp"
        } else {
            "/tmp"
        };
        serde_json::from_value(serde_json::json!({
            "paths": {
                "state_dir": temp,
                "state_db": temp,
                "runtime_root": temp,
                "worktree_root": temp,
                "isolation_root": temp,
                "job_home_root": temp,
                "skill_mount_root": temp,
                "skills_root": temp,
                "skill_cache_root": temp,
                "credential_source_home": temp,
                "monitor_endpoint": temp
            },
            "repo_dir": temp,
            "harness_tables": [],
            "persona_uids": {},
            "core_uid": null,
            "same_uid_execution_enabled": false,
            "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 0,
            "job_timeout_secs": {},
            "gate_timeout_secs": 0,
            "straggler_grace_secs": 0,
            "kill_grace_secs": 0,
            "retention_secs": 0,
            "tick_interval_ms": 1,
            "worktree_capacity": 1,
            "job_git_identity": ["Test", "test@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {},
            "toolchain_executables": {}
        }))
        .expect("valid daemon configuration fixture")
    }

    #[test]
    fn monitor_consumer_missing_preserves_serialization() {
        let raw = legacy_config_json();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(&path, serde_json::to_vec(&raw).unwrap()).unwrap();
        let config = load_config(&path).unwrap();
        assert!(serde_json::to_value(config)
            .unwrap()
            .get("monitor_consumer")
            .is_none());
    }

    #[cfg(unix)]
    #[test]
    fn monitor_consumer_validates_and_round_trips() {
        let mut config = valid_config();
        config.paths.state_dir = "/synthetic/state".into();
        config.paths.monitor_endpoint = "/synthetic/main.sock".into();
        config.core_uid = Some((1001, 1002));
        let record = MonitorConsumerRecord {
            endpoint: "/synthetic/run/consumer.sock".into(),
            gid: 1003,
        };
        config.monitor_consumer = Some(record.clone());
        config.validate().unwrap();
        let restored: DaemonConfig =
            serde_json::from_value(serde_json::to_value(&config).unwrap()).unwrap();
        assert_eq!(restored.monitor_consumer, Some(record));
        config.paths.state_dir = "/synthetic/other/../state".into();
        config.monitor_consumer = Some(MonitorConsumerRecord {
            endpoint: "/synthetic/state/consumer.sock".into(),
            gid: 1003,
        });
        assert!(config.validate().is_err());
        config.paths.state_dir = "/synthetic/state".into();
        for (endpoint, gid) in [
            ("relative.sock", 1003),
            ("/synthetic/main.sock", 1003),
            ("/synthetic/state/consumer.sock", 1003),
            ("/synthetic/run/../state/consumer.sock", 1003),
            ("/synthetic/run/consumer.sock", 0),
            ("/synthetic/run/consumer.sock", 1002),
        ] {
            config.monitor_consumer = Some(MonitorConsumerRecord {
                endpoint: endpoint.into(),
                gid,
            });
            assert!(config.validate().is_err(), "endpoint={endpoint}, gid={gid}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn monitor_consumer_rejects_relative_comparison_paths() {
        let mut config = valid_config();
        let dir = tempfile::tempdir().unwrap();
        config.paths.state_dir = dir.path().join("state").display().to_string();
        config.paths.monitor_endpoint = dir.path().join("main.sock").display().to_string();
        config.monitor_consumer = Some(MonitorConsumerRecord {
            endpoint: dir.path().join("consumer.sock").display().to_string(),
            gid: 1003,
        });
        config.paths.state_dir = "state".into();
        assert!(config.validate().is_err());
        config.paths.state_dir = dir.path().join("state").display().to_string();
        config.paths.monitor_endpoint = "state/monitor.sock".into();
        assert!(config.validate().is_err());
    }

    #[cfg(not(unix))]
    #[test]
    fn monitor_consumer_is_rejected_on_non_unix() {
        let mut config = valid_config();
        config.monitor_consumer = Some(MonitorConsumerRecord {
            endpoint: "consumer".into(),
            gid: 1003,
        });
        assert!(config.validate().is_err());
    }

    fn api_profile(
        name: &str,
        endpoint: thala_domain::agent::ApiEndpointKind,
        models: &[&str],
    ) -> ApiProfileRecord {
        ApiProfileRecord {
            profile: name.into(),
            endpoint,
            base_url: "https://example.invalid".into(),
            models: models.iter().map(|model| (*model).to_owned()).collect(),
            key_file: format!("pi/{name}"),
            unit_kind: thala_domain::budget::BudgetUnitKind::KiloTokens,
            reserve_units_per_job: Units(10),
            budget_version: 1,
            provider_env: BTreeMap::new(),
        }
    }

    fn valid_api_profiles() -> Vec<ApiProfileRecord> {
        let mut vertex = api_profile(
            "google-vertex",
            thala_domain::agent::ApiEndpointKind::GoogleVertex,
            &["gemini-4-argon"],
        );
        vertex
            .provider_env
            .insert("GOOGLE_CLOUD_PROJECT".into(), "test-project".into());
        vertex
            .provider_env
            .insert("GOOGLE_CLOUD_LOCATION".into(), "us-central1".into());
        vec![
            api_profile(
                "anthropic",
                thala_domain::agent::ApiEndpointKind::Anthropic,
                &["claude-haiku-5-5"],
            ),
            vertex,
        ]
    }

    #[test]
    fn s17_1_duplicate_model_or_unknown_provider_env_refused() {
        let mut duplicate_model = valid_config();
        let mut profiles = valid_api_profiles();
        profiles[1].models = profiles[0].models.clone();
        duplicate_model.api_profiles = profiles;
        let error = duplicate_model
            .validate()
            .expect_err("同一 model 不可屬於兩個 profile");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error
            .to_string()
            .contains("API model is assigned to multiple profiles"));

        let mut unknown_provider_env = valid_config();
        let mut profiles = valid_api_profiles();
        profiles[1]
            .provider_env
            .insert("UNKNOWN_PROVIDER_SETTING".into(), "value".into());
        unknown_provider_env.api_profiles = profiles;
        assert_eq!(
            unknown_provider_env.validate().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        let mut valid_profiles_config = valid_config();
        valid_profiles_config.api_profiles = valid_api_profiles();
        assert!(valid_profiles_config.validate().is_ok());

        assert!(valid_config().validate().is_ok());
    }

    #[test]
    fn verbatim_prefix_is_removed_for_display_paths() {
        assert_eq!(
            strip_verbatim_prefix(r"\\?\C:\tools\codex.exe"),
            r"C:\tools\codex.exe"
        );
        assert_eq!(
            strip_verbatim_prefix(r"\\?\UNC\server\share\codex.exe"),
            r"\\server\share\codex.exe"
        );
        assert_eq!(
            strip_verbatim_prefix(r"C:\tools\codex.exe"),
            r"C:\tools\codex.exe"
        );
    }

    // 最小 DaemonConfig JSON（欄位與 db.rs 既有 fixture 同形）；只做反序列化，不碰磁碟。
    fn minimal_daemon_config_value() -> serde_json::Value {
        serde_json::json!({
            "paths": {
                "state_dir": "state",
                "state_db": "state/state.db",
                "runtime_root": "runtime",
                "worktree_root": "worktrees",
                "isolation_root": "isolation",
                "job_home_root": "homes",
                "skill_mount_root": "skill-mounts",
                "skills_root": "skills",
                "skill_cache_root": "skill-cache",
                "credential_source_home": "credentials",
                "monitor_endpoint": "monitor"
            },
            "repo_dir": "repo",
            "harness_tables": [],
            "persona_uids": {},
            "core_uid": [23004, 23004],
            "same_uid_execution_enabled": false,
            "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 3600,
            "job_timeout_secs": {},
            "gate_timeout_secs": 1,
            "straggler_grace_secs": 1,
            "kill_grace_secs": 1,
            "retention_secs": 1,
            "tick_interval_ms": 10,
            "worktree_capacity": 1,
            "job_git_identity": ["Test", "test@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {},
            "toolchain_executables": {},
            "deployment": "local"
        })
    }

    #[test]
    fn quality_prompt_revision_defaults_to_m5_quality_1_when_key_omitted() {
        let value = minimal_daemon_config_value();
        assert!(value.get("quality_prompt_revision").is_none());
        let config: DaemonConfig = serde_json::from_value(value).unwrap();
        assert_eq!(config.quality_prompt_revision, "m5-quality-1");
    }

    #[test]
    fn quality_prompt_revision_uses_configured_value_when_key_present() {
        let mut value = minimal_daemon_config_value();
        value["quality_prompt_revision"] = serde_json::json!("rev-custom");
        let config: DaemonConfig = serde_json::from_value(value).unwrap();
        assert_eq!(config.quality_prompt_revision, "rev-custom");
    }

    /// m5-owner-63 定案表（evidence_source＝OwnerAssignment，revision＝m5-owner-63）。
    fn owner_63_tier_table() -> CapabilityTierSetRecord {
        let entry = |harness: &str, model: &str, tier| ModelCapabilityRecord {
            agent_model: AgentModel {
                harness: harness.into(),
                model: model.into(),
            },
            tier,
            evidence_source: CapabilityEvidenceKind::OwnerAssignment,
            evidence_revision: "m5-owner-63".into(),
        };
        CapabilityTierSetRecord {
            revision: "m5-owner-63".into(),
            entries: vec![
                entry("claude", "claude-haiku-5-5", CapabilityTierKind::Tier1),
                entry("copilot", "mai-code-1.1-flash", CapabilityTierKind::Tier1),
                entry("pi", "gemini-4-argon", CapabilityTierKind::Tier2),
                entry("claude", "claude-sonnet-5-5", CapabilityTierKind::Tier3),
            ],
        }
    }

    fn config_with_tiers(tiers: Option<CapabilityTierSetRecord>) -> DaemonConfig {
        let mut config: DaemonConfig = serde_json::from_value(legacy_config_json()).unwrap();
        config.capability_tiers = tiers;
        config
    }

    fn write_config_file(directory: &Path, raw: &Value) -> PathBuf {
        let path = directory.join("daemon.json");
        std::fs::write(&path, serde_json::to_vec(raw).unwrap()).unwrap();
        path
    }

    #[test]
    fn config_reads_across_buffers_and_preserves_error_positions() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_config_file(dir.path(), &legacy_config_json());
        let expected = load_config(&path).unwrap();
        let mut bytes = vec![b' '; 16_383];
        bytes.extend(std::fs::read(&path).unwrap());
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(load_config(&path).unwrap(), expected);

        bytes.extend_from_slice(b"\n  trailing");
        std::fs::write(&path, &bytes).unwrap();
        let error = load_config(&path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(
            error.to_string(),
            serde_json::from_reader::<_, DaemonConfig>(&bytes[..])
                .unwrap_err()
                .to_string()
        );
    }

    #[cfg(unix)]
    #[test]
    fn scheduling_policy_loads_validates_and_preserves_legacy() {
        let directory = tempfile::tempdir().unwrap();
        let mut raw = legacy_config_json();
        let path = write_config_file(directory.path(), &raw);
        let legacy = load_config(&path).unwrap();
        assert!(legacy.scheduling_policy.is_none());
        assert!(serde_json::to_value(&legacy)
            .unwrap()
            .get("scheduling_policy")
            .is_none());
        let policy: Value =
            serde_json::from_str(include_str!("../../../config/scheduling.json")).unwrap();
        raw["scheduling_policy"] = policy;
        let path = write_config_file(directory.path(), &raw);
        let loaded = load_config(&path).unwrap();
        assert_eq!(
            loaded.scheduling_policy.unwrap().revision,
            "owner-2026-12-07-r1"
        );
        raw["scheduling_policy"]["revision"] = json!("");
        let path = write_config_file(directory.path(), &raw);
        assert_eq!(
            load_config(&path).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn m5_wp14_config_judgment_fields_default_on_legacy_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = write_config_file(directory.path(), &legacy_config_json());

        let config = load_config(&path).expect("舊設定檔可讀");
        assert!(!config.shadow_recording);
        assert!(config.judgment_providers.is_empty());
        assert!(config.shadow_routes.is_empty());
        assert_eq!(config.shadow_poll_secs, 30);
        assert_eq!(config.shadow_result_deadline_secs, 21_600);
        assert_eq!(config.judgment_proxy_port, 39_443);
        assert_eq!(config.shadow_queue_capacity, 1024);
        assert_eq!(config.price_table_path, None);
    }

    #[test]
    fn m5_wp14_config_judgment_provider_row_with_unknown_key_still_loads() {
        let mut raw = legacy_config_json();
        raw["judgment_providers"] = json!([{
            "provider_id": "jev",
            "bogus": "kept for per-row parsing"
        }]);

        let config: DaemonConfig = serde_json::from_value(raw).expect("row stays raw JSON");
        assert_eq!(
            config.judgment_providers[0]["bogus"],
            "kept for per-row parsing"
        );
    }

    #[test]
    fn m5_wp14_config_shadow_routes_round_trip() {
        let mut raw = legacy_config_json();
        raw["shadow_routes"] = json!({
            "task_type_and_default_workflow": "jev",
            "sizing_and_usage_forecast": "jev",
            "agent_model_selection": "jev",
            "review_finding_classification": "jev"
        });
        let config: DaemonConfig = serde_json::from_value(raw).expect("four routes load");

        assert_eq!(config.shadow_routes.len(), 4);
        assert!(config
            .shadow_routes
            .values()
            .all(|provider| provider == "jev"));
        let encoded = serde_json::to_value(&config).unwrap();
        let decoded: DaemonConfig = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded.shadow_routes, config.shadow_routes);
        assert_eq!(
            decoded
                .shadow_routes
                .keys()
                .copied()
                .collect::<BTreeSet<_>>(),
            BTreeSet::from([
                JudgmentPoint::TaskTypeAndDefaultWorkflow,
                JudgmentPoint::SizingAndUsageForecast,
                JudgmentPoint::AgentModelSelection,
                JudgmentPoint::ReviewFindingClassification,
            ])
        );
    }

    #[test]
    fn m5_tier_config_absent_in_legacy_file_defaults_disabled() {
        let config: DaemonConfig = serde_json::from_value(legacy_config_json()).unwrap();
        assert_eq!(config.capability_tiers, None);
        assert_eq!(config.reviewer_tier_rule, ReviewerTierRuleKind::Disabled);

        let directory = tempfile::tempdir().unwrap();
        let path = write_config_file(directory.path(), &legacy_config_json());
        let loaded = load_config(&path).expect("舊設定檔可讀");
        assert_eq!(loaded.capability_tiers, None);
        assert_eq!(loaded.reviewer_tier_rule, ReviewerTierRuleKind::Disabled);
    }

    #[test]
    fn m5_tier_config_round_trips_owner_table() {
        let mut raw = legacy_config_json();
        raw["capability_tiers"] = serde_json::to_value(owner_63_tier_table()).unwrap();
        raw["reviewer_tier_rule"] = json!("reviewer_above_builder");
        let directory = tempfile::tempdir().unwrap();
        let path = write_config_file(directory.path(), &raw);

        let loaded = load_config(&path).expect("owner 表可讀");
        assert_eq!(loaded.capability_tiers, Some(owner_63_tier_table()));
        assert_eq!(
            loaded.reviewer_tier_rule,
            ReviewerTierRuleKind::ReviewerAboveBuilder
        );
        let tiers = loaded.capability_tiers.as_ref().unwrap();
        assert!(tiers.entries.iter().all(|entry| {
            entry.evidence_source == CapabilityEvidenceKind::OwnerAssignment
                && entry.evidence_revision == "m5-owner-63"
        }));
        assert!(tiers
            .entries
            .iter()
            .all(|entry| entry.agent_model.harness != "codex"));

        let again: DaemonConfig =
            serde_json::from_value(serde_json::to_value(&loaded).unwrap()).unwrap();
        assert_eq!(again, loaded);
    }

    #[test]
    fn m5_tier_config_duplicate_agent_model_refused() {
        let mut table = owner_63_tier_table();
        let mut duplicate = table.entries[0].clone();
        duplicate.tier = CapabilityTierKind::Tier2;
        table.entries.push(duplicate);
        assert!(config_with_tiers(Some(table)).validate().is_err());
        assert!(config_with_tiers(Some(owner_63_tier_table()))
            .validate()
            .is_ok());
    }

    #[test]
    fn m5_tier_config_empty_evidence_revision_refused() {
        for blank in ["", "   "] {
            let mut table = owner_63_tier_table();
            table.entries[1].evidence_revision = blank.into();
            assert!(
                config_with_tiers(Some(table)).validate().is_err(),
                "evidence_revision {blank:?} 必須拒絕"
            );
        }
        assert!(config_with_tiers(Some(owner_63_tier_table()))
            .validate()
            .is_ok());
    }

    #[test]
    fn m5_tier_config_empty_revision_refused() {
        for blank in ["", "  "] {
            let mut table = owner_63_tier_table();
            table.revision = blank.into();
            assert!(
                config_with_tiers(Some(table)).validate().is_err(),
                "表 revision {blank:?} 必須拒絕"
            );
        }
        assert!(config_with_tiers(Some(owner_63_tier_table()))
            .validate()
            .is_ok());
    }

    #[test]
    fn m5_tier_config_empty_entries_refused() {
        let mut table = owner_63_tier_table();
        table.entries.clear();
        assert!(config_with_tiers(Some(table)).validate().is_err());
    }

    #[test]
    fn m5_tier_config_reviewer_rule_without_table_is_accepted_at_validate() {
        // §10.1 第 2 點：從未載入 tier 表＝全部未知，由選模 blocked 呈現，不在設定載入時拒絕。
        let mut config = config_with_tiers(None);
        config.reviewer_tier_rule = ReviewerTierRuleKind::ReviewerAboveBuilder;
        assert!(config.validate().is_ok());
    }

    #[test]
    fn m6_a3_resolve_judgment_uids_by_deployment_and_privilege() {
        use super::{
            resolve_judgment_uids,
            DeploymentKind::{Container, Local},
        };
        let process = (1000, 1000);
        let judgment = Some((31_001, 31_001));
        let proxy = Some((31_002, 31_002));
        // Container 缺欄位：容器值。
        let uids = resolve_judgment_uids(Container, true, None, None, process).unwrap();
        assert_eq!(
            (uids.judgment, uids.proxy),
            ((23_013, 23_013), (23_014, 23_014))
        );
        // Local＋root 缺欄位：明確失敗並指出欄位。
        let error = resolve_judgment_uids(Local, true, None, proxy, process).unwrap_err();
        assert!(error.contains("judgment_uid"), "{error}");
        let error = resolve_judgment_uids(Local, true, judgment, None, process).unwrap_err();
        assert!(error.contains("judgment_proxy_uid"), "{error}");
        // Local＋非 root 缺欄位：沿用本程序 UID。
        let uids = resolve_judgment_uids(Local, false, None, None, process).unwrap();
        assert_eq!((uids.judgment, uids.proxy), (process, process));
        // 有設定值：各使用端都拿到設定值。
        for (deployment, root) in [(Container, true), (Local, true), (Local, false)] {
            let uids = resolve_judgment_uids(deployment, root, judgment, proxy, process).unwrap();
            assert_eq!((Some(uids.judgment), Some(uids.proxy)), (judgment, proxy));
        }
    }

    #[test]
    fn m6_a3_service_uid_set_uses_configured_values() {
        let mut config = valid_config();
        config.discovery_uid = Some((31_000, 31_000));
        config.forge_uid = None;
        config.release_probe_uid = Some((31_003, 31_003));
        config.judgment_uid = Some((31_001, 31_001));
        config.judgment_proxy_uid = Some((31_002, 31_002));
        config.deployment = super::DeploymentKind::Local;
        let expected: std::collections::BTreeSet<u32> =
            [31_000, 31_001, 31_002, 31_003].into_iter().collect();
        assert_eq!(config.service_uid_set(), expected);
        // Local 缺欄位不補容器值；Container 缺欄位補容器值。
        config.judgment_uid = None;
        config.judgment_proxy_uid = None;
        assert!(!config.service_uid_set().contains(&23_013));
        config.deployment = super::DeploymentKind::Container;
        assert!(config
            .service_uid_set()
            .is_superset(&[23_013, 23_014].into()));
    }

    #[test]
    fn m6_a3_egress_judgment_uid_follows_config_for_report_paths() {
        // finalize、evidence-draft 與 egress 摘要共用這個 UID，三者才會算出相同判定。
        let mut config = valid_config();
        config.deployment = super::DeploymentKind::Local;
        config.judgment_uid = None;
        assert_eq!(config.egress_judgment_uid(), u32::MAX);
        config.judgment_uid = Some((31_001, 31_001));
        assert_eq!(config.egress_judgment_uid(), 31_001);
        config.judgment_uid = None;
        config.deployment = super::DeploymentKind::Container;
        assert_eq!(config.egress_judgment_uid(), 23_013);
    }

    #[test]
    fn managed_release_defaults_false_is_not_serialized_and_decides_seeding() {
        let mut config = valid_config();
        assert!(!config.managed_release);
        assert!(!config.seeds_builtin_release());
        let text = serde_json::to_string(&config).unwrap();
        assert!(!text.contains("managed_release"));

        config.managed_release = true;
        assert!(config.seeds_builtin_release());
        let text = serde_json::to_string(&config).unwrap();
        let parsed: DaemonConfig = serde_json::from_str(&text).unwrap();
        assert!(parsed.managed_release);

        // Container 恆為真，與欄位無關。
        for managed in [false, true] {
            config.deployment = DeploymentKind::Container;
            config.managed_release = managed;
            assert!(config.seeds_builtin_release());
        }
    }
}
