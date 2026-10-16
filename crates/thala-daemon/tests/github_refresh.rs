#![cfg(all(feature = "test-support", unix))]

mod common;

use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use thala_daemon::config::ForgeAccessRecord;
use thala_daemon::github::{service_pending, ForgeError, ForgeFetchRecord, ForgePort};
use thala_domain::forge::{ForgeObjectKey, ForgeRefreshIntent, ForgeRefreshReason};
use thala_domain::ids::{ClaimId, JobId, Seq};
use thala_domain::job::JobRef;
use thala_domain::projection::{
    InspectTarget, MonitorCursor, MonitorProtocolVersion, MonitorQuery, MonitorRequest,
};

const CRASH_CHILD: &str = "THALA_TEST_FORGE_CRASH_CHILD";
const STATE_DB: &str = "THALA_TEST_FORGE_CRASH_DB";
const SCENARIO: &str = "THALA_TEST_FORGE_CRASH_SCENARIO";
const LOG: &str = "THALA_TEST_FORGE_CRASH_LOG";
const SOCKET_INTEGRATION: &str = "THALA_RUN_SOCKET_INTEGRATION";

#[test]
fn x8_monitor_queries_never_call_forge() {
    use std::os::unix::fs::{symlink, MetadataExt};

    if std::env::var_os(SOCKET_INTEGRATION).is_none() {
        eprintln!(
            "DEFERRED: set {SOCKET_INTEGRATION}=1 in a Unix-socket-capable CI/container environment"
        );
        return;
    }
    let runtime = common::TestRuntime::new().expect("create isolated daemon runtime");
    let mut config = common::daemon_config(&runtime).expect("create daemon configuration");
    let fake_bin = runtime.root.path().join("fake-gh-bin");
    std::fs::create_dir(&fake_bin).expect("create fake gh PATH directory");
    symlink(env!("CARGO_BIN_EXE_thala-fake-gh"), fake_bin.join("gh"))
        .expect("install fake gh as gh in isolated PATH");
    let scenario = runtime.root.path().join("daemon-gh-scenario.json");
    let log = runtime.root.path().join("daemon-gh-calls.jsonl");
    std::fs::write(
        &scenario,
        serde_json::to_vec(&serde_json::json!({
            "responses": [{
                "status": 200,
                "etag": "daemon-periodic",
                "body": {"resources": {"core": {"remaining": 1}}}
            }]
        }))
        .expect("serialize daemon fake-gh scenario"),
    )
    .expect("write daemon fake-gh scenario");
    let credential_root = runtime.root.path().join("forge-credentials");
    config.paths.credential_source_dir = credential_root.to_string_lossy().into_owned();
    let forge_directory = credential_root.join("forge");
    std::fs::create_dir_all(&forge_directory).expect("create isolated forge credentials");
    std::fs::write(forge_directory.join("token"), "fixture-token\n")
        .expect("write isolated forge token");
    let owner = std::fs::metadata(&credential_root).expect("read fixture credential owner");
    config.forge_uid = Some((owner.uid(), owner.gid()));
    config.forge = Some(ForgeAccessRecord {
        repo_slug: "example/thala".into(),
        token_file: "forge/token".into(),
        hourly_request_limit: 5,
        periodic_secs: 600,
    });
    config.tick_interval_ms = 10;
    let inherited_path = config
        .inherited_env
        .get("PATH")
        .expect("test configuration supplies PATH");
    let path_entries = std::iter::once(fake_bin.clone())
        .chain(std::env::split_paths(inherited_path))
        .collect::<Vec<_>>();
    let path = std::env::join_paths(path_entries)
        .expect("build fake-gh PATH")
        .to_string_lossy()
        .into_owned();
    config.inherited_env.insert("PATH".into(), path);
    config.inherited_env.insert(
        "THALA_FAKE_GH_SCENARIO".into(),
        scenario.to_string_lossy().into_owned(),
    );
    config.inherited_env.insert(
        "THALA_FAKE_GH_LOG".into(),
        log.to_string_lossy().into_owned(),
    );

    let mut daemon = common::daemon::spawn_daemon(&runtime, &config)
        .expect("start daemon with configured forge worker");
    assert!(
        common::poll_until(Duration::from_secs(10), || log.is_file()),
        "scheduled forge worker did not reach fake gh: {}",
        common::daemon::core_restart_diagnostic(&mut daemon, &runtime)
    );
    let calls_before = std::fs::read_to_string(&log).expect("read fake-gh invocation log");
    assert_eq!(
        calls_before.lines().count(),
        1,
        "periodic provider refresh is coalesced"
    );
    let call: serde_json::Value = serde_json::from_str(calls_before.lines().next().unwrap())
        .expect("fake-gh call record is JSON");
    assert_eq!(call["token_present"], true);

    for _ in 0..1_000 {
        for query in [
            MonitorQuery::Status { claim: None },
            MonitorQuery::Inspect {
                claim: ClaimId::from("missing-forge-claim"),
                target: InspectTarget::Job(JobRef {
                    job: JobId::from("missing-forge-job"),
                    attempt: 1,
                }),
            },
            MonitorQuery::Events {
                after: MonitorCursor(0),
                limit: 10,
            },
        ] {
            thala_daemon::monitor::client::request(
                &config.paths.monitor_endpoint,
                &MonitorRequest {
                    protocol: MonitorProtocolVersion(2),
                    query,
                },
            )
            .expect("monitor query remains local and responsive");
        }
    }
    let calls_after = std::fs::read_to_string(&log).expect("re-read fake-gh invocation log");
    assert_eq!(
        calls_after.lines().count(),
        calls_before.lines().count(),
        "status, inspect, and events queries must not spawn forge work"
    );
}

