//! 容器模式的啟動檢查與 docker API 週期探測（規格 §5.2 第 2 步、D-12）。
//!
//! M5 出關整合修正包 P8a（owner R83）：探針每次對 TCP 目標發出連線、每次解析 `host.docker.internal`，都留一筆
//! `egress_samples`（`socket_state` 為 `thala_domain::trial::DOCKER_PROBE_TCP_STATE`／`DOCKER_PROBE_DNS_STATE`），
//! 作為外連判定豁免探針流量的正面證據。定期探針（編排者裁決 (a)）由探針執行緒以自己的 store 連線，在送出
//! SYN、啟動 getent 之前同步寫入，寫不進去就不送；只有 preflight（store 尚未開啟）的樣本先暫存，由第一輪
//! [`probe_tick`] 以 daemon 主連線補寫。

use crate::config::{DaemonConfig, DeploymentKind};
use rusqlite::Connection;
use std::io;
use std::sync::{Mutex, OnceLock};
use thala_domain::trial::EgressSampleRecord;

#[cfg(all(test, not(target_os = "linux")))]
use std::net::TcpStream;
#[cfg(any(target_os = "linux", test))]
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
#[cfg(any(target_os = "linux", test))]
use std::time::Duration;
#[cfg(target_os = "linux")]
use std::time::Instant;

#[cfg(target_os = "linux")]
#[path = "platform/unix_probe_socket.rs"]
mod probe_socket;

#[cfg(target_os = "linux")]
#[path = "platform/unix_socket_connect.rs"]
mod unix_socket_connect;

/// 受管部署沿用 release 的唯一判定。
#[cfg(target_os = "linux")]
pub(crate) fn is_managed(config: &DaemonConfig) -> bool {
    config.seeds_builtin_release()
}

#[cfg(target_os = "linux")]
mod managed_probe {
    use super::*;
    use std::net::{Ipv6Addr, SocketAddr};
    use std::path::{Path, PathBuf};

    pub(super) struct Targets {
        pub unix: Vec<PathBuf>,
        pub tcp: Vec<SocketAddr>,
    }

    // 測試覆寫格式：{"unix":["/path/socket"],"tcp":["127.0.0.1:12345"]}。
    #[cfg(feature = "test-support")]
    pub(super) fn targets_with_override(root: &Path, value: Option<&str>) -> io::Result<Targets> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct TestTargets {
            unix: Vec<PathBuf>,
            tcp: Vec<SocketAddr>,
        }
        match value {
            Some(value) => {
                let targets: TestTargets = serde_json::from_str(value).map_err(|error| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("Docker API probe targets: {error}"),
                    )
                })?;
                Ok(Targets {
                    unix: targets.unix,
                    tcp: targets.tcp,
                })
            }
            None => production_targets(root),
        }
    }

    pub(super) fn production_targets(root: &Path) -> io::Result<Targets> {
        let mut unix = vec![
            PathBuf::from("/var/run/docker.sock"),
            PathBuf::from("/run/docker.sock"),
        ];
        match std::fs::read_dir(root) {
            Ok(entries) => {
                for entry in entries {
                    let entry = entry?;
                    if entry.file_type()?.is_dir() {
                        unix.push(entry.path().join("docker.sock"));
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let tcp = [
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
        ]
        .into_iter()
        .flat_map(|ip| {
            thala_domain::trial::DOCKER_API_PORTS
                .into_iter()
                .map(move |port| SocketAddr::new(ip, port))
        })
        .collect();
        Ok(Targets { unix, tcp })
    }

    pub(super) fn probe(
        targets: &Targets,
        deadline: Instant,
        record: &mut ProbeRecorder<'_>,
    ) -> io::Result<bool> {
        probe_with_unix(targets, deadline, record, &mut unix_socket_connect::connect)
    }

    pub(super) fn probe_with_unix(
        targets: &Targets,
        deadline: Instant,
        record: &mut ProbeRecorder<'_>,
        connect: &mut dyn FnMut(&Path, Instant) -> io::Result<bool>,
    ) -> io::Result<bool> {
        for path in &targets.unix {
            if connect(path, deadline)? {
                return Ok(true);
            }
        }
        for addr in &targets.tcp {
            if tcp_targets_reachable_on(&[addr.ip()], &[addr.port()], deadline, record)? {
                return Ok(true);
            }
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Docker API probe timed out",
            ));
        }
        Ok(false)
    }

    pub(super) fn startup_decision(
        root: bool,
        result: Option<io::Result<bool>>,
        ack: bool,
    ) -> io::Result<()> {
        if root {
            return Ok(());
        }
        match result.ok_or_else(|| io::Error::other("Docker API probe result missing"))?? {
            true if !ack => Err(io::Error::other("Docker API reachable")),
            _ => Ok(()),
        }
    }
}

static ACTIVE_CONFIG: OnceLock<DaemonConfig> = OnceLock::new();

#[cfg(all(target_os = "linux", feature = "test-support"))]
static MANAGED_PROBE_TARGETS: OnceLock<Option<std::ffi::OsString>> = OnceLock::new();

/// docker API 探針一輪的期限（毫秒）。外連判定以它界定探針 DNS 時窗的長度（R83）。
pub(crate) const DOCKER_PROBE_DEADLINE_MS: u64 = 3_000;

/// R83（sol 審查 F1）：探針 TCP 樣本時間（寫樣本之前取）到送出 SYN 的上限（毫秒）。樣本寫入較慢、超過這個
/// 上限時不送 SYN、本輪回錯；外連判定的 TCP 時窗因此只需涵蓋 `[樣本時間, 樣本時間 + 上限 + 容差]`。
pub(crate) const DOCKER_PROBE_SEND_LIMIT_MS: u64 = 1_000;

/// M5 出關整合修正包 P10a（sol 審查 B）：定期探針寫一筆樣本最多等多久（毫秒）。只試一個有界的
/// `BEGIN IMMEDIATE`（忙碌等待與重試合計不超過此值），不經一般寫入的 120／600 秒重試；逾時就不送封包。
#[cfg(target_os = "linux")]
const DOCKER_PROBE_WRITE_WAIT_MS: u64 = 300;

/// R83（sol 審查 F1）：探針 socket 在樣本時間之後仍握住本地埠的時間（毫秒），涵蓋外連判定的 TCP 時窗
/// （送出上限＋判定容差）再加一秒餘裕；期滿後由 [`probe_tick`] 或下一輪探測關閉。
#[cfg(target_os = "linux")]
const DOCKER_PROBE_HOLD_MS: u64 = DOCKER_PROBE_SEND_LIMIT_MS + 2_000;

/// R83：preflight 探針留下、尚未寫入 store 的樣本（[`probe_tick`] 取出寫入）。
static PROBE_EVIDENCE: Mutex<Vec<EgressSampleRecord>> = Mutex::new(Vec::new());

/// R83（sol 審查 F1）：連線已結束、仍握住本地埠的探針 socket 與其到期時間；到期前同一個來源 `IP:port`
/// 無法被其他 socket 使用，判定時窗內的同五元組事件因此只可能是探針本身。
#[cfg(target_os = "linux")]
static HELD_PROBE_SOCKETS: Mutex<Vec<(Instant, probe_socket::HeldProbe)>> = Mutex::new(Vec::new());

/// 留住探針 socket 到 `until`。
#[cfg(target_os = "linux")]
fn hold_probe_socket(held: probe_socket::HeldProbe, until: Instant) {
    HELD_PROBE_SOCKETS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push((until, held));
}

/// 關閉已到期的探針 socket（釋放本地埠）；回傳仍握著的數量。
#[cfg(target_os = "linux")]
fn release_expired_probe_sockets(now: Instant) -> usize {
    let mut held = HELD_PROBE_SOCKETS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    held.retain(|(until, _)| *until > now);
    held.len()
}

#[cfg(any(target_os = "linux", test))]
const CAPABILITY_CHOWN: u64 = 1 << 0;
#[cfg(any(target_os = "linux", test))]
const CAPABILITY_DAC_OVERRIDE: u64 = 1 << 1;
#[cfg(any(target_os = "linux", test))]
const CAPABILITY_FOWNER: u64 = 1 << 3;
#[cfg(any(target_os = "linux", test))]
const CAPABILITY_KILL: u64 = 1 << 5;
#[cfg(any(target_os = "linux", test))]
const CAPABILITY_SETGID: u64 = 1 << 6;
#[cfg(any(target_os = "linux", test))]
const CAPABILITY_SETUID: u64 = 1 << 7;
#[cfg(target_os = "linux")]
const PROBE_DEADLINE: Duration = Duration::from_millis(DOCKER_PROBE_DEADLINE_MS);
#[cfg(target_os = "linux")]
const DOCKER_PROBE_RESOLVER_TIMEOUT_SECS: u64 = 1;
#[cfg(target_os = "linux")]
const DOCKER_PROBE_RESOLVER_ATTEMPTS: u64 = 5;
// glibc 預設等待 5 秒超過探針期限；重試總時間須超過期限，避免 DNS 延遲被誤認為查無此名。
#[cfg(target_os = "linux")]
const _: () = assert!(
    DOCKER_PROBE_RESOLVER_ATTEMPTS * DOCKER_PROBE_RESOLVER_TIMEOUT_SECS * 1000
        > DOCKER_PROBE_DEADLINE_MS
);
#[cfg(target_os = "linux")]
const DOCKER_PROBE_PREFLIGHT_GRACE: Duration = Duration::from_millis(1_000);
#[cfg(target_os = "linux")]
const CONNECT_TIMEOUT: Duration = Duration::from_millis(250);

#[cfg(any(target_os = "linux", test))]
fn required_capability_mask() -> u64 {
    CAPABILITY_CHOWN
        | CAPABILITY_DAC_OVERRIDE
        | CAPABILITY_FOWNER
        | CAPABILITY_KILL
        | CAPABILITY_SETGID
        | CAPABILITY_SETUID
}

#[cfg(any(target_os = "linux", test))]
fn parse_cap_eff(status: &str) -> io::Result<u64> {
    let value = status
        .lines()
        .find_map(|line| line.strip_prefix("CapEff:"))
        .map(str::trim)
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "missing CapEff in proc status")
        })?;
    u64::from_str_radix(value, 16).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid CapEff: {error}"),
        )
    })
}

#[cfg(any(target_os = "linux", test))]
fn has_only_required_capabilities(cap_eff: u64) -> bool {
    cap_eff == required_capability_mask()
}

#[cfg(any(target_os = "linux", test))]
fn default_route_gateways(routes: &str) -> Vec<IpAddr> {
    routes
        .lines()
        .skip(1)
        .filter_map(|line| {
            let mut fields = line.split_ascii_whitespace();
            let _interface = fields.next()?;
            let destination = u32::from_str_radix(fields.next()?, 16).ok()?;
            let gateway = u32::from_str_radix(fields.next()?, 16).ok()?;
            let flags = u16::from_str_radix(fields.next()?, 16).ok()?;
            if destination != 0 || flags & 1 == 0 || gateway == 0 {
                return None;
            }
            Some(IpAddr::V4(Ipv4Addr::from(gateway.to_le_bytes())))
        })
        .collect()
}

/// 一次 TCP 探測是否連上。正式路徑改走 `tcp_targets_reachable_on`（同一套 bind＋connect，先寫樣本再送 SYN）；
/// 本函式只供既有單元測試驗證連線判定。
#[cfg(test)]
fn tcp_probe(address: SocketAddr, timeout: Duration) -> bool {
    #[cfg(target_os = "linux")]
    {
        probe_socket::connect_with_local(address, timeout).0
    }
    #[cfg(not(target_os = "linux"))]
    {
        TcpStream::connect_timeout(&address, timeout).is_ok()
    }
}

/// R83：探針 TCP 連線的樣本（job 為 None；`uid` 為 daemon 自身的有效 UID）。
#[cfg(target_os = "linux")]
fn docker_probe_tcp_sample(
    local: SocketAddr,
    remote: SocketAddr,
    uid: Option<u32>,
    observed_unix_ms: u64,
) -> EgressSampleRecord {
    EgressSampleRecord {
        job: None,
        proto: if remote.is_ipv6() { "tcp6" } else { "tcp" }.to_owned(),
        socket_state: thala_domain::trial::DOCKER_PROBE_TCP_STATE.to_owned(),
        observed_unix_ms,
        remote_addr: remote.to_string(),
        uid,
        local_addr: Some(local.to_string()),
    }
}

