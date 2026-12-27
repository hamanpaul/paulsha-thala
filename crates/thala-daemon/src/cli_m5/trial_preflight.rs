//! WP4-6：J13 preflight 骨架（§1.7、§5.2、§4.14）；WP4-9 補上第 13、15、18 項；WP4-14 補齊第 3、4、5、16 項。
//! HostFacts 暫以 stdin JSON 交付；此通道待編排者追認，host 採集由 WP4-13 提供。
//! 不執行 docker／gh、不落檔；18 項 preflight 檢查皆已完整判定。

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use thala_domain::agent::{
    DiscoveryRecord, DiscoverySignalKind, HarnessKind, LoginState, UnavailableReasonKind,
};
use thala_domain::authorization::{AgentModel, IndependenceRequirement};
use thala_domain::capability::{tier_coverage_gaps, CapabilityTierSetRecord, ReviewerTierRuleKind};
use thala_domain::digest::Digest;
use thala_domain::ids::{BuildId, TreeId};
use thala_domain::judgment_provider::{
    JudgmentCallOutcomeKind, JudgmentProviderCallRecord, JudgmentProxyEventRecord,
};
use thala_domain::measurement::{
    measurement_input, CohortItemKey, MeasurementFreezeRecord, MeasurementInputRecord,
    OwnerSignoffRecord, RegisteredIssueRecord, RouteVersionKind, SignoffSubjectKind,
};
use thala_domain::trial::{
    docker_probe_sample, evaluate_readiness, EgressSampleRecord, EnvelopeLimitKind,
    ReadinessCheckKind, ReadinessOutcomeKind, ReadinessView,
};

use super::trial::open_read;
use super::trial_freeze::{follow_up_policy_violations, issue_registry_minimum};
use crate::cli::CliError;
use crate::config::DaemonConfig;

/// host 蒐集的事實（暫定 stdin 契約）；不接受控制檢查結果的 override。
/// §1.7 第 17 項只收 WP14 的五個原始事實；DB 部分（呼叫紀錄、代理事件）由 daemon 以 store facts 判定，
/// 不接受 host 給的結果 bool。CLI 不持有其憑證。
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HostFacts {
    source_tree: Option<String>,
    build_id: Option<BuildId>,
    disk_available_bytes: Option<u64>,
    disk_guard_scheduled: Option<bool>,
    loadavg: Option<String>,
    other_long_running_containers: Option<u32>,
    flaky_prerequisite_merged: Option<bool>,
    open_cohort_issues: Option<Vec<CohortItemKey>>,
    issue_registry: Option<Vec<RegisteredIssueRecord>>,
    /// §1.7 第 10 項：標籤 m5-control 的 issue（含已關閉；host 以唯讀 token 採集）；登記中不得出現
    /// （實作期修訂，m5-owner-43 連帶，WP4 review7）。`None`＝host 未取得清單，fail-closed。
    control_issues: Option<Vec<CohortItemKey>>,
    clock_skew_secs: Option<f64>,
    /// 僅供第 15 項（憑證）判 JEV 金鑰存在；第 17 項不讀它。
    judgment: Option<bool>,
    /// §1.7 第 17 項原始事實（WP14 採集）：provider 端點過 `strict_endpoint_check`（或省略）。
    judgment_endpoint_strict: Option<bool>,
    /// judgment 服務 UID 存在。
    judgment_uid_present: Option<bool>,
    /// judgment-proxy 服務 UID 存在。
    judgment_proxy_uid_present: Option<bool>,
    /// 容器內代理程序運作中。
    judgment_proxy_running: Option<bool>,
    /// host 外連紀錄中 provider 端點的上游位址（`ip:port`）。
    judgment_upstream_addrs: Option<Vec<String>>,
    jobs_per_item_p90: Option<u64>,
    tokens_per_job_p90: Option<u64>,
    /// Optional route-specific override; values stay untyped until validated so one bad key cannot reject all HostFacts.
    #[serde(default)]
    tokens_per_job_p90_by_route: Option<BTreeMap<String, serde_json::Value>>,
    egress_capture_conntrack_observed_unix_ms: Option<u64>,
    egress_capture_sni_summary_observed_unix_ms: Option<u64>,
    /// §1.7 第 13 項：受管 repo 的 trial／inject 分支 tip 與 GitHub `m5-trial` tip（host 採集）。
    trial_branch_tip: Option<String>,
    inject_branch_tip: Option<String>,
    github_trial_tip: Option<String>,
    /// §5.10：m5-evidence 的 signoffs.json 列（host 採集；不入 DB）。
    branch_protection_signoffs: Option<Vec<OwnerSignoffRecord>>,
    /// §1.7 第 18 項：唯讀 token 讀取凍結 source_repo 既有 issue 的 HTTP 狀態碼（host 採集）。
    follow_up_probe_status: Option<u16>,
    /// §1.7 第 16 項：host 以 `sync-creds` 離線形狀檢查判定 Vertex 憑證的結果（m5-owner-31／33／34；
    /// 實作期修訂，WP4 review7）。`None`＝host 找不到憑證檔。不收原值（§2.2：Core 對 Vertex 憑證檔為「—」）。
    #[serde(rename = "vertex_key_shape_ok")]
    _vertex_key_shape_ok: Option<bool>,
    #[serde(default)]
    profile_key_shape_ok: BTreeMap<String, bool>,
    /// §1.7 第 18 項：尚未安裝 active 凍結時改驗的凍結草稿（host 採集 `docs/m5-exit/freeze.json` 內容；容器內讀不到 host 檔）。
    #[serde(default)]
    freeze_draft: Option<serde_json::Value>,
    /// WP10-10：host 讀取 codex-acceptance.json；壞檔送非物件標記，容器重驗。
    codex_acceptance: Option<serde_json::Value>,
}

/// 由 store 唯讀讀出的 preflight 事實；schema 不合格時全部留空（fail-closed）。
#[derive(Default)]
struct StoreFacts {
    freeze: Option<MeasurementFreezeRecord>,
    /// §1.7 第 18 項：尚未安裝 active 凍結時改驗的凍結草稿（`docs/m5-exit/freeze.json`）。
    freeze_draft: FreezeDraft,
    egress_samples: Vec<EgressSampleRecord>,
    /// §1.7 第 17 項：`None`＝讀取失敗（表缺席等），fail-closed。
    judgment_calls: Option<Vec<JudgmentProviderCallRecord>>,
    judgment_proxy_events: Option<Vec<JudgmentProxyEventRecord>>,
    tier_sets: Vec<CapabilityTierSetRecord>,
    effective_tier: Option<CapabilityTierSetRecord>,
    discovery: Vec<DiscoveryRecord>,
}

/// 凍結草稿的讀取結果；讀得到但解析失敗與讀不到分開，前者必須 fail-closed 並說明。
#[derive(Default)]
enum FreezeDraft {
    #[default]
    Missing,
    Invalid,
    Loaded(Box<MeasurementFreezeRecord>),
}

/// 草稿只來自 HostFacts（host 端採集）；容器內不讀工作目錄或 state_dir 的檔案。
fn freeze_draft_of(host: &HostFacts) -> FreezeDraft {
    match &host.freeze_draft {
        None => FreezeDraft::Missing,
        Some(draft) => match serde_json::from_value(draft.clone()) {
            Ok(freeze) => FreezeDraft::Loaded(Box::new(freeze)),
            Err(_) => FreezeDraft::Invalid,
        },
    }
}

const RECENT_MS: u64 = 60_000;

fn judgment_bypass(sample: &EgressSampleRecord, uid: Option<u32>) -> bool {
    uid.is_some()
        && sample.uid == uid
        && !(sample.remote_addr.starts_with("127.0.0.1:")
            || sample.remote_addr.starts_with("[::1]:")
            || sample.remote_addr.ends_with(":0"))
}

// 時鐘要等所有查詢完成後才讀。相距不超過 60 秒的兩筆非探針樣本，
// 兩端的有效時窗已覆蓋中間每筆。繞過代理另依最新時間判斷，包含探針。
fn preflight_samples(
    conn: &rusqlite::Connection,
    uid: Option<u32>,
) -> Result<Vec<EgressSampleRecord>, CliError> {
    let mut samples = Vec::<EgressSampleRecord>::new();
    let mut bypass = None::<EgressSampleRecord>;
    thala_store::facts::visit_egress_samples(conn, |sample| {
        let time = sample.observed_unix_ms;
        if judgment_bypass(sample, uid)
            && bypass
                .as_ref()
                .map_or(true, |prev| time > prev.observed_unix_ms)
        {
            bypass = Some(sample.clone());
        }
        if docker_probe_sample(sample) || samples.last().is_some_and(|s| s.observed_unix_ms == time)
        {
            return;
        }
        if let [.., first, last] = samples.as_mut_slice() {
            if first.observed_unix_ms <= last.observed_unix_ms
                && last.observed_unix_ms <= time
                && time - first.observed_unix_ms <= RECENT_MS
            {
                *last = sample.clone();
                return;
            }
        }
        samples.push(sample.clone());
    })
    .map_err(|_| CliError::Store)?;
    samples.extend(bypass);
    Ok(samples)
}

// 只保留有 answer 可核對的放行事件，以及最後一次拒絕。無關或損壞的列也要讀取。
fn preflight_proxy_events(
    conn: &rusqlite::Connection,
    calls: Option<&[JudgmentProviderCallRecord]>,
) -> Option<Vec<JudgmentProxyEventRecord>> {
    let ids: BTreeSet<_> = calls
        .unwrap_or_default()
        .iter()
        .filter(|call| call.outcome == JudgmentCallOutcomeKind::Answer)
        .filter_map(|call| call.proxy_event.as_deref())
        .collect();
    let mut events = Vec::new();
    let mut refusal = None::<JudgmentProxyEventRecord>;
    thala_store::facts::visit_judgment_proxy_events_unordered(conn, &mut |event| {
        if event.refusal.is_some() {
            if refusal
                .as_ref()
                .map_or(true, |prev| event.opened_unix_ms > prev.opened_unix_ms)
            {
                refusal = Some(event);
            }
        } else if ids.contains(event.event_id.as_str()) && event.upstream_remote_addr.is_some() {
            events.push(event);
        }
    })
    .ok()?;
    events.extend(refusal);
    Some(events)
}

pub(crate) fn run(config: &DaemonConfig, format: Option<&str>) -> Result<String, CliError> {
    let mut input = String::new();
    io::stdin()
        .read_to_string(&mut input)
        .map_err(|_| CliError::Input("HostFacts stdin 無法讀取"))?;
    let host = if input.trim().is_empty() {
        HostFacts::default()
    } else {
        // 不印 serde 的錯誤文字，以免不合法的鍵或值帶出密鑰。
        serde_json::from_str(&input).map_err(|_| CliError::Input("HostFacts JSON 格式錯誤"))?
    };
    let connection = open_read(config)?;
    super::trial::limit_scan_cache(&connection);
    let schema_ok: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM schema_compat WHERE version=6 AND min_reader=6 AND min_writer=6)",
            [],
            |row| row.get(0),
        )
        .map_err(|_| CliError::Store)?;
    let facts = if schema_ok {
        let mut facts = StoreFacts {
            effective_tier: crate::tier_set::active_tier_set(&connection, config)
                .map_err(|_| CliError::Store)?,
            freeze_draft: freeze_draft_of(&host),
            freeze: thala_store::facts::load_active_measurement_freeze(&connection)
                .map_err(|_| CliError::Store)?
                .map(|(freeze, _)| freeze),
            egress_samples: preflight_samples(
                &connection,
                config.configured_judgment_uid().map(|(uid, _)| uid),
            )?,
            judgment_calls: thala_store::facts::load_judgment_provider_calls(&connection).ok(),
            ..StoreFacts::default()
        };
        facts.judgment_proxy_events =
            preflight_proxy_events(&connection, facts.judgment_calls.as_deref());
        facts.tier_sets = thala_store::facts::load_capability_tier_sets(&connection)
            .map_err(|_| CliError::Store)?;
        facts.discovery = thala_store::facts::load_runtime_agent_observations(&connection)
            .map_err(|_| CliError::Store)?
            .0;
        facts
    } else {
        StoreFacts::default()
    };
    finish(
        readiness_with_egress(config, &host, schema_ok, &facts, unix_now_ms()),
        format,
    )
}

