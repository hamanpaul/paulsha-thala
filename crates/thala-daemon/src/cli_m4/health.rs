//! `thala health`（規格 §5.3）。只讀檔案、monitor 與狀態庫，不寫任何狀態。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::cli::CliError;
use crate::config::DaemonConfig;
use thala_domain::job::JobIsolation;
use thala_domain::projection::{
    DoctorEntry, DoctorKind, MonitorProtocolVersion, MonitorQuery, MonitorReply, MonitorRequest,
};
use thala_domain::release::{
    DispatchGateReason, InitHealthRecord, InitStateKind, RefreshFreshnessRecord, RefreshKind,
};

const READY_GRACE_SECS: u64 = 120;
const STORAGE_FAULT_UNHEALTHY_SECS: u64 = 60;
const DISK_SAMPLE_PERIOD_SECS: u64 = 300;
const OVERDUE_PERIODS: u64 = 3;

/// `thala health [--quiet]`。
#[derive(Debug, clap::Args)]
pub(crate) struct HealthArgs {
    /// docker HEALTHCHECK 使用；仍以退出碼區分 healthy／degraded／unhealthy。
    #[arg(long)]
    quiet: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HealthClass {
    Healthy,
    Unhealthy(&'static str),
    Degraded(&'static str),
}

/// 規格 §4.11 的儲存故障閂。私有解析，不新增 pub 型別。
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct StorageFaultFile {
    first_unix: u64,
    #[allow(dead_code)]
    last_unix: u64,
    #[allow(dead_code)]
    writer: String,
    #[allow(dead_code)]
    errno_class: String,
    #[allow(dead_code)]
    detail: String,
    #[allow(dead_code)]
    consecutive_failures: u32,
}

/// 執行 `thala health`。
pub(crate) fn run(
    args: &HealthArgs,
    config: &DaemonConfig,
    environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    match classify_runtime(config, environment)? {
        HealthClass::Healthy => Ok(if args.quiet {
            String::new()
        } else {
            "healthy".to_owned()
        }),
        HealthClass::Unhealthy(detail) => Err(CliError::Health { code: 1, detail }),
        HealthClass::Degraded(detail) => Err(CliError::Health { code: 2, detail }),
    }
}

fn classify_runtime(
    config: &DaemonConfig,
    environment: &BTreeMap<String, String>,
) -> Result<HealthClass, CliError> {
    let now = SystemTime::now();
    let now_unix = now
        .duration_since(UNIX_EPOCH)
        .map_err(|_| CliError::Io)?
        .as_secs();
    let run_dir = run_dir(environment);
    let state_dir = PathBuf::from(&config.paths.state_dir);

    let init = read_init(&run_dir.join("init-health.json"))?;
    if init.is_some_and(|record| record.state == InitStateKind::RestartsExhausted) {
        return Ok(HealthClass::Unhealthy("init 健康檔為 restarts_exhausted"));
    }
    let age = file_age_secs(&run_dir.join("instance-id"), now);
    let ready = state_dir.join("daemon-ready.json").is_file();
    if age.is_some_and(|secs| secs > READY_GRACE_SECS) && !ready {
        return Ok(HealthClass::Unhealthy(
            "容器啟動超過 120 秒仍無 daemon-ready",
        ));
    }

    let doctor = read_doctor(
        &state_dir.join("daemon-doctor.json"),
        &config.paths.monitor_endpoint,
    )?;
    if let Some(detail) = unhealthy_doctor(&doctor) {
        return Ok(HealthClass::Unhealthy(detail));
    }

    let started_unix = now_unix.saturating_sub(
        age.or_else(|| file_age_secs(&state_dir.join("daemon-ready.json"), now))
            .unwrap_or_default(),
    );
    let (gates, mut refresh, connection) = read_store(config)?;
    if open_gate(&gates, DispatchGateReason::DockerApiReachable) {
        return Ok(HealthClass::Unhealthy("DockerApiReachable gate 未關閉"));
    }
    let fault_age = read_storage_fault(&run_dir.join("storage-fault.json"), now_unix)?;
    let fault_health = storage_fault_health(fault_age);
    if matches!(fault_health, HealthClass::Unhealthy(_)) {
        return Ok(fault_health);
    }

    let isolation = monitor_isolation(config)?;

    if let Some(detail) = degraded_gate(&gates) {
        return Ok(HealthClass::Degraded(detail));
    }
    let forge_overdue = if config.forge_not_applicable(isolation) {
        refresh.retain(|record| record.kind != RefreshKind::ForgeRefresh);
        false
    } else if let Some(connection) = connection {
        repo_forge_overdue(&connection, config, now_unix, started_unix)?
    } else {
        false
    };
    if forge_overdue || refresh_overdue(config, &refresh, now_unix, started_unix) {
        return Ok(HealthClass::Degraded("刷新逾期"));
    }
    if matches!(fault_health, HealthClass::Degraded(_)) {
        return Ok(fault_health);
    }
    if doctor
        .iter()
        .any(|entry| entry.kind == DoctorKind::ApiBudgetExhausted)
    {
        return Ok(HealthClass::Degraded("doctor 有 ApiBudgetExhausted"));
    }
    Ok(HealthClass::Healthy)
}

fn storage_fault_health(age: Option<u64>) -> HealthClass {
    match age {
        Some(age) if age > STORAGE_FAULT_UNHEALTHY_SECS => {
            HealthClass::Unhealthy("儲存故障閂超過 60 秒")
        }
        Some(_) => HealthClass::Degraded("儲存故障閂在 60 秒以內"),
        None => HealthClass::Healthy,
    }
}

fn run_dir(environment: &BTreeMap<String, String>) -> PathBuf {
    environment
        .get("THALA_RUN_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/run/thala"))
}

fn read_init(path: &Path) -> Result<Option<InitHealthRecord>, CliError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(health_unhealthy("init 健康檔無法讀取")),
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| health_unhealthy("init 健康檔無法讀取"))
}

