#![cfg(all(feature = "test-support", unix))]

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

use thala_daemon::config::ForgeAccessRecord;
use thala_daemon::github::{service_pending, ForgeError, ForgeFetchRecord, ForgePort};
use thala_domain::forge::{ForgeObjectKey, ForgeRefreshIntent, ForgeRefreshReason};
use thala_domain::git_operation::{GitOperation, GitOperationKind, GitOperationResult};
use thala_domain::ids::{AcceptanceCriterionId, ClaimId, JobId, OperationId, Seq};
use thala_domain::job::JobRef;
use thala_domain::projection::{
    InspectTarget, MonitorCursor, MonitorProtocolVersion, MonitorQuery, MonitorRequest,
};
use thala_domain::snapshot::SnapshotKind;
use thala_domain::spec::{AcceptanceCriterion, GherkinScenario, VerificationKind};
use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

const CRASH_CHILD: &str = "THALA_TEST_FORGE_CRASH_CHILD";
const STATE_DB: &str = "THALA_TEST_FORGE_CRASH_DB";
const SCENARIO: &str = "THALA_TEST_FORGE_CRASH_SCENARIO";
const LOG: &str = "THALA_TEST_FORGE_CRASH_LOG";

#[test]
fn x8_monitor_queries_never_call_forge() {
    use std::os::unix::fs::{symlink, MetadataExt};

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
                "body": {"number": 42, "head": {"sha": "fixture-pr-head"}, "state": "open"}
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
        periodic_secs: 0,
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
    config.core_uid = None;
    config.persona_uids.clear();
    std::fs::File::create(&config.paths.state_db).unwrap();
    let dependent_claim = persist_forge_dependent_claim(&runtime);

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
    assert_eq!(
        call["args"].as_array().unwrap().last().unwrap().as_str(),
        Some("repos/example/thala/pulls/42"),
        "the one worker request must come from the persisted dependent PR claim"
    );
    let connection = thala_store::connection::open_read_only(Path::new(&config.paths.state_db))
        .expect("read worker budget before local monitor queries");
    let requests_before = charged_requests(&connection);
    assert_eq!(requests_before, 1);
    drop(connection);

    for _ in 0..1_000 {
        for query in [
            MonitorQuery::Status { claim: None },
            MonitorQuery::Inspect {
                claim: dependent_claim.clone(),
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
                    protocol: MonitorProtocolVersion(3),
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
    let connection = thala_store::connection::open_read_only(Path::new(&config.paths.state_db))
        .expect("read worker budget after local monitor queries");
    assert_eq!(
        charged_requests(&connection),
        requests_before,
        "monitor queries must not charge forge_api_windows.requests"
    );
}

fn persist_forge_dependent_claim(runtime: &common::TestRuntime) -> ClaimId {
    let connection = common::launch::open_test_store(runtime).expect("open fixture store");
    let mut facts = ClaimFactsBuilder::new("github-monitor-dependent-claim").build();
    let criterion = AcceptanceCriterionId::from("pull-request-observation");
    facts.spec.acceptance_criteria.push(AcceptanceCriterion {
        id: criterion,
        statement: "the pull request observation is current".into(),
        verification: VerificationKind::GitSnapshot {
            kind: SnapshotKind::PullRequest,
        },
        gherkin: Vec::<GherkinScenario>::new(),
    });
    facts.git_operations.push(GitOperation {
        id: OperationId::from("fixture-create-pull-request"),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::CreatePullRequest,
        expected_source: None,
        expected_target: None,
        strategy: None,
        expected_result: None,
        ship_candidate: None,
        candidate: None,
        child_candidate: None,
        requested_seq: Seq(1),
        result: Some(GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: Some(42),
            resync: None,
            archive: None,
            completed_seq: Seq(2),
        }),
    });
    let claim = facts.claim.id.clone();
    write_claim_facts_fixture(&connection, &facts).expect("persist dependent PR claim fixture");
    thala_store::write::request_forge_refresh(
        &connection,
        &ForgeRefreshIntent {
            key: ForgeObjectKey("pr:example/thala#42".into()),
            reason: ForgeRefreshReason::Dependency,
            claim: Some(claim.clone()),
            requested_seq: Seq(0),
        },
    )
    .expect("request the persisted claim's PR observation");
    claim
}

#[test]
fn x8_manual_forge_refresh_writes_only_a_manual_request() {
    let runtime = common::TestRuntime::new().expect("create isolated CLI runtime");
    let config = common::daemon_config(&runtime).expect("create daemon configuration");

    let output = common::cli::run(&runtime, &config, &["refresh", "--forge", "--json"])
        .expect("invoke manual forge refresh");
    assert!(
        output.status.success(),
        "refresh --forge failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let connection = thala_store::connection::open_read_only(Path::new(&config.paths.state_db))
        .expect("open isolated state database");
    let requests = thala_store::facts::load_forge_refresh_requests(&connection, true)
        .expect("read manual forge request");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].key, ForgeObjectKey("provider:github".into()));
    assert_eq!(requests[0].reason, ForgeRefreshReason::Manual);
    let snapshots: u64 = connection
        .query_row("SELECT COUNT(*) FROM snapshots", [], |row| row.get(0))
        .expect("count snapshots");
    assert_eq!(snapshots, 0, "--forge must not refresh agents or skills");
}

#[test]
fn x8_slow_forge_does_not_delay_unrelated_ready_launch() {
    use std::collections::BTreeMap;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    use thala_domain::agent::HarnessKind;
    use thala_domain::job::JobIsolation;
    use thala_domain::snapshot::SnapshotBody;

    let (runtime, mut config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let fake_gh_directory = runtime.root.path().join("slow-gh-bin");
    std::fs::create_dir(&fake_gh_directory).expect("create isolated gh PATH directory");
    let script = fake_gh_directory.join("gh");
    let entered = runtime.root.path().join("forge-entered");
    let release = runtime.root.path().join("forge-release");
    struct ReleaseOnDrop(std::path::PathBuf);
    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            let _ = std::fs::write(&self.0, b"release");
        }
    }
    let _release_on_drop = ReleaseOnDrop(release.clone());
    std::fs::write(
        &script,
        format!("#!/bin/sh\necho $$ > '{}'\nwhile [ ! -f '{}' ]; do /bin/sleep 0.02; done\nprintf 'HTTP/1.1 200 OK\\r\\n\\r\\n{{}}'\n", entered.display(), release.display()),
    )
    .expect("write slow forge fixture");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .expect("make slow forge fixture executable");
    let credential_root = runtime.root.path().join("forge-credentials");
    let forge_directory = credential_root.join("forge");
    std::fs::create_dir_all(&forge_directory).expect("create isolated forge credentials");
    std::fs::write(forge_directory.join("token"), "fixture-token\n")
        .expect("write isolated forge token");
    let owner = std::fs::metadata(&credential_root).expect("read fixture credential owner");
    config.paths.credential_source_dir = credential_root.to_string_lossy().into_owned();
    config.forge_uid = Some((owner.uid(), owner.gid()));
    config.forge = Some(ForgeAccessRecord {
        repo_slug: "example/thala".into(),
        token_file: "forge/token".into(),
        hourly_request_limit: 5,
        periodic_secs: 0,
    });
    let inherited_path = config
        .inherited_env
        .get("PATH")
        .expect("fixture configuration supplies PATH");
    config.inherited_env.insert(
        "PATH".into(),
        std::env::join_paths(
            std::iter::once(fake_gh_directory).chain(std::env::split_paths(inherited_path)),
        )
        .expect("build fixture PATH")
        .to_string_lossy()
        .into_owned(),
    );
    thala_store::write::request_forge_refresh(
        &connection,
        &ForgeRefreshIntent {
            key: ForgeObjectKey("provider:github".into()),
            reason: ForgeRefreshReason::Dependency,
            claim: None,
            requested_seq: Seq(0),
        },
    )
    .expect("request slow forge work");

    thala_daemon::github::tick_background(&config).expect("schedule background forge worker");
    let mut blocked_process = None;
    assert!(
        common::poll_until(Duration::from_secs(15), || {
            blocked_process = std::fs::read_to_string(&entered)
                .ok()
                .filter(|text| text.ends_with('\n'))
                .and_then(|text| text.trim().parse::<u32>().ok())
                .and_then(|pid| {
                    thala_daemon::platform::process_start_time(pid)
                        .ok()
                        .map(|start| (pid, start))
                });
            blocked_process.is_some()
        }),
        "background forge did not enter its controlled wait"
    );
    let (pid, process_start) = blocked_process.unwrap();
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim)
        .expect("load unrelated ready claim");
    let discovery = facts
        .snapshots
        .get(&SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness == HarnessKind::Codex)
                .cloned(),
            _ => None,
        })
        .expect("ready fixture has a Codex discovery record");
    let mut wrappers = Vec::new();
    let mut doctor = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-slow-forge-does-not-block-ready-launch",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut doctor,
        &mut wrappers,
        &common::launch::TestProcessTree::new(),
    )
    .expect("unrelated Ready job launch must not wait for slow gh");
    assert_eq!(
        wrappers.len(),
        1,
        "unrelated Ready job must launch once: {doctor:?}"
    );
    assert!(
        !release.exists(),
        "forge must still await release after Ready launch"
    );
    assert_eq!(
        thala_daemon::platform::process_start_time(pid).ok(),
        Some(process_start),
        "the Ready launch outlived the blocked forge subprocess"
    );
    assert!(
        thala_store::facts::load_forge_refresh_requests(&connection, true)
            .expect("read still-pending slow forge request")
            .iter()
            .any(|request| request.key == ForgeObjectKey("provider:github".into())),
        "forge remains in flight while the unrelated job has already launched"
    );
    std::fs::write(&release, b"release").unwrap();
    for mut wrapper in wrappers {
        assert!(wrapper
            .wait()
            .expect("wait for unrelated fake job")
            .success());
    }
}