/// Read-only current judgment evidence, kept with the authorized shadow readers (§10.3).
pub(super) fn judgment_status(config: &DaemonConfig) -> Result<String, CliError> {
    use super::trial::{now_unix, open_write, refuse};
    let conn = open_write(config)?;
    super::trial::limit_scan_cache(&conn);
    let now = now_unix().saturating_mul(1000);
    let installed = thala_store::facts::load_active_measurement_freeze(&conn)
        .map_err(|_| CliError::Store)?
        .map_or(0, |(_, unix)| unix.saturating_mul(1000));
    let cutoff = installed.max(now.saturating_sub(86_400_000));
    let current = current_judgment_answer(&conn, cutoff)?;
    let mut bypass = false;
    thala_store::facts::visit_egress_samples(&conn, |sample| {
        bypass |= sample.observed_unix_ms >= cutoff && judgment_bypass(sample, Some(23_013));
    })
    .map_err(|_| CliError::Store)?;
    if !current || bypass {
        return Err(refuse("REFUSED：缺少當期 JEV answer／proxy 證據"));
    }
    Ok("{\"current_jev_answer\":true}".into())
}

// watch 只需知道是否存在符合的 answer，以及整個時窗是否有拒絕。
// 即使已找到兩者，也須讀完後續資料以回報損壞的紀錄。
fn current_judgment_answer(conn: &rusqlite::Connection, cutoff: u64) -> Result<bool, CliError> {
    let mut answers = BTreeSet::new();
    thala_store::facts::visit_judgment_provider_calls(conn, &mut |call| {
        if call.outcome == JudgmentCallOutcomeKind::Answer && call.started_unix_ms >= cutoff {
            if let Some(id) = call.proxy_event {
                answers.insert(id);
            }
        }
    })
    .map_err(|_| CliError::Store)?;
    let mut answer = false;
    let mut refused = false;
    thala_store::facts::visit_judgment_proxy_events_unordered(conn, &mut |event| {
        if event.refusal.is_some() {
            refused |= event.opened_unix_ms >= cutoff;
        } else if !answer && event.upstream_remote_addr.is_some() {
            answer = answers.contains(&event.event_id);
        }
    })
    .map_err(|_| CliError::Store)?;
    Ok(answer && !refused)
}

#[cfg(test)]
fn readiness(
    config: &DaemonConfig,
    host: &HostFacts,
    schema_ok: bool,
    freeze: Option<&MeasurementFreezeRecord>,
) -> ReadinessView {
    let facts = StoreFacts {
        freeze: freeze.cloned(),
        ..StoreFacts::default()
    };
    readiness_with_egress(config, host, schema_ok, &facts, unix_now_ms())
}

fn readiness_with_egress(
    config: &DaemonConfig,
    host: &HostFacts,
    schema_ok: bool,
    facts: &StoreFacts,
    now_unix_ms: Option<u64>,
) -> ReadinessView {
    use ReadinessCheckKind::*;
    use ReadinessOutcomeKind::{Fail, Note, Pass};
    let freeze = facts.freeze.as_ref();
    // §1.7 第 4、5、6、13、15、16 項：尚無 active 凍結（J14 之前）時改以凍結草稿判定；兩者皆無則各項 Fail。
    let planned = freeze.or(match &facts.freeze_draft {
        FreezeDraft::Loaded(draft) => Some(draft.as_ref()),
        FreezeDraft::Missing | FreezeDraft::Invalid => None,
    });
    let egress_samples = facts.egress_samples.as_slice();
    let rc = match (&host.source_tree, host.build_id) {
        (Some(tree), Some(build)) if !tree.trim().is_empty() => match freeze {
            Some(freeze)
                if BuildId::of_integration_tree(&TreeId::from(tree.as_str()))
                    == freeze.rc_build_id
                    && build == freeze.rc_build_id =>
            {
                (Pass, "source_tree、build_id 與凍結 rc_build_id 相符".into())
            }
            Some(_) => (Fail, "source_tree／build_id 與凍結 rc_build_id 不符".into()),
            None => {
                // 合法 hash 只列短識別，避免將長 token 形狀的資料送進輸出。
                let source = if tree.len() >= 32 && tree.bytes().all(|b| b.is_ascii_hexdigit()) {
                    &tree[..12]
                } else {
                    tree.as_str()
                };
                (
                    Note,
                    format!(
                        "尚未凍結 source_tree={source} build_id={}",
                        &build.0.to_string()[..12]
                    ),
                )
            }
        },
        _ => (Fail, "缺少 source_tree／build_id".into()),
    };
    let disk = match (host.disk_available_bytes, host.disk_guard_scheduled) {
        (Some(bytes), Some(scheduled)) => (
            if bytes >= 120 * 1024 * 1024 * 1024 && scheduled {
                Pass
            } else {
                Fail
            },
            format!("D 槽可用 {bytes} bytes（需 ≥120 GiB），disk_guard scheduled={scheduled}"),
        ),
        _ => (
            Fail,
            "缺少 disk_available_bytes／disk_guard_scheduled".into(),
        ),
    };
    let load = match (&host.loadavg, host.other_long_running_containers) {
        (Some(load), Some(containers)) if !load.trim().is_empty() => (
            Note,
            format!("loadavg={load} 他專案長跑容器數={containers}"),
        ),
        _ => (Fail, "缺少 loadavg／other_long_running_containers".into()),
    };
    let issues = issue_supply_readiness(host, planned);
    let clock = match host.clock_skew_secs {
        Some(skew) if skew.is_finite() => (
            if skew.abs() <= 2.0 { Pass } else { Fail },
            format!("host／容器時間差 {skew} 秒（需 ≤2 秒）"),
        ),
        _ => (Fail, "缺少有效 clock_skew_secs".into()),
    };
    let flag = |value, name| match value {
        Some(true) => (Pass, format!("{name} 通過")),
        Some(false) => (Fail, format!("{name} 未通過")),
        None => (Fail, format!("缺少 {name}")),
    };
    let schema = (
        if schema_ok { Pass } else { Fail },
        "schema_compat 需含 (6,6,6)".into(),
    );
    let quota = quota_readiness(host, planned);
    // R83（M5 出關整合修正包 P8a）：daemon docker 探針的樣本不是 /proc/net 取樣，不能證明取樣器在運作。
    let egress_sampler = if egress_samples.iter().any(|sample| {
        !docker_probe_sample(sample) && is_recent(Some(sample.observed_unix_ms), now_unix_ms)
    }) {
        (Pass, "egress_samples 最近 60 秒有樣本".into())
    } else {
        (
            Fail,
            "egress_samples 最近 60 秒沒有樣本（NoSamples）".into(),
        )
    };
    let host_egress = if is_recent(host.egress_capture_conntrack_observed_unix_ms, now_unix_ms)
        && is_recent(
            host.egress_capture_sni_summary_observed_unix_ms,
            now_unix_ms,
        ) {
        (
            Pass,
            "host_egress conntrack 事件與 SNI 摘要最近 60 秒有輸出".into(),
        )
    } else {
        (
            Fail,
            "host_egress conntrack 事件或 SNI 摘要最近 60 秒沒有輸出".into(),
        )
    };
    let mut checks = vec![
        (RcBuildId, rc),
        (SchemaVersion, schema),
        (QuotaSnapshot, quota),
        (EgressSampler, egress_sampler),
        (HostEgressCapture, host_egress),
        (Disk, disk),
        (Load, load),
        (
            FlakyPrerequisite,
            flag(host.flaky_prerequisite_merged, "flaky_prerequisite_merged"),
        ),
        (IssueSupply, issues),
        (ClockSkew, clock),
        (
            JudgmentProvider,
            judgment_readiness(
                host,
                facts,
                now_unix_ms,
                config.configured_judgment_uid().map(|(uid, _)| uid),
            ),
        ),
    ];
    checks.push((TrialBranch, trial_branch_readiness(host, planned)));
    checks.push((
        TierCoverage,
        tier_coverage_readiness(
            planned,
            &facts.tier_sets,
            config,
            facts.effective_tier.as_ref(),
            &facts.discovery,
        ),
    ));
    checks.push((
        FollowUpPolicy,
        follow_up_readiness(host, freeze, &facts.freeze_draft),
    ));
    checks.push((
        Credentials,
        credentials_readiness(host, planned, &facts.discovery),
    ));
    checks.push((
        CopilotState,
        copilot_state_readiness(host, planned, &facts.discovery),
    ));
    checks.push((
        HarnessDiscovery,
        harness_discovery_readiness(host, planned, &facts.discovery, config),
    ));
    checks.push((
        CredentialScope,
        credential_scope_readiness(host, planned, &facts.discovery, config),
    ));
    if let Some(freeze) = planned {
        let routes = host
            .branch_protection_signoffs
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .filter(|s| s.subject == SignoffSubjectKind::MeasurementRoutes)
            .collect::<Vec<_>>();
        if routes.iter().any(|s| {
            s.subject_ref != freeze.freeze_digest.to_string()
                || s.signoff_id.trim().is_empty()
                || s.signed_date.len() != 10
        }) {
            if let Some((_, result)) = checks.iter_mut().find(|(kind, _)| *kind == TierCoverage) {
                *result = (
                    Fail,
                    "MeasurementRoutes 簽註未綁定本次 freeze 或格式不符".into(),
                );
            }
        }
    }
    checks.sort_by_key(|(kind, _)| *kind);
    ReadinessView {
        // §5.2、J14（實作期修訂，WP4 review7 #4）：證據帶 HostFacts 的 build-id，供 freeze install 比對 rc_build_id。
        build_id: host.build_id,
        freeze_digest: planned.map(|f| f.freeze_digest),
        ..evaluate_readiness(
            checks
                .into_iter()
                .map(|(kind, (outcome, detail))| (kind, outcome, detail))
                .collect(),
        )
    }
}

/// §1.7 第 10 項（實作期修訂，m5-owner-43 連帶，WP4 review7）：m5-cohort 的 open issue 集合須與 issues.json
/// 登記集合相同（以正規化的 issue 鍵比對）、數量 ≥ 凍結（或草稿）的 `min_cohort_items`＋`skip_cap`，
/// 且登記中沒有帶 m5-control 標籤的 issue（對照臂永不以 cohort 提交）。
fn issue_supply_readiness(
    host: &HostFacts,
    planned: Option<&MeasurementFreezeRecord>,
) -> (ReadinessOutcomeKind, String) {
    use ReadinessOutcomeKind::{Fail, Pass};
    let (Some(open), Some(registry), Some(control)) = (
        &host.open_cohort_issues,
        &host.issue_registry,
        &host.control_issues,
    ) else {
        return (
            Fail,
            "缺少 open_cohort_issues／issue_registry／control_issues".into(),
        );
    };
    let Some(freeze) = planned else {
        return (
            Fail,
            "缺少凍結（或草稿），無法判定登記下限 min_cohort_items＋skip_cap".into(),
        );
    };
    let minimum = issue_registry_minimum(freeze);
    let open_set: BTreeSet<_> = open.iter().collect();
    let registered: BTreeSet<_> = registry.iter().map(|row| &row.issue).collect();
    let control_set: BTreeSet<_> = control.iter().collect();
    let registered_control = registered.intersection(&control_set).count();
    let valid = open.iter().chain(control).all(is_source_issue_key);
    let outcome = if valid
        && u64::try_from(open_set.len()).unwrap_or(u64::MAX) >= minimum
        && open.len() == open_set.len()
        && registered.len() == registry.len()
        && open_set == registered
        && registered_control == 0
    {
        Pass
    } else {
        Fail
    };
    (
        outcome,
        format!(
            "open m5-cohort={}、issues.json={}、登記帶 m5-control={registered_control}\
             （需 ≥{minimum}＝min_cohort_items＋skip_cap、集合一致且不含 m5-control）",
            open_set.len(),
            registered.len()
        ),
    )
}

