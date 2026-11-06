//! M5 試跑取樣器（trial sampler）：容器內 `/proc/net` 外連取樣（規格 §9.3 第 3 點、§13.4「取樣器」）。
//!
//! 每次取樣讀 `/proc/net/{tcp,tcp6,udp,udp6}` 的文字（含 TIME_WAIT 等狀態），uid 欄對得上 active 租約者
//! 歸因到該 job，其餘（uid 0 的 TIME_WAIT、judgment／proxy 等服務 UID）記 `job=None`，以時窗歸到容器層。
//! 取樣是歸因輔助，不是外連驗收的唯一必要證據；判定以 host 端紀錄為主（`thala_domain::trial::egress_verdict`）。
//! 每 2 秒的迴圈與 daemon 主迴圈接線歸 WP8-12。
//! launch 時的白名單解析紀錄（[`resolve_and_record_allowlist`]，寫入 store）與逐 job 的 egress 判定組裝
//! （[`job_egress_verdict`]）也在本模組；judgment／proxy 歸因（[`classify_judgment_rows`]）與容器層
//! 判定（[`container_egress_verdict`]）已在本模組落地（WP8-9）。
//!
//! WP4 提供試跑包絡自動觀測與暫停（規格 §9.6 第 4 點、§13.2 WP4）；
//! egress 取樣與 UID 探針由 WP8（`m5-isolation-egress`）接續交付。
//!
//! 跨包掛點交接：WP8 實作 egress 取樣與主迴圈單行呼叫時，應在取樣循環中保留呼叫
//! [`observe_envelope_tick`] 以完成 daemon 每五分鐘自動觀測與額度耗盡止血。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use rusqlite::Connection;
use thala_domain::agent::HarnessKind;
use thala_domain::ids::Seq;
use thala_domain::job::{JobRef, UidLeaseRecord};
use thala_domain::judgment_provider::JudgmentProxyEventRecord;
use thala_domain::trial::EnvelopeUsageView;
use thala_domain::trial::{
    container_egress_verdict as domain_container_egress_verdict, egress_verdict,
    EgressHostEventRecord, EgressResolutionRecord, EgressSampleRecord, EgressVerdict,
};
use thala_store::connection::StoreError;

use crate::config::DaemonConfig;

/// `/proc/net` 一列解析後的私有表示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProcNetRow {
    proto: String,
    /// st 欄的狀態名（例如 `ESTABLISHED`、`TIME_WAIT`）；未知代碼保留十六進位原字串。
    state: String,
    /// uid 欄；無法解析時為 None（不歸因，仍寫列以保留證據）。
    uid: Option<u32>,
    local: String,
    remote: String,
}

/// 解析一份 `/proc/net/<proto>` 文字。標頭列與格式不符的列略過；資料列的欄位位置與核心輸出相同
/// （第 2 欄本地位址、第 3 欄遠端位址、第 4 欄 st、第 8 欄 uid）。無法解碼的位址保留原字串，
/// 判定端以 External 處理（fail-closed）。
pub(crate) fn parse_proc_net(proto: &str, text: &str) -> Vec<ProcNetRow> {
    text.lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            // 資料列的第一欄為 "<序號>:"；標頭列（"sl"）不符合。
            if fields.len() < 8 || !fields[0].ends_with(':') {
                return None;
            }
            Some(ProcNetRow {
                proto: proto.to_owned(),
                state: state_name(fields[3]),
                uid: fields[7].parse().ok(),
                local: decode_addr(fields[1]),
                remote: decode_addr(fields[2]),
            })
        })
        .collect()
}

/// 寫入一批樣本（一次一批）。`enabled=false` 時不寫任何列（判定端因此得 `NoSamples`，不是 `Clean`）。
pub(crate) fn sample_once(
    connection: &Connection,
    enabled: bool,
    rows: &[ProcNetRow],
    leases: &[UidLeaseRecord],
    now_ms: u64,
) -> Result<usize, StoreError> {
    if !enabled {
        return Ok(0);
    }
    // uid 只能對到一個 active 租約（uid_leases 的唯一索引），歸因不會歧義。
    let samples: Vec<EgressSampleRecord> = rows
        .iter()
        .map(|row| EgressSampleRecord {
            job: row
                .uid
                .and_then(|uid| leases.iter().find(|lease| lease.uid == uid))
                .map(|lease| lease.job.clone()),
            proto: row.proto.clone(),
            socket_state: row.state.clone(),
            observed_unix_ms: now_ms,
            remote_addr: row.remote.clone(),
            uid: row.uid,
            local_addr: Some(row.local.clone()),
        })
        .collect();
    if samples.is_empty() {
        return Ok(0);
    }
    thala_store::write::record_egress_samples(connection, &samples)
}