#[test]
fn c6_subset_github_429_waits_only_dependent_claim() {
    run_c6_runtime(
        serde_json::json!({"status": 429, "retry_after_secs": 120}),
        &[120],
    );
}

#[test]
fn c6_subset_github_403_backoff_monitor_responsive() {
    run_c6_runtime(serde_json::json!({"status": 403}), &[60, 120, 240]);
}

#[test]
fn c6_subset_malformed_pr_observation_isolated() {
    run_c6_runtime(serde_json::json!({"status": 200, "raw_body": "{"}), &[60]);
}

fn charged_requests(connection: &rusqlite::Connection) -> u64 {
    connection
        .query_row(
            "SELECT coalesce(sum(requests), 0) FROM forge_api_windows",
            [],
            |row| row.get(0),
        )
        .expect("read every charged window, including requests across an hour boundary")
}

#[test]
fn x8_directly_corrupted_pr_snapshot_is_isolated() {
    use std::thread;
    use std::time::Instant;

    use thala_domain::ids::CommitId;
    use thala_domain::job::RuntimeInstanceSource;
    use thala_domain::snapshot::{Snapshot, SnapshotBody};

    let runtime = common::TestRuntime::new().expect("create isolated C6 runtime");
    let config = common::daemon_config(&runtime).expect("create C6 daemon configuration");
    let connection = common::launch::open_test_store(&runtime).expect("open isolated forge store");
    let claim = request_dependency(&connection, "pr:example/thala#42");
    let port = FixtureForge::new([ForgeFetchRecord {
        response: thala_domain::forge::ForgeResponseKind::Malformed,
        etag: None,
        body: None,
        issue: None,
        rate_limited: false,
    }]);

    service_pending(&connection, &access(), 100, &port).expect("isolate malformed forge response");
    let snapshots: u64 = connection
        .query_row(
            "SELECT COUNT(*) FROM snapshots WHERE kind = 'pull_request'",
            [],
            |row| row.get(0),
        )
        .expect("count PR snapshots");
    assert_eq!(
        snapshots, 0,
        "malformed fake-gh JSON must not become a PR snapshot"
    );
    assert!(
        thala_store::facts::load_forge_refresh_requests(&connection, true)
            .expect("read completed malformed request")
            .is_empty(),
        "the malformed observation is recorded as an outcome, not retried as a new request"
    );
    let corrupt_key = ForgeObjectKey("pr:example/thala#43".into());
    thala_store::write::request_forge_refresh(
        &connection,
        &ForgeRefreshIntent {
            key: corrupt_key.clone(),
            reason: ForgeRefreshReason::Dependency,
            claim: Some(claim.clone()),
            requested_seq: Seq(0),
        },
    )
    .expect("write separately corrupted PR request");
    let corrupt_request = thala_store::facts::load_forge_refresh_requests(&connection, true)
        .expect("read separately corrupted PR request")
        .into_iter()
        .find(|request| request.key == corrupt_key)
        .expect("corrupt PR request remains pending");
    let corrupt_snapshot = Snapshot::new(
        SnapshotKind::PullRequest,
        corrupt_request.requested_seq,
        SnapshotBody::PullRequest {
            number: 43,
            head: CommitId::from("c6-malformed-pr-head"),
            reviews: Vec::new(),
            comments: Vec::new(),
            state: "open".into(),
        },
    )
    .expect("construct separately corruptible PR observation");
    thala_store::write::record_forge_response(
        &connection,
        &corrupt_key,
        corrupt_request.requested_seq,
        0,
        101,
        5,
        3_600,
        &thala_domain::forge::ForgeResponseKind::Fresh,
        Some("c6-corrupt-pr"),
        Some(&corrupt_snapshot),
        false,
    )
    .expect("persist separately corrupted PR observation");
    let corrupted_snapshot: String = connection
        .query_row(
            "SELECT snapshot_id FROM snapshots WHERE kind = 'pull_request' ORDER BY observed_seq DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .expect("read PR snapshot identity");
    connection
        .execute_batch("DROP TRIGGER snapshots_immutable;")
        .expect("allow controlled PR-snapshot corruption in the fixture database");
    connection
        .execute(
            "UPDATE snapshots SET body_json = '{' WHERE snapshot_id = ?1",
            [&corrupted_snapshot],
        )
        .expect("corrupt only the direct PR snapshot row");
    let instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-c6-malformed-pr-observation",
        1_800_000_002,
    )
    .expect("record Core runtime instance");
    let mut core = common::core_loop::spawn_core(&runtime, &config, &instance.runtime_instance_id)
        .expect("spawn real Core for snapshot isolation");
    core.wait_for_runtime_identity()
        .expect("Core publishes identity before isolation tick");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM isolated_snapshots WHERE snapshot_id = ?1)",
            [&corrupted_snapshot],
            |row| row.get::<_, bool>(0),
        )
        .expect("read PR isolation disposition")
    {
        assert!(
            Instant::now() < deadline,
            "Core did not isolate the directly corrupted PR snapshot"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let view = loop {
        if let Some(view) = thala_store::facts::load_derived_view(&connection, &claim)
            .expect("read projected dependent claim")
        {
            break view;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not retain a projection for the affected claim"
        );
        thread::sleep(Duration::from_millis(10));
    };
    assert!(
        !view.rendered.actions.is_empty(),
        "a malformed PR observation must not leave a claim without a next step"
    );
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());
}