/// host 給的 issue 鍵須屬受管 repo 且已正規化（`cohort_item_key` 的不動點）。
fn is_source_issue_key(key: &CohortItemKey) -> bool {
    key.repo == "hamanpaul/paulsha-thala"
        && thala_domain::measurement::cohort_item_key(&key.repo, &key.issue).as_ref() == Some(key)
}

/// §1.7 第 17 項：host 給五個原始事實，DB 部分由 store facts 判定；任一缺值或讀取失敗即 Fail。
/// 有 active 凍結後，最近 24 小時需有放行代理事件支撐、且上游位址對得上 host 外連紀錄的 `answer`；
/// 凍結前尚無 JEV 輸入時只對缺 answer 記 Note。任一階段同期不得有代理拒絕列，取樣器不得有 judgment UID 繞過代理。
fn judgment_readiness(
    host: &HostFacts,
    facts: &StoreFacts,
    now_unix_ms: Option<u64>,
    judgment_uid: Option<u32>,
) -> (ReadinessOutcomeKind, String) {
    use ReadinessOutcomeKind::{Fail, Note, Pass};
    const WINDOW_MS: u64 = 24 * 60 * 60 * 1000;
    let fail = |detail: &str| (Fail, detail.to_owned());
    for (value, name) in [
        (host.judgment_endpoint_strict, "judgment_endpoint_strict"),
        (host.judgment_uid_present, "judgment_uid_present"),
        (
            host.judgment_proxy_uid_present,
            "judgment_proxy_uid_present",
        ),
        (host.judgment_proxy_running, "judgment_proxy_running"),
    ] {
        match value {
            None => return (Fail, format!("缺少 {name}")),
            Some(false) => return (Fail, format!("{name} 未通過")),
            Some(true) => {}
        }
    }
    let Some(upstreams) = &host.judgment_upstream_addrs else {
        return fail("缺少 judgment_upstream_addrs");
    };
    let Some(now) = now_unix_ms else {
        return fail("無法取得目前時間");
    };
    let (Some(calls), Some(proxies)) = (&facts.judgment_calls, &facts.judgment_proxy_events) else {
        return fail("judgment 呼叫紀錄或代理事件無法讀取");
    };
    let cutoff = now.saturating_sub(WINDOW_MS);
    let upstreams: BTreeSet<_> = upstreams.iter().collect();
    let accepted: BTreeSet<_> = proxies
        .iter()
        .filter(|event| {
            event.refusal.is_none()
                && event
                    .upstream_remote_addr
                    .as_ref()
                    .is_some_and(|addr| upstreams.contains(addr))
        })
        .map(|event| &event.event_id)
        .collect();
    let answered = calls.iter().any(|call| {
        call.outcome == JudgmentCallOutcomeKind::Answer
            && call.started_unix_ms >= cutoff
            && call
                .proxy_event
                .as_ref()
                .is_some_and(|id| accepted.contains(id))
    });
    if proxies
        .iter()
        .any(|event| event.refusal.is_some() && event.opened_unix_ms >= cutoff)
    {
        return fail("最近 24 小時有代理拒絕列");
    }
    let bypass = facts
        .egress_samples
        .iter()
        .any(|sample| sample.observed_unix_ms >= cutoff && judgment_bypass(sample, judgment_uid));
    if bypass {
        return fail("取樣器偵測到 judgment UID 繞過代理（JudgmentProxyBypass）");
    }
    if !answered {
        if facts.freeze.is_none() {
            return (
                Note,
                "尚無 active 凍結，最近 24 小時 answer 將於安裝後由 preflight／watch 複查".into(),
            );
        }
        return fail("最近 24 小時沒有放行代理事件支撐且上游位址對得上 host 外連紀錄的 answer");
    }
    (
        Pass,
        "judgment provider 事實齊全，最近 24 小時有放行 answer 且無拒絕列、無繞過".into(),
    )
}

/// §1.7 第 13 項：受管 repo 的 trial／inject 分支 tip 與 GitHub `m5-trial` tip 皆等於凍結 base_commit，
/// 且（D-9）target 為既有分支時，owner 的 `BranchProtection` 簽註存在（subject_ref＝trial 分支名）；
/// target 是 Thala 本次新切的 trial 分支（tip＝base_commit，只由 Thala fast-forward 推送）則不需簽註。
const DEDICATED_TRIAL_BRANCH: &str = "m5-trial";

/// D-9 共用判定（preflight 與 report 簽核表）：凍結的 target 分支名＝專用 trial 分支名即視為新切分支，
/// 免 `BranchProtection` 簽註（三個 tip＝base_commit 由 preflight 以 host facts 另驗）。
pub(super) fn trial_branch_is_fresh(trial_branch: &str) -> bool {
    trial_branch == DEDICATED_TRIAL_BRANCH
}

fn trial_branch_readiness(
    host: &HostFacts,
    freeze: Option<&MeasurementFreezeRecord>,
) -> (ReadinessOutcomeKind, String) {
    use ReadinessOutcomeKind::{Fail, Pass};
    let Some(freeze) = freeze else {
        return (Fail, "trial_branch 缺少 active 凍結（base_commit）".into());
    };
    for (name, tip) in [
        ("trial", &host.trial_branch_tip),
        ("inject", &host.inject_branch_tip),
        ("github_trial", &host.github_trial_tip),
    ] {
        match tip {
            Some(tip) if *tip == freeze.base_commit => {}
            Some(_) => return (Fail, format!("{name} 分支 tip 不等於凍結 base_commit")),
            None => return (Fail, format!("缺少 {name} 分支 tip")),
        }
    }
    // D-9：凍結的 target 分支名＝專用 trial 分支名，且三個 tip 皆＝base_commit（上方已驗）→ 視為新切分支。
    if trial_branch_is_fresh(&freeze.trial_branch) {
        return (
            Pass,
            "trial／inject／GitHub m5-trial tip 皆等於凍結 base_commit；trial 為本次新切分支，免 BranchProtection 簽註"
                .into(),
        );
    }
    let protected = host
        .branch_protection_signoffs
        .iter()
        .flatten()
        .any(|signoff| {
            signoff.subject == SignoffSubjectKind::BranchProtection
                && signoff.subject_ref == freeze.trial_branch
        });
    if protected {
        (
            Pass,
            "trial／inject／GitHub m5-trial tip 皆等於凍結 base_commit，且有 BranchProtection 簽註"
                .into(),
        )
    } else {
        (
            Fail,
            "target 為既有分支，缺少 trial 分支的 BranchProtection 簽註".into(),
        )
    }
}

/// 試跑採用的 reviewer 規則與獨立性（§10.2）：容器預設 ReviewerAboveBuilder。
const TRIAL_REVIEWER_RULE: ReviewerTierRuleKind = ReviewerTierRuleKind::ReviewerAboveBuilder;
const TRIAL_INDEPENDENCE: IndependenceRequirement = IndependenceRequirement::DifferentAgentModel;

pub(super) fn route_roster(input: &MeasurementInputRecord) -> (Vec<AgentModel>, Vec<AgentModel>) {
    (input.builders.clone(), input.reviewers.clone())
}

/// 包絡數值須合法，且每個凍結路由模型必須能唯一歸屬到一列包絡。
/// `model=None` 是同 harness 共用額度列，可成為多個模型各自唯一的匹配；若同時有共用列與模型列，則視為歧義。
pub(super) fn route_envelope_violation(freeze: &MeasurementFreezeRecord) -> Option<String> {
    if let Err(error) = measurement_input(freeze) {
        return Some(error);
    }
    let envelope = &freeze.envelope;
    if envelope.max_consecutive_429 == 0 {
        return Some("envelope max_consecutive_429 必須大於 0".into());
    }
    if envelope.suspend_basis_points == 0 {
        return Some("envelope suspend_basis_points 必須大於 0".into());
    }
    if envelope.warn_basis_points >= envelope.suspend_basis_points {
        return Some("envelope warn_basis_points 必須小於 suspend_basis_points".into());
    }
    if envelope.cooldown_secs == 0 {
        return Some("envelope cooldown_secs 必須大於 0".into());
    }
    for (index, row) in envelope.per_harness.iter().enumerate() {
        if matches!(
            row.limit,
            EnvelopeLimitKind::WeeklyQuotaBasisPoints(0)
                | EnvelopeLimitKind::KiloTokens(0)
                | EnvelopeLimitKind::Requests(0)
        ) {
            return Some(format!(
                "envelope per_harness 第 {} 列 limit 必須大於 0",
                index + 1
            ));
        }
    }
    let (builders, reviewers) =
        route_roster(measurement_input(freeze).expect("validated measurement input"));
    let roster: BTreeSet<_> = builders
        .into_iter()
        .chain(reviewers)
        .chain(
            measurement_input(freeze)
                .expect("validated measurement input")
                .planners
                .clone(),
        )
        .collect();
    for model in roster {
        let matches = freeze
            .envelope
            .per_harness
            .iter()
            .filter(|row| {
                harness_name(row.harness) == model.harness
                    && row
                        .model
                        .as_deref()
                        .map_or(true, |row_model| row_model == model.model)
            })
            .count();
        if matches == 0 {
            return Some(format!(
                "envelope per_harness 缺少凍結路由 roster 列：{}:{}",
                model.harness, model.model
            ));
        }
        if matches > 1 {
            return Some(format!(
                "envelope per_harness 凍結路由 roster 列不唯一：{}:{}",
                model.harness, model.model
            ));
        }
    }
    None
}

/// J13／J14／runtime 共用，profile 由完整配置唯一映射。
pub(crate) fn input_config_violation(
    config: &DaemonConfig,
    freeze: &MeasurementFreezeRecord,
) -> Option<String> {
    let input = match measurement_input(freeze) {
        Ok(input) => input,
        Err(error) => return Some(error),
    };
    if let Some(error) = thala_domain::agent::api_profiles_config_error(&config.api_profiles) {
        return Some(error);
    }
    if let Some(error) = route_envelope_violation(freeze) {
        return Some(error);
    }
    for row in &freeze.envelope.per_harness {
        if row.share_basis_points.unwrap_or(10_000) == 0 {
            continue;
        }
        let explained = input.required_routes.iter().any(|model| {
            harness_name(row.harness) == model.harness
                && row.model.as_ref().map_or(true, |name| name == &model.model)
                && row.profile.as_deref()
                    == if model.harness == "pi" {
                        thala_domain::agent::api_profile_for_model(
                            &config.api_profiles,
                            &model.model,
                        )
                        .map(|profile| profile.profile.as_str())
                    } else {
                        None
                    }
        });
        if !explained {
            return Some("正份量包絡列無法由凍結名單與 profile 解釋".into());
        }
    }
    for model in &input.required_routes {
        let profile = if model.harness == "pi" {
            match thala_domain::agent::api_profile_for_model(&config.api_profiles, &model.model) {
                Some(profile) => Some(profile.profile.as_str()),
                None => return Some("凍結 pi 模型缺少唯一合法 API profile".into()),
            }
        } else {
            None
        };
        let matching = freeze
            .envelope
            .per_harness
            .iter()
            .filter(|row| {
                harness_name(row.harness) == model.harness
                    && row.profile.as_deref() == profile
                    && row.share_basis_points.unwrap_or(10_000) > 0
                    && row.model.as_ref().map_or(true, |m| m == &model.model)
            })
            .count();
        if matching != 1 {
            return Some("凍結模型無法唯一對應正份量 profile 包絡".into());
        }
        if model.harness == "claude"
            && !freeze
                .envelope
                .claude_kilo_tokens_per_basis_point
                .get(model)
                .is_some_and(|rate| *rate > 0)
        {
            return Some("凍結 Claude 模型缺少非零校準".into());
        }
    }
    None
}