/// 取樣一次：`text` 為 daemon 讀到的 `/proc/net/<proto>` 內容；讀取 active 租約、解析並寫入。
pub fn sample_proc_net(
    connection: &Connection,
    enabled: bool,
    proto: &str,
    text: &str,
    now_ms: u64,
) -> Result<usize, StoreError> {
    let leases = thala_store::facts::load_uid_leases(connection, false)?;
    sample_once(
        connection,
        enabled,
        &parse_proc_net(proto, text),
        &leases,
        now_ms,
    )
}

/// 取樣器主迴圈 tick 的節流狀態。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct SamplerTickState {
    last_sample_unix: Option<u64>,
    last_witness_unix: Option<u64>,
    last_envelope_unix: Option<u64>,
}

static SAMPLER_STATE: OnceLock<Mutex<SamplerTickState>> = OnceLock::new();

/// 重置取樣器 tick 狀態（供測試注入）。
#[cfg(feature = "test-support")]
pub fn reset_sampler_state_for_test() {
    let state = SAMPLER_STATE.get_or_init(|| Mutex::new(SamplerTickState::default()));
    if let Ok(mut lock) = state.lock() {
        *lock = SamplerTickState::default();
    }
}

/// 讀取指定 proc net 目錄下（tcp, tcp6, udp, udp6）並寫入樣本（§9.3 第 3 點）。
/// 若某協定檔案不存在則跳過；檔案讀取失敗時記錄警告；最後將全部有效列寫入 store。
pub fn sample_proc_net_dir(
    connection: &Connection,
    enabled: bool,
    proc_net_dir: &Path,
    now_ms: u64,
) -> Result<usize, StoreError> {
    if !enabled {
        return Ok(0);
    }
    let leases = thala_store::facts::load_uid_leases(connection, false)?;
    let mut all_rows = Vec::new();
    for proto in ["tcp", "tcp6", "udp", "udp6"] {
        let file = proc_net_dir.join(proto);
        match fs::read_to_string(&file) {
            Ok(text) => {
                all_rows.extend(parse_proc_net(proto, &text));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                // 部分協定可能不存在（例如無 IPv6），允許跳過
            }
            Err(error) => {
                eprintln!("讀取 /proc/net 檔案失敗（{}）：{error}", file.display());
            }
        }
    }
    sample_once(connection, enabled, &all_rows, &leases, now_ms)
}

/// 取樣器 tick 實作：以指定 proc 目錄與時鐘執行 2 秒節流取樣（§13.4 取樣器掛點）。
pub fn sampler_tick_with_dir(
    connection: &Connection,
    config: &DaemonConfig,
    proc_net_dir: &Path,
    now_unix: u64,
) {
    let state = SAMPLER_STATE.get_or_init(|| Mutex::new(SamplerTickState::default()));
    let mut guard = match state.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };

    // (1) egress 取樣：egress_sampling=true 時以上次時間節流，距上次 ≥ 2 秒才讀 /proc/net 並 sample_once
    if config.egress_sampling {
        let due = match guard.last_sample_unix {
            None => true,
            Some(last) => now_unix.saturating_sub(last) >= 2,
        };
        if due {
            guard.last_sample_unix = Some(now_unix);
            let now_ms = now_unix.saturating_mul(1000);
            if let Err(error) = sample_proc_net_dir(connection, true, proc_net_dir, now_ms) {
                eprintln!("Egress sampler failed: {error}");
            }
        }
    }

    // (2) witness scan：距上次 ≥ 60 秒呼叫 witness_scan_once（若函式存在；WP5 未合併故保留擴充點）
    // Envelope observation is driven by `sampler_tick` after egress sampling.
}

/// §13.4「取樣器」：daemon 主迴圈單行呼叫（WP8 實作）。
pub fn sampler_tick(connection: &Connection, config: &DaemonConfig, now_unix: u64) {
    #[cfg(target_os = "linux")]
    {
        sampler_tick_with_dir(connection, config, Path::new("/proc/net"), now_unix);
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (connection, config, now_unix);
    }
    if let Err(error) = observe_envelope_tick(connection, config, now_unix) {
        eprintln!("Trial envelope observation failed: {error}");
    }
}

