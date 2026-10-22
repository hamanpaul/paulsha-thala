//! M5 試跑包絡、節流、readiness、故障注入、隔離探針與外連的領域型別（規格 §4.8）。
//!
//! 型別與純函式由 WP1（`m5-domain-types`）交付；I/O 與接線歸各行為包。

use crate::agent::HarnessKind;
use crate::ids::ClaimId;
use crate::intervention::JobCheckpointKind;
use crate::job::JobRef;
use crate::judgment_provider::JudgmentProxyEventRecord;
use crate::measurement::ExitGateVerdict;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// 試跑額度包絡：寫進凍結檔（S-04）。對照臂、cohort、覆蓋樣本、注入 claim 共用。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrialEnvelopeRecord {
    pub per_harness: Vec<HarnessEnvelopeRecord>,
    pub per_claim_job_max: u32, // 暫定 24（planner＋builder＋reviewer；review 最多 8 輪）
    pub warn_basis_points: u16, // 8000
    pub suspend_basis_points: u16, // 10000
    pub max_consecutive_429: u32, // 暫定 6
    pub cooldown_secs: u64,     // 暫定 300
    pub throttle_suspend_secs: u64, // 暫定 7200
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessEnvelopeRecord {
    pub harness: HarnessKind,
    pub model: Option<String>,
    pub profile: Option<String>, // pi 的 api profile
    pub limit: EnvelopeLimitKind,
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
    pub checks: Vec<(ReadinessCheckKind, ReadinessOutcomeKind, String)>, // 說明不含憑證
    pub ready: bool,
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
    ReadinessView { checks, ready }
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
    leaked.sort();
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
fn address_ip(addr: &str) -> &str {
    if let Some(rest) = addr.strip_prefix('[') {
        return rest.split(']').next().unwrap_or(rest);
    }
    match addr.rsplit_once(':') {
        Some((ip, _)) if !ip.contains(':') => ip,
        _ => addr,
    }
}

/// provider 端點事件是否對得到一筆放行的代理事件（container_addr＝upstream_local_addr，時間 ±500ms）。
fn proxied(event: &EgressHostEventRecord, proxy_events: &[JudgmentProxyEventRecord]) -> bool {
    proxy_events.iter().any(|proxy| {
        proxy.refusal.is_none()
            && proxy.upstream_local_addr.as_deref() == Some(event.container_addr.as_str())
            && event.observed_unix_ms >= proxy.opened_unix_ms.saturating_sub(500)
            && event.observed_unix_ms <= proxy.closed_unix_ms.saturating_add(500)
    })
}

fn within(at: u64, window: (u64, u64)) -> bool {
    at >= window.0 && at <= window.1
}

fn push_unique(values: &mut Vec<String>, value: &str) {
    if !values.iter().any(|existing| existing == value) {
        values.push(value.to_owned());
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
    let events: Vec<_> = host_events
        .iter()
        .filter(|event| within(event.observed_unix_ms, window))
        .collect();
    if events.is_empty() {
        return EgressVerdict::NoHostEvidence;
    }
    if !samples
        .iter()
        .any(|sample| sample.job.as_ref() == Some(job) && within(sample.observed_unix_ms, window))
    {
        return EgressVerdict::NoSamples;
    }
    let mut remote_addrs = Vec::new();
    let mut hosts = Vec::new();
    for event in events {
        let host = event_host(event);
        let allowed = match host {
            Some(host) if provider_hosts.contains(host) => proxied(event, proxy_events),
            Some(host) => allowlist_hosts.contains(host),
            None => allowlist_ips.contains(address_ip(&event.remote_addr)),
        };
        if !allowed {
            push_unique(&mut remote_addrs, &event.remote_addr);
            if let Some(host) = host {
                push_unique(&mut hosts, host);
            }
        }
    }
    if remote_addrs.is_empty() {
        EgressVerdict::Clean
    } else {
        EgressVerdict::Violation {
            job: Some(job.clone()),
            remote_addrs,
            hosts,
        }
    }
}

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
    // EgressSampleRecord 不帶 uid 欄，容器內「judgment UID 的非 loopback socket」偵測無從由本函式判定
    // （規格缺漏，回報編排者）；samples 與 judgment_uid 保留於簽章，判定只以 host 端紀錄進行。
    let _ = (samples, judgment_uid);
    let events: Vec<_> = host_events
        .iter()
        .filter(|event| within(event.observed_unix_ms, window))
        .collect();
    if events.is_empty() {
        return vec![EgressVerdict::NoHostEvidence];
    }
    let mut bypass_addrs = Vec::new();
    let mut bypass_hosts = Vec::new();
    let mut remote_addrs = Vec::new();
    let mut hosts = Vec::new();
    for event in events {
        let host = event_host(event);
        if let Some(host) = host.filter(|host| provider_hosts.contains(*host)) {
            if !proxied(event, proxy_events) {
                push_unique(&mut bypass_addrs, &event.container_addr);
                push_unique(&mut bypass_hosts, host);
            }
            continue;
        }
        if host.is_some_and(|host| daemon_hosts.contains(host)) {
            continue;
        }
        if job_windows
            .iter()
            .any(|(_, start, end)| within(event.observed_unix_ms, (*start, *end)))
        {
            continue;
        }
        push_unique(&mut remote_addrs, &event.remote_addr);
        if let Some(host) = host {
            push_unique(&mut hosts, host);
        }
    }
    let mut verdicts = Vec::new();
    if !bypass_addrs.is_empty() {
        verdicts.push(EgressVerdict::JudgmentProxyBypass {
            local_addrs: bypass_addrs,
            hosts: bypass_hosts,
        });
    }
    if !remote_addrs.is_empty() {
        verdicts.push(EgressVerdict::Violation {
            job: None,
            remote_addrs,
            hosts,
        });
    }
    verdicts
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
}
