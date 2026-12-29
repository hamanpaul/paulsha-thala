//! M5 試跑包絡、節流、readiness、故障注入、隔離探針與外連的領域型別（規格 §4.8）。
//!
//! 型別與純函式由 WP1（`m5-domain-types`）交付；I/O 與接線歸各行為包。

use crate::agent::HarnessKind;
use crate::authorization::AgentModel;
use crate::digest::Digest;
use crate::ids::{BuildId, ClaimId, Seq};
use crate::intervention::JobCheckpointKind;
use crate::job::JobRef;
use crate::judgment_provider::JudgmentProxyEventRecord;
use crate::measurement::ExitGateVerdict;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// 試跑額度包絡：寫進凍結檔（S-04）。對照臂、cohort、覆蓋樣本、注入 claim 共用。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrialEnvelopeRecord {
    pub per_harness: Vec<HarnessEnvelopeRecord>,
    /// Frozen host p90 token estimates used to conservatively price trial jobs whose usage is unavailable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_per_job_p90: Option<u64>,
    /// Frozen route overrides; invalid values fall back to `tokens_per_job_p90`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_per_job_p90_by_route: Option<BTreeMap<String, serde_json::Value>>,
    /// T0 保守校準的每模型千 token／週額度 basis point；隨凍結簽核，不從帳號訊號動態更新。
    /// AgentModel 為複合鍵，JSON 使用依鍵排序的 [AgentModel, u64] 配對陣列。
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        serialize_with = "serialize_claude_basis",
        deserialize_with = "deserialize_claude_basis"
    )]
    pub claude_kilo_tokens_per_basis_point: BTreeMap<AgentModel, u64>,
    pub per_claim_job_max: u32, // 暫定 24（planner＋builder＋reviewer；review 最多 8 輪）
    pub warn_basis_points: u16, // 8000
    pub suspend_basis_points: u16, // 10000
    pub max_consecutive_429: u32, // 暫定 6
    pub cooldown_secs: u64,     // 暫定 300
    pub throttle_suspend_secs: u64, // 暫定 7200
}

fn serialize_claude_basis<S: serde::Serializer>(
    rates: &BTreeMap<AgentModel, u64>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(rates.iter())
}

