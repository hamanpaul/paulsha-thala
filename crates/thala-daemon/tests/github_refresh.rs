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
    let requests_before = thala_store::facts::load_external_api_budget(&connection, 1, 5, 3_600)
        .expect("read charged forge request count")
        .used_requests;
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
    let connection = thala_store::connection::open_read_only(Path::new(&config.paths.state_db))
        .expect("read worker budget after local monitor queries");
    assert_eq!(
        thala_store::facts::load_external_api_budget(&connection, 1, 5, 3_600)
            .expect("read charged forge request count")
            .used_requests,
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
    use std::time::Instant;

    use thala_domain::agent::HarnessKind;
    use thala_domain::job::JobIsolation;
    use thala_domain::snapshot::SnapshotBody;

    let (runtime, mut config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let fake_gh_directory = runtime.root.path().join("slow-gh-bin");
    std::fs::create_dir(&fake_gh_directory).expect("create isolated gh PATH directory");
    let script = fake_gh_directory.join("gh");
    std::fs::write(
        &script,
        "#!/bin/sh\n/bin/sleep 1\nprintf 'HTTP/1.1 200 OK\\r\\n\\r\\n{}'\n",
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

    let started = Instant::now();
    thala_daemon::github::tick_background(&config).expect("schedule background forge worker");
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
        started.elapsed() < Duration::from_millis(500),
        "the Ready launch waited for the one-second forge response"
    );
    assert!(
        thala_store::facts::load_forge_refresh_requests(&connection, true)
            .expect("read still-pending slow forge request")
            .iter()
            .any(|request| request.key == ForgeObjectKey("provider:github".into())),
        "forge remains in flight while the unrelated job has already launched"
    );
    for mut wrapper in wrappers {
        assert!(wrapper
            .wait()
            .expect("wait for unrelated fake job")
            .success());
    }
}

#[test]
fn c6_subset_github_429_waits_only_dependent_claim() {
    let connection = thala_store::connection::open_in_memory().expect("open isolated forge store");
    request_dependency(&connection, "pr:example/thala#42");
    let port = FixtureForge::new([ForgeFetchRecord {
        response: thala_domain::forge::ForgeResponseKind::TooManyRequests {
            retry_after_secs: Some(120),
            reset_unix: None,
        },
        etag: None,
        body: None,
    }]);

    service_pending(&connection, &access(), 100, &port).expect("record 429 outcome");
    assert_eq!(
        thala_store::facts::load_forge_refresh_requests(&connection, true)
            .expect("read dependency still awaiting observation")
            .len(),
        1,
        "only the dependent PR observation remains waiting after 429"
    );
    assert_eq!(
        thala_store::facts::load_external_api_budget(&connection, 101, 5, 3_600)
            .expect("read retry-after backoff")
            .backoff_until_unix,
        Some(220)
    );
    if container_socket_fixture_enabled() {
        assert_local_monitor_responsive();
    }
}

#[test]
fn c6_subset_github_403_backoff_monitor_responsive() {
    let connection = thala_store::connection::open_in_memory().expect("open isolated forge store");
    request_dependency(&connection, "pr:example/thala#42");
    let port = FixtureForge::new((0..3).map(|_| ForgeFetchRecord {
        response: thala_domain::forge::ForgeResponseKind::Forbidden {
            retry_after_secs: None,
            reset_unix: None,
        },
        etag: None,
        body: None,
    }));

    for now in [0, 60, 180] {
        service_pending(&connection, &access(), now, &port).expect("record 403 outcome");
    }
    let budget = thala_store::facts::load_external_api_budget(&connection, 180, 5, 3_600)
        .expect("read exponential backoff");
    assert_eq!(budget.used_requests, 3);
    assert_eq!(budget.consecutive_failures, 3);
    assert_eq!(budget.backoff_until_unix, Some(420));
    if container_socket_fixture_enabled() {
        assert_local_monitor_responsive();
    }
}

#[test]
fn c6_subset_malformed_pr_observation_isolated() {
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
    if container_socket_fixture_enabled() {
        assert_local_monitor_responsive();
    }
}

fn container_socket_fixture_enabled() -> bool {
    if std::env::var_os(SOCKET_INTEGRATION).is_some() {
        true
    } else {
        eprintln!(
            "DEFERRED: set {SOCKET_INTEGRATION}=1 in a Unix-socket-capable CI/container environment"
        );
        false
    }
}

fn assert_local_monitor_responsive() {
    let fixture = common::monitor::Fixture::new();
    let _server = fixture.start_server();
    let started = std::time::Instant::now();
    for _ in 0..100 {
        let _ = fixture.request(MonitorQuery::Status { claim: None });
    }
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "monitor queries must remain local while forge is in backoff"
    );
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