fn read_doctor(path: &Path, endpoint: &str) -> Result<Vec<DoctorEntry>, CliError> {
    doctor_from_read(fs::read(path), || {
        crate::monitor::client::request(
            endpoint,
            &MonitorRequest {
                protocol: MonitorProtocolVersion(3),
                query: MonitorQuery::Doctor,
            },
        )
    })
}

fn doctor_from_read(
    read: std::io::Result<Vec<u8>>,
    request: impl FnOnce() -> std::io::Result<MonitorReply>,
) -> Result<Vec<DoctorEntry>, CliError> {
    let bytes = match read {
        Ok(bytes) => bytes,
        // Before the first daemon snapshot there are no doctor entries. The
        // remaining ready/monitor checks still determine health (§5.3).
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        // In a container the daemon writes root:root 0640. Core obtains the
        // entries through the daemon's existing read-only Doctor query; the
        // snapshot's ownership and permissions remain unchanged.
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            return match request() {
                Ok(MonitorReply::Doctor(view)) => Ok(view.entries),
                _ => Err(health_unhealthy("doctor 紀錄無法透過 monitor 讀取")),
            };
        }
        Err(_) => return Err(health_unhealthy("doctor 紀錄無法讀取")),
    };
    serde_json::from_slice(&bytes).map_err(|_| health_unhealthy("doctor 紀錄無法讀取"))
}

fn read_storage_fault(path: &Path, now_unix: u64) -> Result<Option<u64>, CliError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(health_unhealthy("儲存故障紀錄無法讀取")),
    };
    let record: StorageFaultFile =
        serde_json::from_slice(&bytes).map_err(|_| health_unhealthy("儲存故障紀錄無法讀取"))?;
    Ok(Some(now_unix.saturating_sub(record.first_unix)))
}

type StoreSnapshot = (
    Vec<thala_domain::release::DispatchGateRecord>,
    Vec<RefreshFreshnessRecord>,
    Option<thala_store::connection::StoreConnectionReceipt>,
);

fn read_store(config: &DaemonConfig) -> Result<StoreSnapshot, CliError> {
    let path = Path::new(&config.paths.state_db);
    if !path.is_file() {
        return Ok(StoreSnapshot::default());
    }
    let connection = thala_store::connection::open_read_only(path)
        .map_err(|_| health_unhealthy("狀態庫無法讀取"))?;
    let gates = thala_store::facts::load_open_dispatch_gates(&connection)
        .map_err(|_| health_unhealthy("狀態庫無法讀取"))?;
    let refresh = thala_store::facts::load_refresh_freshness(&connection)
        .map_err(|_| health_unhealthy("狀態庫無法讀取"))?;
    Ok((gates, refresh, Some(connection)))
}