#[test]
fn x8_forge_request_counted_before_spawn_survives_crash() {
    if std::env::var_os(CRASH_CHILD).is_some() {
        crash_after_fake_gh_returns();
        return;
    }

    let directory = tempfile::tempdir().expect("create isolated forge crash fixture");
    let database = directory.path().join("state.db");
    let scenario = directory.path().join("gh-scenario.json");
    let log = directory.path().join("gh-calls.jsonl");
    drop(thala_store::connection::open_path(&database).expect("initialize durable store"));
    let connection = thala_store::connection::open_path(&database).expect("open durable store");
    thala_store::write::request_forge_refresh(
        &connection,
        &ForgeRefreshIntent {
            key: ForgeObjectKey("provider:github".into()),
            reason: ForgeRefreshReason::Dependency,
            claim: None,
            requested_seq: Seq(0),
        },
    )
    .expect("write one durable pending refresh");
    drop(connection);
    std::fs::write(
        &scenario,
        serde_json::to_vec(&serde_json::json!({
            "responses": [{
                "status": 200,
                "etag": "crash-fixture",
                "body": {"resources": {"core": {"remaining": 1}}}
            }]
        }))
        .expect("serialize fake gh scenario"),
    )
    .expect("write fake gh scenario");

    for attempt in 0..10 {
        let status = Command::new(std::env::current_exe().expect("find current test binary"))
            .args([
                "--exact",
                "x8_forge_request_counted_before_spawn_survives_crash",
                "--nocapture",
            ])
            .env(CRASH_CHILD, "1")
            .env(STATE_DB, &database)
            .env(SCENARIO, &scenario)
            .env(LOG, &log)
            .status()
            .expect("restart forge worker crash fixture");
        assert_eq!(
            status.success(),
            attempt >= 5,
            "only the five pre-reserved attempts may reach fake gh before the window is exhausted"
        );
    }

    let connection = thala_store::connection::open_path(&database).expect("reopen after crashes");
    let calls = std::fs::read_to_string(&log)
        .expect("fake gh recorded every external call")
        .lines()
        .count();
    let budget = thala_store::facts::load_external_api_budget(&connection, 1, 5, 3_600)
        .expect("read durable charged forge window");
    assert!(calls <= 5, "restarts must not exceed hourly limit: {calls}");
    assert!(
        budget.used_requests as usize >= calls,
        "every fake-gh call must have a committed pre-spawn charge"
    );
    assert_eq!(budget.used_requests, 5);
    assert_eq!(
        thala_store::facts::load_forge_refresh_requests(&connection, true)
            .expect("read still-pending dependency")
            .len(),
        1,
        "a crash before response accounting leaves only the dependent request pending"
    );
}

fn crash_after_fake_gh_returns() {
    let database = PathBuf::from(std::env::var_os(STATE_DB).expect("child database path"));
    let scenario = PathBuf::from(std::env::var_os(SCENARIO).expect("child scenario path"));
    let log = PathBuf::from(std::env::var_os(LOG).expect("child log path"));
    let connection = thala_store::connection::open_path(&database).expect("open durable store");
    let port = CrashAfterFakeGh { scenario, log };

    service_pending(&connection, &access(), 1, &port).expect("budget exhaustion is not an error");
}

fn access() -> ForgeAccessRecord {
    ForgeAccessRecord {
        repo_slug: "example/thala".into(),
        token_file: "unused-by-fixture".into(),
        hourly_request_limit: 5,
        periodic_secs: 0,
    }
}

struct CrashAfterFakeGh {
    scenario: PathBuf,
    log: PathBuf,
}

impl ForgePort for CrashAfterFakeGh {
    fn fetch(
        &self,
        _key: &ForgeObjectKey,
        _etag: Option<&str>,
    ) -> Result<ForgeFetchRecord, ForgeError> {
        let status = Command::new(env!("CARGO_BIN_EXE_thala-fake-gh"))
            .args(["api", "--include", "rate_limit"])
            .env_clear()
            .env("GH_TOKEN", "fixture-token")
            .env("THALA_FAKE_GH_SCENARIO", &self.scenario)
            .env("THALA_FAKE_GH_LOG", &self.log)
            .status()
            .map_err(|error| ForgeError::Spawn(error.to_string()))?;
        if !status.success() {
            return Err(ForgeError::Spawn(format!("fake gh exited with {status}")));
        }
        // This is the F-GH10 cut: the actual external command has returned and recorded its
        // observation, but no response/snapshot/ETag transaction has begun.
        std::process::abort()
    }
}