/// local gate job 的空白名單解析紀錄（rv5 #3）：同 job attempt 已有紀錄 → 冪等。
pub fn record_empty_allowlist(
    connection: &Connection,
    job: &JobRef,
    now_unix: u64,
) -> io::Result<()> {
    let record = EgressResolutionRecord {
        job: job.clone(),
        // 契約凍結：`HarnessKind` 沒有 local 變體；gate 以空 hosts／ips 辨識，harness 欄僅為佔位。
        harness: HarnessKind::Codex,
        hosts: BTreeSet::new(),
        ips: BTreeSet::new(),
        unresolved: Vec::new(),
        recorded_unix: now_unix,
        recorded_seq: Seq(0),
    };
    thala_store::write::record_egress_resolution(connection, &record)
        .map(|_| ())
        .map_err(|error| io::Error::other(error.to_string()))
}

/// launch 時把 `egress_allowlist[harness]` 的主機名解析成 IP 集合並寫入 store 的 `egress_resolutions`（§9.3 第 2 點）。
///
/// 容器 UidSeparated 下 Core 非 root，解析紀錄由 root daemon 寫入 store、Core 只讀（WP8 第四次審查裁決）。
/// DNS 失敗不讓 launch 失敗：該主機記入 `unresolved`、不貢獻任何 IP（判定端因此對無 SNI 的連線 fail-closed）。
/// 同一 job attempt 已有紀錄（launch 重試）→ 沿用既有紀錄的 IP 集合，不重新解析。
/// store 寫入失敗回傳 `Err`，由呼叫端 fail-closed 拒絕 launch。
pub fn resolve_and_record_allowlist(
    connection: &Connection,
    config: &DaemonConfig,
    harness: HarnessKind,
    job: &JobRef,
    now_unix: u64,
) -> io::Result<BTreeSet<String>> {
    let store_error = |error: StoreError| io::Error::other(error.to_string());
    if let Some(existing) = thala_store::facts::load_egress_resolutions(connection, Some(job))
        .map_err(store_error)?
        .into_iter()
        .next()
    {
        return Ok(existing.ips);
    }
    let hosts: BTreeSet<String> = config
        .egress_allowlist
        .get(&harness)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .collect();
    let mut ips = BTreeSet::new();
    let mut unresolved = Vec::new();
    for host in &hosts {
        let found: Vec<String> = match (host.as_str(), 443_u16).to_socket_addrs() {
            Ok(addresses) => addresses.map(|address| address.ip().to_string()).collect(),
            Err(_) => Vec::new(),
        };
        if found.is_empty() {
            unresolved.push(host.clone());
        }
        ips.extend(found);
    }
    let record = EgressResolutionRecord {
        job: job.clone(),
        harness,
        hosts,
        ips,
        unresolved,
        recorded_unix: now_unix,
        recorded_seq: Seq(0),
    };
    let written =
        thala_store::write::record_egress_resolution(connection, &record).map_err(store_error)?;
    Ok(written.ips)
}

/// 讀取 host 端 egress 紀錄目錄（容器內唯讀掛載，`$THALA_HOST_ROOT/audit/egress`）下所有 `*.jsonl`，
/// 依檔名排序後逐行解析。目錄不存在 → 空集合（判定端得 `NoHostEvidence`）；任一行解析失敗 → `Err`，
/// 呼叫端必須把它當成沒有 host 紀錄（fail-closed），不得略過該行後判 Clean。
pub fn load_host_events(dir: &Path) -> io::Result<Vec<EgressHostEventRecord>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "jsonl")
        })
        .collect();
    files.sort();
    let mut events = Vec::new();
    for file in files {
        let text = fs::read_to_string(&file)?;
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            let event: EgressHostEventRecord = serde_json::from_str(line).map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("host egress 紀錄解析失敗（{}）：{error}", file.display()),
                )
            })?;
            events.push(event);
        }
    }
    Ok(events)
}

/// 逐 job 的外連判定：載入全部樣本，只保留「能歸到此 job」的 host 事件，交給 domain 的 [`egress_verdict`]。
///
/// 歸屬規則（§9.3(2)，寧誤報）：以協定、本地與遠端 IP:port、事件前後一個取樣週期內的樣本
/// 唯一歸因到 job；缺少 local_addr、歧義或無匹配樣本（例如短連線）者保留給所有 active job。
/// daemon 的 launch DNS 以全部 `egress_resolutions` 的主機名與解析時間（±5 秒）排除，不歸到任何 job。
/// 無 host 事件時判 `NoHostEvidence`、無此 job 樣本時判 `NoSamples`，兩者都不得當 `Clean`。
/// 資料庫讀取失敗回傳 `Err`，不轉成判定結果。
#[allow(clippy::too_many_arguments)]
pub fn job_egress_verdict(
    connection: &Connection,
    job: &JobRef,
    window: (u64, u64),
    host_events: &[EgressHostEventRecord],
    allowlist_hosts: &BTreeSet<String>,
    resolved_ips: &BTreeSet<String>,
    proxy_events: &[JudgmentProxyEventRecord],
    provider_hosts: &BTreeSet<String>,
) -> Result<EgressVerdict, StoreError> {
    let samples = thala_store::facts::load_egress_samples(connection)?;
    let resolutions = thala_store::facts::load_egress_resolutions(connection, None)?;
    let joined = join_connection_names(host_events);
    let attributable: Vec<EgressHostEventRecord> = joined
        .iter()
        .filter(|event| !daemon_dns_event(event, &resolutions))
        .filter(|event| host_event_belongs_to(job, window, event, &samples))
        .cloned()
        .collect();
    Ok(egress_verdict(
        job,
        window,
        &samples,
        &attributable,
        allowlist_hosts,
        resolved_ips,
        proxy_events,
        provider_hosts,
    ))
}