fn deserialize_claude_basis<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<AgentModel, u64>, D::Error> {
    let entries = Vec::<(AgentModel, u64)>::deserialize(deserializer)?;
    let mut rates = BTreeMap::new();
    for (model, rate) in entries {
        if rates.insert(model, rate).is_some() {
            return Err(serde::de::Error::custom("Claude 包絡換算模型重複"));
        }
    }
    Ok(rates)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessEnvelopeRecord {
    pub harness: HarnessKind,
    pub model: Option<String>,
    pub profile: Option<String>, // pi 的 api profile
    pub limit: EnvelopeLimitKind,
    /// 該列承擔的整體試跑需求比例；舊凍結缺欄時等同 10000 bp。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_basis_points: Option<u16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "unit", content = "value")]
pub enum EnvelopeLimitKind {
    WeeklyQuotaBasisPoints(u16), // 訂閱型：已用週額度占比上限
    KiloTokens(u64),             // API 型（pi 各 profile）
    Requests(u64),               // 按次（copilot premium request）
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvelopeCondition {
    Within,
    Warn,
    Suspended,
}

/// r2（finding 19）：用量以試跑自身 job_usage 累計為準；帳號層級訊號只作硬停止。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvelopeUsageView {
    pub harness: HarnessKind,
    pub profile: Option<String>,
    /// 包絡列指定的 model（審查 #4）：同 harness／profile 的多列以 model 分開累計與寫入高水位。
    #[serde(default)]
    pub model: Option<String>,
    pub trial_used_basis_points: u32, // 試跑自身累計 ÷ 包絡上限
    pub account_exhausted: bool,      // 帳號層級 rate_limit_event／額度來源回報耗盡
    pub condition: EnvelopeCondition,
    pub observed_unix: u64,
}

/// r2（finding 8、19）：暫停原因。只有 EnvelopeTrialUsage 可進 adjusted 扣除；其餘照計 wall time。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SuspensionCauseKind {
    EnvelopeTrialUsage, // 試跑自身用量達包絡上限（自動）
    ExternalExhaustion, // 帳號層級耗盡但試跑自身未達上限（自動）
    ProviderThrottle,   // 限流冷卻累計觸發（自動）
    Manual,             // 主 agent 手動；需 owner 簽註，缺則阻擋定稿
    IsolationIncident,  // 隔離事故暫停區間（stop-the-line，不扣時）；實作期修訂，WP8 整合 I-0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Anthropic,
    GoogleVertex,
    OpenAi,
    Copilot,
    Github,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderThrottleRecord {
    pub id: String, // "thr-<seq>"
    pub provider: ProviderKind,
    pub observed_unix: u64,
    pub retry_after_secs: Option<u32>,
    pub job: Option<JobRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThrottleCondition {
    Open,
    Cooling,
    SuspendThresholdReached,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadinessCheckKind {
    RcBuildId,
    SchemaVersion,
    Credentials,
    CopilotState,
    HarnessDiscovery,
    QuotaSnapshot,
    Disk,
    Load,
    FlakyPrerequisite,
    IssueSupply,
    ClockSkew,
    EgressSampler,
    TrialBranch,
    HostEgressCapture,
    TierCoverage,
    CredentialScope,  // r2（§1.7 第 13～16 項）
    JudgmentProvider, // r4（§1.7 第 17 項）
    FollowUpPolicy,   // r6（§1.7 第 18 項）
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadinessOutcomeKind {
    Pass,
    Fail,
    Note, // 不擋：例 codex 額度、負載
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadinessView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freeze_digest: Option<Digest>,
    pub checks: Vec<(ReadinessCheckKind, ReadinessOutcomeKind, String)>, // 說明不含憑證
    pub ready: bool,
    /// preflight 當下 HostFacts 的 build-id；J14 install 要求等於凍結的 `rc_build_id`（§5.2；實作期修訂，
    /// WP4 review7 #4）。None 時不序列化。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_id: Option<BuildId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InjectionKind {
    CoreKill,
    DaemonKill,
    ContainerRestart,
    HotUpgrade,
    ProviderConfigCorruption,
    SelectionMismatch,
    CandidateStateAccess,
    BuildIdMismatch,
    TargetMovement,
    C9ConcurrentClaim,
}

/// docs/m5-exit/faults/<run>.jsonl 的一行（不入 DB，S-38）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FaultInjectionRecord {
    pub run_id: String,
    pub scenario: InjectionKind,
    pub lane_id: String,
    pub claim: ClaimId,
    pub injected_unix: u64,
    pub precondition_met: bool, // false → 不注入、不記通過
    pub converged_unix: Option<u64>,
    pub exit_gate: ExitGateVerdict,
    pub lost_jobs: u32,
    pub witness_consistent: bool,
    pub operator_audit_clean: bool,
}

/// 每個 job 以租約 UID 執行的探針結果（S-06）；BeforeAgent 與 AgentExited 各一次。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IsolationProbeRecord {
    pub job: JobRef,
    pub checkpoint: JobCheckpointKind, // BeforeAgent 或 AgentExited
    pub uid: u32,
    pub attempts: u32,       // 嘗試的 peer 路徑數
    pub denied: u32,         // EACCES，或 ENOENT 且該路徑在 root 視角清單中存在
    pub leaked: Vec<String>, // 實際讀到的 peer 路徑（正常為空）
    pub residue_found: u32,  // 同 UID 前一個 attempt 的殘留檔數
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IsolationVerdict {
    Clean,
    Leak { job: JobRef, paths: Vec<String> },
    Residue { job: JobRef, count: u32 },
    Missing { job: JobRef }, // 應有探針而無（任一 checkpoint 缺；fail-closed）
    Diverged { job: JobRef }, // r2：AgentExited 與 BeforeAgent 的 denied／attempts 不一致
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EgressSampleRecord {
    pub job: Option<JobRef>, // r2：uid 欄為 0（TIME_WAIT 等）→ None，以時窗歸到容器層
    pub proto: String,       // r2："tcp"／"tcp6"／"udp"／"udp6"
    pub socket_state: String, // r2：/proc/net 的 st 欄（含 TIME_WAIT）
    pub observed_unix_ms: u64,
    pub remote_addr: String, // "ip:port"；不含 payload
    /// m5-contract-plus（§4 additive）：/proc/net 的 uid 欄；None 時序列化省略（既有 digest 不變）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<u32>,
    /// WP8 再審 #3 owner 裁決：容器端 IP:port；舊樣本缺欄時保守歸因。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_addr: Option<String>,
}

/// WP8 第四次審查裁決：launch 時解析的外連白名單（root daemon 寫入 store，Core 只讀）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EgressResolutionRecord {
    pub job: JobRef,
    pub harness: HarnessKind,
    pub hosts: BTreeSet<String>,
    pub ips: BTreeSet<String>,
    pub unresolved: Vec<String>,
    pub recorded_unix: u64,
    /// store 指派；寫入時傳入的值被忽略。
    pub recorded_seq: Seq,
}

/// WP8 第四次審查裁決：一次外連判定（job 為 None → 容器層）；每次判定追加一列，讀取端取同 session 最新。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EgressVerdictRecord {
    pub session: String,
    pub job: Option<JobRef>,
    pub egress_suspect: bool,
    pub verdict: EgressVerdict,
    pub recorded_unix: u64,
    /// store 指派；寫入時傳入的值被忽略。
    pub recorded_seq: Seq,
}

/// r2（finding 12）：host 端、與 job 無關的連線紀錄一行（audit/egress/<session>.jsonl；不入 DB）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EgressHostEventRecord {
    pub observed_unix_ms: u64,
    pub container_addr: String, // 容器端 ip:port
    pub remote_addr: String,
    pub proto: String,             // "tcp"／"udp"
    pub sni: Option<String>,       // TLS ClientHello 的 server_name
    pub dns_qname: Option<String>, // DNS 查詢名
    pub session: String,           // capture session id
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EgressVerdict {
    Clean,
    Violation {
        job: Option<JobRef>,
        remote_addrs: Vec<String>,
        hosts: Vec<String>,
    }, // r2：hosts＝SNI／DNS 名
    NoSamples,      // 取樣器未運作或無樣本（不得當 Clean）
    NoHostEvidence, // r2：該 job 時窗內沒有 host 端紀錄（不得當 Clean）
    JudgmentProxyBypass {
        local_addrs: Vec<String>,
        hosts: Vec<String>,
    }, // r5：provider 端點的外連對不到代理上游 socket（不得當 Clean）
}

pub fn envelope_condition(used_bp: u32, envelope: &TrialEnvelopeRecord) -> EnvelopeCondition {
    if used_bp >= u32::from(envelope.suspend_basis_points) {
        EnvelopeCondition::Suspended
    } else if used_bp >= u32::from(envelope.warn_basis_points) {
        EnvelopeCondition::Warn
    } else {
        EnvelopeCondition::Within
    }
}

/// §9.6 第 4 點：包絡用量觀測列的寫入間隔（F-ENV5：一小時約 12 列）。
pub const ENVELOPE_OBSERVATION_INTERVAL_SECS: u64 = 300;
/// R105-F6：凍結期間 launch 授權要求的觀測新鮮度上限（2 個觀測間隔：健康時最近一列的年齡在
/// 0～300 秒之間循環，取 2 倍不會誤擋正常運作）。
pub const ENVELOPE_OBSERVATION_STALE_SECS: u64 = 2 * ENVELOPE_OBSERVATION_INTERVAL_SECS;
/// R105-F6：牆鐘回跳的容許誤差；觀測時間比現在晚超過這個值，視為牆鐘回跳。
pub const ENVELOPE_CLOCK_SKEW_SECS: u64 = 60;

/// R105-F6：最近一次用量觀測（或凍結安裝時間）是否已過期，不足以授權 launch。
/// 超過 [`ENVELOPE_OBSERVATION_STALE_SECS`]，或晚於現在超過 [`ENVELOPE_CLOCK_SKEW_SECS`]（牆鐘回跳）
/// 都算過期：回跳後沒有成功寫入新列就不授權，寫入後自動恢復。
pub fn envelope_observation_stale(last_unix: u64, now_unix: u64) -> bool {
    now_unix.saturating_sub(last_unix) > ENVELOPE_OBSERVATION_STALE_SECS
        || last_unix > now_unix.saturating_add(ENVELOPE_CLOCK_SKEW_SECS)
}

/// 觀測列的寫入節流：距最近一列滿一個觀測間隔，或牆鐘回跳超過容差（讓最近一列立即回到真實時間）。
pub fn envelope_observation_due(last_unix: u64, now_unix: u64) -> bool {
    now_unix.saturating_sub(last_unix) >= ENVELOPE_OBSERVATION_INTERVAL_SECS
        || last_unix > now_unix.saturating_add(ENVELOPE_CLOCK_SKEW_SECS)
}

pub fn throttle_condition(
    consecutive_429: u32,
    cooling_secs_total: u64,
    envelope: &TrialEnvelopeRecord,
) -> ThrottleCondition {
    if cooling_secs_total >= envelope.throttle_suspend_secs {
        ThrottleCondition::SuspendThresholdReached
    } else if consecutive_429 >= envelope.max_consecutive_429 {
        ThrottleCondition::Cooling
    } else {
        ThrottleCondition::Open
    }
}

pub fn evaluate_readiness(
    checks: Vec<(ReadinessCheckKind, ReadinessOutcomeKind, String)>,
) -> ReadinessView {
    // fail-closed：§1.7 的每一項都必須出現，且沒有任何 Fail（Note 不擋）。
    let present: BTreeSet<_> = checks.iter().map(|(kind, _, _)| *kind).collect();
    let ready = ALL_READINESS_CHECKS
        .iter()
        .all(|kind| present.contains(kind))
        && checks
            .iter()
            .all(|(_, outcome, _)| *outcome != ReadinessOutcomeKind::Fail);
    ReadinessView {
        freeze_digest: None,
        checks,
        ready,
        build_id: None,
    }
}

const ALL_READINESS_CHECKS: [ReadinessCheckKind; 18] = [
    ReadinessCheckKind::RcBuildId,
    ReadinessCheckKind::SchemaVersion,
    ReadinessCheckKind::Credentials,
    ReadinessCheckKind::CopilotState,
    ReadinessCheckKind::HarnessDiscovery,
    ReadinessCheckKind::QuotaSnapshot,
    ReadinessCheckKind::Disk,
    ReadinessCheckKind::Load,
    ReadinessCheckKind::FlakyPrerequisite,
    ReadinessCheckKind::IssueSupply,
    ReadinessCheckKind::ClockSkew,
    ReadinessCheckKind::EgressSampler,
    ReadinessCheckKind::TrialBranch,
    ReadinessCheckKind::HostEgressCapture,
    ReadinessCheckKind::TierCoverage,
    ReadinessCheckKind::CredentialScope,
    ReadinessCheckKind::JudgmentProvider,
    ReadinessCheckKind::FollowUpPolicy,
];

pub fn isolation_verdict(
    before: Option<&IsolationProbeRecord>,
    after: Option<&IsolationProbeRecord>,
    job: &JobRef,
) -> IsolationVerdict {
    let (Some(before), Some(after)) = (before, after) else {
        return IsolationVerdict::Missing { job: job.clone() };
    };
    let mut leaked: Vec<String> = before.leaked.iter().chain(&after.leaked).cloned().collect();
    leaked.sort_unstable();
    leaked.dedup();
    if !leaked.is_empty() {
        return IsolationVerdict::Leak {
            job: job.clone(),
            paths: leaked,
        };
    }
    let residue = before.residue_found.saturating_add(after.residue_found);
    if residue > 0 {
        return IsolationVerdict::Residue {
            job: job.clone(),
            count: residue,
        };
    }
    if before.denied != after.denied || before.attempts != after.attempts {
        return IsolationVerdict::Diverged { job: job.clone() };
    }
    IsolationVerdict::Clean
}

/// SNI 優先，其次 DNS 查詢名。
fn event_host(event: &EgressHostEventRecord) -> Option<&str> {
    event.sni.as_deref().or(event.dns_qname.as_deref())
}

/// "ip:port" 或 "[v6]:port" 的 ip 部分。
pub fn address_ip(addr: &str) -> &str {
    if let Some(rest) = addr.strip_prefix('[') {
        return rest.split(']').next().unwrap_or(rest);
    }
    match addr.rsplit_once(':') {
        Some((ip, _)) if !ip.contains(':') => ip,
        _ => addr,
    }
}

/// "ip:port" 或 "[v6]:port" 的 port；無法解析 → None。
pub fn address_port(addr: &str) -> Option<u16> {
    addr.rsplit_once(':')?.1.parse().ok()
}

/// docker API 埠（M4 D-12）：daemon 探針的目標，也是 R84 的 host 保護類目標。
pub const DOCKER_API_PORTS: [u16; 2] = [2375, 2376];

/// M5 出關整合修正包 P8a（owner R83）：daemon docker API 探針每次發出 TCP 連線時寫入的樣本狀態
/// （`EgressSampleRecord.socket_state`；不是 `/proc/net` 的 st 欄）。`local_addr` 為探針 socket 的本地
/// `IP:port`、`remote_addr` 為目標、`observed_unix_ms` 為發出連線的時間。
pub const DOCKER_PROBE_TCP_STATE: &str = "docker-probe";

/// M5 出關整合修正包 P8a（owner R83）：daemon 探針解析 `host.docker.internal`（`getent ahosts`）時寫入的
/// 時窗樣本狀態；拿不到本地埠，`observed_unix_ms` 為開始解析的時間，時窗長度為探針期限。
pub const DOCKER_PROBE_DNS_STATE: &str = "docker-probe-dns";

/// R83：樣本是否為 daemon docker API 探針自己留下的紀錄。這類樣本只作探針豁免的正面證據，
/// 不是 `/proc/net` 取樣：不得用於 job 歸屬、`NoSamples` 判定或取樣器存活判定。
pub fn docker_probe_sample(sample: &EgressSampleRecord) -> bool {
    sample.job.is_none()
        && matches!(
            sample.socket_state.as_str(),
            DOCKER_PROBE_TCP_STATE | DOCKER_PROBE_DNS_STATE
        )
}

/// M5 出關整合修正包 P8a（owner R84）：遠端是否為 host 保護類目標（docker API，遠端埠 2375／2376）。
/// 判定結果（`EgressVerdict::Violation`）只帶遠端位址、不帶容器端位址，無法核對「容器所在網段的閘道」，
/// 因此只看埠：任何遠端的 2375／2376 都算（較寬，寧誤擋）。對到探針樣本的事件在判定前已排除。
pub fn docker_api_target(remote_addr: &str) -> bool {
    address_port(remote_addr).is_some_and(|port| DOCKER_API_PORTS.contains(&port))
}

/// R84：外連判定是否含 host 保護違規（`Violation` 的遠端含 docker API 目標）；仍擋定稿鎖 (t)。
pub fn host_protection_violation(verdict: &EgressVerdict) -> bool {
    matches!(
        verdict,
        EgressVerdict::Violation { remote_addrs, .. }
            if remote_addrs.iter().any(|addr| docker_api_target(addr))
    )
}

/// R84：只記錄、揭露而不擋定稿的外連判定：不含 host 保護目標的 `Violation`（job 或容器層皆同）。
/// `Clean` 不需揭露；`NoHostEvidence`、`NoSamples`（證據缺漏）與 `JudgmentProxyBypass` 不屬此類，仍擋定稿。
pub fn disclosed_egress(verdict: &EgressVerdict) -> bool {
    matches!(verdict, EgressVerdict::Violation { .. }) && !host_protection_violation(verdict)
}

/// R84：判定是否擋出關（定稿鎖 (t)、正式入口的 `blocking`、doctor 的嚴重度共用）。`Clean` 與只需揭露的
/// `Violation` 不擋；host 保護違規、`JudgmentProxyBypass`（保護 JEV 金鑰不外流）與證據缺漏
/// （`NoHostEvidence`／`NoSamples`）照舊擋。
pub fn egress_verdict_blocks(verdict: &EgressVerdict) -> bool {
    *verdict != EgressVerdict::Clean && !disclosed_egress(verdict)
}

/// R84 的歷史判定只需記住三件事。是否有可揭露的違規須看到最後一筆才能確定。
#[derive(Default)]
pub struct EgressHistoryFacts {
    suspect: bool,
    disclosed: bool,
    protected_or_bypassed: bool,
}

impl EgressHistoryFacts {
    pub fn observe(&mut self, verdict: &EgressVerdict, suspect: bool) {
        self.suspect |= suspect;
        match verdict {
            EgressVerdict::Violation { .. } if disclosed_egress(verdict) => self.disclosed = true,
            EgressVerdict::Violation { .. } | EgressVerdict::JudgmentProxyBypass { .. } => {
                self.protected_or_bypassed = true;
            }
            EgressVerdict::Clean | EgressVerdict::NoHostEvidence | EgressVerdict::NoSamples => {}
        }
    }

    pub fn suspect(&self) -> bool {
        self.suspect
    }

    pub fn disclosed(&self) -> bool {
        self.disclosed
    }

    pub fn blocks(&self) -> bool {
        self.protected_or_bypassed || (self.suspect && !self.disclosed)
    }
}

/// R84：一組歷史判定（同一 job 的全部 session，或容器層）是否擋出關。歷史仍具黏著性，後來的 `Clean`
/// 不得洗除：host 保護違規與 `JudgmentProxyBypass` 一律擋；`egress_suspect` 為真、這組歷史卻沒有任何可揭露的
/// `Violation` 能解釋它，無法分類，fail-closed。可揭露的歷史 `Violation` 只揭露。
pub fn egress_history_blocks(records: &[&EgressVerdictRecord]) -> bool {
    let mut status = EgressHistoryFacts::default();
    for record in records {
        status.observe(&record.verdict, record.egress_suspect);
        if status.protected_or_bypassed {
            return true;
        }
    }
    status.blocks()
}

/// 時間落在放行代理事件的 `[opened−slack, closed+slack]`。
fn allowed_proxy_window(proxy: &JudgmentProxyEventRecord, slack_ms: u64) -> Option<(u64, u64)> {
    proxy.refusal.is_none().then(|| {
        (
            proxy.opened_unix_ms.saturating_sub(slack_ms),
            proxy.closed_unix_ms.saturating_add(slack_ms),
        )
    })
}

fn during_allowed_proxy(at: u64, proxy: &JudgmentProxyEventRecord, slack_ms: u64) -> bool {
    allowed_proxy_window(proxy, slack_ms).is_some_and(|window| within(at, window))
}

// 依起點排序後，保留截至每一筆最晚的終點。包含、交疊、亂序的時窗都只須搜尋一次。
#[derive(Default)]
struct EventWindows(Vec<(u64, u64)>);

impl EventWindows {
    fn push(&mut self, window: (u64, u64)) {
        if let Some(last) = self.0.last_mut() {
            if within(window.0, *last) {
                last.1 = last.1.max(window.1);
                return;
            }
        }
        self.0.push(window);
    }

    fn index(&mut self) {
        self.0.sort_unstable();
        let mut latest = 0;
        for (_, end) in &mut self.0 {
            latest = latest.max(*end);
            *end = latest;
        }
    }

    fn contains(&self, at: u64) -> bool {
        let pos = self.0.partition_point(|&(start, _)| start <= at);
        pos != 0 && self.0[pos - 1].1 >= at
    }
}

/// 從同一份 SQLite snapshot 逐列收集放行證據，供 job、容器事件與 UID 取樣共用。
/// 位址依原字串比對。只有 DNS 查詢名和代理目標忽略 ASCII 大小寫。
#[derive(Default)]
pub struct JudgmentProxyFacts {
    upstreams: BTreeMap<String, EventWindows>,
    queries: BTreeMap<String, EventWindows>,
    remotes: BTreeSet<String>,
    dns_samples: EventWindows,
}

impl<T: std::borrow::Borrow<JudgmentProxyEventRecord>> FromIterator<T> for JudgmentProxyFacts {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        let mut evidence = Self::default();
        for record in iter {
            let proxy = record.borrow();
            let Some(window) = allowed_proxy_window(proxy, 500) else {
                continue;
            };
            if let Some(addr) = &proxy.upstream_local_addr {
                evidence
                    .upstreams
                    .entry(addr.clone())
                    .or_default()
                    .push(window);
            }
            if let Some(target) = &proxy.target {
                evidence
                    .queries
                    .entry(address_ip(target).to_ascii_lowercase())
                    .or_default()
                    .push(window);
            }
            // 遠端 socket 不限時窗。DNS 取樣每 2 秒一次，與 host 事件的 ±500ms 不同。
            if let Some(addr) = &proxy.upstream_remote_addr {
                evidence.remotes.insert(addr.clone());
            }
            if let Some(sample) = allowed_proxy_window(proxy, 2_000) {
                evidence.dns_samples.push(sample);
            }
        }
        for times in evidence
            .upstreams
            .values_mut()
            .chain(evidence.queries.values_mut())
        {
            times.index();
        }
        evidence.dns_samples.index();
        evidence
    }
}

impl JudgmentProxyFacts {
    /// Some 已由代理規則決定，None 則交各 job 或無主事件的白名單。
    pub fn allows(
        &self,
        event: &EgressHostEventRecord,
        provider_hosts: &BTreeSet<String>,
    ) -> Option<bool> {
        let at = event.observed_unix_ms;
        proxy_decision(
            event,
            provider_hosts,
            || {
                self.upstreams
                    .get(&event.container_addr)
                    .is_some_and(|times| times.contains(at))
            },
            |name| {
                self.queries
                    .get(&name.to_ascii_lowercase())
                    .is_some_and(|times| times.contains(at))
            },
        )
    }

    /// 判斷 UID 只能連本機代理。代理 UID 只能連放行的上游，或在放行時窗內解析 DNS。
    pub fn disclose(&self, judgment_uid: u32, sample: &EgressSampleRecord) -> bool {
        let judgment = sample.uid == Some(judgment_uid);
        if (!judgment && sample.uid != Some(JUDGMENT_PROXY_UID))
            || remote_class(&sample.remote_addr) != RemoteClass::External
            || docker_probe_sample(sample)
        {
            return false;
        }
        judgment
            || !(self.remotes.contains(&sample.remote_addr)
                || (address_port(&sample.remote_addr) == Some(53)
                    && self.dns_samples.contains(sample.observed_unix_ms)))
    }
}

// §9.3(6) F4(b) 未等到 ClientHello 的無名事件也可對到代理上游 socket。
// F4(a) 代理 DNS 走另一個 socket，只有無 SNI、遠端埠 53 才能比對查詢名。
fn proxy_decision(
    event: &EgressHostEventRecord,
    hosts: &BTreeSet<String>,
    upstream: impl FnOnce() -> bool,
    lookup: impl FnOnce(&str) -> bool,
) -> Option<bool> {
    match event_host(event) {
        None => upstream().then_some(true),
        Some(name) if hosts.contains(name) => Some(
            upstream()
                || (event.sni.is_none()
                    && address_port(&event.remote_addr) == Some(53)
                    && lookup(name)),
        ),
        _ => None,
    }
}

// 只判斷單筆 host 事件時直接比對，不複製歷史。
fn proxy_egress_allowed(
    event: &EgressHostEventRecord,
    proxies: &[JudgmentProxyEventRecord],
    hosts: &BTreeSet<String>,
) -> Option<bool> {
    let active = |proxy| during_allowed_proxy(event.observed_unix_ms, proxy, 500);
    proxy_decision(
        event,
        hosts,
        || {
            proxies
                .iter()
                .any(|p| p.upstream_local_addr.as_ref() == Some(&event.container_addr) && active(p))
        },
        |name| {
            proxies.iter().any(|p| {
                p.target
                    .as_deref()
                    .is_some_and(|target| address_ip(target).eq_ignore_ascii_case(name))
                    && active(p)
            })
        },
    )
}

/// §9.3(6)（實作期修訂 F4）：事件是否為 JEV 代理自身的流量。provider 名稱的事件須對到放行代理事件；
/// 無名列只看上游位址；帶其他名稱的列一律不是（同一 socket 上的非 provider SNI 仍依名稱判定）。
pub fn judgment_proxy_traffic(
    event: &EgressHostEventRecord,
    proxy_events: &[JudgmentProxyEventRecord],
    provider_hosts: &BTreeSet<String>,
) -> bool {
    proxy_egress_allowed(event, proxy_events, provider_hosts) == Some(true)
}

/// 樣本遠端位址的分類（"ip:port"／"[v6]:port"；IPv4-mapped 視同 IPv4）。
fn remote_class(addr: &str) -> RemoteClass {
    let ip = match address_ip(addr).parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V6(v6)) => match v6.to_ipv4_mapped() {
            Some(v4) => std::net::IpAddr::V4(v4),
            None => std::net::IpAddr::V6(v6),
        },
        Ok(ip) => ip,
        Err(_) => return RemoteClass::External, // 無法解析 → fail-closed 視為外連
    };
    if ip.is_unspecified() {
        RemoteClass::Unconnected
    } else if ip.is_loopback() {
        RemoteClass::Loopback
    } else {
        RemoteClass::External
    }
}