fn request_dependency(connection: &rusqlite::Connection, key: &str) -> ClaimId {
    let mut facts = ClaimFactsBuilder::new("c6-forge-dependent-claim").build();
    let criterion = AcceptanceCriterionId::from("pull-request-observation");
    facts.spec.acceptance_criteria.push(AcceptanceCriterion {
        id: criterion,
        statement: "the pull request observation is current".into(),
        verification: VerificationKind::GitSnapshot {
            kind: SnapshotKind::PullRequest,
        },
        gherkin: Vec::<GherkinScenario>::new(),
    });
    facts.git_operations.push(GitOperation {
        id: OperationId::from("c6-fixture-create-pull-request"),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::CreatePullRequest,
        expected_source: None,
        expected_target: None,
        strategy: None,
        expected_result: None,
        ship_candidate: None,
        candidate: None,
        child_candidate: None,
        requested_seq: Seq(1),
        result: Some(GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: Some(42),
            resync: None,
            archive: None,
            completed_seq: Seq(2),
        }),
    });
    let claim = facts.claim.id.clone();
    write_claim_facts_fixture(connection, &facts).expect("persist dependent PR claim fixture");
    thala_store::write::request_forge_refresh(
        connection,
        &ForgeRefreshIntent {
            key: ForgeObjectKey(key.into()),
            reason: ForgeRefreshReason::Dependency,
            claim: Some(claim.clone()),
            requested_seq: Seq(0),
        },
    )
    .expect("write one dependent forge refresh request");
    claim
}

struct FixtureForge {
    responses: Mutex<Vec<ForgeFetchRecord>>,
}

impl FixtureForge {
    fn new(responses: impl IntoIterator<Item = ForgeFetchRecord>) -> Self {
        let mut responses = responses.into_iter().collect::<Vec<_>>();
        responses.reverse();
        Self {
            responses: Mutex::new(responses),
        }
    }
}