fn repo_forge_overdue(
    connection: &rusqlite::Connection,
    config: &DaemonConfig,
    now_unix: u64,
    started_unix: u64,
) -> Result<bool, CliError> {
    // 共用 worker 的全域紀錄不能代表每個 repo。只看各自定期刷新的 provider 鍵。
    for repo in &config.repos {
        let Some(forge) = repo
            .forge
            .as_ref()
            .filter(|forge| crate::github::forge_enabled(forge) && forge.periodic_secs > 0)
        else {
            continue;
        };
        let baseline =
            thala_store::forge::provider_refresh_baseline(connection, &repo.repo_id, started_unix)
                .map_err(|_| health_unhealthy("狀態庫無法讀取"))?;
        if baseline.is_some_and(|last| {
            now_unix.saturating_sub(last) > forge.periodic_secs.saturating_mul(OVERDUE_PERIODS)
        }) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn unhealthy_doctor(entries: &[DoctorEntry]) -> Option<&'static str> {
    for entry in entries {
        let detail = match entry.kind {
            DoctorKind::CoreRestartsExhausted => "doctor 有 CoreRestartsExhausted",
            DoctorKind::ReleaseIncompatible => "doctor 有 ReleaseIncompatible",
            // M5 出關整合修正包 P10a：docker 探測沒有結果時的 `warning:` 提示沿用 DockerApiReachable，
            // 不代表可連線，不得讓 health 轉為 unhealthy；可連線與確認時的項目都以 `error:` 開頭。
            DoctorKind::DockerApiReachable if entry.detail.starts_with("error:") => {
                "doctor 有 DockerApiReachable"
            }
            _ => continue,
        };
        return Some(detail);
    }
    None
}

fn open_gate(
    gates: &[thala_domain::release::DispatchGateRecord],
    reason: DispatchGateReason,
) -> bool {
    gates
        .iter()
        .any(|gate| gate.reason == reason && gate.closed_seq.is_none())
}

fn degraded_gate(gates: &[thala_domain::release::DispatchGateRecord]) -> Option<&'static str> {
    if open_gate(gates, DispatchGateReason::Drain) {
        return Some("Drain gate 未關閉");
    }
    if open_gate(gates, DispatchGateReason::DiskCritical) {
        return Some("DiskCritical gate 未關閉");
    }
    if open_gate(gates, DispatchGateReason::ReleaseSwitch) {
        return Some("ReleaseSwitch gate 未關閉");
    }
    if open_gate(gates, DispatchGateReason::HostDiskLow) {
        return Some("HostDiskLow gate 未關閉");
    }
    None
}

fn refresh_overdue(
    config: &DaemonConfig,
    records: &[RefreshFreshnessRecord],
    now_unix: u64,
    started_unix: u64,
) -> bool {
    [
        RefreshKind::AgentDiscovery,
        RefreshKind::CredentialPoll,
        RefreshKind::DiskSample,
        RefreshKind::DockerApiProbe,
    ]
    .into_iter()
    .chain(
        records
            .iter()
            .any(|record| record.kind == RefreshKind::ForgeRefresh)
            .then_some(RefreshKind::ForgeRefresh),
    )
    .any(|kind| {
        let Some(period) = period_secs(config, kind) else {
            return false;
        };
        let baseline = records
            .iter()
            .find(|record| record.kind == kind)
            .and_then(|record| record.last_ok_unix)
            .unwrap_or(started_unix);
        now_unix.saturating_sub(baseline) > period.saturating_mul(OVERDUE_PERIODS)
    })
}

fn period_secs(config: &DaemonConfig, kind: RefreshKind) -> Option<u64> {
    match kind {
        RefreshKind::AgentDiscovery => Some(config.discovery_interval_secs),
        RefreshKind::CredentialPoll => Some(config.credential_poll_secs),
        RefreshKind::ForgeRefresh if !config.repos.is_empty() => None,
        RefreshKind::ForgeRefresh => config
            .forge
            .as_ref()
            .map(|forge| forge.periodic_secs)
            .filter(|period| *period > 0),
        RefreshKind::DiskSample => Some(DISK_SAMPLE_PERIOD_SECS),
        RefreshKind::DockerApiProbe if config.seeds_builtin_release() => {
            Some(config.docker_probe_secs)
        }
        RefreshKind::DockerApiProbe => None,
    }
}