/// R83：探針解析 `host.docker.internal` 的時窗樣本。DNS 走另一個 socket、拿不到本地埠：`local_addr` 留空，
/// `remote_addr` 用固定字串；外連判定只對時窗 `[observed, observed + 探針期限]`（另加容差）。
#[cfg(target_os = "linux")]
fn docker_probe_dns_sample(uid: Option<u32>, observed_unix_ms: u64) -> EgressSampleRecord {
    EgressSampleRecord {
        job: None,
        proto: "udp".to_owned(),
        socket_state: thala_domain::trial::DOCKER_PROBE_DNS_STATE.to_owned(),
        observed_unix_ms,
        remote_addr: "host.docker.internal:53".to_owned(),
        uid,
        local_addr: None,
    }
}

/// daemon 自身的有效 UID（樣本的 `uid` 欄）。
#[cfg(target_os = "linux")]
fn daemon_uid() -> Option<u32> {
    Some(crate::platform::unix::current_uid_gid().0)
}

/// 目前時間（毫秒）；時鐘早於 epoch 時記 0（樣本照寫，判定端對不上即不豁免）。
#[cfg(target_os = "linux")]
fn unix_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// 把探針樣本放進待寫緩衝（鎖中毒時照樣取用內容，不丟證據）。
#[cfg(target_os = "linux")]
fn park_probe_evidence(buffer: &Mutex<Vec<EgressSampleRecord>>, samples: Vec<EgressSampleRecord>) {
    if samples.is_empty() {
        return;
    }
    let mut pending = buffer
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    pending.extend(samples);
}

/// 取出待寫的探針樣本並寫入 `egress_samples`（一次交易）；寫入失敗時放回緩衝，留待下一輪。
fn flush_probe_evidence(
    connection: &Connection,
    buffer: &Mutex<Vec<EgressSampleRecord>>,
) -> io::Result<usize> {
    let pending = std::mem::take(
        &mut *buffer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
    );
    if pending.is_empty() {
        return Ok(0);
    }
    match thala_store::write::record_egress_samples(connection, &pending) {
        Ok(written) => Ok(written),
        Err(error) => {
            let mut retained = buffer
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let newer = std::mem::replace(&mut *retained, pending);
            retained.extend(newer);
            Err(io::Error::other(format!(
                "Docker API probe evidence was not recorded: {error}"
            )))
        }
    }
}

#[cfg(target_os = "linux")]
fn managed_local_needs_probe(deployment: DeploymentKind, managed: bool, root: bool) -> bool {
    deployment == DeploymentKind::Local && managed && !root
}

#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq, Eq)]
enum ProbeIdentity {
    None,
    Daemon,
    Uid(u32, u32),
}

#[cfg(target_os = "linux")]
fn managed_probe_identity(config: &DaemonConfig, root: bool) -> io::Result<ProbeIdentity> {
    let managed = is_managed(config);
    if managed_local_needs_probe(config.deployment, managed, root) {
        return Ok(ProbeIdentity::Daemon);
    }
    if config.deployment != DeploymentKind::Local || !managed || !root {
        return Ok(ProbeIdentity::None);
    }
    let (uid, gid) = config
        .release_probe_uid
        .ok_or_else(|| io::Error::other("release_probe_uid required"))?;
    if uid == 0
        || gid == 0
        || config.core_uid.is_some_and(|c| c.0 == uid)
        || config.persona_uids.values().any(|c| c.0 == uid)
        || config.discovery_uid.is_some_and(|c| c.0 == uid)
        || config.forge_uid.is_some_and(|c| c.0 == uid)
        || config.uid_pools.values().flatten().any(|c| c.0 == uid)
    {
        return Err(io::Error::other(
            "release_probe_uid identity must be separate",
        ));
    }
    Ok(ProbeIdentity::Uid(uid, gid))
}

#[cfg(target_os = "linux")]
fn managed_uid_probe(
    targets: &managed_probe::Targets,
    deadline: Instant,
    record: &mut ProbeRecorder<'_>,
    identity: (u32, u32),
    run: impl FnOnce(u32, u32, Box<dyn FnOnce() -> io::Result<bool>>) -> io::Result<bool>,
) -> io::Result<bool> {
    if !targets.unix.is_empty() {
        // fork 的子程序只連 socket 並回傳結果；不可輸出、取鎖、存取狀態或 panic。
        let paths = targets.unix.clone();
        let operation = move || {
            for path in &paths {
                if unix_socket_connect::connect(path, deadline)? {
                    return Ok(true);
                }
            }
            Ok(false)
        };
        if run(identity.0, identity.1, Box::new(operation))? {
            return Ok(true);
        }
    }
    managed_probe::probe(
        &managed_probe::Targets {
            unix: vec![],
            tcp: targets.tcp.clone(),
        },
        deadline,
        record,
    )
}

#[cfg(target_os = "linux")]
fn managed_local_targets(
    #[cfg(feature = "test-support")] override_targets: Option<std::ffi::OsString>,
) -> io::Result<managed_probe::Targets> {
    const ROOTLESS_SOCKET_ROOT: &str = "/run/user";
    #[cfg(feature = "test-support")]
    let targets = {
        let value = override_targets
            .map(|value| {
                value.into_string().map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Docker API probe targets are not valid Unicode",
                    )
                })
            })
            .transpose()?;
        managed_probe::targets_with_override(
            std::path::Path::new(ROOTLESS_SOCKET_ROOT),
            value.as_deref(),
        )?
    };
    #[cfg(not(feature = "test-support"))]
    let targets = managed_probe::production_targets(std::path::Path::new(ROOTLESS_SOCKET_ROOT))?;
    Ok(targets)
}

#[cfg(target_os = "linux")]
fn managed_local_probe(
    #[cfg(feature = "test-support")] override_targets: Option<std::ffi::OsString>,
) -> io::Result<bool> {
    let targets = managed_local_targets(
        #[cfg(feature = "test-support")]
        override_targets,
    )?;
    let mut parked = Vec::new();
    let result = managed_probe::probe(&targets, Instant::now() + PROBE_DEADLINE, &mut |sample| {
        parked.push(sample.clone());
        Ok(())
    });
    park_probe_evidence(&PROBE_EVIDENCE, parked);
    result
}

/// Container startup steps 1–2 (M4 §5.2).
pub fn preflight(
    config: &DaemonConfig,
    runtime_instance_id_present: bool,
    #[cfg(all(target_os = "linux", feature = "test-support"))] override_targets: Option<
        std::ffi::OsString,
    >,
) -> io::Result<()> {
    let _ = ACTIVE_CONFIG.set(config.clone());
    if config.deployment != DeploymentKind::Container {
        #[cfg(target_os = "linux")]
        {
            let identity = managed_probe_identity(config, crate::platform::unix::is_root())
                .map_err(|error| {
                    io::Error::new(error.kind(), format!("Docker API probe failed: {error}"))
                })?;
            if identity != ProbeIdentity::None {
                #[cfg(feature = "test-support")]
                let _ = MANAGED_PROBE_TARGETS.set(override_targets.clone());
                let result = run_bounded_probe(
                    move || match identity {
                        ProbeIdentity::Daemon => managed_local_probe(
                            #[cfg(feature = "test-support")]
                            override_targets,
                        ),
                        ProbeIdentity::Uid(uid, gid) => {
                            let targets = managed_local_targets(
                                #[cfg(feature = "test-support")]
                                override_targets,
                            )?;
                            let mut parked = Vec::new();
                            let result = managed_uid_probe(
                                &targets,
                                Instant::now() + PROBE_DEADLINE,
                                &mut |sample| {
                                    parked.push(sample.clone());
                                    Ok(())
                                },
                                (uid, gid),
                                crate::platform::unix::run_as_uid,
                            );
                            park_probe_evidence(&PROBE_EVIDENCE, parked);
                            result
                        }
                        ProbeIdentity::None => unreachable!(),
                    },
                    PROBE_DEADLINE,
                )
                .map_err(|error| {
                    io::Error::new(error.kind(), format!("Docker API probe failed: {error}"))
                });
                return managed_probe::startup_decision(
                    false,
                    Some(result),
                    config.docker_api_reachable_ack,
                );
            }
        }
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        if let Err(error) = preflight_linux(config, runtime_instance_id_present) {
            let detail = error.to_string();
            eprintln!("container preflight failed: {detail}");
            return Err(error);
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = runtime_instance_id_present;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "container deployment is supported only on Linux",
        ))
    }
}

/// Periodic Docker API probe called from `schedule::tick`.
///
/// R83：每輪最後把暫存的探針樣本（preflight 那一輪，那時 store 尚未開啟）寫入 `egress_samples`；不論部署
/// 型態都執行，緩衝為空時不寫任何列，寫入失敗時樣本留在緩衝、下一輪再寫。定期探針的樣本不經緩衝，由探針
/// 執行緒在送出封包之前直接寫入。
pub fn probe_tick(connection: &Connection) -> io::Result<()> {
    if let Some(config) = ACTIVE_CONFIG
        .get()
        .filter(|config| config.deployment == DeploymentKind::Container)
    {
        #[cfg(target_os = "linux")]
        {
            if let Err(error) = probe_tick_linux(connection, config) {
                eprintln!("Docker API probe failed: {error}");
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = config;
        }
    }
    #[cfg(target_os = "linux")]
    if let Some(config) = ACTIVE_CONFIG
        .get()
        .filter(|config| config.deployment == DeploymentKind::Local && is_managed(config))
    {
        let identity = managed_probe_identity(config, crate::platform::unix::is_root());
        let result = (|| {
            let probe_state =
                PROBE_STATE.get_or_init(|| std::sync::Mutex::new(ProbeState::default()));
            let mut state = probe_state
                .lock()
                .map_err(|_| io::Error::other("Docker API probe state lock is poisoned"))?;
            let state_db = std::path::PathBuf::from(&config.paths.state_db);
            managed_local_tick(
                connection,
                config.docker_probe_secs,
                config.docker_api_reachable_ack,
                &mut state,
                move || {
                    let targets = managed_local_targets(
                        #[cfg(feature = "test-support")]
                        MANAGED_PROBE_TARGETS.get().cloned().flatten(),
                    )?;
                    match identity {
                        Ok(ProbeIdentity::Daemon) => managed_probe::probe(
                            &targets,
                            Instant::now() + PROBE_DEADLINE,
                            &mut store_recorder(&state_db),
                        ),
                        Ok(ProbeIdentity::Uid(uid, gid)) => managed_uid_probe(
                            &targets,
                            Instant::now() + PROBE_DEADLINE,
                            &mut store_recorder(&state_db),
                            (uid, gid),
                            crate::platform::unix::run_as_uid,
                        ),
                        Ok(ProbeIdentity::None) => Ok(false),
                        Err(error) => Err(error),
                    }
                },
            )
        })();
        if let Err(error) = result {
            eprintln!("Docker API probe failed: {error}");
        }
    }
    if let Err(error) = flush_probe_evidence(connection, &PROBE_EVIDENCE) {
        eprintln!("{error}");
    }
    #[cfg(target_os = "linux")]
    {
        release_expired_probe_sockets(Instant::now());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn preflight_linux(
    config: &crate::config::DaemonConfig,
    runtime_instance_id_present: bool,
) -> io::Result<()> {
    if std::path::Path::new(&config.paths.job_home_root)
        .components()
        .any(|component| component.as_os_str() == ".claude")
    {
        return Err(invalid_input(
            "container job_home_root contains forbidden .claude path component",
        ));
    }
    if config.paths.release_root.trim().is_empty()
        || config.paths.credential_source_dir.trim().is_empty()
    {
        return Err(invalid_input(
            "container configuration must set release_root and credential_source_dir",
        ));
    }
    std::fs::read("/proc/1/status")
        .map_err(|error| with_context(error, "/proc/1/status is not readable"))?;
    check_other_uid_proc_stat()?;
    for socket in ["/var/run/docker.sock", "/run/docker.sock"] {
        if path_exists(socket)? {
            return Err(invalid_input(format!(
                "Docker API socket must not exist in the container: {socket}"
            )));
        }
    }
    let status = std::fs::read_to_string("/proc/self/status")
        .map_err(|error| with_context(error, "/proc/self/status is not readable"))?;
    let cap_eff = parse_cap_eff(&status)?;
    if !has_only_required_capabilities(cap_eff) {
        return Err(invalid_input(format!(
            "container CapEff must equal the six required capabilities (expected {:#x}, got {cap_eff:#x})",
            required_capability_mask()
        )));
    }
    check_credential_uid_separation(&config.paths.credential_source_dir)?;
    check_read_only_rootfs()?;
    if !runtime_instance_id_present {
        return Err(invalid_input(
            "THALA_RUNTIME_INSTANCE_ID was not injected by thala-init",
        ));
    }
    // R83：preflight 時 store 尚未開啟，樣本先暫存，由第一輪 probe_tick 補寫。
    let docker_api_reachable =
        run_preflight_docker_probe(docker_api_reachable_parked, PROBE_DEADLINE)?;
    if docker_api_reachable && !config.docker_api_reachable_ack {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Docker API is reachable from this container; close host TCP 2375/2376 or set docker_api_reachable_ack=true",
        ));
    }
    Ok(())
}

/// R83：探針樣本的去處。每筆樣本在對應的封包送出之前交給它；回傳錯誤時不送該封包、本輪失敗。
#[cfg(target_os = "linux")]
type ProbeRecorder<'a> = dyn FnMut(&EgressSampleRecord) -> io::Result<()> + 'a;

/// preflight 的一輪探測：store 尚未開啟，樣本放進待寫緩衝，由第一輪 [`probe_tick`] 補寫。不論結果或錯誤，
/// 已記下的樣本都保留（逾時或錯誤時封包可能早已送出）。
#[cfg(target_os = "linux")]
fn docker_api_reachable_parked() -> io::Result<bool> {
    let mut parked = Vec::new();
    let result =
        docker_api_reachable_with_evidence(&mut |sample: &EgressSampleRecord| -> io::Result<()> {
            parked.push(sample.clone());
            Ok(())
        });
    park_probe_evidence(&PROBE_EVIDENCE, parked);
    result
}

/// 定期探針的一輪探測（編排者裁決，R83 (a)）：每筆樣本在送出 SYN、啟動 getent 之前，由探針執行緒以自己的
/// store 連線同步寫入；寫不進去就不送封包、本輪失敗。判定時探針樣本因此一定比 host 事件早存在。
#[cfg(target_os = "linux")]
fn docker_api_reachable_recorded(state_db: &std::path::Path) -> io::Result<bool> {
    let mut recorder = store_recorder(state_db);
    docker_api_reachable_with_evidence(&mut recorder)
}

/// 同步寫入 `egress_samples` 的探針樣本記錄器。每筆樣本各自開啟、寫入、關閉 store 連線（可寫、檢查 schema
/// 範圍），不在 connect／poll 或 getent 期間持有維護共享鎖；store 已請求維護（release 熱升級等）時不開連線、
/// 直接回錯，該輪因此不送封包。P10a（sol 審查 B）：寫入改用有界的
/// `record_egress_samples_within`（[`DOCKER_PROBE_WRITE_WAIT_MS`]），寫鎖被佔住時很快回錯，不會在維護共享鎖
/// 下等待一般寫入的 120／600 秒，擋住 restore／rollback。
#[cfg(target_os = "linux")]
fn store_recorder(
    state_db: &std::path::Path,
) -> impl FnMut(&EgressSampleRecord) -> io::Result<()> + '_ {
    move |sample: &EgressSampleRecord| -> io::Result<()> {
        let store_error =
            |error: thala_store::connection::StoreError| io::Error::other(error.to_string());
        if crate::release::maintenance_requested(state_db) {
            return Err(io::Error::other(
                "Docker API probe skipped: store maintenance is requested",
            ));
        }
        let writer = thala_store::connection::open_checked(
            state_db,
            &crate::cli::current_schema_range(),
            true,
        )
        .map_err(store_error)?;
        thala_store::write::record_egress_samples_within(
            &writer,
            std::slice::from_ref(sample),
            Duration::from_millis(DOCKER_PROBE_WRITE_WAIT_MS),
        )
        .map(|_| ())
        .map_err(store_error)
    }
}