impl ForgePort for FixtureForge {
    fn fetch(
        &self,
        _key: &ForgeObjectKey,
        _etag: Option<&str>,
    ) -> Result<ForgeFetchRecord, ForgeError> {
        self.responses
            .lock()
            .expect("fixture forge response lock")
            .pop()
            .ok_or_else(|| ForgeError::Spawn("missing fixture forge response".into()))
    }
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

fn set_forge_time(clock: &Path, now: u64) {
    let next = clock.with_extension("next");
    std::fs::write(&next, now.to_string()).unwrap();
    std::fs::rename(next, clock).unwrap();
}

// 基準從約 41 毫秒降到 4 毫秒，僅用兩倍門檻會嚴格約十倍。
// 保留相對門檻，也接受低於改善前基準約 40 毫秒的結果。
const MONITOR_P95_LIMIT: Duration = Duration::from_millis(40);

fn monitor_p95_acceptable(baseline: Duration, measured: Duration) -> bool {
    measured <= baseline * 2 || measured < MONITOR_P95_LIMIT
}

#[test]
fn c6_monitor_p95_accepts_twice_baseline_or_less_than_40_ms() {
    for (baseline, measured, expected) in [
        (4, 14, true),
        (4, 40, false),
        (4, 41, false),
        (50, 90, true),
        (50, 100, true),
        (50, 101, false),
    ] {
        assert_eq!(
            monitor_p95_acceptable(
                Duration::from_millis(baseline),
                Duration::from_millis(measured),
            ),
            expected,
            "基準 {baseline} 毫秒，實測 {measured} 毫秒"
        );
    }
}

// C6 runs one daemon/Core pair against one database. All three claims exist before the
// baseline; ReleaseSwitch holds launches and forge until that same runtime has been measured.
fn run_c6_runtime(response: serde_json::Value, backoffs: &[u64]) {
    use thala_domain::job::{JobOutcome, JobState};
    use thala_domain::projection::MonitorReply;
    use thala_domain::release::DispatchGateReason;
    // 僅在量測案例記錄階段耗時。等到全部斷言結束才印出，避免干擾請求間隔。
    let timed = std::env::var_os("THALA_TEST_FORGE_TIMINGS").is_some();
    let mut timings = Vec::new();
    let mut last = std::time::Instant::now();
    let mut mark = |phase: &'static str, p95: Option<Duration>| {
        if timed {
            let end = std::time::Instant::now();
            timings.push((phase, (end - last).as_nanos(), p95.map(|d| d.as_nanos())));
            last = end;
        }
    };
    let (runtime, mut config, connection, template) = c6_runtime_fixture();
    let runtime = &runtime;
    let connection = &connection;
    let local = persist_c6_claim(runtime, connection, &template, "c6-runtime-b", "gate");
    let dependent = persist_c6_claim(runtime, connection, &template, "c6-runtime-a", "dependency");
    let reviewer = persist_c6_claim(runtime, connection, &template, "c6-runtime-c", "review");
    let release_file = runtime.root.path().join("release-review");
    let scenario = runtime
        .write_scenario(&serde_json::json!({
            "paid_call": false, "payload": {"findings": []}, "model": "claude-sonnet-4-6",
            "wait_for_release_file": release_file, "wait_timeout_ms": 30_000,
            "skill_usage_reported": true, "used_skills": [],
        }))
        .unwrap();
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("claude", &scenario).unwrap(),
    );
    let reviewer_model = template
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "claude")
        .unwrap();
    // Match the fixture's authorized model instead of assuming a shipped model label.
    let mut scenario_value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&scenario).unwrap()).unwrap();
    scenario_value["model"] = serde_json::json!(reviewer_model.model);
    std::fs::write(&scenario, serde_json::to_vec(&scenario_value).unwrap()).unwrap();
    let log = configure_fake_gh(runtime, &mut config, response);
    thala_store::write::set_dispatch_gate(
        connection,
        DispatchGateReason::ReleaseSwitch,
        "c6-baseline",
        "hold effects for baseline",
        true,
    )
    .unwrap();
    // 只推進這個 daemon 的 GitHub 時間。第一段退避跨過整點，監控與 job 仍用真實時間。
    let clock = runtime.root.path().join("forge-clock");
    let controlled =
        backoffs.len() > 1 && std::env::var_os("THALA_TEST_FORGE_WALL_CLOCK").is_none();
    let mut now = 480_000 * 3_600 - 10;
    let mut daemon = if controlled {
        set_forge_time(&clock, now);
        common::daemon::spawn_daemon_with_env(
            runtime,
            &config,
            &[("THALA_TEST_FORGE_CLOCK", clock.to_str().unwrap())],
        )
    } else {
        common::daemon::spawn_daemon(runtime, &config)
    }
    .unwrap();
    wait_runtime(runtime, &mut daemon, || {
        common::wp10_core::request(&config.paths.monitor_endpoint, MonitorQuery::RuntimeStatus)
            .is_ok()
            && Path::new(&config.paths.state_dir)
                .join("core-tick.json")
                .is_file()
    });
    mark("setup", None);
    let baseline = monitor_p95(&config.paths.monitor_endpoint);
    mark("baseline", Some(baseline));
    assert!(!log.exists(), "baseline must not perform forge I/O");
    thala_store::write::set_dispatch_gate(
        connection,
        DispatchGateReason::ReleaseSwitch,
        "c6-baseline",
        "start injection",
        false,
    )
    .unwrap();
    for (index, seconds) in backoffs.iter().enumerate() {
        wait_runtime(runtime, &mut daemon, || {
            charged_requests(connection) == index as u64 + 1
        });
        wait_runtime(runtime, &mut daemon, || {
            latest_forge_window(connection).2 == index as u32 + 1
        });
        let (_, until, failures, fetched) = latest_forge_window(connection);
        let fetched = fetched.expect("completed forge response records its completion time");
        if controlled {
            assert_eq!(fetched, now, "到期當秒應重試並記錄回應");
        }
        assert_eq!(failures, index as u32 + 1);
        assert_eq!(
            until,
            Some(fetched + seconds),
            "backoff must use the actual fake-gh response completion time"
        );
        let calls = std::fs::read_to_string(&log).unwrap().lines().count();
        assert_eq!(calls, index + 1);
        mark("response", None);
        let measured = monitor_p95(&config.paths.monitor_endpoint);
        mark("monitor", Some(measured));
        assert!(
            monitor_p95_acceptable(baseline, measured),
            "同一個 daemon 的監控 p95 {measured:?} 超過基準 {baseline:?} 的兩倍，且未低於 {MONITOR_P95_LIMIT:?}"
        );
        assert_eq!(
            charged_requests(connection),
            calls as u64,
            "queries during backoff cannot charge a request"
        );
        assert_eq!(
            std::fs::read_to_string(&log).unwrap().lines().count(),
            calls,
            "no spawn before backoff expires"
        );
        for query in [
            MonitorQuery::RuntimeStatus,
            MonitorQuery::Status { claim: None },
        ] {
            let reply = common::wp10_core::request(&config.paths.monitor_endpoint, query).unwrap();
            let forge = match reply {
                MonitorReply::RuntimeStatus(status) => status.forge,
                MonitorReply::Status(status) => status.runtime.forge,
                other => panic!("unexpected monitor reply {other:?}"),
            }
            .expect("formal monitor includes forge state");
            assert_eq!(forge.limit_requests, 20);
            assert_eq!(forge.backoff_until_unix, until);
        }
        if index == 0 {
            std::fs::write(&release_file, "continue review under forge backoff").unwrap();
            wait_runtime(runtime, &mut daemon, || {
                [&local, &reviewer].iter().all(|claim| {
                    thala_store::facts::load_job_results(connection, claim)
                        .unwrap()
                        .iter()
                        .any(|result| {
                            matches!(result.outcome, JobOutcome::Completed { .. })
                                && thala_store::facts::load_jobs(connection, claim)
                                    .unwrap()
                                    .iter()
                                    .any(|job| {
                                        job.r#ref == result.binding.job
                                            && matches!(
                                                job.state,
                                                JobState::Terminal { collected: true }
                                            )
                                            && if **claim == local {
                                                job.agent_model.harness == "local"
                                            } else {
                                                job.agent_model.harness == "claude"
                                            }
                                    })
                        })
                })
            });
            for claim in [&local, &reviewer] {
                assert!(thala_store::facts::load_evidence(connection, claim).unwrap().iter().any(|evidence| matches!(evidence.verdict, thala_domain::evidence::EvidenceVerdict::Pass)), "{claim} must complete its real gate/review with passing evidence during backoff");
            }
        }
        let dependent_facts = thala_store::facts::load_claim_facts(connection, &dependent).unwrap();
        assert!(!dependent_facts
            .snapshots
            .contains_key(&SnapshotKind::PullRequest));
        let git = thala_git::cli::GitCli::open(&runtime.repo_dir).unwrap();
        let thala_domain::next_step::Derivation::Continue(step) =
            thala_domain::next_step::derive_next_step(
                &dependent_facts,
                &git,
                &thala_domain::ports::DeterministicFallback,
            )
        else {
            panic!("A must remain open");
        };
        assert!(
            step.actions().iter().any(|action| matches!(
                action,
                thala_domain::next_step::NextAction::Waiting(
                    thala_domain::next_step::WaitingCondition::ExternalSnapshot(
                        SnapshotKind::PullRequest
                    )
                )
            )),
            "A must wait for its PR: {:?}",
            step.actions()
        );
        for claim in [&dependent, &local, &reviewer] {
            let view = thala_store::facts::load_derived_view(connection, claim)
                .unwrap()
                .unwrap();
            assert!(
                !view.rendered.actions.is_empty(),
                "{claim} must retain a next step"
            );
        }
        mark("claims", None);
        if controlled {
            // 讓真正的 worker 在到期前一秒核對 SQLite，包含最後一段 240 秒的退避。
            let deadline = until.unwrap();
            let before = deadline - 1;
            set_forge_time(&clock, before);
            let deferred = clock.with_extension("deferred");
            let expected = format!("{before} {deadline}");
            wait_runtime(runtime, &mut daemon, || {
                assert_eq!(charged_requests(connection), calls as u64);
                std::fs::read_to_string(&deferred).is_ok_and(|value| value == expected)
            });
            assert_eq!(
                std::fs::read_to_string(&log).unwrap().lines().count(),
                calls
            );
            if index + 1 < backoffs.len() {
                now = deadline;
                set_forge_time(&clock, now);
            }
        } else if index + 1 < backoffs.len() {
            wait_runtime_for(
                runtime,
                &mut daemon,
                Duration::from_secs(seconds + 20),
                || charged_requests(connection) > calls as u64,
            );
        }
        mark("deadline", None);
    }
    if timed {
        println!(
            "forge_timings_ns={}",
            serde_json::to_string(&timings).unwrap()
        );
    }
}

fn configure_fake_gh(
    runtime: &common::TestRuntime,
    config: &mut thala_daemon::config::DaemonConfig,
    response: serde_json::Value,
) -> PathBuf {
    use std::os::unix::fs::{symlink, MetadataExt};
    let bin = runtime.root.path().join("runtime-gh-bin");
    std::fs::create_dir(&bin).unwrap();
    symlink(env!("CARGO_BIN_EXE_thala-fake-gh"), bin.join("gh")).unwrap();
    let scenario = runtime.root.path().join("runtime-gh-scenario.json");
    let log = runtime.root.path().join("runtime-gh-calls.jsonl");
    std::fs::write(
        &scenario,
        serde_json::to_vec(&serde_json::json!({"responses": [response]})).unwrap(),
    )
    .unwrap();
    let credentials = runtime.root.path().join("runtime-forge-credentials");
    std::fs::create_dir_all(credentials.join("forge")).unwrap();
    std::fs::write(credentials.join("forge/token"), "c6-fixture-token").unwrap();
    let owner = std::fs::metadata(&credentials).unwrap();
    config.paths.credential_source_dir = credentials.to_string_lossy().into_owned();
    config.forge_uid = Some((owner.uid(), owner.gid()));
    config.forge = Some(ForgeAccessRecord {
        repo_slug: "example/thala".into(),
        token_file: "forge/token".into(),
        hourly_request_limit: 20,
        periodic_secs: 0,
    });
    let path = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(
        config.inherited_env.get("PATH").unwrap(),
    )))
    .unwrap();
    config
        .inherited_env
        .insert("PATH".into(), path.to_string_lossy().into_owned());
    config.inherited_env.insert(
        "THALA_FAKE_GH_SCENARIO".into(),
        scenario.to_string_lossy().into_owned(),
    );
    config.inherited_env.insert(
        "THALA_FAKE_GH_LOG".into(),
        log.to_string_lossy().into_owned(),
    );
    log
}

