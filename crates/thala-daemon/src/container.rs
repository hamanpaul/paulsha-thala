//! 容器模式的啟動檢查與 docker API 週期探測（規格 §5.2 第 2 步、D-12）。

use crate::config::{DaemonConfig, DeploymentKind};
use std::io;
use std::sync::OnceLock;

#[cfg(target_os = "linux")]
use std::net::ToSocketAddrs;
#[cfg(any(target_os = "linux", test))]
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
#[cfg(any(target_os = "linux", test))]
use std::time::Duration;

static ACTIVE_CONFIG: OnceLock<DaemonConfig> = OnceLock::new();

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

#[cfg(any(target_os = "linux", test))]
fn tcp_probe(address: SocketAddr, timeout: Duration) -> bool {
    TcpStream::connect_timeout(&address, timeout).is_ok()
}

/// Container startup steps 1–2 (M4 §5.2).
pub fn preflight(config: &DaemonConfig, runtime_instance_id_present: bool) -> io::Result<()> {
    let _ = ACTIVE_CONFIG.set(config.clone());
    if config.deployment != DeploymentKind::Container {
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        if let Err(error) = preflight_linux(config, runtime_instance_id_present) {
            let detail = error.to_string();
            eprintln!("container preflight failed: {detail}");
            let kind = if detail.contains("Docker API") || detail.contains("docker.sock") {
                "docker_api_reachable"
            } else {
                "uid_separation_unavailable"
            };
            if let Err(write_error) = record_preflight_doctor(config, kind, &detail) {
                eprintln!("container preflight doctor write failed: {write_error}");
            }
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
pub fn probe_tick() -> io::Result<()> {
    let Some(config) = ACTIVE_CONFIG.get() else {
        return Ok(());
    };
    if config.deployment != DeploymentKind::Container {
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        probe_tick_linux(config)
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(())
    }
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
    let docker_api_reachable = docker_api_reachable()?;
    record_docker_api_doctor(config, docker_api_reachable)?;
    if docker_api_reachable && !config.docker_api_reachable_ack {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Docker API is reachable from this container; close host TCP 2375/2376 or set docker_api_reachable_ack=true",
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn docker_api_reachable() -> io::Result<bool> {
    for socket in ["/var/run/docker.sock", "/run/docker.sock"] {
        if path_exists(socket)? {
            return Ok(true);
        }
    }
    let routes = std::fs::read_to_string("/proc/net/route")
        .map_err(|error| with_context(error, "cannot read /proc/net/route"))?;
    let mut targets = default_route_gateways(&routes);
    if let Ok(addresses) = ("host.docker.internal", 0).to_socket_addrs() {
        for address in addresses {
            if !targets.contains(&address.ip()) {
                targets.push(address.ip());
            }
        }
    }
    for target in targets {
        for port in [2375, 2376] {
            if tcp_probe(SocketAddr::new(target, port), Duration::from_secs(1)) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

#[cfg(target_os = "linux")]
#[derive(Default)]
struct ProbeState {
    last_probe: Option<std::time::Instant>,
    unavailable_count: u8,
}

#[cfg(target_os = "linux")]
fn probe_tick_linux(config: &crate::config::DaemonConfig) -> io::Result<()> {
    use std::sync::{Mutex, OnceLock};
    use std::time::Instant;

    static PROBE_STATE: OnceLock<Mutex<ProbeState>> = OnceLock::new();
    let probe_state = PROBE_STATE.get_or_init(|| Mutex::new(ProbeState::default()));
    let mut state = probe_state
        .lock()
        .map_err(|_| io::Error::other("Docker API probe state lock is poisoned"))?;
    let now = Instant::now();
    if state.last_probe.is_some_and(|last| {
        now.saturating_duration_since(last) < Duration::from_secs(config.docker_probe_secs)
    }) {
        return Ok(());
    }
    state.last_probe = Some(now);
    let reachable = docker_api_reachable()?;
    if reachable {
        state.unavailable_count = 0;
    } else {
        state.unavailable_count = state.unavailable_count.saturating_add(1).min(2);
    }
    let should_close_gate = state.unavailable_count >= 2;
    drop(state);

    if config.docker_api_reachable_ack {
        let connection = open_gate_connection(config)?;
        crate::gates::set_gate(&connection, "DockerApiReachable", false)?;
        record_docker_api_doctor(config, reachable)?;
    } else if reachable {
        let connection = open_gate_connection(config)?;
        crate::gates::set_gate(&connection, "DockerApiReachable", true)?;
        record_docker_api_doctor(config, true)?;
    } else if should_close_gate {
        let connection = open_gate_connection(config)?;
        crate::gates::set_gate(&connection, "DockerApiReachable", false)?;
        record_docker_api_doctor(config, false)?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn open_gate_connection(config: &crate::config::DaemonConfig) -> io::Result<rusqlite::Connection> {
    thala_store::connection::open_path(std::path::Path::new(&config.paths.state_db))
        .map_err(|error| io::Error::other(error.to_string()))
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
                "UID 65534 cannot read /proc/1/stat: {}",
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
fn record_preflight_doctor(
    config: &crate::config::DaemonConfig,
    kind: &str,
    detail: &str,
) -> io::Result<()> {
    if !std::path::Path::new(&config.paths.state_db).exists() {
        return Ok(());
    }
    write_doctor_entry(
        config,
        kind,
        Some(&format!("container preflight: {detail}")),
    )
}

#[cfg(target_os = "linux")]
fn record_docker_api_doctor(
    config: &crate::config::DaemonConfig,
    reachable: bool,
) -> io::Result<()> {
    if !std::path::Path::new(&config.paths.state_db).exists() {
        return Ok(());
    }
    let detail = "Docker API 可連；先 drain 或 down --crash，再關閉 host 端監聽";
    write_doctor_entry(config, "docker_api_reachable", reachable.then_some(detail))
}

#[cfg(target_os = "linux")]
fn write_doctor_entry(
    config: &crate::config::DaemonConfig,
    kind: &str,
    detail: Option<&str>,
) -> io::Result<()> {
    let path = std::path::Path::new(&config.paths.state_dir).join("daemon-doctor.json");
    let mut entries = if path.exists() {
        serde_json::from_slice::<Vec<serde_json::Value>>(&std::fs::read(&path)?)
            .map_err(|error| invalid_data(format!("daemon-doctor.json is invalid: {error}")))?
    } else {
        Vec::new()
    };
    entries.retain(|entry| entry.get("kind").and_then(serde_json::Value::as_str) != Some(kind));
    if let Some(detail) = detail {
        entries.push(serde_json::json!({
            "kind": kind,
            "claim": null,
            "job": null,
            "detail": detail,
        }));
    }
    crate::envelope_io::write_json_atomic(&path, &entries)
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
}