/// local gate job 沒有 harness 白名單（WP8 rv5 #3 裁決）：launch 以空 hosts／ips 的解析紀錄表示「白名單為空」。
/// 時窗內有歸因到該 job 的 host 外連 → `Violation`；沒有 → `Clean`。缺解析紀錄由呼叫端判 `NoHostEvidence`。
pub fn gate_egress_verdict(
    connection: &Connection,
    job: &JobRef,
    window: (u64, u64),
    host_events: &[EgressHostEventRecord],
) -> Result<EgressVerdict, StoreError> {
    let samples = thala_store::facts::load_egress_samples(connection)?;
    let resolutions = thala_store::facts::load_egress_resolutions(connection, None)?;
    let joined = join_connection_names(host_events);
    let mut remote_addrs = Vec::new();
    let mut hosts = Vec::new();
    for event in joined
        .iter()
        .filter(|event| !daemon_dns_event(event, &resolutions))
        .filter(|event| host_event_belongs_to(job, window, event, &samples))
    {
        if !remote_addrs.contains(&event.remote_addr) {
            remote_addrs.push(event.remote_addr.clone());
        }
        if let Some(host) = event.sni.as_ref().or(event.dns_qname.as_ref()) {
            if !hosts.contains(host) {
                hosts.push(host.clone());
            }
        }
    }
    Ok(if remote_addrs.is_empty() {
        EgressVerdict::Clean
    } else {
        EgressVerdict::Violation {
            job: Some(job.clone()),
            remote_addrs,
            hosts,
        }
    })
}

/// 容器層（daemon 主體）外連判定：載入全部樣本，交給 domain 的 [`domain_container_egress_verdict`]。
#[allow(clippy::too_many_arguments)]
pub fn container_egress_verdict(
    connection: &Connection,
    window: (u64, u64),
    host_events: &[EgressHostEventRecord],
    proxy_events: &[JudgmentProxyEventRecord],
    provider_hosts: &BTreeSet<String>,
    daemon_hosts: &BTreeSet<String>,
    judgment_uid: u32,
    job_windows: &[(JobRef, u64, u64)],
) -> Result<Vec<EgressVerdict>, StoreError> {
    let samples = thala_store::facts::load_egress_samples(connection)?;
    let resolutions = thala_store::facts::load_egress_resolutions(connection, None)?;
    let joined = join_connection_names(host_events);
    let has_daemon_dns = joined.iter().any(|event| {
        (window.0..=window.1).contains(&event.observed_unix_ms)
            && daemon_dns_event(event, &resolutions)
    });
    let events: Vec<_> = joined
        .into_iter()
        .filter(|event| !daemon_dns_event(event, &resolutions))
        .collect();
    let mut verdicts = domain_container_egress_verdict(
        window,
        &events,
        &samples,
        proxy_events,
        provider_hosts,
        daemon_hosts,
        judgment_uid,
        job_windows,
    );
    // 只有 daemon DNS 時仍有容器證據；job 端則仍須有自己的 host 證據。
    if has_daemon_dns {
        verdicts.retain(|verdict| *verdict != EgressVerdict::NoHostEvidence);
    }
    Ok(verdicts)
}

/// 審查 #15：root daemon 為任何 harness 解析白名單所發的 DNS，不屬並行 job。
/// 只比對 DNS 名與 ±5 秒時窗，不因此豁免同主機的 TLS 外連（SNI 仍優先判定）。
fn daemon_dns_event(event: &EgressHostEventRecord, resolutions: &[EgressResolutionRecord]) -> bool {
    event.sni.is_none()
        && event.dns_qname.as_ref().is_some_and(|qname| {
            resolutions.iter().any(|resolution| {
                resolution.hosts.contains(qname)
                    && resolution
                        .recorded_unix
                        .checked_mul(1000)
                        .is_some_and(|at| event.observed_unix_ms.abs_diff(at) <= 5_000)
            })
        })
}