/// 可用模型：discovery 中已安裝且未登出者宣告的 model（與 Core 寫入 `available` 的規則相同）。
fn available_agent_models(discovery: &[DiscoveryRecord]) -> BTreeSet<AgentModel> {
    discovery
        .iter()
        .filter(|record| record.cli_present && record.login != LoginState::LoggedOut)
        .flat_map(|record| {
            record.available_models.iter().map(move |model| AgentModel {
                harness: harness_name(record.harness).to_owned(),
                model: model.clone(),
            })
        })
        .collect()
}

fn harness_name(harness: HarnessKind) -> &'static str {
    match harness {
        HarnessKind::Codex => "codex",
        HarnessKind::Claude => "claude",
        HarnessKind::Agy => "agy",
        HarnessKind::Pi => "pi",
        HarnessKind::Copilot => "copilot",
    }
}

/// 缺口清單（空＝覆蓋完整）；可派 builder 或 reviewer 為空時回 None（無法判定，fail-closed）。
fn tier_gaps(
    input: &MeasurementInputRecord,
    set: &CapabilityTierSetRecord,
    available: &BTreeSet<AgentModel>,
    independence: &IndependenceRequirement,
) -> Option<Vec<AgentModel>> {
    let (builders, reviewers) = route_roster(input);
    let builders: Vec<_> = builders
        .into_iter()
        .filter(|model| available.contains(model))
        .collect();
    let reviewers: Vec<_> = reviewers
        .into_iter()
        .filter(|model| available.contains(model))
        .collect();
    if builders.is_empty() || reviewers.is_empty() {
        return None;
    }
    Some(tier_coverage_gaps(
        TRIAL_REVIEWER_RULE,
        set,
        &builders,
        &reviewers,
        independence,
    ))
}

/// §1.7 第 15 項：每個可派 builder 都要有 tier 嚴格更高、獨立性允許的可派 reviewer。
fn tier_coverage_readiness(
    freeze: Option<&MeasurementFreezeRecord>,
    tier_sets: &[CapabilityTierSetRecord],
    config: &DaemonConfig,
    effective: Option<&CapabilityTierSetRecord>,
    discovery: &[DiscoveryRecord],
) -> (ReadinessOutcomeKind, String) {
    use ReadinessOutcomeKind::{Fail, Pass};
    let Some(freeze) = freeze else {
        return (
            Fail,
            "tier_coverage 缺少 active 凍結（route_version）".into(),
        );
    };
    let input = match measurement_input(freeze) {
        Ok(input) => input,
        Err(error) => return (Fail, error),
    };
    if config.capability_tiers.as_ref() != Some(&input.tier_set)
        || effective != Some(&input.tier_set)
    {
        return (Fail, "config／input／有效 tier 不等".into());
    }
    let Some(set) = tier_sets
        .iter()
        .find(|set| set.revision == freeze.tier_set_revision)
    else {
        return (
            Fail,
            format!("tier 表 {} 尚未載入", freeze.tier_set_revision),
        );
    };
    if Digest::of(&set.entries) != freeze.tier_set_digest {
        return (Fail, "tier 表 digest 與凍結不符".into());
    }
    let available = available_agent_models(discovery);
    if input.required_routes.iter().any(|m| !available.contains(m)) {
        return (Fail, "discovery 缺少凍結模型".into());
    }
    let Some(gaps) = tier_gaps(input, set, &available, &TRIAL_INDEPENDENCE) else {
        return (
            Fail,
            "可派的 builder 或 reviewer 為空（可用模型清單不足）".into(),
        );
    };
    if gaps.is_empty() {
        (Pass, "每個可派 builder 皆有合格 reviewer".into())
    } else {
        let names = gaps
            .iter()
            .map(|model| format!("{}:{}", model.harness, model.model))
            .collect::<Vec<_>>()
            .join(", ");
        (Fail, format!("tier 覆蓋缺口：{names}"))
    }
}

/// §1.7 第 18 項：白名單與兩個數值合格（與 freeze install (m) 同一函式），且唯讀 token 讀既有 issue 回 200。
/// 狀態碼 403／404 即缺 issues:read；只看狀態碼，不讀 issue 內容。
fn follow_up_readiness(
    host: &HostFacts,
    freeze: Option<&MeasurementFreezeRecord>,
    draft: &FreezeDraft,
) -> (ReadinessOutcomeKind, String) {
    use ReadinessOutcomeKind::{Fail, Pass};
    // J13 在 J14 安裝之前：有 active 凍結用 active，否則驗凍結草稿。
    let freeze = match (freeze, draft) {
        (Some(freeze), _) => freeze,
        (None, FreezeDraft::Loaded(draft)) => draft.as_ref(),
        (None, FreezeDraft::Invalid) => {
            return (Fail, "follow_up_policy 凍結草稿格式錯誤".into());
        }
        (None, FreezeDraft::Missing) => {
            return (Fail, "follow_up_policy 缺少 active 凍結與凍結草稿".into());
        }
    };
    let violations = follow_up_policy_violations(freeze);
    if !violations.is_empty() {
        return (Fail, violations.join("；"));
    }
    match host.follow_up_probe_status {
        Some(200) => (
            Pass,
            "follow-up 口徑合格，唯讀 token 可讀既有 issue（issues:read）".into(),
        ),
        Some(status @ (403 | 404)) => (
            Fail,
            format!("唯讀 token 讀既有 issue 回 {status}，缺 issues:read"),
        ),
        Some(status) => (Fail, format!("唯讀 token 讀既有 issue 回 {status}，非 200")),
        None => (Fail, "缺少 follow_up_probe_status".into()),
    }
}

/// §1.7 第 4 項：copilot 狀態（m5-owner-3a）：以 discovery 的免費命令判定；
/// 可非互動且 F-COP8 已通過 → PASS copilot；
/// 回「disabled … non-interactive」→ FAIL copilot=owner_disabled，
/// 除非凍結檔 route_version=no_copilot 且有 owner 豁免簽註（CopilotRouteWaiver，Q-D13）→ NOTE。
fn copilot_state_readiness(
    host: &HostFacts,
    freeze: Option<&MeasurementFreezeRecord>,
    discovery: &[DiscoveryRecord],
) -> (ReadinessOutcomeKind, String) {
    use ReadinessOutcomeKind::{Fail, Note, Pass};
    if freeze.is_none() {
        return (
            Fail,
            "copilot 狀態缺少 active 凍結與凍結草稿（route_version）".into(),
        );
    }
    let copilot_rec = discovery
        .iter()
        .rfind(|r| r.harness == HarnessKind::Copilot);
    let has_waiver = host
        .branch_protection_signoffs
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .any(|s| s.subject == SignoffSubjectKind::CopilotRouteWaiver);
    let is_no_copilot = freeze
        .map(|f| f.route_version == RouteVersionKind::NoCopilot)
        .unwrap_or(false);

    let input = match freeze.and_then(|f| measurement_input(f).ok()) {
        Some(input) => input,
        None => return (Fail, "缺少合法 measurement_input".into()),
    };
    if !input
        .required_routes
        .iter()
        .any(|model| model.harness == "copilot")
        && !is_no_copilot
    {
        return (Note, "凍結名單未使用 Copilot".into());
    }
    if let Some(record) = copilot_rec {
        if record.unavailable_reason == Some(UnavailableReasonKind::OwnerDisabled) {
            if is_no_copilot && has_waiver {
                return (
                    Note,
                    "copilot=owner_disabled 但 route_version=no_copilot 且含 owner 豁免簽註".into(),
                );
            } else {
                return (
                    Fail,
                    "FAIL copilot=owner_disabled（Full 路由不可停用 copilot）".into(),
                );
            }
        }
        if record.cli_present
            && record.login == LoginState::LoggedIn
            && record.signals.contains(&DiscoverySignalKind::RealJobResult)
        {
            return (Pass, "copilot 可非互動且 F-COP8 已通過".into());
        }
    }

    if is_no_copilot && has_waiver {
        (
            Note,
            "copilot 未就緒但 route_version=no_copilot 且含 owner 豁免簽註".into(),
        )
    } else {
        (Fail, "copilot 尚未具備非互動且 F-COP8 紀錄".into())
    }
}

/// §1.7 第 5 項：harness discovery：claude、pi 兩個 profile、copilot（依 4）為 available；
/// agy dispatch_enabled=false 屬預期；codex 依凍結 FullWithCodex 與 host 登記判定。
fn harness_discovery_readiness(
    host: &HostFacts,
    freeze: Option<&MeasurementFreezeRecord>,
    discovery: &[DiscoveryRecord],
    config: &DaemonConfig,
) -> (ReadinessOutcomeKind, String) {
    use ReadinessOutcomeKind::{Fail, Pass};
    if freeze.is_none() {
        return with_codex_container_dispatch_readiness(
            (
                Fail,
                "harness discovery 缺少 active 凍結與凍結草稿（route_version）".into(),
            ),
            config,
            freeze,
            host.codex_acceptance.as_ref(),
        );
    }
    let input = match freeze.and_then(|f| measurement_input(f).ok()) {
        Some(input) => input,
        None => return (Fail, "缺少合法 measurement_input".into()),
    };
    if let Some(error) = input_config_violation(config, freeze.expect("checked freeze")) {
        return (Fail, error);
    }
    for model in &input.required_routes {
        if !discovery.iter().any(|r| {
            harness_name(r.harness) == model.harness
                && r.cli_present
                && r.login == LoginState::LoggedIn
                && r.unavailable_reason.is_none()
                && r.available_models.contains(&model.model)
        }) {
            return (
                Fail,
                format!("缺少凍結模型 discovery：{}:{}", model.harness, model.model),
            );
        }
        let table = config
            .harness_tables
            .iter()
            .find(|t| harness_name(t.harness) == model.harness);
        if !table.is_some_and(|t| t.dispatch_enabled) {
            return (Fail, "凍結 harness 未啟用派工".into());
        }
        if model.harness == "pi"
            && thala_domain::agent::api_profile_for_model(&config.api_profiles, &model.model)
                .is_none()
        {
            return (Fail, "pi 模型缺少唯一合法 API profile".into());
        }
    }
    let claude_ok = !input.required_routes.iter().any(|m| m.harness == "claude")
        || discovery.iter().any(|r| {
            r.harness == HarnessKind::Claude
                && r.cli_present
                && r.login == LoginState::LoggedIn
                && !r.available_models.is_empty()
        });
    if !claude_ok {
        return with_codex_container_dispatch_readiness(
            (Fail, "缺少 claude 可用 discovery".into()),
            config,
            freeze,
            host.codex_acceptance.as_ref(),
        );
    }
    let pi_ok = !input.required_routes.iter().any(|m| m.harness == "pi")
        || discovery.iter().any(|r| {
            r.harness == HarnessKind::Pi
                && r.cli_present
                && r.login == LoginState::LoggedIn
                && !r.available_models.is_empty()
        });
    if !pi_ok {
        return with_codex_container_dispatch_readiness(
            (Fail, "缺少 pi 可用 discovery".into()),
            config,
            freeze,
            host.codex_acceptance.as_ref(),
        );
    }

    let is_no_copilot = freeze
        .map(|f| f.route_version == RouteVersionKind::NoCopilot)
        .unwrap_or(false);
    let has_waiver = host
        .branch_protection_signoffs
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .any(|s| s.subject == SignoffSubjectKind::CopilotRouteWaiver);

    if input.required_routes.iter().any(|m| m.harness == "copilot")
        || (is_no_copilot && !has_waiver)
    {
        let copilot_ok = discovery.iter().any(|r| {
            r.harness == HarnessKind::Copilot
                && r.cli_present
                && r.login == LoginState::LoggedIn
                && r.signals.contains(&DiscoverySignalKind::RealJobResult)
        });
        if !copilot_ok {
            return with_codex_container_dispatch_readiness(
                (Fail, "缺少 copilot 可用 discovery".into()),
                config,
                freeze,
                host.codex_acceptance.as_ref(),
            );
        }
    }

    with_codex_container_dispatch_readiness(
        (Pass, "claude、pi、copilot harness discovery 皆合格".into()),
        config,
        freeze,
        host.codex_acceptance.as_ref(),
    )
}