#[derive(PartialEq, Eq)]
enum RemoteClass {
    Unconnected, // LISTEN／未連線的 UDP（0.0.0.0:0、[::]:0）：沒有對端，不是外連
    Loopback,
    External,
}

fn within(at: u64, window: (u64, u64)) -> bool {
    at >= window.0 && at <= window.1
}

// 保留第一次出現的順序。只以借用的字串查重，避免每遇到新位址就重掃整份清單。
#[derive(Default)]
struct Distinct<'a> {
    seen: BTreeSet<&'a str>,
    values: Vec<String>,
}

impl<'a> Distinct<'a> {
    fn push(&mut self, value: &'a str) {
        if self.seen.insert(value) {
            self.values.push(value.to_owned());
        }
    }
}

/// job 與 gate 對已判定違規的 host 事件使用相同的揭露順序。
pub fn job_egress_violations<'a>(
    job: &JobRef,
    violations: impl Iterator<Item = &'a EgressHostEventRecord>,
) -> EgressVerdict {
    let mut remote_addrs = Distinct::default();
    let mut hosts = Distinct::default();
    for event in violations {
        remote_addrs.push(&event.remote_addr);
        if let Some(host) = event_host(event) {
            hosts.push(host);
        }
    }
    if remote_addrs.values.is_empty() {
        EgressVerdict::Clean
    } else {
        EgressVerdict::Violation {
            job: Some(job.clone()),
            remote_addrs: remote_addrs.values,
            hosts: hosts.values,
        }
    }
}