/// §9.3 第 6、7 點：以 `/proc/net` 列直接對 judgment UID 與代理 UID 進行外連歸因與違規判定。
/// - uid 等於 `judgment_uid`（23013）且 remote 非 loopback／unconnected → [`EgressVerdict::JudgmentProxyBypass`]
/// - uid 等於 `judgment_uid` 連 loopback → 無 verdict
/// - uid 等於 `proxy_uid`（23014）且 remote 等於某放行事件之 `upstream_remote_addr` → 無 verdict（歸代理）
/// - uid 等於 `proxy_uid` 且對不到任何放行事件 → [`EgressVerdict::Violation`]（job 為 None，UnexpectedEgress）
#[allow(dead_code)]
pub(crate) fn classify_judgment_rows(
    rows: &[ProcNetRow],
    proxy_events: &[JudgmentProxyEventRecord],
    judgment_uid: u32,
    proxy_uid: u32,
) -> Vec<EgressVerdict> {
    let allowed_upstreams: BTreeSet<&str> = proxy_events
        .iter()
        .filter(|proxy| proxy.refusal.is_none())
        .filter_map(|proxy| proxy.upstream_remote_addr.as_deref())
        .collect();

    let mut bypass_addrs = Vec::new();
    let mut violation_addrs = Vec::new();

    for row in rows {
        if is_loopback_or_unconnected(&row.remote) {
            continue;
        }
        match row.uid {
            Some(uid) if uid == judgment_uid => {
                push_unique(&mut bypass_addrs, &row.remote);
            }
            Some(uid) if uid == proxy_uid && !allowed_upstreams.contains(row.remote.as_str()) => {
                push_unique(&mut violation_addrs, &row.remote);
            }
            _ => {}
        }
    }

    let mut verdicts = Vec::new();
    if !bypass_addrs.is_empty() {
        verdicts.push(EgressVerdict::JudgmentProxyBypass {
            local_addrs: bypass_addrs,
            hosts: Vec::new(),
        });
    }
    if !violation_addrs.is_empty() {
        verdicts.push(EgressVerdict::Violation {
            job: None,
            remote_addrs: violation_addrs,
            hosts: Vec::new(),
        });
    }
    verdicts
}

/// 名稱證據可關聯到無名列的時間上限（毫秒）：ClientHello 通常緊接 conntrack NEW，TCP 重傳時可晚數秒。
const CONNECTION_NAME_LEAD_MS: u64 = 60_000;

/// 名稱證據（SNI，DNS 查詢名）的一組值。
type NameEvidence = (Option<String>, Option<String>);

fn named_event(event: &EgressHostEventRecord) -> bool {
    event.sni.is_some() || event.dns_qname.is_some()
}

/// finding #4：同一條連線的 conntrack 列（NEW／DESTROY，無名）與 tshark 列（ClientHello／DNS，有名）分開記錄。
/// 無名列若與同五元組（協定、容器端位址、遠端位址）的名稱證據關聯，改以該名稱取代；關聯規則：
/// - 名稱證據不晚於無名列 [`CONNECTION_NAME_LEAD_MS`] 出現（DESTROY 可在名稱之後很久才出現，故不限過去）；
/// - 同五元組出現多個不同名稱時逐一保留，判定時每個名稱都必須放行（寧誤報）。
///
/// 沒有任何可關聯名稱者保留原列，仍依 IP 白名單判定，不因此被遮蔽。名稱列本身原樣保留。
fn join_connection_names(events: &[EgressHostEventRecord]) -> Vec<EgressHostEventRecord> {
    type Key = (String, String, String);
    let key = |event: &EgressHostEventRecord| -> Key {
        (
            event.proto.clone(),
            event.container_addr.clone(),
            event.remote_addr.clone(),
        )
    };
    let mut names: BTreeMap<Key, Vec<(u64, NameEvidence)>> = BTreeMap::new();
    for event in events.iter().filter(|event| named_event(event)) {
        names.entry(key(event)).or_default().push((
            event.observed_unix_ms,
            (event.sni.clone(), event.dns_qname.clone()),
        ));
    }
    let mut joined = Vec::with_capacity(events.len());
    for event in events {
        if named_event(event) {
            joined.push(event.clone());
            continue;
        }
        let limit = event
            .observed_unix_ms
            .saturating_add(CONNECTION_NAME_LEAD_MS);
        let candidates: BTreeSet<NameEvidence> = names
            .get(&key(event))
            .into_iter()
            .flatten()
            .filter(|(at, _)| *at <= limit)
            .map(|(_, evidence)| evidence.clone())
            .collect();
        if candidates.is_empty() {
            joined.push(event.clone());
            continue;
        }
        for (sni, dns_qname) in candidates {
            joined.push(EgressHostEventRecord {
                sni,
                dns_qname,
                ..event.clone()
            });
        }
    }
    joined
}