/// 將容器 codex 派工閘併入既有 HarnessDiscovery 列，不改 readiness view 契約。
fn with_codex_container_dispatch_readiness(
    discovery: (ReadinessOutcomeKind, String),
    config: &DaemonConfig,
    freeze: Option<&MeasurementFreezeRecord>,
    acceptance: Option<&serde_json::Value>,
) -> (ReadinessOutcomeKind, String) {
    use ReadinessOutcomeKind::Fail;
    let (outcome, detail) = discovery;
    let (codex_outcome, codex_detail) =
        crate::harness_config::codex_container_dispatch_readiness(config, freeze, acceptance);
    let outcome = if codex_outcome == Fail { Fail } else { outcome };
    let detail = format!("{detail}；{codex_detail}");
    (outcome, detail)
}

/// §1.7 第 3 項：憑證存在性（只報存在與否）：claude、pi Anthropic key、pi Vertex 憑證、
/// copilot、GitHub 唯讀 token、r4：JEV 金鑰（jev）；codex 只列狀態。
/// 缺者 FAIL creds <name> 並提示 thala-ctl sync-creds --harness <name>。
fn credentials_readiness(
    host: &HostFacts,
    freeze: Option<&MeasurementFreezeRecord>,
    discovery: &[DiscoveryRecord],
) -> (ReadinessOutcomeKind, String) {
    use ReadinessOutcomeKind::{Fail, Pass};
    let input = match freeze.and_then(|f| measurement_input(f).ok()) {
        Some(input) => input,
        None => return (Fail, "缺少合法 measurement_input".into()),
    };
    let claude_logged_in = discovery
        .iter()
        .any(|r| r.harness == HarnessKind::Claude && r.login == LoginState::LoggedIn);
    if input.required_routes.iter().any(|m| m.harness == "claude") && !claude_logged_in {
        return (
            Fail,
            "FAIL creds claude（提示：thala-ctl sync-creds --harness claude）".into(),
        );
    }

    let pi_logged_in = discovery
        .iter()
        .any(|r| r.harness == HarnessKind::Pi && r.login == LoginState::LoggedIn);
    if input.required_routes.iter().any(|m| m.harness == "pi") && !pi_logged_in {
        return (
            Fail,
            "FAIL creds pi（提示：thala-ctl sync-creds --harness pi）".into(),
        );
    }

    let is_no_copilot = freeze
        .map(|f| f.route_version == RouteVersionKind::NoCopilot)
        .unwrap_or(false);
    let has_waiver = host
        .branch_protection_signoffs
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .any(|s| s.subject == SignoffSubjectKind::CopilotRouteWaiver);

    if input.required_routes.iter().any(|m| m.harness == "copilot")
        || (is_no_copilot && !has_waiver)
    {
        let copilot_logged_in = discovery
            .iter()
            .any(|r| r.harness == HarnessKind::Copilot && r.login == LoginState::LoggedIn);
        if !copilot_logged_in {
            return (
                Fail,
                "FAIL creds copilot（提示：thala-ctl sync-creds --harness copilot）".into(),
            );
        }
    }

    match host.follow_up_probe_status {
        Some(status) if status != 401 && status != 403 => {}
        _ => {
            return (
                Fail,
                "FAIL creds github（GitHub 唯讀 token 探測失敗或狀態碼未授權）".into(),
            );
        }
    }

    if host.judgment != Some(true) {
        return (Fail, "FAIL creds jev（缺少 JEV 金鑰）".into());
    }

    (Pass, "claude、pi、copilot、github、jev 憑證存在".into())
}

/// §1.7 第 16 項：憑證範圍（r2，Q-E7；m5-owner-33／34 裁決）：
/// GitHub token 沿用 owner 既有 gh token、copilot 沿用 owner 既有登入、Vertex 用 express API key（m5-owner-31），
/// 都不另開範圍受限的憑證。因此 CredentialScope 不驗憑證範圍，改為逐項驗：
/// 1. CredentialScope 簽註缺失為 Note（依 F-CRD1 缺紀錄仍開跑）；
/// 2. copilot 憑證存在且最近一次非互動 discovery／最小呼叫成功（除非 NoCopilot 且含豁免簽註）；
/// 3. Vertex 憑證存在且通過 host 端 `sync-creds` 的離線形狀檢查（HostFacts 只帶結果布林，不帶原值）；
/// 4. GitHub token 存在且可讀既有 issue。
///
/// 憑證檢查任一項缺或失敗仍為 Fail，並在訊息指出是哪一項；僅 CredentialScope 簽註缺失不阻擋。
fn credential_scope_readiness(
    host: &HostFacts,
    freeze: Option<&MeasurementFreezeRecord>,
    discovery: &[DiscoveryRecord],
    config: &DaemonConfig,
) -> (ReadinessOutcomeKind, String) {
    use ReadinessOutcomeKind::{Fail, Pass};

    if freeze.is_none() {
        return (
            Fail,
            "FAIL credential_scope（缺少 active 凍結與凍結草稿，無法判定路由）".into(),
        );
    }
    let input = match measurement_input(freeze.expect("checked freeze")) {
        Ok(input) => input,
        Err(error) => return (Fail, error),
    };
    let mut profiles = BTreeSet::new();
    for model in input.required_routes.iter().filter(|m| m.harness == "pi") {
        let Some(profile) =
            thala_domain::agent::api_profile_for_model(&config.api_profiles, &model.model)
        else {
            return (Fail, "pi 缺少唯一合法 profile".into());
        };
        profiles.insert(profile.profile.as_str());
        if host.profile_key_shape_ok.get(&profile.profile) != Some(&true) {
            return (
                Fail,
                format!(
                    "FAIL credential_scope（profile {} 憑證不存在或形狀不合法）",
                    profile.profile
                ),
            );
        }
    }
    if input.required_routes.iter().any(|m| m.harness == "copilot")
        && !discovery.iter().any(|r| {
            r.harness == HarnessKind::Copilot
                && r.cli_present
                && r.login == LoginState::LoggedIn
                && r.signals.contains(&DiscoverySignalKind::RealJobResult)
        })
    {
        return (Fail, "copilot 非互動資格未通過".into());
    }
    let has_scope_signoff = profiles.iter().all(|name| {
        host.branch_protection_signoffs
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .any(|s| s.subject == SignoffSubjectKind::CredentialScope && s.subject_ref == *name)
    });
    match host.follow_up_probe_status {
        Some(status) if (200..=299).contains(&status) => {}
        Some(status) => {
            return (
                Fail,
                format!("FAIL credential_scope（GitHub token 無法讀取既有 issue，HTTP 狀態碼={status}）"),
            );
        }
        None => {
            return (
                Fail,
                "FAIL credential_scope（缺少 GitHub token 讀取既有 issue 的探測結果）".into(),
            );
        }
    }

    if has_scope_signoff {
        (
            Pass,
            "owner CredentialScope 簽註存在且所用 profile 憑證形狀、Copilot 資格、GitHub token 檢查通過"
                .into(),
        )
    } else {
        (
            ReadinessOutcomeKind::Note,
            "依 F-CRD1 缺紀錄仍開跑（CredentialScope）；所用 profile 憑證形狀、Copilot 資格、GitHub token 檢查通過"
                .into(),
        )
    }
}