fn persist_c6_claim(
    runtime: &common::TestRuntime,
    connection: &rusqlite::Connection,
    template: &thala_domain::facts::ClaimFacts,
    name: &str,
    mode: &str,
) -> ClaimId {
    let dependent = mode == "dependency";
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
    use thala_domain::candidate::{CandidateOrigin, CandidateRefRecord};
    use thala_domain::decision::{Decision, DecisionKind};
    use thala_domain::git_operation::ExpectedResult;
    use thala_domain::snapshot::Snapshot;
    let mut facts = ClaimFactsBuilder::new(name)
        .with_same_uid_opt_in(true)
        .accepted_candidate_identity(template.candidates[0].identity.clone())
        .build();
    facts.evidence.clear();
    let build_job = JobRef {
        job: JobId::from(format!("build-{name}")),
        attempt: 1,
    };
    facts.jobs[0].r#ref = build_job.clone();
    facts.jobs[0].reservation = format!("build-reservation-{name}").into();
    facts.candidates[0].lineage.origin = CandidateOrigin::JobOutput(build_job.clone());
    facts.candidates[0].accepted.as_mut().unwrap().by_job = Some(build_job);
    facts.gates = template.gates.clone();
    facts.gate_sources = template.gate_sources.clone();
    facts.merge_queue.current_tip = template.merge_queue.current_tip.clone();
    facts.snapshots = template
        .snapshots
        .iter()
        .map(|(kind, snapshot)| {
            (
                *kind,
                Snapshot::new(
                    *kind,
                    Seq(snapshot.observed_seq.0
                        + match mode {
                            "dependency" => 1_000,
                            "gate" => 2_000,
                            _ => 3_000,
                        }),
                    snapshot.body.clone(),
                )
                .unwrap(),
            )
        })
        .collect();
    let plan = facts.plan.as_mut().unwrap();
    plan.skill_list_digest = match &facts.snapshots[&SnapshotKind::SkillList].body {
        thala_domain::snapshot::SnapshotBody::SkillList(list) => list.list_digest(),
        _ => unreachable!(),
    };
    plan.gate_pins.clear();
    if dependent {
        facts.spec.acceptance_criteria = vec![AcceptanceCriterion {
            id: "PR".into(),
            statement: "PR observed".into(),
            verification: VerificationKind::GitSnapshot {
                kind: SnapshotKind::PullRequest,
            },
            gherkin: vec![],
        }];
        plan.acceptance_mapping = std::collections::BTreeMap::from([(
            "PR".into(),
            thala_domain::plan::AcceptanceProducer::GitSnapshot(SnapshotKind::PullRequest),
        )]);
        facts.workflow.bindings.clear();
    } else {
        let criterion = if mode == "gate" { "AC-1" } else { "AC-2" };
        facts
            .spec
            .acceptance_criteria
            .retain(|item| item.id.as_ref() == criterion);
        plan.acceptance_mapping
            .retain(|item, _| item.as_ref() == criterion);
        for binding in &mut facts.workflow.bindings {
            binding.satisfies.retain(|id| id.as_ref() == criterion);
        }
        facts
            .workflow
            .bindings
            .retain(|binding| !binding.satisfies.is_empty());
        if mode == "gate" {
            plan.gate_pins.push(thala_domain::plan::GatePin {
                gate: "unit".into(),
                revision: thala_domain::ids::GateRevision(1),
            });
        }
    }
    facts.claim.workflow = facts.workflow.identity();
    plan.workflow = facts.workflow.identity();
    plan.stages.retain(|stage| {
        matches!(stage.id.as_ref(), "build" | "review")
            || mode == "gate" && stage.id.as_ref() == "unit-gate"
    });
    for job in &mut facts.jobs {
        job.input.skill_list_digest = plan.skill_list_digest;
    }
    let candidate = &facts.candidates[0];
    let reference = format!("refs/thala/candidates/{name}/{}", candidate.id);
    let source_ref = "refs/heads/c6-candidate";
    runtime
        .git_fixture(&["update-ref", &reference, source_ref])
        .unwrap();
    let operation = OperationId::from(format!("ref-{name}"));
    let tree = match &candidate.identity {
        thala_domain::candidate::CandidateIdentity::Git { tree, .. } => tree.clone(),
        _ => unreachable!(),
    };
    facts.git_operations.push(GitOperation {
        id: operation.clone(),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: Some(facts.merge_queue.current_tip.clone()),
        expected_target: None,
        strategy: None,
        expected_result: Some(ExpectedResult::ResultTree(tree)),
        ship_candidate: None,
        candidate: Some(candidate.id.clone()),
        child_candidate: None,
        requested_seq: Seq(30_010),
        result: Some(GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: None,
            archive: None,
            completed_seq: Seq(30_011),
        }),
    });
    facts.candidate_refs.push(CandidateRefRecord {
        claim: facts.claim.id.clone(),
        candidate: candidate.id.clone(),
        ref_name: reference,
        created_by: operation,
        recycled_by: None,
        retain_until_unix: None,
    });
    if dependent {
        facts.git_operations.push(GitOperation {
            id: format!("pr-{name}").into(),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::CreatePullRequest,
            expected_source: None,
            expected_target: None,
            strategy: None,
            expected_result: None,
            ship_candidate: None,
            candidate: None,
            child_candidate: None,
            requested_seq: Seq(30_012),
            result: Some(GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: None,
                pr_number: Some(42),
                resync: None,
                archive: None,
                completed_seq: Seq(30_013),
            }),
        });
    }
    facts.budgets.push(
        Budget::new(
            format!("budget-{name}").into(),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(20),
        )
        .unwrap(),
    );
    let decision = Decision {
        id: format!("adopt-{name}").into(),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::PlanAdopted {
            plan: plan.id.clone(),
            revision: plan.revision,
            plan_review: None,
        },
        seq: Seq(30_014),
    };
    facts.decisions.push(decision.clone());
    write_claim_facts_fixture(connection, &facts).unwrap();
    let plan = facts.plan.as_ref().unwrap();
    thala_store::write::adopt_plan(connection, &plan.id, plan.revision, &decision.id, &|_| true)
        .unwrap();
    facts.claim.id
}

fn monitor_p95(endpoint: &str) -> Duration {
    let mut samples = Vec::with_capacity(100);
    for _ in 0..100 {
        let started = std::time::Instant::now();
        let reply =
            common::wp10_core::request(endpoint, MonitorQuery::Status { claim: None }).unwrap();
        assert!(matches!(
            reply,
            thala_domain::projection::MonitorReply::Status(_)
        ));
        samples.push(started.elapsed());
    }
    samples.sort();
    samples[94]
}