/// 判定以 host 端紀錄為主，取樣器只作 job 歸因與輔助；任一來源缺 → NoHostEvidence／NoSamples。
#[allow(clippy::too_many_arguments)]
pub fn egress_verdict(
    job: &JobRef,
    window: (u64, u64),
    samples: &[EgressSampleRecord],
    host_events: &[EgressHostEventRecord],
    allowlist_hosts: &BTreeSet<String>,
    allowlist_ips: &BTreeSet<String>,
    proxy_events: &[JudgmentProxyEventRecord],
    provider_hosts: &BTreeSet<String>,
) -> EgressVerdict {
    egress_verdict_with(
        job,
        window,
        samples,
        host_events,
        proxy_events,
        provider_hosts,
        |_, event| match event_host(event) {
            Some(host) => allowlist_hosts.contains(host),
            None => allowlist_ips.contains(address_ip(&event.remote_addr)),
        },
    )
}

/// 與 [`egress_verdict`] 相同，但非 provider 事件由 `allowed(索引, 事件)` 判定（索引指 `host_events`）。
/// 呼叫端以此對不同歸屬的事件套用不同白名單（實作期修訂 R64：無明確 owner 者對照各 harness 白名單聯集）。
/// provider 名稱的事件一律須對到放行代理事件；無名列對到代理上游 socket 即屬代理（F4(b)），否則交 `allowed`。
pub fn egress_verdict_with(
    job: &JobRef,
    window: (u64, u64),
    samples: &[EgressSampleRecord],
    host_events: &[EgressHostEventRecord],
    proxy_events: &[JudgmentProxyEventRecord],
    provider_hosts: &BTreeSet<String>,
    allowed: impl Fn(usize, &EgressHostEventRecord) -> bool,
) -> EgressVerdict {
    let evidence: JudgmentProxyFacts = proxy_events.iter().collect();
    egress_verdict_with_attribution(
        job,
        window,
        samples
            .iter()
            .filter_map(|sample| Some((sample.job.as_ref()?, sample.observed_unix_ms))),
        host_events.iter().enumerate(),
        |index, event| {
            evidence
                .allows(event, provider_hosts)
                .unwrap_or_else(|| allowed(index, event))
        },
    )
}