fn quota_readiness(
    host: &HostFacts,
    freeze: Option<&MeasurementFreezeRecord>,
) -> (ReadinessOutcomeKind, String) {
    use ReadinessOutcomeKind::{Fail, Pass};

    let invalid_route_p90 = host
        .tokens_per_job_p90_by_route
        .as_ref()
        .into_iter()
        .flat_map(|routes| routes.iter())
        .filter(|(key, value)| {
            let mut parts = key.split(':');
            let harness = parts.next().unwrap_or_default();
            let model = parts.next().unwrap_or_default();
            harness.is_empty()
                || model.is_empty()
                || parts.next().is_some()
                || !value.as_u64().is_some_and(|p90| p90 > 0)
        })
        .map(|(key, _)| key.clone())
        .collect::<Vec<_>>();
    let with_invalid_route_note = |message: String| {
        if invalid_route_p90.is_empty() {
            message
        } else {
            format!(
                "{message}；tokens_per_job_p90_by_route 無效鍵已視為缺漏並回退全域值：{}",
                invalid_route_p90.join(", ")
            )
        }
    };

    let Some(freeze) = freeze else {
        return (
            Fail,
            with_invalid_route_note("envelope 缺少 active measurement freeze".into()),
        );
    };
    let Some(jobs_per_item_p90) = host.jobs_per_item_p90 else {
        return (
            Fail,
            with_invalid_route_note("envelope 缺少 jobs_per_item_p90".into()),
        );
    };
    if jobs_per_item_p90 == 0 {
        return (
            Fail,
            with_invalid_route_note("envelope jobs_per_item_p90=0 必須大於 0".into()),
        );
    }
    if host.tokens_per_job_p90 == Some(0) {
        return (
            Fail,
            with_invalid_route_note("envelope tokens_per_job_p90=0 必須大於 0".into()),
        );
    }
    let Some(required_jobs) = estimated_jobs(jobs_per_item_p90) else {
        return (
            Fail,
            with_invalid_route_note("envelope p90 jobs 計算溢位".into()),
        );
    };
    if freeze.envelope.per_harness.is_empty() {
        return (
            Fail,
            with_invalid_route_note("envelope 沒有 per_harness 上限".into()),
        );
    }
    if let Some(violation) = route_envelope_violation(freeze) {
        return (Fail, with_invalid_route_note(violation));
    }

    let (builders, reviewers) =
        route_roster(measurement_input(freeze).expect("validated measurement input"));
    let roster: BTreeSet<_> = builders
        .into_iter()
        .chain(reviewers)
        .chain(
            measurement_input(freeze)
                .expect("validated measurement input")
                .planners
                .clone(),
        )
        .collect();
    let outside_roster = freeze
        .envelope
        .per_harness
        .iter()
        .filter(|row| row.share_basis_points.unwrap_or(10_000) > 0)
        .filter(|row| {
            !roster.iter().any(|model| {
                model.harness == harness_name(row.harness)
                    && row
                        .model
                        .as_deref()
                        .map_or(true, |row_model| row_model == model.model)
            })
        })
        .map(|row| {
            format!(
                "{}:{}",
                harness_name(row.harness),
                row.model.as_deref().unwrap_or("<shared>")
            )
        })
        .collect::<Vec<_>>();
    if !outside_roster.is_empty() {
        return (
            Fail,
            with_invalid_route_note(format!(
                "envelope 有凍結路由 roster 外的正份量列：{}",
                outside_roster.join(", ")
            )),
        );
    }

    let shares = freeze
        .envelope
        .per_harness
        .iter()
        .filter(|row| {
            roster.iter().any(|model| {
                model.harness == harness_name(row.harness)
                    && row
                        .model
                        .as_deref()
                        .map_or(true, |row_model| row_model == model.model)
            })
        })
        .map(|row| u128::from(row.share_basis_points.unwrap_or(10_000)))
        .sum::<u128>();
    if shares < 10_000 {
        return (
            Fail,
            with_invalid_route_note(format!(
                "envelope 凍結路由份量總和不足：share_basis_points={}，缺少 {}",
                shares,
                10_000 - shares
            )),
        );
    }

    let mut compared = 0usize;
    let mut row_summaries = Vec::new();
    let mut has_failed_rows = false;
    for envelope in &freeze.envelope.per_harness {
        compared += 1;
        let share = envelope.share_basis_points.unwrap_or(10_000);
        let route_name = format!(
            "{}:{}",
            harness_name(envelope.harness),
            envelope.model.as_deref().unwrap_or("<shared>")
        );
        let Some(row_jobs) = scale_by_share(required_jobs, share) else {
            return (
                Fail,
                with_invalid_route_note(format!(
                    "envelope {route_name} jobs 份量計算溢位（share_basis_points={share}）"
                )),
            );
        };
        let route_tokens = envelope.model.as_ref().and_then(|model| {
            host.tokens_per_job_p90_by_route
                .as_ref()
                .and_then(|routes| {
                    routes.get(&format!("{}:{model}", harness_name(envelope.harness)))
                })
                .and_then(serde_json::Value::as_u64)
                .filter(|p90| *p90 > 0)
        });
        let tokens_per_job = route_tokens.or(host.tokens_per_job_p90);
        let required_tokens = match tokens_per_job {
            Some(tokens) if tokens > 0 => {
                let Some(required) = estimated_tokens(jobs_per_item_p90, tokens) else {
                    return (
                        Fail,
                        with_invalid_route_note(format!(
                            "envelope {route_name} p90 tokens 計算溢位（share_basis_points={share}）"
                        )),
                    );
                };
                required
            }
            _ => 0,
        };
        let needs_token_estimate = !matches!(envelope.limit, EnvelopeLimitKind::Requests(_));
        if needs_token_estimate && !tokens_per_job.is_some_and(|tokens| tokens > 0) {
            return (
                Fail,
                with_invalid_route_note(format!(
                    "envelope 缺少 {route_name} 的 tokens_per_job_p90（share_basis_points={share}）"
                )),
            );
        }
        let (sufficient, required, unit_text, limit_text) = match envelope.limit {
            EnvelopeLimitKind::KiloTokens(limit) => {
                let Some(share_tokens) = scale_by_share(required_tokens, share) else {
                    return (
                        Fail,
                        with_invalid_route_note(format!(
                            "envelope {route_name} kilo_tokens 份量計算溢位（share_basis_points={share}）"
                        )),
                    );
                };
                let demand = share_tokens.div_ceil(1_000);
                (
                    demand <= u128::from(limit),
                    demand,
                    "kilo_tokens",
                    format!("{limit} kilo_tokens"),
                )
            }
            EnvelopeLimitKind::Requests(limit) => (
                row_jobs <= u128::from(limit),
                row_jobs,
                "requests",
                format!("{limit} requests"),
            ),
            EnvelopeLimitKind::WeeklyQuotaBasisPoints(limit) => {
                if envelope.model.is_none() {
                    let (builders, reviewers) = route_roster(
                        measurement_input(freeze).expect("validated measurement input"),
                    );
                    for model in builders
                        .into_iter()
                        .chain(reviewers)
                        .chain(
                            measurement_input(freeze)
                                .expect("validated measurement input")
                                .planners
                                .clone(),
                        )
                        .filter(|m| m.harness == "claude")
                    {
                        let mut model_row = envelope.clone();
                        model_row.model = Some(model.model);
                        if let Err(error) =
                            super::trial_envelope::claude_basis_rate(&freeze.envelope, &model_row)
                        {
                            return (Fail, with_invalid_route_note(error.to_string()));
                        }
                    }
                }
                let rate =
                    match super::trial_envelope::claude_basis_rate(&freeze.envelope, envelope) {
                        Ok(rate) => rate,
                        Err(error) => return (Fail, with_invalid_route_note(error.to_string())),
                    };
                let Some(share_tokens) = scale_by_share(required_tokens, share) else {
                    return (
                        Fail,
                        with_invalid_route_note(format!(
                            "envelope {route_name} weekly_quota_basis_points 份量計算溢位（share_basis_points={share}）"
                        )),
                    );
                };
                let demand = share_tokens.div_ceil(1_000).div_ceil(u128::from(rate));
                (
                    demand <= u128::from(limit),
                    demand,
                    "weekly_quota_basis_points",
                    format!("{limit} weekly_quota_basis_points"),
                )
            }
        };
        let summary = format!(
            "{route_name} share_basis_points={share} demand={required} {unit_text} limit={limit_text}"
        );
        row_summaries.push(format!(
            "{summary} status={}",
            if sufficient { "pass" } else { "fail" }
        ));
        has_failed_rows |= !sufficient;
    }
    if compared == 0 {
        return (
            Fail,
            with_invalid_route_note("envelope 沒有適用於凍結路由的 per_harness 上限".into()),
        );
    }
    if has_failed_rows {
        return (
            Fail,
            with_invalid_route_note(format!(
                "envelope 估計需求超過凍結上限（{}）",
                row_summaries.join("；")
            )),
        );
    }
    (
        Pass,
        with_invalid_route_note(format!(
            "envelope 估計需求符合所有適用上限（{}；總 jobs={required_jobs}）",
            row_summaries.join("；")
        )),
    )
}

fn scale_by_share(required: u128, share_basis_points: u16) -> Option<u128> {
    required
        .checked_mul(u128::from(share_basis_points))?
        .checked_add(9_999)
        .map(|scaled| scaled / 10_000)
}

fn estimated_jobs(jobs_per_item_p90: u64) -> Option<u128> {
    let scaled = 12_u128
        .checked_mul(u128::from(jobs_per_item_p90))?
        .checked_mul(2)?
        .checked_mul(13)?;
    scaled.checked_add(9).map(|value| value / 10)
}

fn estimated_tokens(jobs_per_item_p90: u64, tokens_per_job_p90: u64) -> Option<u128> {
    let scaled = 12_u128
        .checked_mul(u128::from(jobs_per_item_p90))?
        .checked_mul(u128::from(tokens_per_job_p90))?
        .checked_mul(2)?
        .checked_mul(13)?;
    scaled.checked_add(9).map(|value| value / 10)
}

fn is_recent(observed_unix_ms: Option<u64>, now_unix_ms: Option<u64>) -> bool {
    matches!((observed_unix_ms, now_unix_ms), (Some(observed), Some(now)) if observed <= now && now - observed <= RECENT_MS)
}

fn unix_now_ms() -> Option<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis()
        .try_into()
        .ok()
}

/// 所有可見 detail 都在序列化／分行前掃描；整筆 detail 遮罩並改 Fail，避免換行夾帶。
fn sanitized(view: ReadinessView) -> ReadinessView {
    let checks = view
        .checks
        .into_iter()
        .map(|(kind, outcome, detail)| {
            // JSON／文字的跳脫也可能接成長 token（例如 \\n 後接 31 字元）。
            if credential_material(&detail)
                || serde_json::to_string(&detail)
                    .map_or(true, |encoded| credential_material(&encoded))
            {
                (kind, ReadinessOutcomeKind::Fail, "[REDACTED]".into())
            } else {
                (kind, outcome, detail)
            }
        })
        .collect();
    ReadinessView {
        build_id: view.build_id,
        freeze_digest: view.freeze_digest,
        ..evaluate_readiness(checks)
    }
}

fn credential_material(text: &str) -> bool {
    ["sk-", "ghp_", "github_pat_", "-----BEGIN"]
        .iter()
        .any(|pattern| text.contains(pattern))
        || text
            .split(|c: char| !(c.is_ascii_alphanumeric() || "+/=".contains(c)))
            .any(|part| part.len() >= 32)
}

fn render(view: &ReadinessView, format: Option<&str>) -> Result<String, CliError> {
    if format == Some("json") {
        return serde_json::to_string_pretty(view).map_err(|_| CliError::Store);
    }
    let mut output = if view.ready { "OK" } else { "FAILED" }.to_owned();
    for (kind, outcome, detail) in &view.checks {
        let status = match outcome {
            ReadinessOutcomeKind::Pass => "PASS",
            ReadinessOutcomeKind::Fail => "FAIL",
            ReadinessOutcomeKind::Note => "NOTE",
        };
        let kind = serde_json::to_value(kind).map_err(|_| CliError::Store)?;
        // 換行以可見跳脫表示，每項保留一行。
        let detail = detail.replace('\r', "\\r").replace('\n', "\\n");
        output.push_str(&format!(
            "\n{status} {} {detail}",
            kind.as_str().ok_or(CliError::Store)?
        ));
    }
    Ok(output)
}