fn host_event_belongs_to(
    job: &JobRef,
    window: (u64, u64),
    event: &EgressHostEventRecord,
    samples: &[EgressSampleRecord],
) -> bool {
    if !(window.0..=window.1).contains(&event.observed_unix_ms) {
        return false;
    }
    let mut owner = None;
    for sample in samples.iter().filter(|sample| {
        sample.remote_addr == event.remote_addr
            && matches!(
                (sample.proto.as_str(), event.proto.as_str()),
                ("tcp" | "tcp6", "tcp") | ("udp" | "udp6", "udp")
            )
            && (window.0..=window.1).contains(&sample.observed_unix_ms)
            // §9.3(3) 每 2 秒取樣：整個 job 時窗中重用同一五元組不足以證明事件 owner。
            && sample.observed_unix_ms.abs_diff(event.observed_unix_ms) <= 2_000
            && sample
                .local_addr
                .as_ref()
                .map_or(true, |local| local == &event.container_addr)
    }) {
        let (Some(_), Some(sample_owner)) = (&sample.local_addr, &sample.job) else {
            // 舊樣本缺來源位址、或 uid 0 等無 owner 的樣本，皆無法排除其他 job。
            return true;
        };
        if owner.is_some_and(|previous| previous != sample_owner) {
            return true;
        }
        owner = Some(sample_owner);
    }
    owner.map_or(true, |owner| owner == job)
}

fn state_name(code: &str) -> String {
    let name = match code.to_ascii_uppercase().as_str() {
        "01" => "ESTABLISHED",
        "02" => "SYN_SENT",
        "03" => "SYN_RECV",
        "04" => "FIN_WAIT1",
        "05" => "FIN_WAIT2",
        "06" => "TIME_WAIT",
        "07" => "CLOSE",
        "08" => "CLOSE_WAIT",
        "09" => "LAST_ACK",
        "0A" => "LISTEN",
        "0B" => "CLOSING",
        "0C" => "NEW_SYN_RECV",
        _ => return code.to_owned(),
    };
    name.to_owned()
}

/// `HEX:HEX` → `ip:port` 或 `[v6]:port`；無法解碼時回傳原字串。
fn decode_addr(token: &str) -> String {
    let Some((ip_hex, port_hex)) = token.rsplit_once(':') else {
        return token.to_owned();
    };
    let Ok(port) = u16::from_str_radix(port_hex, 16) else {
        return token.to_owned();
    };
    match ip_hex.len() {
        8 => decode_v4(ip_hex).map(|ip| format!("{ip}:{port}")),
        32 => decode_v6(ip_hex).map(|ip| format!("[{ip}]:{port}")),
        _ => None,
    }
    .unwrap_or_else(|| token.to_owned())
}

/// `/proc/net` 的每個 32 位元字以小端列印：列印字串是網路位元組的逆序。
fn decode_v4(hex: &str) -> Option<Ipv4Addr> {
    let mut bytes = hex_bytes(hex)?;
    if bytes.len() != 4 {
        return None;
    }
    bytes.reverse();
    Some(Ipv4Addr::new(bytes[0], bytes[1], bytes[2], bytes[3]))
}

fn decode_v6(hex: &str) -> Option<Ipv6Addr> {
    let raw = hex_bytes(hex)?;
    if raw.len() != 16 {
        return None;
    }
    let mut out = [0u8; 16];
    for (chunk, dst) in raw.chunks(4).zip(out.chunks_mut(4)) {
        dst[0] = chunk[3];
        dst[1] = chunk[2];
        dst[2] = chunk[1];
        dst[3] = chunk[0];
    }
    Some(Ipv6Addr::from(out))
}

fn hex_bytes(hex: &str) -> Option<Vec<u8>> {
    (0..hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(hex.get(index..index + 2)?, 16).ok())
        .collect()
}

#[allow(dead_code)]
fn push_unique(collection: &mut Vec<String>, item: &str) {
    if !collection.iter().any(|existing| existing == item) {
        collection.push(item.to_owned());
    }
}