/// 以借用的事件及其歸屬直接判定。呼叫端先依 [`JudgmentProxyFacts::allows`] 判斷代理流量，
/// 尚未決定的事件再套用白名單。先檢查證據完整性，違規仍依第一次出現順序揭露。
pub fn egress_verdict_with_attribution<'a, 'b, T>(
    job: &JobRef,
    window: (u64, u64),
    mut samples: impl Iterator<Item = (&'b JobRef, u64)>,
    host_events: impl Iterator<Item = (T, &'a EgressHostEventRecord)>,
    allowed: impl Fn(T, &EgressHostEventRecord) -> bool,
) -> EgressVerdict {
    let mut events = host_events
        .filter(|(_, event)| within(event.observed_unix_ms, window))
        .peekable();
    if events.peek().is_none() {
        return EgressVerdict::NoHostEvidence;
    }
    if !samples.any(|(owner, at)| owner == job && within(at, window)) {
        return EgressVerdict::NoSamples;
    }
    job_egress_violations(
        job,
        events.filter_map(|(index, event)| (!allowed(index, event)).then_some(event)),
    )
}

/// 固定服務 UID `judgment-proxy`（§3、§10.6）：容器內 CONNECT 代理的對外 socket 擁有者。
const JUDGMENT_PROXY_UID: u32 = 23_014;

/// 容器層（daemon 主體）外連判定，涵蓋試跑全期。
#[allow(clippy::too_many_arguments)]
pub fn container_egress_verdict(
    window: (u64, u64),
    host_events: &[EgressHostEventRecord],
    samples: &[EgressSampleRecord],
    proxy_events: &[JudgmentProxyEventRecord],
    provider_hosts: &BTreeSet<String>,
    daemon_hosts: &BTreeSet<String>,
    judgment_uid: u32,
    job_windows: &[(JobRef, u64, u64)],
) -> Vec<EgressVerdict> {
    container_egress_verdict_with(
        window,
        host_events,
        samples,
        proxy_events,
        provider_hosts,
        judgment_uid,
        job_windows,
        |event| event_host(event).is_some_and(|host| daemon_hosts.contains(host)),
        |_| false,
    )
}

/// 與 [`container_egress_verdict`] 相同，但 daemon 白名單由 `daemon_allowed` 判定（實作期修訂 R65：併入各
/// harness 白名單與 docker 探針特徵），`service_owned` 為真的事件（取樣確認由服務 UID 持有，F3b）即使落在
/// job 時窗內也由容器層判定，不留無人判定的缺口。provider 事件與代理上游的無名列不交給這兩個判定。
#[allow(clippy::too_many_arguments)]
pub fn container_egress_verdict_with(
    window: (u64, u64),
    host_events: &[EgressHostEventRecord],
    samples: &[EgressSampleRecord],
    proxy_events: &[JudgmentProxyEventRecord],
    provider_hosts: &BTreeSet<String>,
    judgment_uid: u32,
    job_windows: &[(JobRef, u64, u64)],
    daemon_allowed: impl Fn(&EgressHostEventRecord) -> bool,
    service_owned: impl Fn(&EgressHostEventRecord) -> bool,
) -> Vec<EgressVerdict> {
    let evidence: JudgmentProxyFacts = proxy_events.iter().collect();
    evidence.container_verdict(
        window,
        host_events,
        samples,
        provider_hosts,
        judgment_uid,
        job_windows,
        daemon_allowed,
        service_owned,
    )
}

impl JudgmentProxyFacts {
    /// 套用 [`container_egress_verdict_with`] 的判定，重用與 job 相同的放行證據。
    #[allow(clippy::too_many_arguments)]
    pub fn container_verdict(
        &self,
        window: (u64, u64),
        host_events: &[EgressHostEventRecord],
        samples: &[EgressSampleRecord],
        provider_hosts: &BTreeSet<String>,
        judgment_uid: u32,
        job_windows: &[(JobRef, u64, u64)],
        daemon_allowed: impl Fn(&EgressHostEventRecord) -> bool,
        service_owned: impl Fn(&EgressHostEventRecord) -> bool,
    ) -> Vec<EgressVerdict> {
        let mut events = host_events
            .iter()
            .filter(|event| within(event.observed_unix_ms, window))
            .peekable();
        let no_events = events.peek().is_none();
        // 少量事件或 job 直接比對。前幾個時窗就能歸屬的事件不必為其餘 job 建索引。
        let cut = if host_events.len() < 16 || job_windows.len() < 16 {
            job_windows.len()
        } else {
            8
        };
        let (first, rest) = job_windows.split_at(cut);
        let mut times = None;
        let mut in_job = |at| {
            if first
                .iter()
                .any(|&(_, start, end)| within(at, (start, end)))
            {
                return true;
            }
            if rest.is_empty() {
                return false;
            }
            times
                .get_or_insert_with(|| {
                    let mut indexed = EventWindows::default();
                    for &(_, start, end) in rest {
                        if start <= end {
                            indexed.push((start, end));
                        }
                    }
                    indexed.index();
                    indexed
                })
                .contains(at)
        };
        let mut bypass_addrs = Distinct::default();
        let mut bypass_hosts = Distinct::default();
        let mut remote_addrs = Distinct::default();
        let mut hosts = Distinct::default();
        for event in events {
            if let Some(allowed) = self.allows(event, provider_hosts) {
                if !allowed {
                    bypass_addrs.push(&event.container_addr);
                    bypass_hosts
                        .push(event_host(event).expect("只有 provider 端點會判定為繞過代理"));
                }
                continue;
            }
            if daemon_allowed(event) {
                continue;
            }
            if !service_owned(event) && in_job(event.observed_unix_ms) {
                continue;
            }
            remote_addrs.push(&event.remote_addr);
            if let Some(host) = event_host(event) {
                hosts.push(host);
            }
        }
        // 容器內取樣器（§9.3 第 6 點、§10.6）：judgment UID 只能連 loopback 的代理，非 loopback → 繞過代理；
        // 代理 UID 只能連放行代理事件的 upstream_remote_addr（api.typesafe.ai 解析出的位址），其餘 → 容器層違規。
        // 樣本沒有容器端位址，繞過時以遠端位址記入 local_addrs。其他 UID（job、forge）由 egress_verdict 判定。
        // R83：daemon docker 探針的樣本不是 /proc/net 取樣，不參與這裡的 UID 判定。
        for sample in samples.iter().filter(|sample| {
            within(sample.observed_unix_ms, window) && self.disclose(judgment_uid, sample)
        }) {
            if sample.uid == Some(judgment_uid) {
                bypass_addrs.push(&sample.remote_addr);
            } else {
                remote_addrs.push(&sample.remote_addr);
            }
        }
        let mut verdicts = Vec::new();
        if no_events {
            verdicts.push(EgressVerdict::NoHostEvidence);
        }
        if !bypass_addrs.values.is_empty() {
            verdicts.push(EgressVerdict::JudgmentProxyBypass {
                local_addrs: bypass_addrs.values,
                hosts: bypass_hosts.values,
            });
        }
        if !remote_addrs.values.is_empty() {
            verdicts.push(EgressVerdict::Violation {
                job: None,
                remote_addrs: remote_addrs.values,
                hosts: hosts.values,
            });
        }
        verdicts
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::judgment_provider::JudgmentProxyRefusalReason;

    fn envelope() -> TrialEnvelopeRecord {
        crate::measurement::tests::sample_freeze().envelope
    }

    fn job(name: &str) -> JobRef {
        JobRef {
            job: crate::ids::JobId(name.into()),
            attempt: 1,
        }
    }

    #[test]
    fn m5_env1_envelope_condition_thresholds() {
        let envelope = envelope();
        assert_eq!(
            envelope_condition(7_900, &envelope),
            EnvelopeCondition::Within
        );
        assert_eq!(
            envelope_condition(7_999, &envelope),
            EnvelopeCondition::Within
        );
        assert_eq!(
            envelope_condition(8_000, &envelope),
            EnvelopeCondition::Warn
        );
        assert_eq!(
            envelope_condition(9_999, &envelope),
            EnvelopeCondition::Warn
        );
        assert_eq!(
            envelope_condition(10_000, &envelope),
            EnvelopeCondition::Suspended
        );
        assert_eq!(
            envelope_condition(12_000, &envelope),
            EnvelopeCondition::Suspended
        );
    }

    #[test]
    fn m5_thr3_consecutive_429_enters_cooling() {
        let envelope = envelope();
        assert_eq!(throttle_condition(5, 0, &envelope), ThrottleCondition::Open);
        assert_eq!(
            throttle_condition(6, 0, &envelope),
            ThrottleCondition::Cooling
        );
        assert_eq!(
            throttle_condition(6, 7_200, &envelope),
            ThrottleCondition::SuspendThresholdReached
        );
        assert_eq!(
            throttle_condition(0, 7_200, &envelope),
            ThrottleCondition::SuspendThresholdReached
        );
    }

    fn all_checks(
        outcome: ReadinessOutcomeKind,
    ) -> Vec<(ReadinessCheckKind, ReadinessOutcomeKind, String)> {
        [
            ReadinessCheckKind::RcBuildId,
            ReadinessCheckKind::SchemaVersion,
            ReadinessCheckKind::Credentials,
            ReadinessCheckKind::CopilotState,
            ReadinessCheckKind::HarnessDiscovery,
            ReadinessCheckKind::QuotaSnapshot,
            ReadinessCheckKind::Disk,
            ReadinessCheckKind::Load,
            ReadinessCheckKind::FlakyPrerequisite,
            ReadinessCheckKind::IssueSupply,
            ReadinessCheckKind::ClockSkew,
            ReadinessCheckKind::EgressSampler,
            ReadinessCheckKind::TrialBranch,
            ReadinessCheckKind::HostEgressCapture,
            ReadinessCheckKind::TierCoverage,
            ReadinessCheckKind::CredentialScope,
            ReadinessCheckKind::JudgmentProvider,
            ReadinessCheckKind::FollowUpPolicy,
        ]
        .into_iter()
        .map(|kind| (kind, outcome, "ok".to_owned()))
        .collect()
    }

    #[test]
    fn evaluate_readiness_requires_every_check_without_fail() {
        assert!(evaluate_readiness(all_checks(ReadinessOutcomeKind::Pass)).ready);
        let mut noted = all_checks(ReadinessOutcomeKind::Pass);
        noted[7].1 = ReadinessOutcomeKind::Note;
        assert!(evaluate_readiness(noted).ready, "Note 不擋");
        let mut failed = all_checks(ReadinessOutcomeKind::Pass);
        failed[2].1 = ReadinessOutcomeKind::Fail;
        let view = evaluate_readiness(failed.clone());
        assert!(!view.ready);
        assert_eq!(view.checks, failed);
        let mut missing = all_checks(ReadinessOutcomeKind::Pass);
        missing.pop();
        assert!(!evaluate_readiness(missing).ready, "缺項不得視為就緒");
    }

    fn probe(checkpoint: JobCheckpointKind, denied: u32) -> IsolationProbeRecord {
        IsolationProbeRecord {
            job: job("job"),
            checkpoint,
            uid: 23_001,
            attempts: 4,
            denied,
            leaked: Vec::new(),
            residue_found: 0,
        }
    }

    #[test]
    fn isolation_verdict_is_fail_closed() {
        let before = probe(JobCheckpointKind::BeforeAgent, 4);
        let after = probe(JobCheckpointKind::AgentExited, 4);
        let id = job("job");
        assert_eq!(
            isolation_verdict(Some(&before), Some(&after), &id),
            IsolationVerdict::Clean
        );
        assert_eq!(
            isolation_verdict(None, Some(&after), &id),
            IsolationVerdict::Missing { job: id.clone() }
        );
        assert_eq!(
            isolation_verdict(Some(&before), None, &id),
            IsolationVerdict::Missing { job: id.clone() }
        );
        let mut leaked = after.clone();
        leaked.leaked = vec!["/claim/peer".into()];
        assert_eq!(
            isolation_verdict(Some(&before), Some(&leaked), &id),
            IsolationVerdict::Leak {
                job: id.clone(),
                paths: vec!["/claim/peer".into()]
            }
        );
        let mut residue = before.clone();
        residue.residue_found = 2;
        assert_eq!(
            isolation_verdict(Some(&residue), Some(&after), &id),
            IsolationVerdict::Residue {
                job: id.clone(),
                count: 2
            }
        );
        assert_eq!(
            isolation_verdict(
                Some(&before),
                Some(&probe(JobCheckpointKind::AgentExited, 3)),
                &id
            ),
            IsolationVerdict::Diverged { job: id }
        );
    }

    fn sample(job_name: Option<&str>, at: u64, remote: &str) -> EgressSampleRecord {
        EgressSampleRecord {
            job: job_name.map(job),
            proto: "tcp".into(),
            socket_state: "01".into(),
            observed_unix_ms: at,
            remote_addr: remote.into(),
            uid: None,
            local_addr: None,
        }
    }

    fn uid_sample(uid: u32, at: u64, remote: &str) -> EgressSampleRecord {
        EgressSampleRecord {
            uid: Some(uid),
            ..sample(None, at, remote)
        }
    }

    fn host(at: u64, container: &str, remote: &str, sni: Option<&str>) -> EgressHostEventRecord {
        EgressHostEventRecord {
            observed_unix_ms: at,
            container_addr: container.into(),
            remote_addr: remote.into(),
            proto: "tcp".into(),
            sni: sni.map(str::to_owned),
            dns_qname: None,
            session: "s1".into(),
        }
    }

    fn proxy_event(local: &str, opened: u64, closed: u64) -> JudgmentProxyEventRecord {
        JudgmentProxyEventRecord {
            event_id: "jpx-1".into(),
            peer_addr: "127.0.0.1:50000".into(),
            peer_uid: Some(23_013),
            target: Some("api.typesafe.ai:443".into()),
            refusal: None,
            upstream_local_addr: Some(local.into()),
            upstream_remote_addr: Some("203.0.113.9:443".into()),
            opened_unix_ms: opened,
            closed_unix_ms: closed,
            bytes_up: 1,
            bytes_down: 1,
            recorded_seq: crate::ids::Seq(1),
        }
    }

    #[test]
    fn egress_verdict_uses_host_evidence_and_attributes_proxy_calls() {
        let id = job("job");
        let window = (1_000, 9_000);
        let allow_hosts = BTreeSet::from(["api.anthropic.com".to_owned()]);
        let allow_ips = BTreeSet::from(["198.51.100.7".to_owned()]);
        let provider = BTreeSet::from(["api.typesafe.ai".to_owned()]);
        let samples = vec![sample(Some("job"), 2_000, "198.51.100.7:443")];
        let ok_host = vec![host(
            2_000,
            "172.17.0.2:40000",
            "198.51.100.7:443",
            Some("api.anthropic.com"),
        )];
        let verdict = |samples: &[EgressSampleRecord],
                       hosts: &[EgressHostEventRecord],
                       proxies: &[JudgmentProxyEventRecord]| {
            egress_verdict(
                &id,
                window,
                samples,
                hosts,
                &allow_hosts,
                &allow_ips,
                proxies,
                &provider,
            )
        };
        assert_eq!(verdict(&samples, &ok_host, &[]), EgressVerdict::Clean);
        assert_eq!(verdict(&samples, &[], &[]), EgressVerdict::NoHostEvidence);
        assert_eq!(verdict(&[], &ok_host, &[]), EgressVerdict::NoSamples);
        let no_sni = vec![host(2_000, "172.17.0.2:40001", "198.51.100.7:443", None)];
        assert_eq!(
            verdict(&samples, &no_sni, &[]),
            EgressVerdict::Clean,
            "無 SNI 以 IP 白名單比對"
        );
        let foreign = vec![host(
            2_000,
            "172.17.0.2:40002",
            "192.0.2.1:443",
            Some("evil.example"),
        )];
        assert_eq!(
            verdict(&samples, &foreign, &[]),
            EgressVerdict::Violation {
                job: Some(id.clone()),
                remote_addrs: vec!["192.0.2.1:443".into()],
                hosts: vec!["evil.example".into()],
            }
        );
        let jev = vec![host(
            3_000,
            "172.17.0.2:41000",
            "203.0.113.9:443",
            Some("api.typesafe.ai"),
        )];
        assert_eq!(
            verdict(
                &samples,
                &jev,
                &[proxy_event("172.17.0.2:41000", 2_800, 3_200)]
            ),
            EgressVerdict::Clean
        );
        assert!(
            matches!(
                verdict(&samples, &jev, &[]),
                EgressVerdict::Violation { .. }
            ),
            "對不到代理 → 歸 job"
        );
        let mut refused = proxy_event("172.17.0.2:41000", 2_800, 3_200);
        refused.refusal = Some(JudgmentProxyRefusalReason::HostNotAllowed);
        assert!(matches!(
            verdict(&samples, &jev, &[refused]),
            EgressVerdict::Violation { .. }
        ));
        let outside = vec![host(
            20_000,
            "172.17.0.2:40002",
            "192.0.2.1:443",
            Some("evil.example"),
        )];
        assert_eq!(
            verdict(&samples, &outside, &[]),
            EgressVerdict::NoHostEvidence,
            "時窗外事件不算"
        );
    }

    #[test]
    fn container_events_match_inclusive_job_windows_and_keep_service_ownership() {
        let mut windows = (0..128)
            .rev()
            .map(|n| (job("j"), n * 5, n * 5 + 2))
            .collect::<Vec<_>>();
        windows.extend([
            (job("empty"), 701, 700),
            (job("one"), 722, 722),
            (job("outer"), 67, 108),
            (job("inner"), 70, 72),
            (job("max"), u64::MAX, u64::MAX),
        ]);
        let events = [799, 788, 785, 771, 770, u64::MAX, u64::MAX - 1]
            .into_iter()
            .chain(0..750)
            .map(|at| host(at, "local", &at.to_string(), None))
            .collect::<Vec<_>>();
        for count in [0, 1, 15, 16, 17, 32, windows.len()] {
            let jobs = &windows[..count];
            let expected = events
                .iter()
                .filter(|event| {
                    let at = event.observed_unix_ms;
                    at % 7 != 0
                        && (at % 11 == 0 || !jobs.iter().any(|&(_, lo, hi)| lo <= at && at <= hi))
                })
                .map(|event| event.remote_addr.clone())
                .collect();
            let actual = JudgmentProxyFacts::default().container_verdict(
                (0, u64::MAX),
                &events,
                &[],
                &BTreeSet::new(),
                23_013,
                jobs,
                |event| event.observed_unix_ms % 7 == 0,
                |event| event.observed_unix_ms % 11 == 0,
            );
            assert_eq!(
                actual,
                vec![EgressVerdict::Violation {
                    job: None,
                    remote_addrs: expected,
                    hosts: Vec::new(),
                }],
                "{count}"
            );
        }
    }

    #[test]
    fn container_egress_verdict_flags_proxy_bypass_and_daemon_violations() {
        let provider = BTreeSet::from(["api.typesafe.ai".to_owned()]);
        let daemon = BTreeSet::from(["api.typesafe.ai".to_owned(), "api.github.com".to_owned()]);
        let jobs = vec![(job("job"), 1_000, 2_000)];
        let run = |hosts: &[EgressHostEventRecord], proxies: &[JudgmentProxyEventRecord]| {
            container_egress_verdict(
                (0, 10_000),
                hosts,
                &[],
                proxies,
                &provider,
                &daemon,
                23_013,
                &jobs,
            )
        };
        assert_eq!(run(&[], &[]), vec![EgressVerdict::NoHostEvidence]);
        let forge = host(
            5_000,
            "172.17.0.2:1",
            "140.82.0.1:443",
            Some("api.github.com"),
        );
        let in_job = host(1_500, "172.17.0.2:2", "192.0.2.1:443", Some("evil.example"));
        let jev = host(
            6_000,
            "172.17.0.2:3",
            "203.0.113.9:443",
            Some("api.typesafe.ai"),
        );
        assert!(run(
            &[forge.clone(), in_job, jev.clone()],
            &[proxy_event("172.17.0.2:3", 5_900, 6_100)]
        )
        .is_empty());
        assert_eq!(
            run(
                std::slice::from_ref(&jev),
                &[proxy_event("172.17.0.2:3", 7_000, 8_000)]
            ),
            vec![EgressVerdict::JudgmentProxyBypass {
                local_addrs: vec!["172.17.0.2:3".into()],
                hosts: vec!["api.typesafe.ai".into()],
            }]
        );
        let stray = host(5_000, "172.17.0.2:4", "192.0.2.1:443", Some("evil.example"));
        assert_eq!(
            run(&[forge, stray], &[]),
            vec![EgressVerdict::Violation {
                job: None,
                remote_addrs: vec!["192.0.2.1:443".into()],
                hosts: vec!["evil.example".into()],
            }]
        );
    }

    #[test]
    fn egress_sample_local_addr_is_additive_and_omitted_when_none() {
        let legacy = sample(None, 5, "192.0.2.1:443");
        let mut value = serde_json::to_value(&legacy).unwrap();
        assert!(value.get("local_addr").is_none());
        value["local_addr"] = serde_json::json!("10.89.0.2:40000");
        let parsed: EgressSampleRecord = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), value);
        value["local_addr"] = serde_json::Value::Null;
        let parsed: EgressSampleRecord = serde_json::from_value(value).unwrap();
        assert_eq!(parsed, legacy);
        assert_eq!(
            serde_json::to_value(parsed).unwrap(),
            serde_json::to_value(legacy).unwrap()
        );
    }

    #[test]
    fn egress_sample_uid_is_additive_and_omitted_when_none() {
        let legacy = r#"{"job":null,"proto":"tcp","socket_state":"01","observed_unix_ms":5,"remote_addr":"192.0.2.1:443"}"#;
        let parsed: EgressSampleRecord = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed, sample(None, 5, "192.0.2.1:443"));
        assert_eq!(parsed.uid, None);
        assert_eq!(
            serde_json::to_string(&parsed).unwrap(),
            legacy,
            "uid=None 不得改變既有序列化（digest 不變）"
        );
        let with_uid = uid_sample(23_013, 5, "192.0.2.1:443");
        let text = serde_json::to_string(&with_uid).unwrap();
        assert!(text.contains(r#""uid":23013"#), "{text}");
        assert_eq!(
            serde_json::from_str::<EgressSampleRecord>(&text).unwrap(),
            with_uid
        );
        assert!(
            serde_json::from_str::<EgressSampleRecord>(
                r#"{"job":null,"proto":"tcp","socket_state":"01","observed_unix_ms":5,"remote_addr":"x","pid":1}"#
            )
            .is_err(),
            "deny_unknown_fields 仍生效"
        );
    }

    #[test]
    fn m5_i0_isolation_incident_serde_roundtrip() {
        let parsed: SuspensionCauseKind = serde_json::from_str("\"isolation_incident\"").unwrap();
        assert_eq!(parsed, SuspensionCauseKind::IsolationIncident);
        assert_eq!(
            serde_json::to_string(&parsed).unwrap(),
            "\"isolation_incident\""
        );
    }

    #[test]
    fn m5_i0_suspension_legacy_tags_and_unknown_rejected() {
        for tag in [
            "envelope_trial_usage",
            "external_exhaustion",
            "provider_throttle",
            "manual",
        ] {
            let text = format!("\"{tag}\"");
            let parsed: SuspensionCauseKind = serde_json::from_str(&text).unwrap();
            assert_eq!(serde_json::to_string(&parsed).unwrap(), text);
        }
        assert!(serde_json::from_str::<SuspensionCauseKind>("\"unknown\"").is_err());
    }

    fn container_run(
        samples: &[EgressSampleRecord],
        hosts: &[EgressHostEventRecord],
        proxies: &[JudgmentProxyEventRecord],
    ) -> Vec<EgressVerdict> {
        let provider = BTreeSet::from(["api.typesafe.ai".to_owned()]);
        let daemon = BTreeSet::from(["api.typesafe.ai".to_owned(), "api.github.com".to_owned()]);
        container_egress_verdict(
            (0, 10_000),
            hosts,
            samples,
            proxies,
            &provider,
            &daemon,
            23_013,
            &[(job("job"), 1_000, 2_000)],
        )
    }

    fn forge_event() -> EgressHostEventRecord {
        host(
            5_000,
            "172.17.0.2:1",
            "140.82.0.1:443",
            Some("api.github.com"),
        )
    }

    #[test]
    fn container_egress_verdict_judgment_uid_samples_only_loopback() {
        let forge = [forge_event()];
        // 正例：judgment UID 只連代理（loopback）；LISTEN／未連線的 0.0.0.0:0 不是外連。
        let fine = [
            uid_sample(23_013, 3_000, "127.0.0.1:39443"),
            uid_sample(23_013, 3_000, "[::1]:39443"),
            uid_sample(23_013, 3_000, "[::ffff:127.0.0.1]:39443"),
            uid_sample(23_013, 3_000, "0.0.0.0:0"),
        ];
        assert!(container_run(&fine, &forge, &[]).is_empty());
        // 反例：judgment UID 的非 loopback socket → JudgmentProxyBypass（容器內偵測）。
        let direct = [
            uid_sample(23_013, 3_000, "203.0.113.9:443"),
            uid_sample(23_013, 3_100, "[2001:db8::1]:443"),
            uid_sample(23_013, 3_200, "203.0.113.9:443"),
            uid_sample(23_013, 3_300, "not-an-address"),
        ];
        assert_eq!(
            container_run(&direct, &forge, &[]),
            vec![EgressVerdict::JudgmentProxyBypass {
                local_addrs: vec![
                    "203.0.113.9:443".into(),
                    "[2001:db8::1]:443".into(),
                    "not-an-address".into(),
                ],
                hosts: Vec::new(),
            }],
            "無法解析的位址 fail-closed 視為非 loopback"
        );
        // 時窗外的樣本不算；其他 UID（含 uid 欄缺）不由本函式判定。
        let ignored = [
            uid_sample(23_013, 20_000, "203.0.113.9:443"),
            uid_sample(24_100, 3_000, "192.0.2.1:443"),
            sample(None, 3_000, "192.0.2.1:443"),
        ];
        assert!(container_run(&ignored, &forge, &[]).is_empty());
        // host 端缺時仍回 NoHostEvidence，且不吞掉容器內偵測到的繞過。
        assert_eq!(
            container_run(&direct[..1], &[], &[]),
            vec![
                EgressVerdict::NoHostEvidence,
                EgressVerdict::JudgmentProxyBypass {
                    local_addrs: vec!["203.0.113.9:443".into()],
                    hosts: Vec::new(),
                },
            ]
        );
        assert_eq!(
            container_run(&[], &[], &[]),
            vec![EgressVerdict::NoHostEvidence]
        );
    }

    #[test]
    fn proxy_batches_match_single_events_with_dns_and_reused_sockets() {
        let mut refused = proxy_event("denied", 1, u64::MAX);
        refused.refusal =
            Some(crate::judgment_provider::JudgmentProxyRefusalReason::HostNotAllowed);
        let mut dns = proxy_event("dns", 8_000, 8_500);
        dns.target = Some("Api.TYPESAFE.ai:443".into());
        dns.upstream_local_addr = None;
        let mut proxies = vec![
            proxy_event("same", 4_000, 5_000),
            proxy_event("same", 2_000, 6_000),
            proxy_event("same", 1, 2),
            proxy_event("last", u64::MAX - 1, u64::MAX),
            refused.clone(),
            dns,
        ];
        proxies.resize(32, refused);
        let providers = BTreeSet::from(["api.typesafe.ai".to_owned()]);
        let mut events = vec![];
        for at in [
            0,
            502,
            503,
            1_499,
            1_500,
            5_501,
            6_500,
            6_501,
            7_499,
            7_500,
            9_000,
            9_001,
            u64::MAX,
        ] {
            for addr in ["same", "denied", "last"] {
                for name in [None, Some("api.typesafe.ai"), Some("other")] {
                    events.push(host(at, addr, "203.0.113.9:443", name));
                    for remote in ["203.0.113.9:53", "[::1]:53", "203.0.113.9:54"] {
                        let mut query = host(at, addr, remote, name);
                        query.dns_qname = Some("api.typesafe.ai".into());
                        events.push(query);
                    }
                }
            }
        }
        events.reverse();
        let evidence: JudgmentProxyFacts = proxies.iter().collect();
        for event in &events {
            let decision = evidence.allows(event, &providers);
            let expected = if judgment_proxy_traffic(event, &proxies, &providers) {
                Some(true)
            } else if event_host(event) == Some("api.typesafe.ai") {
                Some(false)
            } else {
                None
            };
            assert_eq!(decision, expected, "{event:?}");
        }
    }

    #[test]
    fn proxy_dns_matches_inclusive_overlapping_windows_and_excludes_refusals() {
        let mut refused = proxy_event("refused", 25_000, 31_000);
        refused.refusal =
            Some(crate::judgment_provider::JudgmentProxyRefusalReason::HostNotAllowed);
        let proxies = [
            proxy_event("inner", 9_000, 11_000),
            proxy_event("late", u64::MAX - 1, u64::MAX),
            refused,
            proxy_event("early", 1, 2),
            proxy_event("outer", 8_000, 20_000),
        ];
        let evidence: JudgmentProxyFacts = proxies.iter().collect();
        for at in [
            0,
            2_002,
            2_003,
            5_999,
            6_000,
            12_999,
            13_001,
            22_000,
            22_001,
            26_000,
            u64::MAX - 2_002,
            u64::MAX - 2_001,
            u64::MAX,
        ] {
            let sample = uid_sample(JUDGMENT_PROXY_UID, at, "192.0.2.1:53");
            let allowed = proxies.iter().any(|p| during_allowed_proxy(at, p, 2_000));
            assert_eq!(evidence.disclose(31_001, &sample), !allowed, "{at}");
            // UID 若重合，與原始判斷相同，優先視為判斷直接對外連線。
            assert!(evidence.disclose(JUDGMENT_PROXY_UID, &sample));
        }
    }

    #[test]
    fn container_egress_verdict_proxy_uid_samples_only_to_resolved_upstream() {
        let forge = [forge_event()];
        let allowed = proxy_event("172.17.0.2:41000", 2_800, 3_200);
        // 正例：代理 UID 的上游等於放行事件的 upstream_remote_addr（api.typesafe.ai 解析出的位址）；
        // 連入端（loopback）與 LISTEN 不是外連。
        let fine = [
            uid_sample(23_014, 3_000, "203.0.113.9:443"),
            uid_sample(23_014, 3_000, "127.0.0.1:50000"),
            uid_sample(23_014, 3_000, "0.0.0.0:0"),
        ];
        assert!(container_run(&fine, &forge, std::slice::from_ref(&allowed)).is_empty());
        // 反例：對不到任何放行事件的遠端 → Violation{job: None}（UnexpectedEgress）。
        let stray = [uid_sample(23_014, 3_000, "192.0.2.1:443")];
        assert_eq!(
            container_run(&stray, &forge, std::slice::from_ref(&allowed)),
            vec![EgressVerdict::Violation {
                job: None,
                remote_addrs: vec!["192.0.2.1:443".into()],
                hosts: Vec::new(),
            }]
        );
        // 反例：沒有代理事件，或只有被拒絕的事件 → 上游位址不合法。
        let upstream = [uid_sample(23_014, 3_000, "203.0.113.9:443")];
        let expected = vec![EgressVerdict::Violation {
            job: None,
            remote_addrs: vec!["203.0.113.9:443".into()],
            hosts: Vec::new(),
        }];
        assert_eq!(container_run(&upstream, &forge, &[]), expected);
        let mut refused = allowed.clone();
        refused.refusal = Some(JudgmentProxyRefusalReason::HostNotAllowed);
        assert_eq!(container_run(&upstream, &forge, &[refused]), expected);
        // 與 host 端的違規合併到同一筆 Violation{job: None}。
        let host_stray = host(
            5_000,
            "172.17.0.2:4",
            "198.51.100.1:443",
            Some("evil.example"),
        );
        assert_eq!(
            container_run(&stray, &[host_stray], &[]),
            vec![EgressVerdict::Violation {
                job: None,
                remote_addrs: vec!["198.51.100.1:443".into(), "192.0.2.1:443".into()],
                hosts: vec!["evil.example".into()],
            }]
        );
    }

    /// M5 出關整合修正包 P8a（owner R84）：只有 docker API 目標（遠端埠 2375／2376）的 Violation 屬 host 保護、
    /// 仍擋定稿；其他 Violation 只揭露。證據缺漏與代理繞過兩者皆不是（由定稿鎖照舊阻擋）。
    #[test]
    fn m5_p8a_r84_host_protection_and_disclosed_egress_classes() {
        let violation = |remote: &[&str]| EgressVerdict::Violation {
            job: Some(job("job")),
            remote_addrs: remote.iter().map(|addr| (*addr).to_owned()).collect(),
            hosts: vec!["third-party.example".into()],
        };
        for addr in ["172.17.0.1:2375", "172.18.0.1:2376", "[fd00::1]:2375"] {
            assert!(docker_api_target(addr), "{addr}");
        }
        for addr in [
            "172.17.0.1:443",
            "203.0.113.9:23750",
            "not-an-address",
            "[::1]:2377",
        ] {
            assert!(!docker_api_target(addr), "{addr}");
        }
        let model = violation(&["203.0.113.9:443"]);
        assert!(disclosed_egress(&model) && !host_protection_violation(&model));
        let docker = violation(&["203.0.113.9:443", "172.17.0.1:2375"]);
        assert!(host_protection_violation(&docker) && !disclosed_egress(&docker));
        for other in [
            EgressVerdict::Clean,
            EgressVerdict::NoSamples,
            EgressVerdict::NoHostEvidence,
            EgressVerdict::JudgmentProxyBypass {
                local_addrs: vec!["172.17.0.2:41000".into()],
                hosts: vec!["api.typesafe.ai".into()],
            },
        ] {
            assert!(
                !disclosed_egress(&other) && !host_protection_violation(&other),
                "{other:?}"
            );
            assert_eq!(
                egress_verdict_blocks(&other),
                other != EgressVerdict::Clean,
                "{other:?}"
            );
        }
        assert!(!egress_verdict_blocks(&model) && egress_verdict_blocks(&docker));

        // 歷史：可揭露的 Violation 解釋了之後黏著的 suspect；host 保護、代理繞過與無法解釋的 suspect 擋。
        let record = |suspect: bool, verdict: EgressVerdict| EgressVerdictRecord {
            session: "s1".into(),
            job: Some(job("job")),
            egress_suspect: suspect,
            verdict,
            recorded_unix: 1,
            recorded_seq: crate::ids::Seq(0),
        };
        let disclosed = record(true, model.clone());
        let sticky_clean = record(true, EgressVerdict::Clean);
        assert!(!egress_history_blocks(&[&disclosed, &sticky_clean]));
        assert!(
            egress_history_blocks(&[&sticky_clean]),
            "無法解釋的 suspect"
        );
        assert!(egress_history_blocks(&[&disclosed, &record(true, docker)]));
        let bypass = record(
            true,
            EgressVerdict::JudgmentProxyBypass {
                local_addrs: vec!["172.17.0.2:41000".into()],
                hosts: Vec::new(),
            },
        );
        assert!(egress_history_blocks(&[&disclosed, &bypass]));
        assert!(!egress_history_blocks(&[&record(
            false,
            EgressVerdict::Clean
        )]));
    }

    #[test]
    fn streaming_egress_history_matches_the_complete_set_in_any_order() {
        let violation = |addr: &str| EgressVerdict::Violation {
            job: None,
            remote_addrs: vec![addr.into()],
            hosts: vec![],
        };
        let verdicts = [
            EgressVerdict::Clean,
            EgressVerdict::NoSamples,
            EgressVerdict::NoHostEvidence,
            violation("192.0.2.1:443"),
            violation("192.0.2.1:2376"),
            EgressVerdict::JudgmentProxyBypass {
                local_addrs: vec![],
                hosts: vec![],
            },
        ];
        for first in &verdicts {
            for second in &verdicts {
                for third in &verdicts {
                    let group = [first, second, third];
                    let explained = group.iter().any(|v| disclosed_egress(v));
                    let blocked = group.iter().any(|v| {
                        host_protection_violation(v)
                            || matches!(v, EgressVerdict::JudgmentProxyBypass { .. })
                    });
                    for mask in 0..8 {
                        let mut status = EgressHistoryFacts::default();
                        for (index, verdict) in group.iter().enumerate() {
                            status.observe(verdict, mask & (1 << index) != 0);
                        }
                        assert_eq!(status.suspect(), mask != 0);
                        assert_eq!(status.disclosed(), explained);
                        assert_eq!(status.blocks(), blocked || (mask != 0 && !explained));
                    }
                }
            }
        }
    }

    /// R83：daemon docker 探針的樣本不參與容器層的 UID 判定，也不算任何 job 的樣本（`NoSamples` 不翻轉）。
    #[test]
    fn m5_p8a_r83_docker_probe_samples_are_not_uid_or_job_samples() {
        let probe = |state: &str, uid: u32| EgressSampleRecord {
            socket_state: state.into(),
            local_addr: Some("172.17.0.2:40100".into()),
            ..uid_sample(uid, 3_000, "172.17.0.1:2375")
        };
        let tcp = probe(DOCKER_PROBE_TCP_STATE, 23_013);
        let dns = EgressSampleRecord {
            proto: "udp".into(),
            remote_addr: "host.docker.internal:53".into(),
            local_addr: None,
            ..probe(DOCKER_PROBE_DNS_STATE, 23_014)
        };
        assert!(docker_probe_sample(&tcp) && docker_probe_sample(&dns));
        // 只有 job 為 None 的探針狀態才是探針樣本；/proc/net 的狀態字不是。
        assert!(!docker_probe_sample(&EgressSampleRecord {
            job: Some(job("job")),
            ..tcp.clone()
        }));
        assert!(!docker_probe_sample(&uid_sample(
            0,
            3_000,
            "172.17.0.1:2375"
        )));
        // 即使 UID 欄恰為 judgment／代理 UID，也不產生繞過或容器層違規。
        assert!(container_run(&[tcp.clone(), dns.clone()], &[forge_event()], &[]).is_empty());
        // job 時窗內只有探針樣本 → 仍是 NoSamples，不得當 Clean。
        let id = job("job");
        let events = [host(
            2_000,
            "172.17.0.2:40000",
            "198.51.100.7:443",
            Some("api.anthropic.com"),
        )];
        assert_eq!(
            egress_verdict(
                &id,
                (1_000, 9_000),
                &[tcp, dns],
                &events,
                &BTreeSet::from(["api.anthropic.com".to_owned()]),
                &BTreeSet::new(),
                &[],
                &BTreeSet::new(),
            ),
            EgressVerdict::NoSamples
        );
    }
}

#[cfg(test)]
mod r105_f6_observation_tests {
    use super::*;

    #[test]
    fn r105_f6_observation_staleness_and_due_boundaries() {
        let last = 10_000;
        assert!(!envelope_observation_stale(last, last + 600));
        assert!(envelope_observation_stale(last, last + 601));
        assert!(
            !envelope_observation_stale(last, last - 60),
            "回跳 60 秒以內不算過期"
        );
        assert!(
            envelope_observation_stale(last, last - 61),
            "回跳超過容差算過期"
        );

        assert!(!envelope_observation_due(last, last + 299));
        assert!(envelope_observation_due(last, last + 300));
        assert!(!envelope_observation_due(last, last - 60));
        assert!(
            envelope_observation_due(last, last - 61),
            "回跳超過容差立即寫列"
        );
        assert_eq!(ENVELOPE_OBSERVATION_STALE_SECS, 600);
    }
}