fn monitor_isolation(config: &DaemonConfig) -> Result<Option<JobIsolation>, CliError> {
    let request = MonitorRequest {
        protocol: MonitorProtocolVersion(3),
        query: MonitorQuery::Status { claim: None },
    };
    match crate::monitor::client::request(&config.paths.monitor_endpoint, &request) {
        Ok(MonitorReply::Status(status)) => Ok(status.runtime.isolation),
        _ => Err(health_unhealthy("monitor 無回應")),
    }
}

fn file_age_secs(path: &Path, now: SystemTime) -> Option<u64> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    Some(now.duration_since(modified).unwrap_or_default().as_secs())
}

fn health_unhealthy(detail: &'static str) -> CliError {
    CliError::Health { code: 1, detail }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    // F-INIT6: the daemon's root-owned 0640 snapshot is read via its monitor,
    // without granting Core direct file access or losing unhealthy doctor entries.
    #[test]
    fn s17c_1_health_core_reads_private_doctor_via_monitor() {
        for (entries, expected) in [
            (vec![], None),
            (
                vec![DoctorEntry {
                    kind: DoctorKind::CoreRestartsExhausted,
                    claim: None,
                    job: None,
                    detail: "error: Core exhausted".into(),
                }],
                Some("doctor 有 CoreRestartsExhausted"),
            ),
        ] {
            let reply = serde_json::from_value(serde_json::json!({
                "doctor": {
                    "orphan_worktrees": 0, "residual_local_branches": 0,
                    "temporary_refs": 0, "candidate_refs": 0, "entries": entries
                }
            }))
            .unwrap();
            let doctor = doctor_from_read(Err(std::io::ErrorKind::PermissionDenied.into()), || {
                Ok(reply)
            })
            .expect("Core must obtain the daemon-owned snapshot through monitor Doctor");
            assert_eq!(unhealthy_doctor(&doctor), expected);
        }
    }

    /// M5 出關整合修正包 P10a：DockerApiReachable 只有 `error:` 明細（可連線或已確認）才讓 health 不健康；
    /// 探測沒有結果的 `warning:` 提示不影響 health。
    #[test]
    fn m5_p10a_docker_probe_warning_does_not_make_health_unhealthy() {
        let entry = |detail: &str| DoctorEntry {
            kind: DoctorKind::DockerApiReachable,
            claim: None,
            job: None,
            detail: detail.into(),
        };
        assert_eq!(
            unhealthy_doctor(&[entry("error: Docker API is reachable from this container")]),
            Some("doctor 有 DockerApiReachable")
        );
        assert_eq!(
            unhealthy_doctor(&[entry(
                "warning: Docker API probe did not complete (store busy)"
            )]),
            None
        );
    }

    #[test]
    fn accepted_docker_api_does_not_make_health_unhealthy() {
        let entry = DoctorEntry {
            kind: DoctorKind::DockerApiReachable,
            claim: None,
            job: None,
            detail: "accepted: owner accepted".into(),
        };
        assert_eq!(unhealthy_doctor(&[entry]), None);
    }

    #[test]
    fn s17c_1_health_private_doctor_without_monitor_is_unhealthy() {
        for reply in [
            Err(std::io::ErrorKind::ConnectionRefused.into()),
            Ok(MonitorReply::Error(
                thala_domain::projection::MonitorError::NotFound,
            )),
        ] {
            let result =
                doctor_from_read(Err(std::io::ErrorKind::PermissionDenied.into()), || reply);
            assert!(matches!(result, Err(CliError::Health { code: 1, .. })));
        }
    }

    #[test]
    fn s17c_1_health_missing_doctor_is_empty_but_malformed_is_unhealthy() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("daemon-doctor.json");
        assert!(read_doctor(&path, "unused").unwrap().is_empty());
        assert!(!path.exists(), "health must not create a missing snapshot");
        fs::write(&path, b"[]").unwrap();
        assert!(read_doctor(&path, "unused").unwrap().is_empty());
        fs::write(&path, b"invalid doctor JSON").unwrap();
        assert!(matches!(
            read_doctor(&path, "unused"),
            Err(CliError::Health { code: 1, .. })
        ));
    }

    // F-INIT6: repeated first-refresh failures cannot remain green forever.
    #[test]
    fn health_never_successful_and_missing_refresh_expire_from_runtime_start() {
        let directory = tempfile::tempdir().unwrap();
        let config = config(directory.path());
        let records = vec![RefreshFreshnessRecord {
            kind: RefreshKind::CredentialPoll,
            last_ok_unix: None,
            last_error: Some("unavailable".into()),
        }];
        assert!(refresh_overdue(&config, &records, 1000, 1));
        assert!(refresh_overdue(&config, &[], 1000, 1));
        assert!(!refresh_overdue(&config, &records, 10, 1));
    }

    #[test]
    fn health_only_requires_enabled_docker_probe_freshness() {
        let directory = tempfile::tempdir().unwrap();
        let mut config = config(directory.path());
        let records: Vec<_> = [
            RefreshKind::AgentDiscovery,
            RefreshKind::CredentialPoll,
            RefreshKind::DiskSample,
        ]
        .into_iter()
        .map(|kind| RefreshFreshnessRecord {
            kind,
            last_ok_unix: Some(1000),
            last_error: None,
        })
        .collect();
        assert!(!refresh_overdue(&config, &records, 1000, 1));
        config.deployment = crate::config::DeploymentKind::Container;
        assert!(refresh_overdue(&config, &records, 1000, 1));
    }

    #[test]
    fn managed_local_docker_probe_freshness_applies_to_both_core_uid_modes() {
        let directory = tempfile::tempdir().unwrap();
        let mut config = config(directory.path());
        config.managed_release = true;
        config.core_uid = None;
        config.docker_probe_secs = 10;
        let records: Vec<_> = [
            RefreshKind::AgentDiscovery,
            RefreshKind::CredentialPoll,
            RefreshKind::DiskSample,
            RefreshKind::DockerApiProbe,
        ]
        .into_iter()
        .map(|kind| RefreshFreshnessRecord {
            kind,
            last_ok_unix: Some(if kind == RefreshKind::DockerApiProbe {
                100
            } else {
                131
            }),
            last_error: None,
        })
        .collect();
        for core_uid in [None, Some((123, 123))] {
            config.core_uid = core_uid;
            assert!(!refresh_overdue(&config, &records, 130, 100));
            assert!(refresh_overdue(&config, &records, 131, 100));
        }
        config.core_uid = None;
        config.managed_release = false;
        assert!(!refresh_overdue(&config, &records, 131, 100));
    }

    #[test]
    fn health_does_not_expire_forge_without_freshness_records() {
        let directory = tempfile::tempdir().unwrap();
        let mut config = config(directory.path());
        config.forge = Some(crate::config::ForgeAccessRecord {
            repo_slug: "example/project".into(),
            token_file: "forge-token".into(),
            hourly_request_limit: 10,
            periodic_secs: 100,
        });
        let records: Vec<_> = [
            RefreshKind::AgentDiscovery,
            RefreshKind::CredentialPoll,
            RefreshKind::DiskSample,
        ]
        .into_iter()
        .map(|kind| RefreshFreshnessRecord {
            kind,
            last_ok_unix: Some(1302),
            last_error: None,
        })
        .collect();

        assert!(!refresh_overdue(&config, &records, 1302, 1));
    }

    #[test]
    fn health_does_not_use_daemon_start_as_forge_freshness_baseline() {
        let directory = tempfile::tempdir().unwrap();
        let mut config = config(directory.path());
        config.forge = Some(crate::config::ForgeAccessRecord {
            repo_slug: "example/project".into(),
            token_file: "forge-token".into(),
            hourly_request_limit: 10,
            periodic_secs: 3600,
        });
        let records: Vec<_> = [
            RefreshKind::AgentDiscovery,
            RefreshKind::CredentialPoll,
            RefreshKind::DiskSample,
        ]
        .into_iter()
        .map(|kind| RefreshFreshnessRecord {
            kind,
            last_ok_unix: Some(10_900),
            last_error: None,
        })
        .collect();

        // daemon 已啟動 3 小時以上，但尚無 forge 刷新紀錄不代表刷新停擺。
        assert!(!refresh_overdue(&config, &records, 10_900, 100));
    }

    #[test]
    fn health_ignores_forge_freshness_when_periodic_refresh_is_disabled() {
        let directory = tempfile::tempdir().unwrap();
        let mut config = config(directory.path());
        config.forge = Some(crate::config::ForgeAccessRecord {
            repo_slug: "example/project".into(),
            token_file: "forge-token".into(),
            hourly_request_limit: 10,
            periodic_secs: 0,
        });
        let records: Vec<_> = [
            RefreshKind::AgentDiscovery,
            RefreshKind::CredentialPoll,
            RefreshKind::DiskSample,
        ]
        .into_iter()
        .map(|kind| RefreshFreshnessRecord {
            kind,
            last_ok_unix: Some(1302),
            last_error: None,
        })
        .chain([RefreshFreshnessRecord {
            kind: RefreshKind::ForgeRefresh,
            last_ok_unix: None,
            last_error: Some("refresh failed".into()),
        }])
        .collect();

        assert!(!refresh_overdue(&config, &records, 1302, 1));
    }

    #[test]
    fn health_expires_forge_with_stale_freshness_record() {
        let directory = tempfile::tempdir().unwrap();
        let mut config = config(directory.path());
        config.forge = Some(crate::config::ForgeAccessRecord {
            repo_slug: "example/project".into(),
            token_file: "forge-token".into(),
            hourly_request_limit: 10,
            periodic_secs: 100,
        });
        let records: Vec<_> = [
            RefreshKind::AgentDiscovery,
            RefreshKind::CredentialPoll,
            RefreshKind::DiskSample,
        ]
        .into_iter()
        .map(|kind| RefreshFreshnessRecord {
            kind,
            last_ok_unix: Some(1302),
            last_error: None,
        })
        .chain([RefreshFreshnessRecord {
            kind: RefreshKind::ForgeRefresh,
            last_ok_unix: Some(1),
            last_error: None,
        }])
        .collect();

        assert!(refresh_overdue(&config, &records, 1302, 1));
    }

    #[test]
    fn health_uses_freshness_written_by_forge_service_and_detects_stoppage() {
        use crate::github::{ForgeError, ForgeFetchRecord, ForgePort};
        use thala_domain::forge::{ForgeObjectKey, ForgeRefreshIntent, ForgeRefreshReason};
        use thala_domain::ids::Seq;

        struct FailedForge;
        impl ForgePort for FailedForge {
            fn fetch(
                &self,
                _key: &ForgeObjectKey,
                _etag: Option<&str>,
            ) -> Result<ForgeFetchRecord, ForgeError> {
                Err(ForgeError::Timeout)
            }
        }

        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("state.db");
        let connection = thala_store::connection::open_path(&database).unwrap();
        thala_store::write::request_forge_refresh(
            &connection,
            &ForgeRefreshIntent {
                key: ForgeObjectKey("provider:github".into()),
                reason: ForgeRefreshReason::Periodic,
                claim: None,
                requested_seq: Seq(0),
            },
        )
        .unwrap();
        let access = crate::config::ForgeAccessRecord {
            repo_slug: "example/project".into(),
            token_file: "forge-token".into(),
            hourly_request_limit: 10,
            periodic_secs: 100,
        };
        crate::github::service_pending(&connection, &access, 1302, &FailedForge).unwrap();
        let records = thala_store::facts::load_refresh_freshness(&connection).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].kind, RefreshKind::ForgeRefresh);
        assert_eq!(records[0].last_ok_unix, None);
        assert_eq!(
            records[0].last_error.as_deref(),
            Some("forge refresh failed")
        );

        let mut config = config(directory.path());
        config.paths.state_db = database.to_string_lossy().into_owned();
        config.forge = Some(access);
        assert!(refresh_overdue(&config, &records, 1302, 1));

        struct SuccessfulForge;
        impl ForgePort for SuccessfulForge {
            fn fetch(
                &self,
                _key: &ForgeObjectKey,
                _etag: Option<&str>,
            ) -> Result<ForgeFetchRecord, ForgeError> {
                Ok(ForgeFetchRecord {
                    response: thala_domain::forge::ForgeResponseKind::NotFound,
                    etag: None,
                    body: None,
                    issue: None,
                    rate_limited: false,
                })
            }
        }
        let success_db = directory.path().join("successful.db");
        let success_connection = thala_store::connection::open_path(&success_db).unwrap();
        thala_store::write::request_forge_refresh(
            &success_connection,
            &ForgeRefreshIntent {
                key: ForgeObjectKey("provider:github".into()),
                reason: ForgeRefreshReason::Periodic,
                claim: None,
                requested_seq: Seq(0),
            },
        )
        .unwrap();
        crate::github::service_pending(
            &success_connection,
            config.forge.as_ref().unwrap(),
            1303,
            &SuccessfulForge,
        )
        .unwrap();
        let successful = thala_store::facts::load_refresh_freshness(&success_connection).unwrap();
        assert_eq!(successful[0].last_ok_unix, Some(1303));
        assert_eq!(successful[0].last_error, None);
        assert!(refresh_overdue(&config, &successful, 1604, 1));
    }

    fn config(root: &Path) -> DaemonConfig {
        let root = root.to_string_lossy().into_owned();
        serde_json::from_value(serde_json::json!({
            "paths": {
                "state_dir": root,
                "state_db": format!("{root}/state.db"),
                "runtime_root": root,
                "worktree_root": root,
                "isolation_root": root,
                "job_home_root": root,
                "skill_mount_root": root,
                "skills_root": root,
                "skill_cache_root": root,
                "credential_source_home": root,
                "monitor_endpoint": format!("{root}/missing.sock")
            },
            "repo_dir": root,
            "harness_tables": [],
            "persona_uids": {},
            "core_uid": null,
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
            "toolchain_executables": {}
        }))
        .expect("minimal config")
    }

    fn write_init(dir: &Path, state: InitStateKind) {
        let record = serde_json::json!({
            "format_version": 1,
            "runtime_instance_id": "runtime-wp4b",
            "state": state,
            "daemon_starts": 1,
            "window_restarts": 0,
            "last_exit": null,
            "updated_unix": 1
        });
        fs::write(
            dir.join("init-health.json"),
            serde_json::to_vec(&record).unwrap(),
        )
        .unwrap();
    }

    fn environment(run_dir: &Path) -> BTreeMap<String, String> {
        BTreeMap::from([("THALA_RUN_DIR".into(), run_dir.to_string_lossy().into())])
    }

    // A2-2：run_dir() 缺值或空字串回預設值，有值回注入值。
    #[test]
    fn a2_2_run_dir_default_and_injected() {
        let empty = BTreeMap::new();
        assert_eq!(run_dir(&empty), PathBuf::from("/run/thala"));
        let blank = BTreeMap::from([("THALA_RUN_DIR".to_string(), String::new())]);
        assert_eq!(run_dir(&blank), PathBuf::from("/run/thala"));
        let injected = Path::new("/synthetic-run/thala");
        assert_eq!(run_dir(&environment(injected)), injected);
    }

    // F-INIT6：exhausted 與逾時未 ready 為 unhealthy，且不寫檔。
    #[test]
    fn s17c_1_health_reports_unhealthy_on_exhausted_or_no_ready() {
        let state = tempfile::tempdir().unwrap();
        let run_dir = tempfile::tempdir().unwrap();
        let config = config(state.path());
        write_init(run_dir.path(), InitStateKind::RestartsExhausted);
        let before = fs::read(run_dir.path().join("init-health.json")).unwrap();
        let exhausted = run(
            &HealthArgs { quiet: false },
            &config,
            &environment(run_dir.path()),
        );
        assert!(matches!(exhausted, Err(CliError::Health { code: 1, .. })));
        assert_eq!(
            fs::read(run_dir.path().join("init-health.json")).unwrap(),
            before
        );

        let delayed = tempfile::tempdir().unwrap();
        write_init(delayed.path(), InitStateKind::Running);
        let instance = std::fs::File::create(delayed.path().join("instance-id")).unwrap();
        instance
            .set_modified(SystemTime::now() - Duration::from_secs(121))
            .unwrap();
        let not_ready = run(
            &HealthArgs { quiet: true },
            &config,
            &environment(delayed.path()),
        );
        assert!(matches!(not_ready, Err(CliError::Health { code: 1, .. })));
    }

    #[test]
    fn s17f_5_storage_eio_erofs_health_exit_codes_at_sixty_seconds() {
        assert_eq!(storage_fault_health(None), HealthClass::Healthy);
        for age in [0, 1, 60] {
            assert_eq!(
                storage_fault_health(Some(age)),
                HealthClass::Degraded("儲存故障閂在 60 秒以內")
            );
        }
        assert_eq!(
            storage_fault_health(Some(61)),
            HealthClass::Unhealthy("儲存故障閂超過 60 秒")
        );
    }

    #[test]
    fn health_storage_fault_age_splits_degraded_and_unhealthy() {
        let state = tempfile::tempdir().unwrap();
        let config = config(state.path());
        let run_dir = tempfile::tempdir().unwrap();
        write_init(run_dir.path(), InitStateKind::Running);
        fs::write(state.path().join("daemon-ready.json"), b"{}\n").unwrap();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let fault = serde_json::json!({
            "first_unix": now.saturating_sub(10),
            "last_unix": now,
            "writer": "state",
            "errno_class": "enospc",
            "detail": "disk",
            "consecutive_failures": 1
        });
        fs::write(
            run_dir.path().join("storage-fault.json"),
            serde_json::to_vec(&fault).unwrap(),
        )
        .unwrap();
        // Monitor is missing, so a fault inside 60s is still reached only after monitor.
        // Force the latch itself by classifying with a replied monitor via the file age path:
        // a fault older than 60s is unhealthy before the monitor call.
        let old = serde_json::json!({
            "first_unix": now.saturating_sub(61),
            "last_unix": now,
            "writer": "state",
            "errno_class": "eio",
            "detail": "io",
            "consecutive_failures": 2
        });
        fs::write(
            run_dir.path().join("storage-fault.json"),
            serde_json::to_vec(&old).unwrap(),
        )
        .unwrap();
        let class = run(
            &HealthArgs { quiet: false },
            &config,
            &environment(run_dir.path()),
        );
        assert!(matches!(
            class,
            Err(CliError::Health {
                code: 1,
                detail: "儲存故障閂超過 60 秒"
            })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn health_open_drain_is_degraded_when_monitor_replies() {
        let state = tempfile::tempdir().unwrap();
        let run_dir = tempfile::tempdir().unwrap();
        let mut config = config(state.path());
        let endpoint = state.path().join("monitor.sock");
        config.paths.monitor_endpoint = endpoint.to_string_lossy().into();
        write_init(run_dir.path(), InitStateKind::Running);
        fs::write(run_dir.path().join("instance-id"), b"runtime").unwrap();
        fs::write(state.path().join("daemon-ready.json"), b"{}\n").unwrap();
        let database = state.path().join("state.db");
        let connection = thala_store::connection::open_path(&database).unwrap();
        thala_store::write::set_dispatch_gate(
            &connection,
            DispatchGateReason::Drain,
            "down",
            "reason=down",
            true,
        )
        .unwrap();
        drop(connection);
        let listener = std::os::unix::net::UnixListener::bind(&endpoint).unwrap();
        let server = std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut stream, _) = listener.accept().unwrap();
            let mut byte = [0_u8; 1];
            loop {
                if stream.read(&mut byte).ok().filter(|n| *n == 1).is_none() {
                    break;
                }
                if byte[0] == b'\n' {
                    break;
                }
            }
            stream
                .write_all(
                    br#"{"status":{"claims":[],"runtime":{"runtime_instance_id":null,"isolation":null,"agents":[],"skills":null,"tick":null},"degraded":false}}"#,
                )
                .unwrap();
            stream.write_all(b"\n").unwrap();
        });
        let class = run(
            &HealthArgs { quiet: false },
            &config,
            &environment(run_dir.path()),
        );
        server.join().unwrap();
        assert!(
            matches!(
                class,
                Err(CliError::Health {
                    code: 2,
                    detail: "Drain gate 未關閉"
                })
            ),
            "{class:?}"
        );
    }
}