#[allow(dead_code)]
fn is_loopback_or_unconnected(addr: &str) -> bool {
    let host = if let Some(rest) = addr.strip_prefix('[') {
        rest.split(']').next().unwrap_or(rest)
    } else {
        match addr.rsplit_once(':') {
            Some((ip, _)) if !ip.contains(':') => ip,
            _ => addr,
        }
    };
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(v4)) => v4.is_loopback() || v4.is_unspecified(),
        Ok(std::net::IpAddr::V6(v6)) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                v4.is_loopback() || v4.is_unspecified()
            } else {
                v6.is_loopback() || v6.is_unspecified()
            }
        }
        Err(_) => false,
    }
}

/// §9.6 第 4 點：daemon 取樣器週期性執行的試跑包絡自動觀測與暫停。
/// 跨包掛點：由 WP4 交付實作，由 WP8（或 daemon 排程）在主迴圈每 tick 呼叫。
pub fn observe_envelope_tick(
    conn: &Connection,
    config: &DaemonConfig,
    now_unix: u64,
) -> Result<Vec<EnvelopeUsageView>, StoreError> {
    crate::cli_m5::trial_envelope::daemon_envelope_tick(conn, config, now_unix)
}

#[cfg(test)]
mod tests {
    use super::*;
    use thala_domain::ids::Seq;
    use thala_domain::judgment_provider::JudgmentProxyRefusalReason;