#[cfg(target_os = "linux")]
fn docker_api_reachable_with_evidence(record: &mut ProbeRecorder<'_>) -> io::Result<bool> {
    let deadline = Instant::now() + PROBE_DEADLINE;
    for socket in ["/var/run/docker.sock", "/run/docker.sock"] {
        if path_exists(socket)? {
            return Ok(true);
        }
    }
    let routes = std::fs::read_to_string("/proc/net/route")
        .map_err(|error| with_context(error, "cannot read /proc/net/route"))?;
    let gateways = default_route_gateways(&routes);
    if tcp_targets_reachable(&gateways, deadline, record)? {
        return Ok(true);
    }
    let addresses = resolve_host_docker_internal(deadline, record)?;
    if tcp_targets_reachable(&addresses, deadline, record)? {
        return Ok(true);
    }
    Ok(false)
}

#[cfg(target_os = "linux")]
fn resolve_host_docker_internal(
    deadline: Instant,
    record: &mut ProbeRecorder<'_>,
) -> io::Result<Vec<IpAddr>> {
    resolve_host_docker_internal_with_command(
        deadline,
        record,
        &mut docker_probe_resolver_command(),
    )
}

#[cfg(target_os = "linux")]
fn docker_probe_resolver_command() -> std::process::Command {
    let mut command = std::process::Command::new("/usr/bin/getent");
    command.args(["ahosts", "host.docker.internal"]);
    command
}

#[cfg(target_os = "linux")]
fn resolve_host_docker_internal_with_command(
    deadline: Instant,
    record: &mut ProbeRecorder<'_>,
    command: &mut std::process::Command,
) -> io::Result<Vec<IpAddr>> {
    use std::io::Read;
    use std::process::Stdio;

    command.env(
        "RES_OPTIONS",
        format!(
            "timeout:{} attempts:{}",
            DOCKER_PROBE_RESOLVER_TIMEOUT_SECS, DOCKER_PROBE_RESOLVER_ATTEMPTS
        ),
    );
    if Instant::now() >= deadline {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "Docker API probe exceeded its deadline before DNS resolution",
        ));
    }
    // R83：啟動 getent 之前先記下時窗起點；getent 在本輪期限內結束或被終止（見 DOCKER_PROBE_DEADLINE_MS）。
    record(&docker_probe_dns_sample(daemon_uid(), unix_now_ms()))?;
    // sol 審查 F4：寫樣本可能耗時；用完本輪期限就不啟動 getent（查詢會落在樣本時窗之外），本輪視為失敗。
    if Instant::now() >= deadline {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "Docker API probe exceeded its deadline after recording DNS evidence",
        ));
    }
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("getent stdout was not piped"))?;
    let reader = std::thread::spawn(move || {
        let mut output = String::new();
        stdout.read_to_string(&mut output).map(|_| output)
    });
    let wait = crate::platform::child_exit_waiter(&child);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Docker API probe DNS resolution exceeded its deadline",
            ));
        }
        wait(Duration::from_millis(5));
    };
    let output = reader
        .join()
        .map_err(|_| io::Error::other("getent output reader panicked"))??;
    if !status.success() {
        return Ok(Vec::new());
    }
    let mut addresses = Vec::new();
    for address in output
        .lines()
        .filter_map(|line| line.split_ascii_whitespace().next())
        .filter_map(|value| value.parse::<IpAddr>().ok())
    {
        if !addresses.contains(&address) {
            addresses.push(address);
        }
    }
    Ok(addresses)
}

#[cfg(target_os = "linux")]
fn tcp_targets_reachable(
    targets: &[IpAddr],
    deadline: Instant,
    record: &mut ProbeRecorder<'_>,
) -> io::Result<bool> {
    tcp_targets_reachable_on(
        targets,
        &thala_domain::trial::DOCKER_API_PORTS,
        deadline,
        record,
    )
}

/// 依序對每個目標的每個埠發一次有期限的 TCP 連線，任一連上即回 true。R83：先 bind 取得本地 `IP:port`、
/// 把樣本交給 `record`，成功後才送出 SYN；`record` 失敗就不送、整輪回錯。路由選不出來源位址的目標送不出
/// 封包，直接略過。埠由呼叫端給，單元測試才不必碰真的 2375／2376。
#[cfg(target_os = "linux")]
fn tcp_targets_reachable_on(
    targets: &[IpAddr],
    ports: &[u16],
    deadline: Instant,
    record: &mut ProbeRecorder<'_>,
) -> io::Result<bool> {
    tcp_targets_reachable_with(
        targets,
        ports,
        deadline,
        record,
        probe_socket::PreparedProbe::bind_for,
    )
}