#[test]
fn x8_in_flight_forge_window_is_readable_before_etag() {
    let connection = thala_store::connection::open_in_memory().unwrap();
    assert_eq!(
        thala_store::write::reserve_forge_api_request(&connection, 1, 5, 3_600).unwrap(),
        thala_domain::forge::ForgeRefreshVerdict::Allowed
    );
    let etags: u64 = connection
        .query_row("SELECT COUNT(*) FROM forge_etags", [], |row| row.get(0))
        .unwrap();
    assert_eq!(
        etags, 0,
        "the request is charged before any response exists"
    );

    let (requests, until, failures, fetched) = latest_forge_window(&connection);
    assert_eq!(requests, 1);
    assert_eq!(until, None);
    assert_eq!(failures, 0);
    assert_eq!(fetched, None);
}

fn latest_forge_window(connection: &rusqlite::Connection) -> (u64, Option<u64>, u32, Option<u64>) {
    // D-30 commits the request window before the response transaction creates its ETag row.
    connection.query_row("SELECT requests, backoff_until_unix, consecutive_failures, (SELECT fetched_unix FROM forge_etags WHERE object_key = 'pr:example/thala#42') FROM forge_api_windows ORDER BY window_start_unix DESC LIMIT 1", [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))).unwrap()
}

fn wait_runtime(
    runtime: &common::TestRuntime,
    daemon: &mut common::daemon::DaemonProcess,
    predicate: impl FnMut() -> bool,
) {
    wait_runtime_for(runtime, daemon, Duration::from_secs(20), predicate);
}