    #[cfg(unix)]
    fn decode_live_conntrack(input: &str) -> Vec<EgressHostEventRecord> {
        use std::io::Write;
        use std::process::{Command, Stdio};

        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../scripts/container/thala-ctl.d/egress-capture.sh");
        let mut child = Command::new("bash")
            .args([
                "-c",
                "source \"$1\"; thala_ctl_egress_capture_decode unit conntrack 172.17.0.2",
                "test",
            ])
            .arg(script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("bash decoder");
        child
            .stdin
            .take()
            .expect("decoder stdin")
            .write_all(input.as_bytes())
            .expect("write conntrack fixture");
        let output = child.wait_with_output().expect("decoder output");
        assert!(
            output.status.success(),
            "decoder failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .expect("decoder UTF-8")
            .lines()
            .map(|line| serde_json::from_str(line).expect("host event JSON"))
            .collect()
    }

    fn sample_row(uid: Option<u32>, remote: &str) -> ProcNetRow {
        ProcNetRow {
            proto: "tcp".into(),
            state: "ESTABLISHED".into(),
            uid,
            local: "172.17.0.2:40000".into(),
            remote: remote.into(),
        }
    }

    fn sample_proxy_event(
        id: &str,
        upstream: Option<&str>,
        refusal: Option<JudgmentProxyRefusalReason>,
    ) -> JudgmentProxyEventRecord {
        JudgmentProxyEventRecord {
            event_id: id.into(),
            peer_addr: "127.0.0.1:41000".into(),
            peer_uid: Some(23_013),
            target: Some("api.typesafe.ai:443".into()),
            refusal,
            upstream_local_addr: Some("172.17.0.2:45000".into()),
            upstream_remote_addr: upstream.map(str::to_owned),
            opened_unix_ms: 1_000,
            closed_unix_ms: 2_000,
            bytes_up: 10,
            bytes_down: 20,
            recorded_seq: Seq(1),
        }
    }

    #[cfg(unix)]
    #[test]
    fn live_conntrack_destroy_after_job_terminal_does_not_become_container_egress() {
        let events = decode_live_conntrack(concat!(
            "[1.000000] [NEW] tcp 6 120 SYN_SENT src=172.17.0.2 dst=203.0.113.10 sport=45001 dport=443\n",
            "[121.000000] [DESTROY] tcp 6 src=172.17.0.2 dst=203.0.113.10 sport=45001 dport=443\n",
        ));
        let mut host_events = events;
        host_events.push(EgressHostEventRecord {
            observed_unix_ms: 1_005,
            container_addr: "172.17.0.2:45001".into(),
            remote_addr: "203.0.113.10:443".into(),
            proto: "tcp".into(),
            sni: Some("api.anthropic.com".into()),
            dns_qname: None,
            session: "unit".into(),
        });
        let connection = thala_store::connection::open_in_memory().expect("in-memory store");
        let job = JobRef {
            job: thala_domain::ids::JobId::from("late-destroy"),
            attempt: 1,
        };
        let verdicts = container_egress_verdict(
            &connection,
            (0, 121_000),
            &host_events,
            &[],
            &BTreeSet::new(),
            &BTreeSet::new(),
            23_013,
            &[(job, 1_000, 2_000)],
        )
        .expect("container egress verdict");
        assert!(
            verdicts.is_empty(),
            "the NEW event belongs to the job window; its late DESTROY must not become container egress: {verdicts:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn live_conntrack_destroy_after_proxy_close_does_not_become_proxy_bypass() {
        let mut events = decode_live_conntrack(concat!(
            "[1.500000] [NEW] tcp 6 120 SYN_SENT src=172.17.0.2 dst=203.0.113.9 sport=45000 dport=443\n",
            "[121.500000] [DESTROY] tcp 6 src=172.17.0.2 dst=203.0.113.9 sport=45000 dport=443\n",
        ));
        events.push(EgressHostEventRecord {
            observed_unix_ms: 1_505,
            container_addr: "172.17.0.2:45000".into(),
            remote_addr: "203.0.113.9:443".into(),
            proto: "tcp".into(),
            sni: Some("api.typesafe.ai".into()),
            dns_qname: None,
            session: "unit".into(),
        });
        let connection = thala_store::connection::open_in_memory().expect("in-memory store");
        let proxies = [sample_proxy_event("proxy", Some("203.0.113.9:443"), None)];
        let verdicts = container_egress_verdict(
            &connection,
            (0, 121_500),
            &events,
            &proxies,
            &BTreeSet::from(["api.typesafe.ai".into()]),
            &BTreeSet::new(),
            23_013,
            &[],
        )
        .expect("container egress verdict");
        assert!(
            verdicts.is_empty(),
            "the flow began during the proxy call; its late DESTROY must not become bypass: {verdicts:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn live_conntrack_destroy_without_observed_new_is_retained() {
        let events = decode_live_conntrack(
            "[121.000000] [DESTROY] tcp 6 src=172.17.0.2 dst=203.0.113.10 sport=45001 dport=443\n",
        );
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].observed_unix_ms, 121_000);
        assert_eq!(events[0].container_addr, "172.17.0.2:45001");
    }

    #[test]
    fn test_classify_judgment_rows_loopback_and_proxy_attribution() {
        let judgment_uid = 23_013;
        let proxy_uid = 23_014;

        let allowed_proxy = sample_proxy_event("jpx-1", Some("203.0.113.9:443"), None);
        let proxy_events = [allowed_proxy];

        // 1. 正例：judgment UID 只連 loopback 與 0.0.0.0:0，proxy UID 連合法 upstream
        let fine_rows = [
            sample_row(Some(judgment_uid), "127.0.0.1:39443"),
            sample_row(Some(judgment_uid), "[::1]:39443"),
            sample_row(Some(judgment_uid), "[::ffff:127.0.0.1]:39443"),
            sample_row(Some(judgment_uid), "0.0.0.0:0"),
            sample_row(Some(proxy_uid), "203.0.113.9:443"),
            sample_row(Some(proxy_uid), "127.0.0.1:50000"),
            sample_row(Some(9999), "198.51.100.1:443"),
        ];
        let verdicts = classify_judgment_rows(&fine_rows, &proxy_events, judgment_uid, proxy_uid);
        assert!(
            verdicts.is_empty(),
            "正常流量無任何違規，但得到: {verdicts:?}"
        );

        // 2. 反例：judgment UID 繞過代理直連外部
        let bypass_rows = [
            sample_row(Some(judgment_uid), "203.0.113.9:443"),
            sample_row(Some(judgment_uid), "[2001:db8::1]:443"),
        ];
        let verdicts = classify_judgment_rows(&bypass_rows, &proxy_events, judgment_uid, proxy_uid);
        assert_eq!(
            verdicts,
            vec![EgressVerdict::JudgmentProxyBypass {
                local_addrs: vec!["203.0.113.9:443".into(), "[2001:db8::1]:443".into()],
                hosts: Vec::new(),
            }]
        );

        // 3. 反例：proxy UID 連向未放行的位址
        let stray_rows = [sample_row(Some(proxy_uid), "192.0.2.1:443")];
        let verdicts = classify_judgment_rows(&stray_rows, &proxy_events, judgment_uid, proxy_uid);
        assert_eq!(
            verdicts,
            vec![EgressVerdict::Violation {
                job: None,
                remote_addrs: vec!["192.0.2.1:443".into()],
                hosts: Vec::new(),
            }]
        );

        // 4. 反例：拒絕的代理事件不算放行 upstream
        let refused_proxy = sample_proxy_event(
            "jpx-2",
            Some("192.0.2.1:443"),
            Some(JudgmentProxyRefusalReason::HostNotAllowed),
        );
        let proxy_events_refused = [refused_proxy];
        let verdicts =
            classify_judgment_rows(&stray_rows, &proxy_events_refused, judgment_uid, proxy_uid);
        assert_eq!(
            verdicts,
            vec![EgressVerdict::Violation {
                job: None,
                remote_addrs: vec!["192.0.2.1:443".into()],
                hosts: Vec::new(),
            }]
        );
    }
}