/// [`tcp_targets_reachable_on`] 的本體；`bind` 可由單元測試替換，以重現探測器自身的資源故障。
///
/// P10a：
/// - sol 審查 C：路由明確回報不可達（`BindFailure::NoRoute`）才略過該目標（送不出封包，算不可達）；
///   socket、臨時埠或明確埠競爭等探測器自身的故障讓整輪回錯（探測失敗），不計入不可達、不動閘門。
/// - sol 審查 A：樣本交給記錄器之後，不論記錄器回錯（可能已提交）、寫入超過送出上限或用完本輪期限，
///   只要不送 SYN，都把已 bind 的 socket 交給 [`hold_probe_socket`] 握到豁免時窗結束。
#[cfg(target_os = "linux")]
fn tcp_targets_reachable_with(
    targets: &[IpAddr],
    ports: &[u16],
    deadline: Instant,
    record: &mut ProbeRecorder<'_>,
    mut bind: impl FnMut(SocketAddr) -> Result<probe_socket::PreparedProbe, probe_socket::BindFailure>,
) -> io::Result<bool> {
    let timed_out = || {
        io::Error::new(
            io::ErrorKind::TimedOut,
            "Docker API probe exceeded its deadline during TCP checks",
        )
    };
    let uid = daemon_uid();
    let send_limit = Duration::from_millis(DOCKER_PROBE_SEND_LIMIT_MS);
    let hold = Duration::from_millis(DOCKER_PROBE_HOLD_MS);
    release_expired_probe_sockets(Instant::now());
    for target in targets {
        for port in ports {
            if deadline.saturating_duration_since(Instant::now()).is_zero() {
                return Err(timed_out());
            }
            let remote = SocketAddr::new(*target, *port);
            let prepared = match bind(remote) {
                Ok(prepared) => prepared,
                Err(probe_socket::BindFailure::NoRoute) => continue,
                Err(probe_socket::BindFailure::Resource(reason)) => {
                    return Err(io::Error::other(format!(
                        "Docker API probe could not prepare its socket: {reason}"
                    )));
                }
            };
            let sampled_at = Instant::now();
            let recorded = record(&docker_probe_tcp_sample(
                prepared.local(),
                remote,
                uid,
                unix_now_ms(),
            ));
            // 寫樣本可能耗時：超過送出上限或用完本輪期限就不送 SYN（sol 審查 F1、F4）。記錄器回錯時樣本也可能
            // 已提交：不送 SYN 的情形一律握住本地埠到時窗結束（P10a，sol 審查 A）。
            let remaining = deadline.saturating_duration_since(Instant::now());
            if let Err(error) = recorded {
                hold_probe_socket(prepared.into_held(), sampled_at + hold);
                return Err(error);
            }
            if remaining.is_zero() || sampled_at.elapsed() > send_limit {
                hold_probe_socket(prepared.into_held(), sampled_at + hold);
                return Err(timed_out());
            }
            let (connected, held) = prepared.connect(remote, remaining.min(CONNECT_TIMEOUT));
            // 連線結束後仍握住本地埠到時窗結束，同一個來源 IP:port 在時窗內不會被其他 socket 重用。
            hold_probe_socket(held, sampled_at + hold);
            if connected {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

#[cfg(target_os = "linux")]
fn run_preflight_docker_probe<F>(probe: F, deadline: Duration) -> io::Result<bool>
where
    F: FnOnce() -> io::Result<bool> + Send + 'static,
{
    run_bounded_probe(probe, deadline + DOCKER_PROBE_PREFLIGHT_GRACE)
}

#[cfg(target_os = "linux")]
fn run_bounded_probe<F>(probe: F, timeout: Duration) -> io::Result<bool>
where
    F: FnOnce() -> io::Result<bool> + Send + 'static,
{
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("thala-docker-probe-preflight".to_owned())
        .spawn(move || {
            let _ = sender.send(probe());
        })?;
    receiver
        .recv_timeout(timeout)
        .map_err(|error| match error {
            std::sync::mpsc::RecvTimeoutError::Timeout => io::Error::new(
                io::ErrorKind::TimedOut,
                "Docker API probe exceeded its deadline",
            ),
            std::sync::mpsc::RecvTimeoutError::Disconnected => {
                io::Error::other("Docker API probe worker stopped without a result")
            }
        })?
}

#[cfg(target_os = "linux")]
#[derive(Default)]
struct ProbeState {
    last_probe: Option<Instant>,
    unavailable_count: u8,
    reachable: Option<bool>,
    pending: Option<PendingProbe>,
    /// P10a（sol 審查 B、C）：最近一輪探測沒有結果的原因（寫樣本失敗、探測器自身故障、逾時仍未回來、
    /// 執行緒消失）。有值時 doctor 留一筆不帶 `error:` 的提示；`reachable` 與閘門維持前值。下一輪有結果時清除。
    last_failure: Option<String>,
    managed_pending_failure: Option<String>,
    managed_pending_gate: Option<bool>,
    managed_gate_open: bool,
    managed_write_failure: bool,
}

#[cfg(target_os = "linux")]
struct PendingProbe {
    started: Instant,
    receiver: std::sync::mpsc::Receiver<io::Result<bool>>,
    deadline_reported: bool,
}

#[cfg(target_os = "linux")]
static PROBE_STATE: OnceLock<std::sync::Mutex<ProbeState>> = OnceLock::new();

/// The current in-process Docker API doctor item for the daemon loop to merge into its list.
pub fn doctor_entry() -> Option<thala_domain::projection::DoctorEntry> {
    let config = ACTIVE_CONFIG.get()?;
    #[cfg(target_os = "linux")]
    {
        if let Ok(identity @ (ProbeIdentity::Daemon | ProbeIdentity::Uid(_, _))) =
            managed_probe_identity(config, crate::platform::unix::is_root())
        {
            let state = PROBE_STATE.get()?.lock().ok()?;
            if matches!(identity, ProbeIdentity::Daemon) && config.docker_api_reachable_ack {
                return managed_local_accepted_doctor(&state);
            }
            return managed_local_doctor(&state, config.docker_api_reachable_ack);
        }
    }
    if config.deployment != DeploymentKind::Container {
        return None;
    }
    #[cfg(target_os = "linux")]
    {
        let state = PROBE_STATE.get()?.lock().ok()?;
        docker_api_doctor_entry(state.reachable, config.docker_api_reachable_ack)
            .or_else(|| docker_api_probe_failure_entry(state.last_failure.as_deref()))
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

#[cfg(target_os = "linux")]
fn probe_tick_linux(
    connection: &Connection,
    config: &crate::config::DaemonConfig,
) -> io::Result<()> {
    let probe_state = PROBE_STATE.get_or_init(|| std::sync::Mutex::new(ProbeState::default()));
    let mut state = probe_state
        .lock()
        .map_err(|_| io::Error::other("Docker API probe state lock is poisoned"))?;
    // R83 (a)：定期探針的樣本由探針執行緒在送出封包之前同步寫入 store。
    let state_db = std::path::PathBuf::from(&config.paths.state_db);
    let gate_value = probe_tick_linux_with_state(
        config.docker_probe_secs,
        config.docker_api_reachable_ack,
        &mut state,
        move || docker_api_reachable_recorded(&state_db),
    )?;
    drop(state);
    if let Some(value) = gate_value {
        crate::gates::set_gate(connection, "DockerApiReachable", value)?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn probe_tick_linux_with_state<F>(
    docker_probe_secs: u64,
    docker_api_reachable_ack: bool,
    state: &mut ProbeState,
    probe: F,
) -> io::Result<Option<bool>>
where
    F: FnOnce() -> io::Result<bool> + Send + 'static,
{
    let now = Instant::now();
    let mut completed = None;
    if let Some(pending) = state.pending.as_mut() {
        match pending.receiver.try_recv() {
            Ok(result) => {
                completed = Some(result);
                state.pending = None;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                state.pending = None;
                state.last_failure = Some("probe worker exited without a result".to_owned());
                eprintln!("Docker API probe worker exited without a result");
            }
            Err(std::sync::mpsc::TryRecvError::Empty)
                if now.saturating_duration_since(pending.started) >= PROBE_DEADLINE
                    && !pending.deadline_reported =>
            {
                pending.deadline_reported = true;
                state.last_failure = Some("probe exceeded its deadline".to_owned());
                eprintln!("Docker API probe exceeded its deadline");
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }
    let mut gate_value = None;
    if let Some(result) = completed {
        match result {
            Ok(reachable) => {
                state.last_failure = None;
                let status_changed = state.reachable != Some(reachable);
                state.reachable = Some(reachable);
                if reachable {
                    state.unavailable_count = 0;
                } else {
                    state.unavailable_count = state.unavailable_count.saturating_add(1).min(2);
                }
                gate_value = if docker_api_reachable_ack {
                    Some(false)
                } else if reachable {
                    Some(true)
                } else if state.unavailable_count >= 2 {
                    Some(false)
                } else {
                    None
                };
                if docker_api_reachable_ack && reachable && status_changed {
                    eprintln!("Docker API is reachable and explicitly acknowledged");
                }
            }
            Err(error) => {
                eprintln!("Docker API probe failed: {error}");
                state.last_failure = Some(error.to_string());
            }
        }
    }
    if state.pending.is_none()
        && state.last_probe.map_or(true, |last| {
            now.saturating_duration_since(last) >= Duration::from_secs(docker_probe_secs)
        })
    {
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("thala-docker-probe".to_owned())
            .spawn(move || {
                let _ = sender.send(probe());
            })?;
        state.last_probe = Some(now);
        state.pending = Some(PendingProbe {
            started: now,
            receiver,
            deadline_reported: false,
        });
    }

    Ok(gate_value)
}

#[cfg(target_os = "linux")]
fn managed_local_tick<F>(
    connection: &Connection,
    seconds: u64,
    ack: bool,
    state: &mut ProbeState,
    probe: F,
) -> io::Result<()>
where
    F: FnOnce() -> io::Result<bool> + Send + 'static,
{
    fn write_failure(connection: &Connection, state: &mut ProbeState, ack: bool) -> io::Result<()> {
        let Some(reason) = state.managed_pending_failure.as_deref() else {
            return Ok(());
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_secs();
        let result = thala_store::write::set_dispatch_gate_with_refresh(
            connection,
            thala_domain::release::DispatchGateReason::DockerApiReachable,
            "daemon",
            "daemon gate update",
            !ack,
            thala_domain::release::RefreshKind::DockerApiProbe,
            now,
            Some(reason),
        );
        if let Err(error) = result {
            state.managed_write_failure = true;
            return Err(io::Error::other(error));
        }
        state.managed_gate_open = !ack;
        state.managed_write_failure = false;
        state.managed_pending_failure = None;
        Ok(())
    }
    write_failure(connection, state, ack)?;
    if let Some(value) = state.managed_pending_gate {
        if let Err(error) = crate::gates::set_gate(connection, "DockerApiReachable", value) {
            state.managed_write_failure = true;
            return Err(error);
        }
        state.managed_pending_gate = None;
        state.managed_write_failure = false;
        state.managed_gate_open = value;
    }
    let old_failure = state.last_failure.take();
    let old_count = state.unavailable_count;
    let result = probe_tick_linux_with_state(seconds, ack, state, probe);
    if state.last_failure.is_none()
        && state.unavailable_count == old_count
        && !matches!(result, Ok(Some(_)))
    {
        state.last_failure = old_failure;
    } else if let Some(reason) = state.last_failure.as_ref() {
        state.managed_pending_failure = Some(reason.clone());
    }
    let gate = result?;
    if let Some(value) = gate {
        state.managed_pending_gate = Some(value);
        if let Err(error) = crate::gates::set_gate(connection, "DockerApiReachable", value) {
            state.managed_write_failure = true;
            return Err(error);
        }
        state.managed_pending_gate = None;
        state.managed_write_failure = false;
        state.managed_gate_open = value;
    }
    write_failure(connection, state, ack)
}

// owner 2026-12-16 Q31：accepted: 僅適用同 UID 受管 Local；Container 依 M4 D-12 維持 error。
#[cfg(target_os = "linux")]
fn managed_local_accepted_doctor(
    state: &ProbeState,
) -> Option<thala_domain::projection::DoctorEntry> {
    if state.managed_write_failure {
        return Some(thala_domain::projection::DoctorEntry {
            kind: thala_domain::projection::DoctorKind::DockerApiReachable,
            claim: None,
            job: None,
            detail: "error: Docker API risk explicitly acknowledged; dispatch gate write failed; retry next tick".into(),
        });
    }
    let reason = state
        .last_failure
        .as_deref()
        .or_else(|| (state.reachable == Some(true)).then_some("Docker API reachable"))?;
    Some(thala_domain::projection::DoctorEntry {
        kind: thala_domain::projection::DoctorKind::DockerApiReachable,
        claim: None,
        job: None,
        detail: format!("accepted: docker_api_reachable_ack; owner accepted that agent jobs can obtain host root-equivalent privileges through Docker; launch not stopped ({reason})"),
    })
}

#[cfg(target_os = "linux")]
fn managed_local_doctor(
    state: &ProbeState,
    ack: bool,
) -> Option<thala_domain::projection::DoctorEntry> {
    if state.managed_write_failure && state.managed_pending_gate == Some(false) {
        let status = if state.managed_gate_open {
            "launch stopped; "
        } else {
            ""
        };
        return Some(thala_domain::projection::DoctorEntry {
            kind: thala_domain::projection::DoctorKind::DockerApiReachable,
            claim: None,
            job: None,
            detail: format!("error: {status}dispatch gate close write failed; retry next tick (Docker API unavailable)"),
        });
    }
    let reason = state
        .last_failure
        .as_deref()
        .or_else(|| (state.reachable == Some(true)).then_some("Docker API reachable"))?;
    let detail = if ack {
        format!("error: Docker API risk explicitly acknowledged; launch not stopped ({reason})")
    } else if state.managed_write_failure {
        format!("error: dispatch gate write failed; retry next tick ({reason})")
    } else if state.managed_gate_open {
        format!("error: launch stopped ({reason})")
    } else {
        return None;
    };
    Some(thala_domain::projection::DoctorEntry {
        kind: thala_domain::projection::DoctorKind::DockerApiReachable,
        claim: None,
        job: None,
        detail,
    })
}

#[cfg(target_os = "linux")]
fn docker_api_doctor_entry(
    reachable: Option<bool>,
    docker_api_reachable_ack: bool,
) -> Option<thala_domain::projection::DoctorEntry> {
    if !docker_api_reachable_ack && reachable != Some(true) {
        return None;
    }
    Some(thala_domain::projection::DoctorEntry {
        kind: thala_domain::projection::DoctorKind::DockerApiReachable,
        claim: None,
        job: None,
        detail: if docker_api_reachable_ack {
            "error: Docker API reachability was explicitly acknowledged; run `thala-ctl exec drain --wait` or `thala-ctl down --crash`, then close host TCP 2375/2376".to_owned()
        } else {
            "error: Docker API is reachable from this container; run `thala-ctl exec drain --wait` or `thala-ctl down --crash`, then close host TCP 2375/2376".to_owned()
        },
    })
}

/// P10a（sol 審查 B、C）：最近一輪探測沒有結果時的 doctor 提示。沿用 `DockerApiReachable`、不帶 `error:`
/// （`doctor --strict` 不拒絕；未新增 DoctorKind），說明可達狀態與閘門維持前值、下一輪會重試。
#[cfg(target_os = "linux")]
fn docker_api_probe_failure_entry(
    failure: Option<&str>,
) -> Option<thala_domain::projection::DoctorEntry> {
    let reason = failure?;
    Some(thala_domain::projection::DoctorEntry {
        kind: thala_domain::projection::DoctorKind::DockerApiReachable,
        claim: None,
        job: None,
        detail: format!(
            "warning: Docker API probe did not complete ({reason}); reachability and the DockerApiReachable gate keep their previous value until the next probe succeeds"
        ),
    })
}

#[cfg(target_os = "linux")]
fn check_other_uid_proc_stat() -> io::Result<()> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    let output = Command::new("/bin/cat")
        .arg("/proc/1/stat")
        .uid(65534)
        .gid(65534)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()?;
    if output.status.success() && !output.stderr.is_empty() {
        return Err(invalid_data(
            "other UID /proc/1/stat emitted unexpected stderr",
        ));
    }
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "容器 /proc 不可讀：UID 65534 cannot read /proc/1/stat: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        ))
    }
}

#[cfg(target_os = "linux")]
fn check_read_only_rootfs() -> io::Result<()> {
    use std::fs::OpenOptions;

    let path = std::path::Path::new("/opt/thala/.probe");
    match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(file) => {
            drop(file);
            let _ = std::fs::remove_file(path);
            Err(invalid_input(
                "container root filesystem is writable (expected EROFS)",
            ))
        }
        Err(error) if error.raw_os_error() == Some(libc::EROFS) => Ok(()),
        Err(error) => Err(with_context(
            error,
            "/opt/thala/.probe did not fail with EROFS",
        )),
    }
}

#[cfg(target_os = "linux")]
fn check_credential_uid_separation(root: &str) -> io::Result<()> {
    use std::collections::BTreeSet;
    use std::os::unix::fs::MetadataExt;

    let passwd = std::fs::read_to_string("/etc/passwd")
        .map_err(|error| with_context(error, "cannot read /etc/passwd"))?;
    let container_uids = passwd
        .lines()
        .filter_map(|line| line.split(':').nth(2)?.parse::<u32>().ok())
        .collect::<BTreeSet<_>>();
    let root = std::path::Path::new(root);
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        for entry in entries {
            let entry = entry?;
            let file_type = entry.file_type()?;
            if file_type.is_dir() {
                pending.push(entry.path());
            } else if file_type.is_file() || file_type.is_symlink() {
                let uid = entry.metadata()?.uid();
                if container_uids.contains(&uid) {
                    return Err(invalid_input(format!(
                        "credential source file owner UID {uid} exists in the container"
                    )));
                }
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn path_exists(path: &str) -> io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

#[cfg(target_os = "linux")]
fn invalid_input(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

#[cfg(target_os = "linux")]
fn invalid_data(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

#[cfg(target_os = "linux")]
fn with_context(error: io::Error, message: &str) -> io::Error {
    io::Error::new(error.kind(), format!("{message}: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    /// 以未來時間呼叫 `release_expired_probe_sockets` 的測試共用全域握埠清單，彼此序列化，避免一個測試的提前
    /// 釋放關掉另一個測試仍在斷言的 socket（P10a）。
    #[cfg(target_os = "linux")]
    static HELD_SOCKETS_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    #[cfg(target_os = "linux")]
    fn managed_local_same_uid_ack_is_accepted() {
        let mut state = ProbeState {
            reachable: Some(true),
            ..ProbeState::default()
        };
        let detail = managed_local_accepted_doctor(&state).unwrap().detail;
        assert!(detail.starts_with("accepted:") && detail.contains("docker_api_reachable_ack"));
        state.last_failure = Some("synthetic failure".into());
        assert!(managed_local_accepted_doctor(&state)
            .unwrap()
            .detail
            .contains("synthetic failure"));
        state.managed_write_failure = true;
        let detail = managed_local_accepted_doctor(&state).unwrap().detail;
        assert!(
            detail.starts_with("error:")
                && detail.contains("acknowledged")
                && detail.contains("write failed")
        );
        state.managed_write_failure = false;
        state.last_failure = None;
        state.reachable = Some(false);
        assert!(managed_local_accepted_doctor(&state).is_none());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn managed_local_close_write_failure_is_reported_and_retried() {
        let db = thala_store::connection::open_fixture_in_memory().unwrap();
        let bad = rusqlite::Connection::open_in_memory().unwrap();
        let mut state = ProbeState::default();
        for (round, result) in [Err(io::Error::other("probe failed")), Ok(false), Ok(false)]
            .into_iter()
            .enumerate()
        {
            let (tx, rx) = std::sync::mpsc::channel();
            tx.send(result).unwrap();
            state.pending = Some(PendingProbe {
                started: Instant::now(),
                receiver: rx,
                deadline_reported: false,
            });
            state.last_probe = Some(Instant::now());
            let connection = if round == 2 { &bad } else { &db };
            assert_eq!(
                managed_local_tick(connection, 300, false, &mut state, || Ok(false)).is_err(),
                round == 2
            );
        }
        let detail = managed_local_doctor(&state, false).unwrap().detail;
        assert!(
            detail.starts_with("error:")
                && detail.contains("write failed")
                && detail.contains("retry")
                && detail.contains("launch stopped")
                && !detail.contains("container")
        );
        let open: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM dispatch_gates WHERE reason='docker_api_reachable' AND closed_seq IS NULL)", [], |r| r.get(0)).unwrap();
        assert!(open);
        managed_local_tick(&db, 300, false, &mut state, || Ok(false)).unwrap();
        let open: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM dispatch_gates WHERE reason='docker_api_reachable' AND closed_seq IS NULL)", [], |r| r.get(0)).unwrap();
        assert!(!open);
        assert!(managed_local_doctor(&state, false).is_none());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn managed_local_failure_remains_visible_while_next_probe_is_pending() {
        let db = thala_store::connection::open_fixture_in_memory().unwrap();
        let mut state = ProbeState::default();
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(Err(io::Error::other("previous failure"))).unwrap();
        state.pending = Some(PendingProbe {
            started: Instant::now(),
            receiver: rx,
            deadline_reported: false,
        });
        state.last_probe = Some(Instant::now());
        managed_local_tick(&db, 300, false, &mut state, || Ok(false)).unwrap();
        state.last_probe = Some(Instant::now() - Duration::from_secs(301));
        let (release, wait) = std::sync::mpsc::channel::<()>();
        managed_local_tick(&db, 300, false, &mut state, move || {
            let _ = wait.recv();
            Ok(false)
        })
        .unwrap();
        let detail = managed_local_doctor(&state, false).unwrap().detail;
        assert!(detail.contains("launch stopped") && detail.contains("previous failure"));
        drop(release);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn managed_local_reachable_gate_write_is_retried() {
        let db = thala_store::connection::open_fixture_in_memory().unwrap();
        let bad = rusqlite::Connection::open_in_memory().unwrap();
        let mut state = ProbeState::default();
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(Ok(true)).unwrap();
        state.pending = Some(PendingProbe {
            started: Instant::now(),
            receiver: rx,
            deadline_reported: false,
        });
        state.last_probe = Some(Instant::now());
        assert!(managed_local_tick(&bad, 300, false, &mut state, || Ok(false)).is_err());
        let detail = managed_local_doctor(&state, false).unwrap().detail;
        assert!(
            detail.starts_with("error:")
                && detail.contains("write failed")
                && detail.contains("retry")
                && !detail.contains("launch stopped")
                && !detail.contains("container")
        );
        managed_local_tick(&db, 300, false, &mut state, || Ok(false)).unwrap();
        let open: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM dispatch_gates WHERE reason='docker_api_reachable' AND closed_seq IS NULL)", [], |r| r.get(0)).unwrap();
        assert!(open);
        assert!(managed_local_doctor(&state, false)
            .unwrap()
            .detail
            .contains("launch stopped"));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn managed_local_failure_opens_gate_and_reports_error() {
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        let mut state = ProbeState::default();
        let (sender, receiver) = std::sync::mpsc::channel();
        sender
            .send(Err(io::Error::other("synthetic failure")))
            .unwrap();
        state.pending = Some(PendingProbe {
            started: Instant::now(),
            receiver,
            deadline_reported: false,
        });
        managed_local_tick(&connection, 300, false, &mut state, || Ok(false)).unwrap();
        let (open, error): (bool, Option<String>) = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM dispatch_gates WHERE reason = 'docker_api_reachable' AND closed_seq IS NULL), last_error FROM refresh_freshness WHERE kind = 'docker_api_probe'", [], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
        assert!(open);
        assert_eq!(error.as_deref(), Some("synthetic failure"));
        let detail = managed_local_doctor(&state, false).unwrap().detail;
        assert!(detail.starts_with("error:"));
        assert!(detail.contains("launch stopped"));
        assert!(!detail.contains("container"));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn managed_local_failure_modes_retry_ack_and_recovery() {
        for mode in 0..3 {
            let db = thala_store::connection::open_fixture_in_memory().unwrap();
            let mut state = ProbeState::default();
            let (sender, receiver) = std::sync::mpsc::channel();
            if mode == 0 {
                sender.send(Err(io::Error::other("record failed"))).unwrap();
            }
            let _sender = if mode == 2 {
                drop(sender);
                None
            } else {
                Some(sender)
            };
            state.pending = Some(PendingProbe {
                started: if mode == 1 {
                    Instant::now() - PROBE_DEADLINE
                } else {
                    Instant::now()
                },
                receiver,
                deadline_reported: false,
            });
            state.last_probe = Some(Instant::now());
            managed_local_tick(&db, 300, false, &mut state, || Ok(false)).unwrap();
            let (error, last_ok): (Option<String>, Option<u64>) = db.query_row("SELECT last_error, last_ok_unix FROM refresh_freshness WHERE kind='docker_api_probe'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
            assert!(error.is_some());
            assert!(last_ok.is_none());
            let detail = managed_local_doctor(&state, false).unwrap().detail;
            assert!(
                detail.starts_with("error:")
                    && detail.contains("launch stopped")
                    && !detail.contains("container")
            );
            db.execute_batch("CREATE TRIGGER fail_repeat BEFORE UPDATE ON refresh_freshness BEGIN SELECT RAISE(ABORT, 'repeated write'); END;").unwrap();
            managed_local_tick(&db, 300, false, &mut state, || Ok(false)).unwrap();
            db.execute_batch("DROP TRIGGER fail_repeat").unwrap();
            for round in 0..2 {
                let (tx, rx) = std::sync::mpsc::channel();
                tx.send(Ok(false)).unwrap();
                state.pending = Some(PendingProbe {
                    started: Instant::now(),
                    receiver: rx,
                    deadline_reported: false,
                });
                managed_local_tick(&db, 300, false, &mut state, || Ok(false)).unwrap();
                let open: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM dispatch_gates WHERE reason='docker_api_reachable' AND closed_seq IS NULL)", [], |r| r.get(0)).unwrap();
                assert_eq!(open, round == 0);
            }
        }
        for ack in [false, true] {
            let db = thala_store::connection::open_fixture_in_memory().unwrap();
            let bad = rusqlite::Connection::open_in_memory().unwrap();
            let mut state = ProbeState::default();
            let (tx, rx) = std::sync::mpsc::channel();
            tx.send(Err(io::Error::other("synthetic"))).unwrap();
            state.pending = Some(PendingProbe {
                started: Instant::now(),
                receiver: rx,
                deadline_reported: false,
            });
            state.last_probe = Some(Instant::now());
            assert!(managed_local_tick(&bad, 300, ack, &mut state, || Ok(false)).is_err());
            let detail = managed_local_doctor(&state, ack).unwrap().detail;
            assert!(
                detail.starts_with("error:")
                    && !detail.contains("launch stopped")
                    && !detail.contains("container")
            );
            assert!(detail.contains(if ack { "acknowledged" } else { "write failed" }));
            managed_local_tick(&db, 300, ack, &mut state, || Ok(false)).unwrap();
            let (open, error): (bool, Option<String>) = db.query_row("SELECT EXISTS(SELECT 1 FROM dispatch_gates WHERE reason='docker_api_reachable' AND closed_seq IS NULL), last_error FROM refresh_freshness WHERE kind='docker_api_probe'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
            assert_eq!(open, !ack);
            assert_eq!(error.as_deref(), Some("synthetic"));
            let detail = managed_local_doctor(&state, ack).unwrap().detail;
            assert!(detail.contains(if ack {
                "acknowledged"
            } else {
                "launch stopped"
            }));
        }
    }

    #[test]
    fn s17c_1_cap_set_is_minimal_and_unprivileged() {
        let status = "Name:\tdaemon\nCapEff:\t00000000000000eb\n";
        assert_eq!(parse_cap_eff(status).unwrap(), required_capability_mask());
        assert!(!has_only_required_capabilities(
            required_capability_mask() | (1 << 21)
        ));
        assert!(!has_only_required_capabilities(
            required_capability_mask() & !(1 << 5)
        ));
    }

    #[test]
    fn s17c_6_default_route_finds_gateway_addresses() {
        let routes = "Iface Destination Gateway Flags RefCnt Use Metric Mask MTU Window IRTT\neth0 00000000 010011AC 0003 0 0 100 00000000 0 0 0\neth0 000011AC 00000000 0001 0 0 100 0000FFFF 0 0 0\n";
        assert_eq!(
            default_route_gateways(routes),
            ["172.17.0.1".parse::<IpAddr>().unwrap()]
        );
    }

    #[test]
    fn s17c_6_tcp_probe_detects_a_reachable_docker_api_port() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let accept = thread::spawn(move || listener.accept().unwrap());
        assert!(tcp_probe(address, Duration::from_secs(1)));
        let _ = accept.join().unwrap();
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn s17c_6_slow_dns_worker_does_not_block_probe_caller() {
        let started = Instant::now();
        let result = run_bounded_probe(
            || {
                thread::sleep(Duration::from_millis(250));
                Ok(true)
            },
            Duration::from_millis(5),
        );
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_millis(150));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn s17c_6_periodic_probe_ticks_are_nonblocking_deduplicated_and_ignore_worker_errors() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{mpsc, Arc};

        let mut state = ProbeState::default();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let first_started = Arc::new(AtomicUsize::new(0));
        let worker_started = Arc::clone(&first_started);
        let started_at = Instant::now();

        assert!(probe_tick_linux_with_state(0, false, &mut state, move || {
            worker_started.fetch_add(1, Ordering::Relaxed);
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap()
        })
        .unwrap()
        .is_none());
        assert!(started_at.elapsed() < Duration::from_millis(150));
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();

        let duplicate_started = Arc::new(AtomicUsize::new(0));
        let duplicate_worker_started = Arc::clone(&duplicate_started);
        let tick_started_at = Instant::now();
        assert!(probe_tick_linux_with_state(0, false, &mut state, move || {
            duplicate_worker_started.fetch_add(1, Ordering::Relaxed);
            Ok(false)
        })
        .unwrap()
        .is_none());
        assert!(tick_started_at.elapsed() < Duration::from_millis(150));
        assert_eq!(first_started.load(Ordering::Relaxed), 1);
        assert_eq!(duplicate_started.load(Ordering::Relaxed), 0);

        thread::sleep(PROBE_DEADLINE + Duration::from_millis(1));
        let timeout_tick_started_at = Instant::now();
        assert!(probe_tick_linux_with_state(0, false, &mut state, || {
            panic!("an in-flight timed-out probe must not be duplicated")
        })
        .unwrap()
        .is_none());
        assert!(timeout_tick_started_at.elapsed() < Duration::from_millis(150));
        assert!(state.pending.as_ref().unwrap().deadline_reported);

        release_tx
            .send(Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "controlled slow DNS worker",
            )))
            .unwrap();
        let completion_deadline = Instant::now() + Duration::from_secs(1);
        while state.pending.is_some() {
            assert!(probe_tick_linux_with_state(300, false, &mut state, || {
                panic!("the completed error result must not start another worker")
            })
            .unwrap()
            .is_none());
            assert!(
                Instant::now() < completion_deadline,
                "probe worker result was not consumed"
            );
            thread::yield_now();
        }
        assert_eq!(first_started.load(Ordering::Relaxed), 1);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn s17c_6_docker_api_probe_doctor_entry_is_error_level_and_acknowledgement_persists() {
        let reachable = docker_api_doctor_entry(Some(true), false);
        assert_eq!(
            reachable.as_ref().map(|entry| &entry.kind),
            Some(&thala_domain::projection::DoctorKind::DockerApiReachable)
        );
        let detail = reachable.unwrap().detail;
        assert!(detail.starts_with("error:"));
        assert!(detail.contains("drain --wait"));
        assert!(detail.contains("down --crash"));

        let acknowledged = docker_api_doctor_entry(None, true).unwrap();
        assert_eq!(
            acknowledged.kind,
            thala_domain::projection::DoctorKind::DockerApiReachable
        );
        assert!(acknowledged.detail.starts_with("error:"));
        assert!(docker_api_doctor_entry(Some(false), false).is_none());
    }

    /// M5 出關整合修正包 P8a（owner R83）：探針連線不論連上或被拒，都要拿到本地 `IP:port`；連上時它等於
    /// 對端看到的來源位址（即 host 擷取的容器端位址）。被拒是正式環境最常見的結果。
    #[test]
    #[cfg(target_os = "linux")]
    fn m5_p8a_r83_probe_connect_keeps_local_address_when_accepted_or_refused() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let open = listener.local_addr().unwrap();
        let accept = thread::spawn(move || listener.accept().map(|(_, peer)| peer));
        let (connected, local) = probe_socket::connect_with_local(open, Duration::from_secs(1));
        assert!(connected);
        let peer = accept.join().unwrap().unwrap();
        assert_eq!(local, Some(peer), "本地位址必須等於對端看到的來源位址");

        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let closed = listener.local_addr().unwrap();
        super::managed_probe_tests::stop_listening(listener);
        let (connected, local) =
            probe_socket::connect_with_local(closed, Duration::from_millis(250));
        assert!(!connected, "已關閉的埠不得判為連上");
        let local = local.expect("被拒的連線也要留下本地位址");
        assert_eq!(local.ip(), closed.ip());
        assert_ne!(local.port(), 0);
    }

    /// R83（編排者裁決 (a)）：每個 TCP 目標都先取得本地位址、把樣本交給記錄器，記錄器回來之後才送出 SYN
    /// （記錄當下 listener 還收不到任何連線）；被拒者也留樣本。記錄器失敗時不送 SYN、整輪回錯。
    /// 只連 loopback 的測試埠，不碰真的 2375／2376。
    #[test]
    #[cfg(target_os = "linux")]
    fn m5_p8a_r83_probe_records_each_sample_before_sending_syn() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let open = listener.local_addr().unwrap();
        let closed = TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap();
        let no_connection_yet = |listener: &TcpListener| {
            matches!(
                listener.accept(),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock
            )
        };
        let mut recorded = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(2);
        let reachable = tcp_targets_reachable_on(
            &[closed.ip()],
            &[closed.port(), open.port()],
            deadline,
            &mut |sample: &EgressSampleRecord| -> io::Result<()> {
                assert!(no_connection_yet(&listener), "樣本必須在送出 SYN 之前記下");
                recorded.push(sample.clone());
                Ok(())
            },
        )
        .unwrap();
        assert!(reachable);
        let (_, peer) = listener.accept().expect("連上之後 listener 才收到連線");
        assert_eq!(recorded.len(), 2, "{recorded:?}");
        for (sample, remote) in recorded.iter().zip([closed, open]) {
            assert!(
                thala_domain::trial::docker_probe_sample(sample),
                "{sample:?}"
            );
            assert_eq!(
                sample.socket_state,
                thala_domain::trial::DOCKER_PROBE_TCP_STATE
            );
            assert_eq!(sample.proto, "tcp");
            assert_eq!(sample.remote_addr, remote.to_string());
            assert_eq!(sample.uid, daemon_uid());
            let local: SocketAddr = sample.local_addr.as_deref().unwrap().parse().unwrap();
            assert_ne!(local.port(), 0, "{sample:?}");
            assert!(!local.ip().is_unspecified(), "{sample:?}");
        }
        assert_eq!(
            recorded[1].local_addr.as_deref(),
            Some(peer.to_string().as_str()),
            "樣本的本地位址等於對端看到的來源位址"
        );

        // 記錄器失敗：不送 SYN，整輪回錯。
        let refused = tcp_targets_reachable_on(
            &[open.ip()],
            &[open.port()],
            Instant::now() + Duration::from_secs(2),
            &mut |_: &EgressSampleRecord| -> io::Result<()> {
                Err(io::Error::other("store unavailable"))
            },
        );
        assert!(refused.is_err());
        thread::sleep(Duration::from_millis(50));
        assert!(no_connection_yet(&listener), "樣本寫不進去就不得送出 SYN");
    }

    /// sol 審查 F1：探針連線結束（被拒）後 socket 仍握住本地埠；握住期間其他 socket 無法 bind 同一個
    /// `IP:port`（探針 socket 不設 `SO_REUSEADDR`／`SO_REUSEPORT`），到期由清單關閉後才釋放。
    #[test]
    #[cfg(target_os = "linux")]
    fn m5_p8a_r83_held_probe_socket_blocks_port_reuse_until_released() {
        let _serial = HELD_SOCKETS_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // 其他測試在 fork 到 exec 之間會繼承 socket，令關閉後立即綁回的檢查失準。
        // 由同一支測試執行檔獨立跑這一例，不延長等待，也不重試綁定。
        let thread = std::thread::current();
        if crate::isolated::run_in_child(
            thread.name().expect("測試案例名稱"),
            "THALA_HELD_PROBE_CHILD",
            false,
        ) {
            return;
        }
        let closed = TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap();
        let prepared = probe_socket::PreparedProbe::bind_for(closed).expect("loopback 路由");
        let local = prepared.local();
        let (connected, held) = prepared.connect(closed, Duration::from_millis(250));
        assert!(!connected, "已關閉的埠不得判為連上");
        assert_eq!(
            TcpListener::bind(local).err().map(|error| error.kind()),
            Some(io::ErrorKind::AddrInUse),
            "連線被拒之後，握住期間同一個本地埠不得被重用"
        );
        // 到期時間留足餘裕：並行的測試也會呼叫釋放，不得在斷言之前就關掉它。
        let until = Instant::now() + Duration::from_secs(5);
        hold_probe_socket(held, until);
        release_expired_probe_sockets(Instant::now());
        assert!(
            TcpListener::bind(local).is_err(),
            "未到期的探針 socket 仍握住本地埠"
        );
        release_expired_probe_sockets(until + Duration::from_millis(1));
        assert!(TcpListener::bind(local).is_ok(), "到期關閉之後本地埠才釋放");
    }

    /// sol 審查 F1：TCP 樣本寫入超過送出上限（1000 ms）時不送 SYN、本輪回錯；判定端的 TCP 時窗因此不必涵蓋
    /// 更晚的連線。
    #[test]
    #[cfg(target_os = "linux")]
    fn m5_p8a_r83_tcp_probe_not_sent_after_send_limit() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let open = listener.local_addr().unwrap();
        let result = tcp_targets_reachable_on(
            &[open.ip()],
            &[open.port()],
            Instant::now() + Duration::from_secs(3),
            &mut |_: &EgressSampleRecord| -> io::Result<()> {
                thread::sleep(Duration::from_millis(DOCKER_PROBE_SEND_LIMIT_MS + 100));
                Ok(())
            },
        );
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        thread::sleep(Duration::from_millis(50));
        assert!(
            matches!(listener.accept(), Err(error) if error.kind() == io::ErrorKind::WouldBlock),
            "超過送出上限不得送出 SYN"
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn docker_probe_resolver_command_and_environment() {
        let mut command = docker_probe_resolver_command();
        assert_eq!(command.get_program(), "/usr/bin/getent");
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            ["ahosts", "host.docker.internal"]
        );
        let mut record = |_: &EgressSampleRecord| Ok(());
        let _ =
            resolve_host_docker_internal_with_command(Instant::now(), &mut record, &mut command);
        assert_eq!(
            command
                .get_envs()
                .find(|(key, _)| *key == "RES_OPTIONS")
                .unwrap()
                .1
                .unwrap(),
            "timeout:1 attempts:5"
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn docker_probe_resolver_results_and_deadline() {
        use std::process::Command;
        let count = std::cell::Cell::new(0);
        let mut record = |_: &EgressSampleRecord| {
            count.set(count.get() + 1);
            Ok(())
        };
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "[ \"$RES_OPTIONS\" = 'timeout:1 attempts:5' ] || exit 2; printf '192.0.2.10 STREAM host.docker.internal\\n192.0.2.10 DGRAM\\n'"]);
        let addresses = resolve_host_docker_internal_with_command(
            Instant::now() + Duration::from_secs(2),
            &mut record,
            &mut command,
        )
        .unwrap();
        assert_eq!(addresses, vec!["192.0.2.10".parse::<IpAddr>().unwrap()]);
        assert_eq!(count.get(), 1);
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "exit 2"]);
        assert!(resolve_host_docker_internal_with_command(
            Instant::now() + Duration::from_secs(2),
            &mut record,
            &mut command
        )
        .unwrap()
        .is_empty());
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "exec sleep 30"]);
        let start = Instant::now();
        let error = resolve_host_docker_internal_with_command(
            start + Duration::from_millis(300),
            &mut record,
            &mut command,
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(error
            .to_string()
            .contains("DNS resolution exceeded its deadline"));
        assert!(start.elapsed() < Duration::from_millis(1300));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn docker_probe_preflight_grace_preserves_inner_error_and_bounds_stall() {
        let base = Duration::from_millis(200);
        let error = run_preflight_docker_probe(
            || {
                thread::sleep(Duration::from_millis(250));
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Docker API probe DNS resolution exceeded its deadline",
                ))
            },
            base,
        )
        .unwrap_err();
        assert!(error
            .to_string()
            .contains("DNS resolution exceeded its deadline"));
        let start = Instant::now();
        let error = run_preflight_docker_probe(
            || {
                thread::sleep(Duration::from_secs(3));
                Ok(false)
            },
            base,
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert_eq!(error.to_string(), "Docker API probe exceeded its deadline");
        assert!(start.elapsed() < base + DOCKER_PROBE_PREFLIGHT_GRACE + Duration::from_millis(500));
    }

    /// sol 審查 F4：DNS 樣本寫入用掉本輪期限時不啟動 getent，本輪回 TimedOut（與 TCP 路徑相同）。
    #[test]
    #[cfg(target_os = "linux")]
    fn m5_p8a_r83_dns_probe_not_started_after_slow_evidence_write() {
        let deadline = Instant::now() + Duration::from_millis(20);
        let mut recorded = 0;
        let error = resolve_host_docker_internal(
            deadline,
            &mut |_: &EgressSampleRecord| -> io::Result<()> {
                recorded += 1;
                thread::sleep(Duration::from_millis(40));
                Ok(())
            },
        )
        .unwrap_err();
        assert_eq!(recorded, 1);
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(
            error.to_string().contains("after recording DNS evidence"),
            "{error}"
        );
    }

    /// R83：定期探針的記錄器把每筆樣本同步寫進 store 檔（探針執行緒自己的連線）；store 打不開時回錯。
    #[test]
    #[cfg(target_os = "linux")]
    fn m5_p8a_r83_store_recorder_writes_each_sample_synchronously() {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("state.db");
        drop(thala_store::connection::open_path(&database).unwrap());
        let sample = |at: u64| EgressSampleRecord {
            job: None,
            proto: "tcp".into(),
            socket_state: thala_domain::trial::DOCKER_PROBE_TCP_STATE.into(),
            observed_unix_ms: at,
            remote_addr: "172.17.0.1:2375".into(),
            uid: Some(0),
            local_addr: Some("172.17.0.2:40100".into()),
        };
        let mut recorder = store_recorder(&database);
        recorder(&sample(1_000)).unwrap();
        let reader = thala_store::connection::open_path(&database).unwrap();
        assert_eq!(
            thala_store::facts::load_egress_samples(&reader).unwrap(),
            vec![sample(1_000)],
            "第一筆在記錄器回來時已寫入"
        );
        recorder(&sample(2_000)).unwrap();
        assert_eq!(
            thala_store::facts::load_egress_samples(&reader).unwrap(),
            vec![sample(1_000), sample(2_000)]
        );
        let missing = directory.path().join("missing").join("state.db");
        assert!(store_recorder(&missing)(&sample(3_000)).is_err());
    }

    /// R83：preflight 的樣本放在緩衝；寫入失敗時留在緩衝、不丟，成功時整批寫進 `egress_samples`。
    #[test]
    #[cfg(target_os = "linux")]
    fn m5_p8a_r83_parked_preflight_samples_survive_failed_flush() {
        let samples: Vec<EgressSampleRecord> = (0..2)
            .map(|index| EgressSampleRecord {
                job: None,
                proto: "tcp".into(),
                socket_state: thala_domain::trial::DOCKER_PROBE_TCP_STATE.into(),
                observed_unix_ms: 1_000 + index,
                remote_addr: "172.17.0.1:2375".into(),
                uid: Some(0),
                local_addr: Some(format!("172.17.0.2:{}", 40_100 + index)),
            })
            .collect();
        let buffer = Mutex::new(Vec::new());
        park_probe_evidence(&buffer, samples.clone());
        let bare = rusqlite::Connection::open_in_memory().unwrap();
        assert!(flush_probe_evidence(&bare, &buffer).is_err());
        assert_eq!(buffer.lock().unwrap().len(), 2, "寫入失敗不得丟掉探針證據");
        let store = thala_store::connection::open_fixture_in_memory().unwrap();
        assert_eq!(flush_probe_evidence(&store, &buffer).unwrap(), 2);
        assert!(buffer.lock().unwrap().is_empty());
        assert_eq!(
            thala_store::facts::load_egress_samples(&store).unwrap(),
            samples
        );
    }

    /// R83：`probe_tick` 把暫存的探針樣本（含 preflight 那一輪，那時 store 尚未開啟）寫入 store，
    /// 寫過的不重寫。
    #[test]
    fn m5_p8a_r83_probe_tick_writes_parked_probe_samples() {
        let sample = EgressSampleRecord {
            job: None,
            proto: "tcp".into(),
            socket_state: thala_domain::trial::DOCKER_PROBE_TCP_STATE.into(),
            observed_unix_ms: 1_000,
            remote_addr: "172.17.0.1:2375".into(),
            uid: Some(0),
            local_addr: Some("172.17.0.2:40100".into()),
        };
        PROBE_EVIDENCE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(sample.clone());
        let store = thala_store::connection::open_fixture_in_memory().unwrap();
        probe_tick(&store).unwrap();
        probe_tick(&store).unwrap();
        let written = thala_store::facts::load_egress_samples(&store).unwrap();
        assert_eq!(written, vec![sample]);
    }

    /// M5 出關整合修正包 P10a（sol 審查 A）：樣本交給記錄器之後，寫入超過送出上限或記錄器回錯（可能已提交）
    /// 而不送 SYN 時，本地埠仍握到豁免時窗結束，期間其他 socket 無法 bind 同一個 `IP:port`。
    #[test]
    #[cfg(target_os = "linux")]
    fn m5_p10a_slow_or_failed_write_keeps_probe_port_held() {
        let _serial = HELD_SOCKETS_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let open = listener.local_addr().unwrap();
        for slow in [true, false] {
            let mut local = None;
            let result = tcp_targets_reachable_on(
                &[open.ip()],
                &[open.port()],
                Instant::now() + Duration::from_secs(3),
                &mut |sample: &EgressSampleRecord| -> io::Result<()> {
                    local = sample.local_addr.clone();
                    if slow {
                        thread::sleep(Duration::from_millis(DOCKER_PROBE_SEND_LIMIT_MS + 100));
                        Ok(())
                    } else {
                        Err(io::Error::other("commit outcome unknown"))
                    }
                },
            );
            assert!(result.is_err(), "slow={slow}");
            assert!(
                matches!(listener.accept(), Err(error) if error.kind() == io::ErrorKind::WouldBlock),
                "不送 SYN（slow={slow}）"
            );
            let local: SocketAddr = local.expect("樣本已交給記錄器").parse().unwrap();
            assert_eq!(
                TcpListener::bind(local).err().map(|error| error.kind()),
                Some(io::ErrorKind::AddrInUse),
                "不送 SYN 時仍握住本地埠（slow={slow}）"
            );
        }
        release_expired_probe_sockets(Instant::now() + Duration::from_secs(60));
    }

    /// P10a（sol 審查 B）：定期探針寫樣本是有界的：寫鎖被別的連線佔住時，記錄器在幾百 ms 量級內回錯
    /// （不等一般寫入的 120／600 秒），釋放後下一筆照常寫入。
    #[test]
    #[cfg(target_os = "linux")]
    fn m5_p10a_store_recorder_write_is_bounded_when_store_is_locked() {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("state.db");
        drop(thala_store::connection::open_path(&database).unwrap());
        let sample = EgressSampleRecord {
            job: None,
            proto: "tcp".into(),
            socket_state: thala_domain::trial::DOCKER_PROBE_TCP_STATE.into(),
            observed_unix_ms: 1_000,
            remote_addr: "172.17.0.1:2375".into(),
            uid: Some(0),
            local_addr: Some("172.17.0.2:40100".into()),
        };
        let locker = rusqlite::Connection::open(&database).unwrap();
        locker.execute_batch("BEGIN IMMEDIATE").unwrap();
        let started = Instant::now();
        let mut recorder = store_recorder(&database);
        assert!(recorder(&sample).is_err(), "寫鎖被佔住時必須回錯");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "有界寫入不得長時間等待：{:?}",
            started.elapsed()
        );
        locker.execute_batch("ROLLBACK").unwrap();
        recorder(&sample).unwrap();
        let reader = thala_store::connection::open_path(&database).unwrap();
        assert_eq!(
            thala_store::facts::load_egress_samples(&reader).unwrap(),
            vec![sample]
        );
    }

    /// P10a（sol 審查 B、C）：探測沒有結果（寫樣本失敗等）時，可達狀態、不可達計數與閘門維持前值，doctor
    /// 留一筆不帶 `error:` 的 `DockerApiReachable` 提示；下一輪有結果時清除。
    #[test]
    #[cfg(target_os = "linux")]
    fn m5_p10a_failed_probe_round_keeps_state_and_is_visible_in_doctor() {
        let mut state = ProbeState {
            reachable: Some(false),
            unavailable_count: 1,
            ..ProbeState::default()
        };
        let finish = |state: &mut ProbeState| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let gate = probe_tick_linux_with_state(300, false, state, || {
                    panic!("等待結果時不得再啟動探測")
                })
                .unwrap();
                if state.pending.is_none() {
                    return gate;
                }
                assert!(Instant::now() < deadline, "探測結果未被取用");
                thread::sleep(Duration::from_millis(5));
            }
        };
        assert!(probe_tick_linux_with_state(0, false, &mut state, || {
            Err(io::Error::other("probe evidence was not recorded"))
        })
        .unwrap()
        .is_none());
        assert_eq!(finish(&mut state), None, "探測失敗不得改動閘門");
        assert_eq!(state.reachable, Some(false));
        assert_eq!(state.unavailable_count, 1, "探測失敗不得計入不可達");
        let entry = docker_api_probe_failure_entry(state.last_failure.as_deref())
            .expect("探測失敗必須在 doctor 可見");
        assert_eq!(
            entry.kind,
            thala_domain::projection::DoctorKind::DockerApiReachable
        );
        assert!(!entry.detail.starts_with("error:"), "{}", entry.detail);
        assert!(entry.detail.contains("probe evidence was not recorded"));

        state.last_probe = None;
        assert!(
            probe_tick_linux_with_state(0, false, &mut state, || Ok(false))
                .unwrap()
                .is_none()
        );
        assert_eq!(finish(&mut state), Some(false), "第二次不可達才清除閘門");
        assert!(state.last_failure.is_none(), "有結果時清除探測失敗提示");
    }

    /// P10a（sol 審查 C）：探測器自身的資源或競爭故障（臨時埠、明確埠競爭耗盡等）讓整輪回錯、不送封包，
    /// 不得當成不可達；路由明確回報不可達才略過該目標。
    #[test]
    #[cfg(target_os = "linux")]
    fn m5_p10a_bind_resource_failure_is_a_probe_failure_not_unreachable() {
        let target = [IpAddr::V4(Ipv4Addr::LOCALHOST)];
        let mut recorded = 0;
        let result = tcp_targets_reachable_with(
            &target,
            &[2],
            Instant::now() + Duration::from_secs(1),
            &mut |_: &EgressSampleRecord| -> io::Result<()> {
                recorded += 1;
                Ok(())
            },
            |_| {
                Err(probe_socket::BindFailure::Resource(
                    "explicit port bind lost the race three times".into(),
                ))
            },
        );
        assert!(result.is_err(), "資源故障是探測失敗：{result:?}");
        assert_eq!(recorded, 0, "沒有 socket 就不寫樣本、不送封包");
        let unreachable = tcp_targets_reachable_with(
            &target,
            &[2],
            Instant::now() + Duration::from_secs(1),
            &mut |_: &EgressSampleRecord| -> io::Result<()> {
                recorded += 1;
                Ok(())
            },
            |_| Err(probe_socket::BindFailure::NoRoute),
        );
        assert!(!unreachable.unwrap(), "路由回報不可達才算不可達");
        assert_eq!(recorded, 0);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod managed_probe_tests {
    use super::managed_probe::*;
    use std::time::{Duration, Instant};

    #[test]
    fn managed_local_preflight_selection() {
        use super::{managed_local_needs_probe, DeploymentKind};
        assert!(managed_local_needs_probe(
            DeploymentKind::Local,
            true,
            false
        ));
        assert!(!managed_local_needs_probe(
            DeploymentKind::Local,
            true,
            true
        ));
        assert!(!managed_local_needs_probe(
            DeploymentKind::Local,
            false,
            false
        ));
        assert!(!managed_local_needs_probe(
            DeploymentKind::Container,
            true,
            false
        ));
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn test_targets_replace_production_and_reject_invalid_json() {
        let dir = tempfile::tempdir().unwrap();
        let json = r#"{"unix":["/synthetic/socket"],"tcp":["127.0.0.1:12345"]}"#;
        let targets = targets_with_override(dir.path(), Some(json)).unwrap();
        assert_eq!(
            targets.unix,
            vec![std::path::PathBuf::from("/synthetic/socket")]
        );
        assert_eq!(targets.tcp.len(), 1);
        assert!(targets_with_override(dir.path(), Some("invalid")).is_err());
    }

    #[test]
    fn unavailable_socket_and_startup_decision() {
        let dir = tempfile::tempdir().unwrap();
        let targets = Targets {
            unix: vec![dir.path().join("missing")],
            tcp: vec![],
        };
        let result = probe(
            &targets,
            Instant::now() + Duration::from_secs(1),
            &mut |_| Ok(()),
        );
        assert!(!result.as_ref().unwrap());
        assert!(startup_decision(false, Some(result), false).is_ok());
        assert!(startup_decision(false, Some(Ok(true)), false).is_err());
        assert!(startupup_error_with_ack());
    }

    fn startupup_error_with_ack() -> bool {
        startup_decision(false, Some(Err(std::io::Error::other("failed"))), true).is_err()
    }

    pub(super) fn stop_listening(listener: impl std::os::fd::AsFd) {
        // 平行測試的 fork 到 exec 之間，子行程仍可能持有這個 socket。
        // 先對底層 socket 停止監聽，讓所有描述符立即停止接受連線。
        rustix::net::shutdown(&listener, rustix::net::Shutdown::Both).unwrap();
    }

    #[test]
    fn unix_listeners_and_rootless_targets() {
        use std::os::unix::net::UnixListener;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("users");
        std::fs::create_dir_all(root.join("1")).unwrap();
        std::fs::create_dir_all(root.join("2")).unwrap();
        let path = root.join("2/docker.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let targets = production_targets(&root).unwrap();
        assert_eq!(targets.unix.len(), 4);
        assert_eq!(targets.tcp.len(), 4);
        let selected = Targets {
            unix: targets.unix[2..].to_vec(),
            tcp: vec![],
        };
        let deadline = || Instant::now() + Duration::from_secs(1);
        assert!(probe(&selected, deadline(), &mut |_| Ok(())).unwrap());
        stop_listening(listener);
        assert!(!probe(&selected, deadline(), &mut |_| Ok(())).unwrap());
        assert_eq!(
            production_targets(&dir.path().join("missing"))
                .unwrap()
                .unix
                .len(),
            2
        );
        let file = dir.path().join("file");
        std::fs::write(&file, b"").unwrap();
        assert!(production_targets(&file).is_err());
    }

    #[test]
    fn stopped_listener_refuses_connections_with_a_second_descriptor() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let inherited = listener.try_clone().unwrap();
        let targets = Targets {
            unix: vec![],
            tcp: vec![listener.local_addr().unwrap()],
        };
        stop_listening(listener);
        assert!(!probe(
            &targets,
            Instant::now() + Duration::from_secs(1),
            &mut |_| Ok(())
        )
        .unwrap());
        drop(inherited);
    }

    #[test]
    fn tcp_loopback_and_record_failure() {
        use std::net::TcpListener;
        for address in ["127.0.0.1:0", "[::1]:0"] {
            let listener = TcpListener::bind(address).expect("IPv4 與 IPv6 loopback 必須可用");
            listener.set_nonblocking(true).unwrap();
            let target = listener.local_addr().unwrap();
            let targets = Targets {
                unix: vec![],
                tcp: vec![target],
            };
            let deadline = || Instant::now() + Duration::from_secs(1);
            assert!(
                probe(&targets, deadline(), &mut |_| Err(std::io::Error::other(
                    "record failed"
                )))
                .is_err()
            );
            assert_eq!(
                listener.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
            assert!(probe(&targets, deadline(), &mut |_| Ok(())).unwrap());
            stop_listening(listener);
            assert!(!probe(&targets, deadline(), &mut |_| Ok(())).unwrap());
        }
    }

    #[test]
    fn decision_and_deadline_fail_closed() {
        assert!(startup_decision(true, None, false).is_ok());
        assert!(startup_decision(false, Some(Ok(true)), true).is_ok());
        assert!(startup_decision(false, None, true).is_err());
        let targets = Targets {
            unix: vec![std::path::PathBuf::from("/nonexistent/synthetic.sock")],
            tcp: vec![],
        };
        let result = probe(&targets, Instant::now(), &mut |_| Ok(()));
        assert_eq!(
            result.as_ref().unwrap_err().kind(),
            std::io::ErrorKind::TimedOut
        );
        assert!(startup_decision(false, Some(result), true).is_err());
    }

    #[test]
    fn socket_permissions_are_checked_as_non_root() {
        use std::os::unix::{fs::PermissionsExt, net::UnixListener};
        if super::daemon_uid() == Some(0) {
            eprintln!("root 身分略過 mode 000 socket 測試");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("socket");
        let _listener = UnixListener::bind(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        let targets = Targets {
            unix: vec![path],
            tcp: vec![],
        };
        assert!(!probe(
            &targets,
            Instant::now() + Duration::from_secs(1),
            &mut |_| Ok(())
        )
        .unwrap());
    }
    #[test]
    fn managed_config_matrix() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        let mut config: super::DaemonConfig = serde_json::from_value(serde_json::json!({
            "paths": {"state_dir":path,"state_db":path,"runtime_root":path,"worktree_root":path,
                "isolation_root":path,"job_home_root":path,"skill_mount_root":path,"skills_root":path,
                "skill_cache_root":path,"credential_source_home":path,"monitor_endpoint":path},
            "repo_dir":path,"harness_tables":[],"persona_uids":{},"core_uid":null,
            "same_uid_execution_enabled":false,"discovery_concurrency":1,"launch_quota_max_age_secs":0,
            "job_timeout_secs":{},"gate_timeout_secs":0,"straggler_grace_secs":0,"kill_grace_secs":0,
            "retention_secs":0,"tick_interval_ms":1,"worktree_capacity":1,
            "job_git_identity":["Test","test@example.invalid"],"powershell_bin":"pwsh",
            "inherited_env":{},"toolchain_executables":{}
        })).unwrap();
        config.deployment = super::DeploymentKind::Local;
        assert!(!super::is_managed(&config));
        config.managed_release = true;
        assert!(super::is_managed(&config));
        config.managed_release = false;
        config.deployment = super::DeploymentKind::Container;
        assert!(super::is_managed(&config));
    }

    #[test]
    fn injected_unix_connect_errors_and_blocked_poll_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let targets = Targets {
            unix: vec![dir.path().join("socket")],
            tcp: vec![],
        };
        for errno in [libc::EAGAIN, libc::EIO] {
            let result = probe_with_unix(
                &targets,
                Instant::now() + Duration::from_secs(1),
                &mut |_| Ok(()),
                &mut |path, deadline| {
                    super::unix_socket_connect::connect_with(
                        path,
                        deadline,
                        &mut || Err(std::io::Error::from_raw_os_error(errno)),
                        &mut |_| unreachable!(),
                    )
                },
            );
            assert_eq!(result.as_ref().unwrap_err().raw_os_error(), Some(errno));
            assert!(startup_decision(false, Some(result), true).is_err());
        }
        let start = Instant::now();
        let deadline = start + Duration::from_millis(40);
        let result = probe_with_unix(
            &targets,
            deadline,
            &mut |_| Ok(()),
            &mut |path, deadline| {
                super::unix_socket_connect::connect_with(
                    path,
                    deadline,
                    &mut || Err(std::io::Error::from_raw_os_error(libc::EINPROGRESS)),
                    &mut |timeout| {
                        std::thread::sleep(timeout);
                        Ok(false)
                    },
                )
            },
        );
        assert_eq!(
            result.as_ref().unwrap_err().kind(),
            std::io::ErrorKind::TimedOut
        );
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(startup_decision(false, Some(result), true).is_err());
    }

    #[test]
    fn unexpected_unix_error_is_not_unreachable() {
        let dir = tempfile::tempdir().unwrap();
        let targets = Targets {
            unix: vec![dir.path().join("x".repeat(200))],
            tcp: vec![],
        };
        assert!(probe(
            &targets,
            Instant::now() + Duration::from_secs(1),
            &mut |_| Ok(())
        )
        .is_err());
    }
}

#[cfg(all(test, target_os = "linux"))]
mod managed_root_probe_tests {
    use super::*;
    use std::cell::Cell;
    use std::net::TcpListener;
    use std::os::unix::{fs::PermissionsExt, net::UnixListener};

    fn config() -> DaemonConfig {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().to_str().unwrap();
        let mut config: DaemonConfig = serde_json::from_value(serde_json::json!({
            "paths": {"state_dir":p,"state_db":p,"runtime_root":p,"worktree_root":p,"isolation_root":p,"job_home_root":p,"skill_mount_root":p,"skills_root":p,"skill_cache_root":p,"credential_source_home":p,"monitor_endpoint":p},
            "repo_dir":p,"harness_tables":[],"persona_uids":{},"core_uid":null,
            "same_uid_execution_enabled":false,"discovery_concurrency":1,"launch_quota_max_age_secs":0,
            "job_timeout_secs":{},"gate_timeout_secs":0,"straggler_grace_secs":0,"kill_grace_secs":0,
            "retention_secs":0,"tick_interval_ms":1,"worktree_capacity":1,
            "job_git_identity":["Test","test@example.invalid"],"powershell_bin":"pwsh",
            "inherited_env":{},"toolchain_executables":{}
        })).unwrap();
        config.deployment = DeploymentKind::Local;
        config.managed_release = true;
        config.release_probe_uid = Some((23012, 23012));
        config
    }

    #[test]
    fn identity_matrix() {
        let mut c = config();
        assert_eq!(
            managed_probe_identity(&c, false).unwrap(),
            ProbeIdentity::Daemon
        );
        assert_eq!(
            managed_probe_identity(&c, true).unwrap(),
            ProbeIdentity::Uid(23012, 23012)
        );
        c.deployment = DeploymentKind::Container;
        for root in [false, true] {
            assert_eq!(
                managed_probe_identity(&c, root).unwrap(),
                ProbeIdentity::None
            );
        }
        c.deployment = DeploymentKind::Local;
        c.managed_release = false;
        assert_eq!(
            managed_probe_identity(&c, true).unwrap(),
            ProbeIdentity::None
        );
        c.managed_release = true;
        for pair in [None, Some((0, 1)), Some((1, 0))] {
            c.release_probe_uid = pair;
            assert!(!managed_probe_identity(&c, true)
                .unwrap_err()
                .to_string()
                .is_empty());
        }
        c.release_probe_uid = Some((23012, 23012));
        for field in 0..5 {
            let mut c = config();
            match field {
                0 => c.core_uid = Some((23012, 1)),
                1 => {
                    c.persona_uids
                        .insert(thala_domain::persona::Persona::Builder, (23012, 1));
                }
                2 => c.discovery_uid = Some((23012, 1)),
                3 => c.forge_uid = Some((23012, 1)),
                _ => {
                    c.uid_pools
                        .insert(thala_domain::job::UidPoolKind::Builder, vec![(23012, 1)]);
                }
            }
            assert!(!managed_probe_identity(&c, true)
                .unwrap_err()
                .to_string()
                .is_empty());
        }
    }

    #[test]
    fn uid_probe_routes_unix_and_tcp() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("socket");
        let _unix = UnixListener::bind(&path).unwrap();
        let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = tcp.local_addr().unwrap();
        let calls = Cell::new(0);
        let records = Cell::new(0);
        let run = |uid, gid, op: Box<dyn FnOnce() -> io::Result<bool> + '_>| {
            assert_eq!((uid, gid), (23012, 23012));
            calls.set(calls.get() + 1);
            op()
        };
        let mut record = |_: &EgressSampleRecord| {
            records.set(records.get() + 1);
            Ok(())
        };
        let deadline = || Instant::now() + Duration::from_secs(2);
        let targets = managed_probe::Targets {
            unix: vec![path],
            tcp: vec![addr],
        };
        assert!(managed_uid_probe(&targets, deadline(), &mut record, (23012, 23012), run).unwrap());
        assert_eq!((calls.get(), records.get()), (1, 0));
        let targets = managed_probe::Targets {
            unix: vec![dir.path().join("missing")],
            tcp: vec![addr],
        };
        assert!(managed_uid_probe(&targets, deadline(), &mut record, (23012, 23012), run).unwrap());
        assert!(records.get() > 0);
        super::managed_probe_tests::stop_listening(tcp);
        assert!(
            !managed_uid_probe(&targets, deadline(), &mut record, (23012, 23012), run).unwrap()
        );
        let before = records.get();
        assert!(managed_uid_probe(
            &targets,
            deadline(),
            &mut record,
            (23012, 23012),
            |_, _, _| Err(io::Error::other("failed"))
        )
        .is_err());
        assert_eq!(records.get(), before);
        let targets = managed_probe::Targets {
            unix: vec![],
            tcp: vec![addr],
        };
        let before = calls.get();
        assert!(
            !managed_uid_probe(&targets, deadline(), &mut record, (23012, 23012), run).unwrap()
        );
        assert_eq!(calls.get(), before);
        assert!(
            managed_uid_probe(&targets, Instant::now(), &mut record, (23012, 23012), run).is_err()
        );
    }

    #[test]
    #[ignore = "需要 Linux root；只在主機第 14 步與 CI root-mode 步驟執行"]
    fn root_uid_socket_permissions() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = dir.path().join("socket");
        let _listener = UnixListener::bind(&path).unwrap();
        let targets = managed_probe::Targets {
            unix: vec![path.clone()],
            tcp: vec![],
        };
        let run = crate::platform::unix::run_as_uid;
        let probe = || {
            managed_uid_probe(
                &targets,
                Instant::now() + Duration::from_secs(2),
                &mut |_| Ok(()),
                (23012, 23012),
                run,
            )
            .unwrap()
        };
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let gid = status
            .lines()
            .find_map(|line| line.strip_prefix("Groups:"))
            .unwrap()
            .split_whitespace()
            .filter_map(|g| g.parse::<u32>().ok())
            .find(|g| *g != 23012)
            .unwrap_or(0);
        std::os::unix::fs::chown(&path, None, Some(gid)).unwrap();
        for (mode, expected) in [(0o666, true), (0o600, false), (0o660, false)] {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(probe(), expected);
        }
        assert!(managed_probe::probe(
            &targets,
            Instant::now() + Duration::from_secs(2),
            &mut |_| Ok(())
        )
        .unwrap());
    }
}