fn finish(view: ReadinessView, format: Option<&str>) -> Result<String, CliError> {
    let view = sanitized(view);
    let output = render(&view, format)?;
    if view.ready {
        Ok(output)
    } else {
        // handle_command 的 Err 不帶 stdout；先交付完整 ReadinessView 再回退出 3。
        println!("{output}");
        Err(CliError::Rejected("REFUSED"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m5_pre1_readiness_all_pass_ready_true() {
        let mut facts = serde_json::json!({
            "source_tree": "sample-tree", "build_id": BuildId::of_integration_tree(&TreeId::from("sample-tree")),
            "disk_available_bytes": 120_u64 * 1024 * 1024 * 1024, "disk_guard_scheduled": true,
            "loadavg": "0.1 0.2 0.3", "other_long_running_containers": 0,
            "flaky_prerequisite_merged": true, "clock_skew_secs": 2, "judgment": true
        });
        let issues: Vec<_> = (1..=12)
            .map(|n| {
                serde_json::json!({
                    "repo": "hamanpaul/paulsha-thala", "issue": n.to_string()
                })
            })
            .collect();
        facts["open_cohort_issues"] = serde_json::json!(issues);
        facts["issue_registry"] = serde_json::json!(issues
            .iter()
            .map(|issue| serde_json::json!({
                "issue": issue, "title": "hardening", "created_date": "2026-10-23",
                "base_commit": "base", "reproduction": "reproduced"
            }))
            .collect::<Vec<_>>());
        let host: HostFacts = serde_json::from_value(facts).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let config = codex_dispatch_config(temp.path().to_str().unwrap(), false);
        let mut checks = readiness(&config, &host, true, None).checks;
        // 18 項檢查已全部具備具體實作，不應再有任何一項回「尚未實作」。
        assert_eq!(
            checks
                .iter()
                .filter(|(_, _, detail)| detail == "尚未實作")
                .count(),
            0
        );
        for (kind, outcome, _) in &mut checks {
            if matches!(
                *kind,
                ReadinessCheckKind::QuotaSnapshot
                    | ReadinessCheckKind::EgressSampler
                    | ReadinessCheckKind::HostEgressCapture
                    | ReadinessCheckKind::TrialBranch
                    | ReadinessCheckKind::TierCoverage
                    | ReadinessCheckKind::FollowUpPolicy
                    | ReadinessCheckKind::Credentials
                    | ReadinessCheckKind::CopilotState
                    | ReadinessCheckKind::HarnessDiscovery
                    | ReadinessCheckKind::CredentialScope
                    | ReadinessCheckKind::JudgmentProvider
                    | ReadinessCheckKind::IssueSupply
            ) {
                *outcome = ReadinessOutcomeKind::Pass;
            }
        }
        assert!(evaluate_readiness(checks.clone()).ready, "Note 不擋");
        // 另驗十八項全 Pass 的輸出成功路徑。
        for (_, outcome, _) in &mut checks {
            *outcome = ReadinessOutcomeKind::Pass;
        }
        let view = evaluate_readiness(checks.clone());
        assert!(view.ready);
        assert!(finish(view, None).unwrap().starts_with("OK\n"));
        for index in 0..18 {
            let mut failed = checks.clone();
            failed[index].1 = ReadinessOutcomeKind::Fail;
            assert!(matches!(
                finish(evaluate_readiness(failed), Some("json")),
                Err(CliError::Rejected(_))
            ));
            let mut missing = checks.clone();
            missing.remove(index);
            assert!(matches!(
                finish(evaluate_readiness(missing), None),
                Err(CliError::Rejected(_))
            ));
        }
        assert_eq!(
            readiness(&config, &host, false, None).checks[1].1,
            ReadinessOutcomeKind::Fail
        );
    }

    const NOW: u64 = 1_800_000_000_000;

    fn judgment_host() -> serde_json::Value {
        serde_json::json!({
            "judgment_endpoint_strict": true,
            "judgment_uid_present": true,
            "judgment_proxy_uid_present": true,
            "judgment_proxy_running": true,
            "judgment_upstream_addrs": ["203.0.113.5:443"],
        })
    }

    fn proxy_event(id: &str, refused: bool, opened: u64) -> JudgmentProxyEventRecord {
        use thala_domain::judgment_provider::JudgmentProxyRefusalReason;
        JudgmentProxyEventRecord {
            event_id: id.into(),
            peer_addr: "127.0.0.1:40000".into(),
            peer_uid: Some(23_013),
            target: Some("api.typesafe.ai:443".into()),
            refusal: refused
                .then_some(JudgmentProxyRefusalReason::PeerUidNotAllowed { uid: 23_099 }),
            upstream_local_addr: Some("10.0.0.2:50000".into()),
            upstream_remote_addr: Some("203.0.113.5:443".into()),
            opened_unix_ms: opened,
            closed_unix_ms: opened,
            bytes_up: 0,
            bytes_down: 0,
            recorded_seq: thala_domain::ids::Seq(1),
        }
    }

    fn answer_call(proxy: Option<&str>, started: u64) -> JudgmentProviderCallRecord {
        JudgmentProviderCallRecord {
            call_id: "jpc-1".into(),
            provider_id: "jev".into(),
            kind: thala_domain::judgment_provider::JudgmentProviderKind::Jev,
            shadow: "shadow-1".into(),
            attempt: 1,
            outcome: JudgmentCallOutcomeKind::Answer,
            http_status: Some(200),
            started_unix_ms: started,
            finished_unix_ms: started,
            local_addr: Some("127.0.0.1:40000".into()),
            proxy_event: proxy.map(str::to_owned),
            endpoint_host: "api.typesafe.ai".into(),
            model: "jev-latest".into(),
            input_tokens: None,
            output_tokens: None,
            cost_micros: 0,
            cost_estimated: false,
            deferral: None,
            recorded_seq: thala_domain::ids::Seq(1),
        }
    }

    fn corrupt_proxy_event(db: &rusqlite::Connection) {
        db.execute(
            "INSERT INTO judgment_proxy_events(event_id,peer_addr,peer_uid,refusal,opened_unix_ms,closed_unix_ms,recorded_seq)
             VALUES ('bad','127.0.0.1:9999',4294967296,'peer_unresolved',1,2,100)",
            [],
        ).unwrap();
    }

    #[test]
    fn judgment_status_checks_cutoff_refusal_and_corrupt_later_rows() {
        use thala_store::write::{record_judgment_provider_call, record_judgment_proxy_event};
        use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};
        let db = thala_store::connection::open_in_memory().unwrap();
        let facts = ClaimFactsBuilder::development_m3().build();
        write_claim_facts_fixture(&db, &facts).unwrap();
        assert!(!current_judgment_answer(&db, NOW).unwrap());
        let event = record_judgment_proxy_event(&db, &proxy_event("", false, NOW - 1)).unwrap();
        db.execute(
            "INSERT INTO judgment_shadow_inputs(shadow_id,claim_id,point,request_json,request_digest,actual_json,feature_schema_revision,recorded_unix,recorded_seq)
             VALUES ('shadow-1',?1,'sizing_and_usage_forecast','{}',?2,'{}','1',1,1)",
            rusqlite::params![facts.claim.id.as_ref(), "0".repeat(64)],
        ).unwrap();
        let mut call = answer_call(Some(&event.event_id), NOW);
        call.local_addr = Some(event.peer_addr);
        record_judgment_provider_call(&db, &call).unwrap();
        assert!(current_judgment_answer(&db, NOW).unwrap());
        assert!(!current_judgment_answer(&db, NOW + 1).unwrap());
        let mut refused = proxy_event("", true, NOW - 1);
        refused.target = None;
        refused.upstream_remote_addr = None;
        refused.upstream_local_addr = None;
        record_judgment_proxy_event(&db, &refused).unwrap();
        assert!(current_judgment_answer(&db, NOW).unwrap());
        assert!(!current_judgment_answer(&db, NOW - 1).unwrap());
        corrupt_proxy_event(&db);
        for cutoff in [NOW - 1, NOW, NOW + 1] {
            assert!(matches!(
                current_judgment_answer(&db, cutoff),
                Err(CliError::Store)
            ));
        }
    }

    #[test]
    fn preflight_sampler_keeps_time_boundaries_and_latest_bypass() {
        use thala_domain::trial::DOCKER_PROBE_TCP_STATE;
        let db = thala_store::connection::open_in_memory().unwrap();
        let sample = |time, uid, state: &str| EgressSampleRecord {
            job: None,
            proto: "tcp".into(),
            socket_state: state.into(),
            local_addr: None,
            observed_unix_ms: time,
            uid,
            remote_addr: "203.0.113.5:443".into(),
        };
        let uid = Some(24001);
        let mut rows: Vec<_> = [0, 0, 10, 11, 60_000, 180_002, 180_001, 180_003, 270_000]
            .into_iter()
            .map(|t| sample(t, None, "ESTABLISHED"))
            .collect();
        rows[2].uid = uid;
        rows.extend([
            sample(350_000, uid, DOCKER_PROBE_TCP_STATE),
            sample(240_000, uid, DOCKER_PROBE_TCP_STATE),
        ]);
        thala_store::write::record_egress_samples(&db, &rows).unwrap();
        for judgment_uid in [None, uid, Some(23_013)] {
            let selected = preflight_samples(&db, judgment_uid).unwrap();
            assert!(selected.len() < rows.len());
            let check = |samples: &[EgressSampleRecord], t| {
                let live = samples.iter().any(|s| {
                    !docker_probe_sample(s) && is_recent(Some(s.observed_unix_ms), Some(t))
                });
                let bypass = samples
                    .iter()
                    .any(|s| s.observed_unix_ms >= t && judgment_bypass(s, judgment_uid));
                (live, bypass)
            };
            for t in rows.iter().flat_map(|s| {
                let t = s.observed_unix_ms;
                [t.saturating_sub(1), t, t + 1, t + 60_000, t + 60_001]
            }) {
                assert_eq!(check(&selected, t), check(&rows, t), "{judgment_uid:?} {t}");
            }
        }
        db.execute("INSERT INTO egress_samples(proto,socket_state,observed_unix_ms,remote_addr,uid) VALUES ('tcp','ESTABLISHED',0,'x',4294967296)", []).unwrap();
        assert!(matches!(preflight_samples(&db, None), Err(CliError::Store)));
    }

    #[test]
    fn preflight_proxy_events_validate_all_rows_and_keep_latest_refusal() {
        use thala_store::write::record_judgment_proxy_event;
        let db = thala_store::connection::open_in_memory().unwrap();
        let event = record_judgment_proxy_event(&db, &proxy_event("", false, NOW - 900)).unwrap();
        let calls = [answer_call(Some(&event.event_id), NOW)];
        record_judgment_proxy_event(&db, &proxy_event("", false, NOW)).unwrap();
        let read = || preflight_proxy_events(&db, Some(&calls));
        assert_eq!(read().unwrap(), vec![event.clone()]);
        for when in [NOW - 1, NOW, NOW - 2] {
            let mut denied = proxy_event("", true, when);
            denied.target = None;
            denied.upstream_remote_addr = None;
            denied.upstream_local_addr = None;
            record_judgment_proxy_event(&db, &denied).unwrap();
        }
        let rows = read().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], event);
        assert!(rows[1].refusal.is_some());
        assert_eq!(rows[1].opened_unix_ms, NOW);
        corrupt_proxy_event(&db);
        assert!(read().is_none());
    }

    fn good_store() -> StoreFacts {
        StoreFacts {
            judgment_calls: Some(vec![answer_call(Some("pe-1"), NOW - 1_000)]),
            judgment_proxy_events: Some(vec![proxy_event("pe-1", false, NOW - 1_000)]),
            ..StoreFacts::default()
        }
    }

    /// M5 出關整合修正包 P8a（owner R83）：daemon docker 探針的樣本不是 /proc/net 取樣，最近 60 秒只有
    /// 探針樣本時第 12 項（取樣器）仍不得通過。
    #[test]
    fn m5_p8a_r83_docker_probe_samples_do_not_prove_sampler_alive() {
        use thala_domain::trial::{DOCKER_PROBE_DNS_STATE, DOCKER_PROBE_TCP_STATE};
        let temp = tempfile::tempdir().unwrap();
        let config = codex_dispatch_config(temp.path().to_str().unwrap(), false);
        let sampler = |sample: EgressSampleRecord| {
            let facts = StoreFacts {
                egress_samples: vec![sample],
                ..StoreFacts::default()
            };
            readiness_with_egress(&config, &HostFacts::default(), true, &facts, Some(NOW))
                .checks
                .into_iter()
                .find(|(kind, _, _)| *kind == ReadinessCheckKind::EgressSampler)
                .map(|(_, outcome, _)| outcome)
                .expect("第 12 項")
        };
        let proc_row = EgressSampleRecord {
            local_addr: Some("172.17.0.2:40000".into()),
            job: None,
            proto: "tcp".into(),
            socket_state: "ESTABLISHED".into(),
            observed_unix_ms: NOW - 1_000,
            remote_addr: "203.0.113.9:443".into(),
            uid: Some(0),
        };
        assert_eq!(sampler(proc_row.clone()), ReadinessOutcomeKind::Pass);
        for state in [DOCKER_PROBE_TCP_STATE, DOCKER_PROBE_DNS_STATE] {
            assert_eq!(
                sampler(EgressSampleRecord {
                    socket_state: state.into(),
                    ..proc_row.clone()
                }),
                ReadinessOutcomeKind::Fail,
                "{state}"
            );
        }
    }

    fn judgment_outcome(host: serde_json::Value, store: &StoreFacts) -> ReadinessOutcomeKind {
        let host: HostFacts = serde_json::from_value(host).unwrap();
        judgment_readiness(&host, store, Some(NOW), Some(23_013)).0
    }

    #[test]
    fn m5_pre1_judgment_item17_passes_only_with_store_facts() {
        use ReadinessOutcomeKind::{Fail, Pass};
        assert_eq!(judgment_outcome(judgment_host(), &good_store()), Pass);
        // host 的結果 bool 不影響第 17 項。
        let mut with_bool = judgment_host();
        with_bool["judgment"] = serde_json::json!(true);
        assert_eq!(
            judgment_outcome(with_bool, &StoreFacts::default()),
            Fail,
            "只有 host bool、沒有 store facts 不得通過"
        );
    }

    #[test]
    fn m5_wp18_g8_judgment_missing_answer_before_freeze_is_note_but_refusals_and_bypass_fail() {
        use ReadinessOutcomeKind::{Fail, Note};
        let no_answer = || StoreFacts {
            judgment_calls: Some(vec![]),
            judgment_proxy_events: Some(vec![]),
            ..StoreFacts::default()
        };
        assert_eq!(
            judgment_outcome(judgment_host(), &no_answer()),
            Note,
            "before active freeze, answer is pending first JEV-driven work"
        );

        let mut refused = no_answer();
        refused.judgment_proxy_events = Some(vec![proxy_event("pe-refused", true, NOW)]);
        assert_eq!(
            judgment_outcome(judgment_host(), &refused),
            Fail,
            "a recent proxy refusal still fails before freeze"
        );

        let mut bypass = no_answer();
        bypass.egress_samples.push(EgressSampleRecord {
            local_addr: None,
            job: None,
            proto: "tcp".into(),
            socket_state: "ESTABLISHED".into(),
            observed_unix_ms: NOW,
            remote_addr: "192.0.2.9:443".into(),
            uid: Some(23_013),
        });
        assert_eq!(
            judgment_outcome(judgment_host(), &bypass),
            Fail,
            "a proxy bypass still fails before freeze"
        );
    }

    #[test]
    fn m5_pre1_judgment_item17_missing_or_false_raw_fact_fails() {
        use ReadinessOutcomeKind::Fail;
        for field in [
            "judgment_endpoint_strict",
            "judgment_uid_present",
            "judgment_proxy_uid_present",
            "judgment_proxy_running",
            "judgment_upstream_addrs",
        ] {
            let mut missing = judgment_host();
            missing.as_object_mut().unwrap().remove(field);
            assert_eq!(judgment_outcome(missing, &good_store()), Fail, "{field}");
            if field != "judgment_upstream_addrs" {
                let mut off = judgment_host();
                off[field] = serde_json::json!(false);
                assert_eq!(judgment_outcome(off, &good_store()), Fail, "{field}=false");
            }
        }
        let mut wrong_addr = judgment_host();
        wrong_addr["judgment_upstream_addrs"] = serde_json::json!(["198.51.100.1:443"]);
        assert_eq!(
            judgment_outcome(wrong_addr, &good_store()),
            ReadinessOutcomeKind::Note,
            "before freeze, an answer that cannot be matched to host evidence is still pending"
        );
    }

    #[test]
    fn m5_pre1_judgment_item17_store_fact_counterexamples_fail() {
        use ReadinessOutcomeKind::{Fail, Note};
        let mutate = |f: &dyn Fn(&mut StoreFacts)| {
            let mut store = good_store();
            f(&mut store);
            judgment_outcome(judgment_host(), &store)
        };
        assert_eq!(mutate(&|s| s.judgment_calls = None), Fail, "呼叫表讀不到");
        assert_eq!(
            mutate(&|s| s.judgment_proxy_events = None),
            Fail,
            "代理事件表讀不到"
        );
        assert_eq!(
            mutate(&|s| s.judgment_calls = Some(vec![])),
            Note,
            "尚未凍結時沒有 answer"
        );
        assert_eq!(
            mutate(&|s| s.judgment_calls = Some(vec![answer_call(None, NOW - 1_000)])),
            Note,
            "尚未凍結時 answer 沒有可配對代理事件"
        );
        assert_eq!(
            mutate(
                &|s| s.judgment_calls = Some(vec![answer_call(Some("pe-1"), NOW - 25 * 3_600_000)])
            ),
            Note,
            "尚未凍結時沒有 24 小時內 answer"
        );
        assert_eq!(
            mutate(&|s| s.judgment_proxy_events = Some(vec![proxy_event("pe-1", true, NOW)])),
            Fail,
            "answer 綁的是拒絕事件"
        );
        assert_eq!(
            mutate(
                &|s| s.judgment_proxy_events.as_mut().unwrap().push(proxy_event(
                    "pe-2",
                    true,
                    NOW - 1_000
                ))
            ),
            Fail,
            "窗口內有拒絕列"
        );
        assert_eq!(
            mutate(&|s| s.egress_samples.push(EgressSampleRecord {
                local_addr: None,
                job: None,
                proto: "tcp".into(),
                socket_state: "ESTABLISHED".into(),
                observed_unix_ms: NOW - 1_000,
                remote_addr: "192.0.2.9:443".into(),
                uid: Some(23_013),
            })),
            Fail,
            "judgment UID 繞過代理"
        );
        // 正例：窗口外的拒絕列與 loopback 的 judgment UID 連線不擋。
        assert_eq!(
            mutate(&|s| {
                s.judgment_proxy_events.as_mut().unwrap().push(proxy_event(
                    "pe-old",
                    true,
                    NOW - 25 * 3_600_000,
                ));
                s.egress_samples.push(EgressSampleRecord {
                    local_addr: None,
                    job: None,
                    proto: "tcp".into(),
                    socket_state: "ESTABLISHED".into(),
                    observed_unix_ms: NOW - 1_000,
                    remote_addr: "127.0.0.1:18080".into(),
                    uid: Some(23_013),
                });
            }),
            ReadinessOutcomeKind::Pass
        );
        let host: HostFacts = serde_json::from_value(judgment_host()).unwrap();
        assert_eq!(
            judgment_readiness(&host, &good_store(), None, Some(23_013)).0,
            Fail,
            "無時間"
        );
    }

    #[test]
    fn m5_pre6_tier_gap_matrix_under_different_harness() {
        use thala_domain::capability::{
            CapabilityEvidenceKind, CapabilityTierKind, ModelCapabilityRecord,
        };
        let entry = |harness: &str, model: &str, tier| ModelCapabilityRecord {
            agent_model: AgentModel {
                harness: harness.into(),
                model: model.into(),
            },
            tier,
            evidence_source: CapabilityEvidenceKind::OwnerAssignment,
            evidence_revision: "m5-owner-63".into(),
        };
        let set = CapabilityTierSetRecord {
            revision: "m5-owner-63".into(),
            entries: vec![
                entry("claude", "claude-haiku-5-5", CapabilityTierKind::Tier1),
                entry("copilot", "mai-code-1.1-flash", CapabilityTierKind::Tier1),
                entry("pi", "gemini-4-argon", CapabilityTierKind::Tier2),
                entry("claude", "claude-sonnet-5-5", CapabilityTierKind::Tier3),
            ],
        };
        let available: BTreeSet<AgentModel> = set
            .entries
            .iter()
            .map(|entry| entry.agent_model.clone())
            .collect();
        let claude_haiku = AgentModel {
            harness: "claude".into(),
            model: "claude-haiku-5-5".into(),
        };
        let claude_sonnet = AgentModel {
            harness: "claude".into(),
            model: "claude-sonnet-5-5".into(),
        };
        // 正式 roster 在兩種獨立性規則下均覆蓋全部 builder。
        for independence in [
            IndependenceRequirement::DifferentAgentModel,
            IndependenceRequirement::DifferentHarness,
        ] {
            assert_eq!(
                tier_gaps(
                    &thala_testkit::m5_input::legacy_trial(),
                    &set,
                    &available,
                    &independence
                ),
                Some(Vec::new())
            );
        }
        let claude_only = BTreeSet::from([claude_haiku.clone(), claude_sonnet]);
        // 只剩 claude 時，DifferentAgentModel 允許 sonnet 審 haiku。
        assert_eq!(
            tier_gaps(
                &thala_testkit::m5_input::legacy_trial(),
                &set,
                &claude_only,
                &IndependenceRequirement::DifferentAgentModel
            ),
            Some(Vec::new())
        );
        // DifferentHarness 則不允許同 harness 的 sonnet，必須列出 haiku 缺口。
        assert_eq!(
            tier_gaps(
                &thala_testkit::m5_input::legacy_trial(),
                &set,
                &claude_only,
                &IndependenceRequirement::DifferentHarness
            ),
            Some(vec![claude_haiku])
        );
        // 可派 reviewer 為空 → 無法判定（fail-closed）。
        assert_eq!(
            tier_gaps(
                &thala_testkit::m5_input::legacy_trial(),
                &set,
                &BTreeSet::new(),
                &IndependenceRequirement::DifferentAgentModel
            ),
            None
        );
    }

    fn codex_dispatch_config(runtime_root: &str, dispatch_enabled: bool) -> DaemonConfig {
        let mut codex = crate::agents::load_harness_command_table(format!(
            "{}/harness/codex.json",
            env!("CARGO_MANIFEST_DIR")
        ))
        .expect("shipped codex table");
        codex.dispatch_enabled = dispatch_enabled;
        serde_json::from_value(serde_json::json!({
            "paths": {
                "state_dir": runtime_root,
                "state_db": format!("{runtime_root}/state.db"),
                "runtime_root": runtime_root,
                "worktree_root": runtime_root,
                "isolation_root": runtime_root,
                "job_home_root": runtime_root,
                "skill_mount_root": runtime_root,
                "skills_root": runtime_root,
                "skill_cache_root": runtime_root,
                "credential_source_home": runtime_root,
                "monitor_endpoint": format!("{runtime_root}/monitor.sock")
            },
            "repo_dir": runtime_root,
            "harness_tables": [codex],
            "persona_uids": {},
            "core_uid": null,
            "same_uid_execution_enabled": false,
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
            "toolchain_executables": {},
            "deployment": "container"
        }))
        .expect("test daemon config")
    }

    #[test]
    fn f_f10_route_roster_uses_data() {
        let mut input = thala_testkit::m5_input::legacy_trial();
        assert_eq!(route_roster(&input).0.len(), 3);
        input.builders.push(AgentModel {
            harness: "codex".into(),
            model: "fixture-codex".into(),
        });
        assert_eq!(route_roster(&input).0.len(), 4);
        assert_eq!(route_roster(&input).1, input.reviewers);
    }

    #[test]
    fn m5_preflight_harness_discovery_mentions_codex_container_dispatch_disabled() {
        let temp = tempfile::tempdir().unwrap();
        let config = codex_dispatch_config(temp.path().to_str().unwrap(), false);

        let (outcome, detail) = with_codex_container_dispatch_readiness(
            (ReadinessOutcomeKind::Pass, "既有 discovery 通過".into()),
            &config,
            None,
            None,
        );

        assert_eq!(outcome, ReadinessOutcomeKind::Pass);
        assert!(detail.contains("既有 discovery 通過"));
        assert!(detail.contains("codex"));
        assert!(detail.contains("停派"));
    }

    #[test]
    fn m5_preflight_harness_discovery_fails_when_container_codex_dispatch_enabled() {
        let temp = tempfile::tempdir().unwrap();
        let config = codex_dispatch_config(temp.path().to_str().unwrap(), true);

        let (outcome, detail) = with_codex_container_dispatch_readiness(
            (ReadinessOutcomeKind::Pass, "既有 discovery 通過".into()),
            &config,
            None,
            None,
        );

        assert_eq!(outcome, ReadinessOutcomeKind::Fail);
        assert!(detail.contains("既有 discovery 通過"));
        assert!(detail.contains("容器 codex"));
    }

    #[test]
    fn m5_pre4_redaction_changes_otherwise_ready_to_failed() {
        let temp = tempfile::tempdir().unwrap();
        let config = codex_dispatch_config(temp.path().to_str().unwrap(), false);
        let mut view = readiness(&config, &HostFacts::default(), true, None);
        for (_, outcome, detail) in &mut view.checks {
            *outcome = ReadinessOutcomeKind::Pass;
            *detail = "ok".into();
        }
        view.checks[0].2 = format!("diagnostic\n{}", "f0".repeat(16));
        let view = sanitized(view);
        assert!(!view.ready);
        assert_eq!(view.checks[0].2, "[REDACTED]");
        assert_eq!(view.checks[0].1, ReadinessOutcomeKind::Fail);
        assert!(!credential_material(&render(&view, Some("json")).unwrap()));
        assert!(matches!(
            finish(view, Some("json")),
            Err(CliError::Rejected(_))
        ));
    }

    #[test]
    fn m5_pre7_freeze_draft_comes_only_from_host_facts() {
        // host 未傳草稿 → 缺漏（不讀磁碟）；傳了無法解析的值 → Invalid（fail-closed）。
        assert!(matches!(
            freeze_draft_of(&HostFacts::default()),
            FreezeDraft::Missing
        ));
        let host: HostFacts = serde_json::from_value(serde_json::json!({
            "freeze_draft": {"schema_version": 1}
        }))
        .unwrap();
        assert!(matches!(freeze_draft_of(&host), FreezeDraft::Invalid));
        let host: HostFacts =
            serde_json::from_value(serde_json::json!({ "freeze_draft": null })).unwrap();
        assert!(matches!(freeze_draft_of(&host), FreezeDraft::Missing));
    }

    #[test]
    fn m5_pre4_host_facts_carry_vertex_shape_bool_not_raw_key() {
        // review7 #1：容器端只收 host 形狀檢查的布林；帶 Vertex key 原值的 HostFacts 整份拒收。
        let raw = serde_json::json!({
            "vertex_api_key": format!("AIza{}", "FakeVertexKeyForPreflightTest0001")
        });
        assert!(serde_json::from_value::<HostFacts>(raw).is_err());
        let host: HostFacts =
            serde_json::from_value(serde_json::json!({ "vertex_key_shape_ok": false })).unwrap();
        assert_eq!(host._vertex_key_shape_ok, Some(false));
        assert_eq!(HostFacts::default()._vertex_key_shape_ok, None);
    }
}