fn wait_runtime_for(
    runtime: &common::TestRuntime,
    daemon: &mut common::daemon::DaemonProcess,
    timeout: Duration,
    mut predicate: impl FnMut() -> bool,
) {
    let deadline = std::time::Instant::now() + timeout;
    while !predicate() {
        assert!(
            std::time::Instant::now() < deadline,
            "C6 runtime stalled: {}",
            common::wp10_core::core_diagnostics(runtime, daemon)
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn x8_c6_runtime_fixture_derives_waiting_and_review_in_one_database() {
    let (runtime, _config, connection, template) = c6_runtime_fixture();
    let git = thala_git::cli::GitCli::open(&runtime.repo_dir).unwrap();
    for (name, mode) in [
        ("c6-contract-a", "dependency"),
        ("c6-contract-b", "gate"),
        ("c6-contract-c", "review"),
    ] {
        let claim = persist_c6_claim(&runtime, &connection, &template, name, mode);
        let facts = thala_store::facts::load_claim_facts(&connection, &claim).unwrap();
        let derivation = thala_domain::next_step::derive_next_step(
            &facts,
            &git,
            &thala_domain::ports::DeterministicFallback,
        );
        let thala_domain::next_step::Derivation::Continue(step) = derivation else {
            panic!("fixture must remain open");
        };
        assert!(
            step.trace.definitions.ok,
            "{name}: {:?}",
            step.trace.definitions.problems
        );
        assert!(!step.actions().is_empty());
        if mode == "dependency" {
            assert!(
                step.actions().iter().any(|action| matches!(
                    action,
                    thala_domain::next_step::NextAction::Waiting(
                        thala_domain::next_step::WaitingCondition::ExternalSnapshot(
                            SnapshotKind::PullRequest
                        )
                    )
                )),
                "{:?}",
                step.actions()
            );
        }
    }
}

fn c6_runtime_fixture() -> (
    common::TestRuntime,
    thala_daemon::config::DaemonConfig,
    thala_store::connection::StoreConnectionReceipt,
    thala_domain::facts::ClaimFacts,
) {
    use std::os::unix::fs::PermissionsExt;
    use thala_domain::snapshot::{Snapshot, SnapshotBody};
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    // These fixtures exercise C6 scheduling, with same-UID opt-in for fake executors. F-GH6
    // independently covers the root/forge/Core UID separation contract.
    config.core_uid = None;
    config.persona_uids.clear();
    config
        .harness_tables
        .iter_mut()
        .find(|table| table.harness == thala_domain::agent::HarnessKind::Claude)
        .unwrap()
        .skill_usage_reporting = true;
    // Supply only synthetic credentials in the isolated source HOME. The real launcher
    // must copy them into the reviewer's HOME, following the existing credential contract.
    let credential =
        Path::new(&config.paths.credential_source_home).join(".claude/.credentials.json");
    std::fs::create_dir_all(credential.parent().unwrap()).unwrap();
    std::fs::write(&credential, r#"{"token":"c6-fixture-claude-credential"}"#).unwrap();
    std::fs::set_permissions(&credential, std::fs::Permissions::from_mode(0o600)).unwrap();
    config.tick_interval_ms = 10;
    let git = thala_git::cli::GitCli::open(&runtime.repo_dir).unwrap();
    let base = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
    runtime
        .git_fixture(&["checkout", "-b", "c6-candidate"])
        .unwrap();
    std::fs::write(runtime.repo_dir.join("c6-candidate.txt"), "C6 candidate").unwrap();
    std::fs::create_dir(runtime.repo_dir.join("fixture_pkg")).unwrap();
    std::fs::write(
        runtime.repo_dir.join("fixture_pkg/__init__.py"),
        "VALUE = 1\n",
    )
    .unwrap();
    std::fs::write(runtime.repo_dir.join("check.py"), format!("import pathlib, time, fixture_pkg\nrelease = pathlib.Path({:?})\ndeadline = time.monotonic() + 30\nwhile not release.exists():\n    assert time.monotonic() < deadline\n    time.sleep(0.02)\nassert fixture_pkg.VALUE == 1\n", runtime.root.path().join("release-review").to_string_lossy())).unwrap();
    runtime
        .git_fixture(&["add", "c6-candidate.txt", "check.py", "fixture_pkg"])
        .unwrap();
    runtime
        .git_fixture(&["commit", "-m", "fixture: C6 candidate"])
        .unwrap();
    let head = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
    let identity = git
        .candidate_identity_of(&"c6-template".into(), &head, &base)
        .unwrap();
    runtime.git_fixture(&["checkout", "main"]).unwrap();
    let mut template = ClaimFactsBuilder::new("c6-template")
        .accepted_candidate_identity(identity)
        .build();
    template.merge_queue.current_tip = base.clone();
    template
        .gate_sources
        .values_mut()
        .for_each(|value| *value = base.clone());
    let gate = template
        .gates
        .iter_mut()
        .find(|gate| gate.id.as_ref() == "unit")
        .unwrap();
    gate.how_to_execute = "check.py".into();
    gate.required_environment = "runner=worktree-exec\npackage=fixture_pkg".into();
    let SnapshotBody::GitTargetTip(mut target) =
        template.snapshots[&SnapshotKind::GitTargetTip].body.clone()
    else {
        unreachable!()
    };
    target.commit = base;
    template.snapshots.insert(
        SnapshotKind::GitTargetTip,
        Snapshot::new(
            SnapshotKind::GitTargetTip,
            Seq(100),
            SnapshotBody::GitTargetTip(target),
        )
        .unwrap(),
    );
    let scanned = thala_daemon::skills::scan_skill_root(
        Path::new(&config.paths.skills_root),
        Path::new(&config.paths.skill_cache_root),
        Seq(0),
    )
    .unwrap();
    template.snapshots.insert(
        SnapshotKind::SkillList,
        Snapshot::new(
            SnapshotKind::SkillList,
            Seq(100),
            SnapshotBody::SkillList(scanned),
        )
        .unwrap(),
    );
    // Explicit file creation also makes the fixture initializable by a root container runner.
    std::fs::File::create(&config.paths.state_db).unwrap();
    let connection = common::launch::open_test_store(&runtime).unwrap();
    (runtime, config, connection, template)
}

#[test]
fn x8_token_only_in_forge_subprocess_env() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Stdio;
    if !thala_daemon::platform::unix::is_root() {
        eprintln!("DEFERRED F-GH6: Linux root runner, forge UID 23011, Core UID 23003 and Unix socket required");
        return;
    }
    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    let credentials = runtime.root.path().join("forge-credentials");
    std::fs::create_dir_all(credentials.join("forge")).unwrap();
    std::fs::set_permissions(&credentials, std::fs::Permissions::from_mode(0o700)).unwrap();
    let sentinel = "F-GH6-runtime-sentinel-token";
    std::fs::write(credentials.join("forge/token"), sentinel).unwrap();
    let bin = runtime.root.path().join("forge-bin");
    std::fs::create_dir(&bin).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let observation = runtime.root.path().join("forge-process.log");
    std::fs::write(&observation, "").unwrap();
    std::fs::set_permissions(&observation, std::fs::Permissions::from_mode(0o666)).unwrap();
    let script = bin.join("gh");
    // The script contains the expected sentinel for comparison but never logs its bytes.
    std::fs::write(&script, format!("#!/bin/sh\n/usr/bin/id -u >> '{}'\nif [ \"$GH_TOKEN\" = '{sentinel}' ]; then printf 'token-present\\n' >> '{}'; else printf 'token-missing\\n' >> '{}'; fi\nprintf 'HTTP/1.1 200 OK\\r\\n\\r\\n{{}}'\n", observation.display(), observation.display(), observation.display())).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(
        config.inherited_env.get("PATH").unwrap(),
    )))
    .unwrap();
    config
        .inherited_env
        .insert("PATH".into(), path.to_string_lossy().into_owned());
    config.paths.credential_source_dir = credentials.to_string_lossy().into_owned();
    config.forge_uid = Some((23_011, 23_011));
    config.forge = Some(ForgeAccessRecord {
        repo_slug: "example/thala".into(),
        token_file: "forge/token".into(),
        hourly_request_limit: 5,
        periodic_secs: 0,
    });
    let config_path = runtime.root.path().join("forge-root-config.json");
    std::fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    std::fs::set_permissions(&config_path, std::fs::Permissions::from_mode(0o644)).unwrap();
    // Root-mode store entry points require an existing Core-owned file before acquiring .maint.
    std::fs::File::create(&config.paths.state_db).unwrap();
    thala_daemon::platform::unix::set_owner(Path::new(&config.paths.state_db), 23_003, 23_003)
        .unwrap();
    common::initialize_test_store(&config).unwrap();
    for name in ["worktrees", "logs"] {
        let path = runtime.repo_dir.join(".git").join(name);
        std::fs::create_dir_all(&path).unwrap();
        thala_daemon::platform::unix::set_owner(&path, 23_003, 23_003).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o750)).unwrap();
    }
    let connection =
        thala_store::connection::open_read_only(Path::new(&config.paths.state_db)).unwrap();
    drop(connection);
    let writable = thala_store::connection::open_checked(
        Path::new(&config.paths.state_db),
        &thala_daemon::cli::current_schema_range(),
        true,
    )
    .unwrap();
    thala_store::write::request_forge_refresh(
        &writable,
        &ForgeRefreshIntent {
            key: ForgeObjectKey("provider:github".into()),
            reason: ForgeRefreshReason::Manual,
            claim: None,
            requested_seq: Seq(0),
        },
    )
    .unwrap();
    drop(writable);
    let stdout_path = runtime.root.path().join("daemon-and-core.stdout.log");
    let stderr_path = runtime.root.path().join("daemon-and-core.stderr.log");
    let mut command = Command::new(env!("CARGO_BIN_EXE_thala-daemon"));
    command
        .args(["--config", &config_path.to_string_lossy()])
        .env_clear()
        .envs(&config.inherited_env)
        .env("THALA_RUNTIME_INSTANCE_ID", "ri-forge-token-boundary")
        .stdin(Stdio::null())
        .stdout(Stdio::from(std::fs::File::create(&stdout_path).unwrap()))
        .stderr(Stdio::from(std::fs::File::create(&stderr_path).unwrap()));
    for table in &config.harness_tables {
        command.env(
            &table.executable_env,
            &config.harness_executables[&table.harness],
        );
    }
    common::add_git_to_command_path(&mut command);
    let child = command.spawn().unwrap();
    let mut daemon = common::daemon::DaemonProcess::new(child, Path::new(&config.paths.state_dir));
    wait_runtime(&runtime, &mut daemon, || {
        std::fs::read_to_string(&observation).is_ok_and(|text| text.contains("token-present"))
            && Path::new(&config.paths.state_dir)
                .join("core-tick.json")
                .is_file()
            && thala_store::connection::open_read_only(Path::new(&config.paths.state_db)).is_ok_and(
                |connection| {
                    thala_store::facts::load_forge_refresh_requests(&connection, true)
                        .is_ok_and(|requests| requests.is_empty())
                },
            )
    });
    let identity: serde_json::Value = thala_daemon::envelope_io::read_runtime_document(
        &Path::new(&config.paths.state_dir).join("core-runtime.json"),
    )
    .map(|bytes| serde_json::from_slice(&bytes).unwrap())
    .unwrap();
    let core_pid = identity["pid"]
        .as_u64()
        .expect("real Core published its PID");
    assert!(core_pid > 0 && core_pid != u64::from(daemon.id()));
    let status = std::fs::read_to_string(format!("/proc/{core_pid}/status")).unwrap();
    assert_eq!(
        status
            .lines()
            .find(|line| line.starts_with("Uid:"))
            .unwrap()
            .split_whitespace()
            .nth(1),
        Some("23003")
    );
    let core_environment = std::fs::read(format!("/proc/{core_pid}/environ"))
        .expect("inspect the live Core's actual environment");
    assert_secret_absent(&core_environment, sentinel);
    assert!(
        !core_environment
            .split(|byte| *byte == 0)
            .any(|entry| entry.starts_with(b"GH_TOKEN=") || entry.starts_with(b"GITHUB_TOKEN=")),
        "Core must not inherit any forge token variable"
    );
    assert_eq!(
        std::fs::read_to_string(&observation).unwrap(),
        "23011\ntoken-present\n"
    );
    // Drop the daemon guard only after the real Core has been observed; it reaps both processes.
    drop(daemon);
    for log in [&stdout_path, &stderr_path, &observation] {
        assert_secret_absent(&std::fs::read(log).unwrap(), sentinel);
    }
    for entry in std::fs::read_dir(&config.paths.state_dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            assert_secret_absent(&std::fs::read(&path).unwrap(), sentinel);
        }
    }
    assert_secret_absent(&serde_json::to_vec(&config).unwrap(), sentinel);
}

fn assert_secret_absent(bytes: &[u8], sentinel: &str) {
    assert!(
        !bytes
            .windows(sentinel.len())
            .any(|window| window == sentinel.as_bytes()),
        "forge credential escaped its subprocess environment"
    );
}

#[test]
fn x8_c6_gate_and_claude_review_complete_during_forge_backoff_without_monitor() {
    use std::collections::BTreeMap;
    use thala_domain::job::{JobIsolation, JobOutcome};
    use thala_domain::snapshot::SnapshotBody;
    let (runtime, mut config, connection, template) = c6_runtime_fixture();
    let a = persist_c6_claim(&runtime, &connection, &template, "c6-host-a", "dependency");
    let b = persist_c6_claim(&runtime, &connection, &template, "c6-host-b", "gate");
    let c = persist_c6_claim(&runtime, &connection, &template, "c6-host-c", "review");
    // The launch precheck reserves an extra slot even when reusing a created worktree.
    config.worktree_capacity = 3;
    let model = template
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "claude")
        .unwrap();
    let scenario = runtime.write_scenario(&serde_json::json!({"paid_call": false, "payload": {"findings": []}, "model": model.model, "used_skills": [], "skill_usage_reported": true})).unwrap();
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("claude", &scenario).unwrap(),
    );
    let receiver = thala_daemon::discovery::queue_discovery(
        config.harness_tables.clone(),
        config.harness_executables.clone(),
        config.inherited_env.clone(),
        config.paths.credential_source_home.clone(),
        config.api_profiles.clone(),
        config.paths.state_dir.clone(),
        config.toolchain_executables.clone(),
        1,
    );
    let mut discovered = Vec::new();
    loop {
        match receiver.recv_timeout(Duration::from_secs(30)) {
            Ok(record) => discovered.push(record),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Err(error) => panic!("fake discovery failed: {error}"),
        }
    }
    let available = discovered
        .iter()
        .flat_map(|record| {
            record
                .available_models
                .iter()
                .map(|model| thala_domain::authorization::AgentModel {
                    harness: match record.harness {
                        thala_domain::agent::HarnessKind::Codex => "codex",
                        thala_domain::agent::HarnessKind::Claude => "claude",
                        thala_domain::agent::HarnessKind::Agy => "agy",
                        thala_domain::agent::HarnessKind::Pi => "pi",
                        thala_domain::agent::HarnessKind::Copilot => "copilot",
                    }
                    .into(),
                    model: model.clone(),
                })
        })
        .collect();
    thala_store::write::insert_snapshot(
        &connection,
        &thala_domain::snapshot::Snapshot::new(
            SnapshotKind::AgentCapability,
            Seq(50_000),
            SnapshotBody::AgentCapability {
                available,
                discovered: discovered.clone(),
            },
        )
        .unwrap(),
    )
    .unwrap();
    let log = configure_fake_gh(
        &runtime,
        &mut config,
        serde_json::json!({"status": 429, "retry_after_secs": 120}),
    );
    thala_store::write::request_forge_refresh(
        &connection,
        &ForgeRefreshIntent {
            key: ForgeObjectKey("pr:example/thala#42".into()),
            claim: Some(a.clone()),
            reason: ForgeRefreshReason::Dependency,
            requested_seq: Seq(0),
        },
    )
    .unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    thala_daemon::github::service_configured_pending(&connection, &config, now).unwrap();
    assert_eq!(latest_forge_window(&connection).1, Some(now + 120));
    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-c6-host-jobs").unwrap();
    core.wait_for_first_tick().unwrap();
    // Prepare both registered worktrees before either wrapper measures its baseline. M3
    // harvest checks worktrees against the current claim, so a different claim's worktree
    // appearing mid-job would make this forge-isolation fixture fail with BranchMutation.
    let jobs = thala_store::facts::load_launchable_jobs(&connection).unwrap();
    assert_eq!(jobs.len(), 2, "only the gate and review must be launchable");
    let checkout = thala_git::cli::GitCli::open(&runtime.repo_dir)
        .unwrap()
        .resolve_ref("refs/heads/c6-candidate")
        .unwrap()
        .unwrap();
    for job in &jobs {
        let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
        let stage = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id == job.stage)
            .unwrap();
        let intent = thala_domain::worktree::worktree_intent_for(
            &job.r#ref,
            stage,
            &job.claim,
            job.input.ship_candidate_input.as_ref(),
            &config.paths.worktree_root,
        );
        let mut diagnostics = Vec::new();
        let mut setup_doctor = Vec::new();
        assert!(thala_daemon::worktree::ensure_worktree_created(
            &config,
            &connection,
            job,
            &intent,
            &checkout,
            JobIsolation::SameUidOptIn,
            &mut diagnostics,
            &mut setup_doctor,
        )
        .unwrap()
        .is_some());
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert!(setup_doctor.is_empty(), "{setup_doctor:?}");
        // Only worktree setup belongs to the fixture. Launch owns the runtime directory
        // and will regenerate this baseline when it prepares the actual job.
        let runtime_dir = Path::new(&config.paths.runtime_root)
            .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
        std::fs::remove_file(runtime_dir.join("baseline.json")).unwrap();
        std::fs::remove_dir(runtime_dir).unwrap();
    }
    std::fs::write(
        runtime.root.path().join("release-review"),
        "continue under forge backoff",
    )
    .unwrap();
    let discoveries: BTreeMap<_, _> = discovered
        .iter()
        .map(|record| (record.harness, record.clone()))
        .collect();
    let mut wrappers = Vec::new();
    let mut doctor = Vec::new();
    let process_tree = common::launch::TestProcessTree::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    loop {
        thala_daemon::launch::launch_ready_jobs(
            &config,
            &connection,
            "ri-c6-host-jobs",
            Some(JobIsolation::SameUidOptIn),
            &discoveries,
            &mut doctor,
            &mut wrappers,
            &process_tree,
        )
        .unwrap();
        assert!(
            doctor.iter().all(
                |entry| entry.kind != thala_domain::projection::DoctorKind::CredentialNotCopied
            ),
            "C6 jobs must receive copied fixture credentials: {doctor:?}"
        );
        if [&b, &c].iter().all(|claim| {
            thala_store::facts::load_job_results(&connection, claim)
                .unwrap()
                .iter()
                .any(|result| matches!(result.outcome, JobOutcome::Completed { .. }))
        }) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "gate or review stalled; doctor={doctor:?}; B={:?}; C={:?}; {}",
            thala_store::facts::load_job_results(&connection, &b).unwrap(),
            thala_store::facts::load_job_results(&connection, &c).unwrap(),
            core.stderr_diagnostics()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let reviewer = jobs
        .iter()
        .find(|job| job.agent_model.harness == "claude")
        .unwrap();
    let relative_credential = ".claude/.credentials.json";
    let source = Path::new(&config.paths.credential_source_home).join(relative_credential);
    let copied = Path::new(&config.paths.job_home_root)
        .join(format!("{}@{}", reviewer.r#ref.job, reviewer.r#ref.attempt))
        .join(relative_credential);
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let metadata = std::fs::symlink_metadata(&copied).unwrap();
    assert!(
        metadata.file_type().is_file(),
        "credential must be a real file"
    );
    assert_ne!(metadata.ino(), std::fs::metadata(&source).unwrap().ino());
    assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    assert_eq!(
        std::fs::read(&copied).unwrap(),
        std::fs::read(&source).unwrap()
    );
    for claim in [&b, &c] {
        assert!(
            thala_store::facts::load_evidence(&connection, claim)
                .unwrap()
                .iter()
                .any(|evidence| evidence.accepted
                    && matches!(
                        evidence.verdict,
                        thala_domain::evidence::EvidenceVerdict::Pass
                    )),
            "{claim} must have an accepted gate/review result"
        );
    }
    assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1);
    assert!(thala_store::facts::load_claim_facts(&connection, &a)
        .unwrap()
        .claim
        .closure
        .is_none());
    core.request_stop().unwrap();
    assert!(core.wait().unwrap().success());
    for mut wrapper in wrappers {
        assert!(wrapper.wait().unwrap().success());
    }
}
