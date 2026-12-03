#![cfg(feature = "test-support")]

mod common;

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::ids::{BudgetId, Seq};
use thala_domain::job::{JobIsolation, RuntimeInstanceSource};
#[cfg(unix)]
use thala_domain::release::DispatchGateReason;
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};

#[cfg(target_os = "linux")]
struct RootModeDaemon(common::daemon::DaemonProcess);

#[cfg(target_os = "linux")]
impl Drop for RootModeDaemon {
    fn drop(&mut self) {
        let _ = std::process::Command::new("kill")
            .args(["-TERM", &self.0.id().to_string()])
            .status();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match self.0.try_wait() {
                Ok(Some(_)) | Err(_) => return,
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                Ok(None) => break,
            }
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires root and CI core persona UID 23003"]
fn s11_6_linux_f_u1_real_core_runs_as_core_uid_and_owns_tick_files() {
    use std::os::unix::fs::MetadataExt;

    let runtime = common::TestRuntime::new_root_mode().expect("root-mode Core runtime");
    let config = common::daemon_config(&runtime).expect("injected daemon config");
    let database = Path::new(&runtime.paths.state_db).to_path_buf();
    thala_daemon::platform::unix::run_as_uid(
        common::TEST_CORE_UID,
        common::TEST_CORE_GID,
        move || {
            thala_store::connection::open_path(&database)
                .map(|_| ())
                .map_err(|error| std::io::Error::other(error.to_string()))
        },
    )
    .expect("Core UID initializes its state database");

    let daemon = common::daemon::spawn_daemon(&runtime, &config).expect("spawn real daemon");
    let mut daemon = RootModeDaemon(daemon);
    let tick_path = Path::new(&config.paths.state_dir).join("core-tick.json");
    let identity_path = Path::new(&config.paths.state_dir).join("core-runtime.json");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !tick_path.is_file() {
        assert!(
            Instant::now() < deadline,
            "real Core did not publish its tick"
        );
        if let Some(status) = daemon.0.try_wait().expect("probe root-mode daemon") {
            panic!("root-mode daemon exited before Core tick: {status}");
        }
        thread::sleep(Duration::from_millis(10));
    }

    let identity: serde_json::Value = serde_json::from_slice(
        &fs::read(&identity_path).expect("Core publishes its runtime identity"),
    )
    .expect("Core runtime identity is valid JSON");
    let core_pid = identity["pid"].as_u64().expect("Core identity has a PID");
    let status = fs::read_to_string(format!("/proc/{core_pid}/status"))
        .expect("read live Core process identity");
    let effective_uid = status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .and_then(|uids| uids.split_whitespace().nth(1))
        .and_then(|uid| uid.parse::<u32>().ok())
        .expect("Core process status contains effective UID");
    assert_eq!(effective_uid, common::TEST_CORE_UID);
    let database_path = Path::new(&config.paths.state_db);
    assert_eq!(
        fs::symlink_metadata(database_path).unwrap().uid(),
        common::TEST_CORE_UID
    );
    assert!(
        !common::access_as_uid(
            database_path,
            "-r",
            common::TEST_JOB_UID,
            common::TEST_JOB_GID
        ),
        "builder UID must not read the Core-owned state database"
    );
    assert_eq!(
        fs::symlink_metadata(&identity_path).unwrap().uid(),
        common::TEST_CORE_UID
    );
    assert_eq!(
        fs::symlink_metadata(&tick_path).unwrap().uid(),
        common::TEST_CORE_UID
    );
    assert_eq!(
        fs::symlink_metadata(Path::new(&config.paths.state_dir).join("core.lock"))
            .unwrap()
            .uid(),
        common::TEST_CORE_UID
    );
}

#[test]
fn c8_real_core_holds_empty_os_lock_and_publishes_runtime_identity() {
    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let config = common::daemon_config(&runtime).expect("injected daemon config");
    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-core-lock-test")
        .expect("spawn real Core binary");
    let identity = core
        .wait_for_runtime_identity()
        .expect("Core publishes identity after acquiring core.lock");
    assert_eq!(identity["pid"].as_u64(), Some(u64::from(core.id())));
    assert!(identity["process_start_time"].as_u64().is_some());
    assert!(!identity["nonce"].as_str().unwrap_or_default().is_empty());
    assert_eq!(identity["runtime_instance_id"], "ri-core-lock-test");

    let lock_path = Path::new(&config.paths.state_dir).join("core.lock");
    assert_eq!(fs::metadata(&lock_path).unwrap().len(), 0);
    let probe = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&lock_path)
        .expect("open existing lock file");
    assert!(
        probe.try_lock().is_err(),
        "the live Core must hold the OS lock"
    );

    core.request_stop()
        .expect("ask Core to stop after its current tick");
    assert!(core.wait().expect("Core shutdown").success());
    assert!(File::open(&lock_path).unwrap().try_lock().is_ok());
}

/// m3-wp10-r14-rulings (b): a real Core parked at the pre-harvest pause exits within the stop budget
/// (1 s, plus the 2 s grace) instead of waiting for the tick to finish. The pause is entered before
/// `core-tick.json` is written, so the tick is still open when the stop request arrives.
#[test]
fn m3_wp10_r14_stop_request_exits_core_parked_before_harvest() {
    const STOP_BUDGET: Duration = Duration::from_secs(3);

    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let mut config = common::daemon_config(&runtime).expect("injected daemon config");
    let pause_path = runtime.root.path().join("pause-before-harvest-r14");
    fs::write(&pause_path, b"pause").expect("park Core at the harvest boundary");
    config.inherited_env.insert(
        "THALA_TEST_CORE_PAUSE_BEFORE_HARVEST".into(),
        pause_path.to_string_lossy().into_owned(),
    );
    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-wp10-r14-stop")
        .expect("spawn real Core binary");
    core.wait_for_runtime_identity()
        .expect("Core publishes identity before the tick");

    // Give the first tick time to reach the pause. An unfinished tick has not written core-tick.json.
    thread::sleep(Duration::from_millis(300));
    let tick_path = Path::new(&config.paths.state_dir).join("core-tick.json");
    assert!(
        !tick_path.exists(),
        "Core must still be inside the tick (parked before harvest) when the stop arrives"
    );

    let requested = Instant::now();
    core.request_stop().expect("ask Core to stop while parked");
    let status = core.wait().expect("Core exits after the stop request");
    let elapsed = requested.elapsed();
    assert!(status.success(), "Core exits cleanly: {status}");
    assert!(
        elapsed <= STOP_BUDGET,
        "Core took {elapsed:?} to exit after a stop request while parked; budget {STOP_BUDGET:?}"
    );
}

#[test]
fn c8_second_real_core_exits_without_overwriting_runtime_identity() {
    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let config = common::daemon_config(&runtime).expect("injected daemon config");
    let mut owner = common::core_loop::spawn_core(&runtime, &config, "ri-core-owner")
        .expect("spawn lock owner");
    let identity = owner
        .wait_for_runtime_identity()
        .expect("lock owner publishes runtime identity");
    let identity_bytes = fs::read(Path::new(&config.paths.state_dir).join("core-runtime.json"))
        .expect("read owner's runtime identity");

    // The owner is alive, so its identity files must not be cleared before the probe starts.
    let mut duplicate =
        common::core_loop::spawn_core_beside_live_owner(&runtime, &config, "ri-core-duplicate")
            .expect("spawn duplicate Core");
    let status = duplicate
        .wait()
        .expect("duplicate exits after lock conflict");

    assert!(
        !status.success(),
        "a second Core must fail closed on the OS lock"
    );
    assert_eq!(
        fs::read(Path::new(&config.paths.state_dir).join("core-runtime.json")).unwrap(),
        identity_bytes,
        "the rejected process must not replace the live owner's identity"
    );
    assert_eq!(identity["runtime_instance_id"], "ri-core-owner");
    owner.request_stop().expect("stop lock owner");
    assert!(owner.wait().expect("Core shutdown").success());
}

/// m3-wp7-r11-rulings (b), Core half: the real Core opens an existing core.lock read-write and keeps
/// its content and inode, and it publishes its identity only after it holds the lock.
#[test]
fn m3_wp7_r11_real_core_opens_existing_core_lock_without_truncating_or_recreating_it() {
    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let config = common::daemon_config(&runtime).expect("injected daemon config");
    let lock_path = Path::new(&config.paths.state_dir).join("core.lock");
    fs::write(&lock_path, b"prepared-by-daemon").expect("prepare core.lock");
    #[cfg(unix)]
    let inode_before = {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(&lock_path).expect("stat core.lock").ino()
    };
    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-core-lock-keep")
        .expect("spawn real Core");
    core.wait_for_runtime_identity()
        .expect("Core publishes identity after locking");
    // Windows LockFileEx is mandatory: while Core holds core.lock, another handle cannot read its
    // bytes (os error 33). The length still shows that opening did not truncate the file, and the
    // content is compared once Core has released the lock.
    #[cfg(unix)]
    assert_eq!(
        fs::read(&lock_path).expect("read core.lock"),
        b"prepared-by-daemon",
        "opening core.lock must not truncate it"
    );
    #[cfg(windows)]
    assert_eq!(
        fs::metadata(&lock_path).expect("stat core.lock").len(),
        b"prepared-by-daemon".len() as u64,
        "opening core.lock must not truncate it"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let after = fs::metadata(&lock_path).expect("stat core.lock");
        assert_eq!(after.ino(), inode_before, "core.lock must not be recreated");
    }
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());
    #[cfg(windows)]
    assert_eq!(
        fs::read(&lock_path).expect("read core.lock after Core released it"),
        b"prepared-by-daemon",
        "opening core.lock must not truncate it"
    );
}

/// m3-wp10-r2-rulings: a claim without a plan has no planner stage in its facts. Core still
/// dispatches the bootstrap planning job (persona planner, input Spec, output Plan, no required
/// skills), and the daemon's launch resolves the same stage and renders an empty Required skills
/// section. Unix only, like the fake-harness launch tests beside it.
#[cfg(unix)]
#[test]
fn m3_wp10_r2_plan_less_claim_dispatches_and_launches_bootstrap_planner() {
    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let (mut config, connection, claim) =
        core_loop_open_claim_fixture_with(&runtime, "claim-wp10-r2-no-plan", |facts| {
            facts.plan = None
        });
    let facts =
        thala_store::facts::load_claim_facts(&connection, &claim).expect("load fixture facts");
    assert!(facts.plan.is_none(), "the fixture claim has no plan");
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
        .expect("fixture has Codex discovery");
    // The fixture's inventory time lies in the future, which launch treats as stale. Launch sees a
    // freshly observed inventory, as the daemon would after its startup discovery.
    let discovery = DiscoveryRecord {
        observed_unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after the epoch")
            .as_secs()
            .saturating_sub(60),
        ..discovery
    };
    let scenario = runtime
        .write_scenario(&serde_json::json!({ "paid_call": false }))
        .expect("write fake harness scenario");
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime
            .fake_harness_env("codex", &scenario)
            .expect("fake Codex harness environment"),
    );
    let runtime_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp10-r2-no-plan",
        1_800_000_000,
    )
    .expect("record runtime instance");

    let mut core =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn real Core");
    core.wait_for_runtime_identity()
        .expect("Core publishes identity");
    let planning = wait_for_bootstrap_planning_job(&connection, &claim);
    core.request_stop().expect("stop Core after dispatch");
    assert!(core.wait().expect("Core shutdown").success());

    assert_eq!(planning.persona, thala_domain::persona::Persona::Planner);
    assert!(planning.input.required_skill_digests.is_empty());

    let mut wrappers = Vec::new();
    let mut doctor = Vec::new();
    let process_tree = common::launch::TestProcessTree::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut doctor,
        &mut wrappers,
        &process_tree,
    )
    .expect("daemon launch resolves the bootstrap planning stage");
    assert_eq!(
        wrappers.len(),
        1,
        "the bootstrap planner launches once; doctor={doctor:?}"
    );
    let runtime_dir = Path::new(&config.paths.runtime_root).join(format!(
        "job-{}@{}",
        planning.r#ref.job, planning.r#ref.attempt
    ));
    let prompt =
        fs::read_to_string(runtime_dir.join("prompt.md")).expect("launch wrote the prompt");
    assert!(
        prompt.starts_with("# Required skills\n無\n"),
        "a planning job without required skills renders an empty section; prompt: {prompt}"
    );
    assert!(
        prompt.contains("goal of claim-wp10-r2-no-plan"),
        "the planner prompt is built from the Spec input"
    );
    assert!(wrappers
        .remove(0)
        .wait()
        .expect("planner wrapper exits")
        .success());
}

#[cfg(unix)]
fn wait_for_bootstrap_planning_job(
    connection: &thala_store::connection::Connection,
    claim: &thala_domain::ids::ClaimId,
) -> thala_domain::job::Job {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let planning = thala_store::facts::load_jobs(connection, claim)
            .expect("load claim jobs")
            .into_iter()
            .find(|job| {
                job.stage == thala_domain::ids::StageId::from(thala_domain::ids::StageId::PLANNING)
                    && job.current
                    && matches!(job.state, thala_domain::job::JobState::Ready)
            });
        if let Some(job) = planning {
            return job;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not dispatch the bootstrap planning job"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn m3_wp11_real_core_tick_publishes_slow_tick_streak_for_doctor() {
    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let config = common::daemon_config(&runtime).expect("injected daemon config");
    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-core-tick-stats")
        .expect("spawn real Core binary");
    core.wait_for_runtime_identity()
        .expect("Core publishes identity after acquiring core.lock");

    let tick_path = Path::new(&config.paths.state_dir).join("core-tick.json");
    let deadline = Instant::now() + Duration::from_secs(10);
    let tick = loop {
        if let Ok(bytes) = fs::read(&tick_path) {
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                break value;
            }
        }
        assert!(
            Instant::now() < deadline,
            "Core did not publish core-tick.json"
        );
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(tick["slow_tick_streak"].as_u64(), Some(0));

    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());
}

#[test]
fn m3_wp10_core_consumes_rediscovered_unavailable_agent_and_projects_doctor_state() {
    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let (mut config, connection, claim) =
        core_loop_open_claim_fixture(&runtime, "claim-wp10-rediscovery-doctor");
    config.tick_interval_ms = 10;
    let observed_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time follows Unix epoch")
        .as_secs();
    thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp10-rediscovery-doctor",
        observed_unix,
    )
    .expect("record Core runtime instance");

    let facts =
        thala_store::facts::load_claim_facts(&connection, &claim).expect("load open claim facts");
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .expect("fixture authorizes Codex")
        .clone();
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fake-codex".into()),
        available_models: vec![model.model.clone()],
        login: LoginState::LoggedOut,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix,
        login_failure_valid_until_unix: Some(observed_unix.saturating_add(600)),
    };
    let snapshot = Snapshot::new(
        SnapshotKind::AgentCapability,
        Seq(facts.observed_seq.0.saturating_add(1)),
        SnapshotBody::AgentCapability {
            available: vec![model.clone()],
            discovered: vec![discovery],
        },
    )
    .expect("valid rediscovery snapshot");
    thala_store::write::insert_snapshot(&connection, &snapshot)
        .expect("persist fresh logged-out discovery result");

    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-wp10-rediscovery-doctor")
        .expect("spawn real Core");
    core.wait_for_runtime_identity()
        .expect("Core publishes runtime identity");
    wait_for_core_tick_after(
        &Path::new(&config.paths.state_dir).join("core-tick.json"),
        None,
    );

    let view = thala_store::facts::load_derived_view(&connection, &claim)
        .expect("load Core's derived view")
        .expect("Core persists a claim view");
    assert!(
        view.rendered
            .actions
            .iter()
            .any(|action| { action.contains("目前受阻：沒有可用的 agent model") }),
        "Core must project the refreshed discovery as unavailable: {:?}",
        view.rendered.actions
    );
    assert!(
        thala_store::facts::load_jobs(&connection, &claim)
            .expect("load jobs after Core tick")
            .is_empty(),
        "Core must not dispatch a job from the logged-out subscription"
    );

    let status = thala_store::facts::load_runtime_status(&connection, observed_unix)
        .expect("load monitor runtime status from the refreshed snapshot");
    assert!(
        status.agents.iter().any(|agent| {
            agent.agent_model == model
                && agent.decision == thala_domain::resource::AvailabilityDecision::UnavailableDoctor
        }),
        "the refreshed discovery must surface the unavailable doctor decision"
    );

    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());
}

#[test]
fn m3_wp10_core_reinventories_expired_login_failure_and_updates_doctor_status() {
    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let mut config = common::daemon_config(&runtime).expect("injected daemon config");
    config.tick_interval_ms = 10;
    let connection = common::launch::open_test_store(&runtime).expect("open fixture store");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time follows Unix epoch")
        .as_secs();
    let model = thala_testkit::builders::builder_model();
    let expired = DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fake-codex".into()),
        available_models: vec![model.model.clone()],
        login: LoginState::LoggedOut,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix: now.saturating_sub(3600),
        login_failure_valid_until_unix: Some(now.saturating_sub(1)),
    };
    let expired_snapshot = Snapshot::new(
        SnapshotKind::AgentCapability,
        Seq(1),
        SnapshotBody::AgentCapability {
            available: vec![model.clone()],
            discovered: vec![expired],
        },
    )
    .expect("valid expired discovery snapshot");
    thala_store::write::insert_snapshot(&connection, &expired_snapshot)
        .expect("persist expired login failure");

    let scenario = runtime
        .write_scenario(&serde_json::json!({
            "codex_login_status": "Not logged in",
            "login_exit_code": 1
        }))
        .expect("write fake Codex discovery scenario");
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime
            .fake_harness_env("codex", &scenario)
            .expect("build fake Codex environment"),
    );

    // WP5 moved secret-bearing rediscovery to the daemon. Keep the M3 assertion at its
    // Core-visible status boundary: the daemon tick must persist the new observation before the
    // doctor projection is read.
    // Keep ownership of the real Core child so the original successful-exit assertion remains
    // executable. The daemon finds its existing lock and only owns secret-bearing discovery.
    let instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp7-test",
        now,
    )
    .expect("record shared runtime instance");
    let mut core = common::core_loop::spawn_core(&runtime, &config, &instance.runtime_instance_id)
        .expect("spawn real Core owned by the fixture");
    core.wait_for_runtime_identity()
        .expect("Core holds its lock before daemon startup");
    let mut daemon =
        common::daemon::spawn_daemon(&runtime, &config).expect("spawn daemon beside the live Core");

    let deadline = Instant::now() + Duration::from_secs(10);
    let refreshed = loop {
        let status = thala_store::facts::load_runtime_status(&connection, now.saturating_add(1))
            .expect("load current doctor status");
        if let Some(agent) = status
            .agents
            .iter()
            .find(|agent| agent.agent_model == model)
        {
            if agent
                .discovery
                .as_ref()
                .is_some_and(|record| record.observed_unix >= now)
            {
                break agent.clone();
            }
        }
        assert!(
            Instant::now() < deadline,
            "Core did not consume the daemon-refreshed discovery result\n{}",
            common::daemon::core_restart_diagnostic(&mut daemon, &runtime)
        );
        thread::sleep(Duration::from_millis(10));
    };
    let discovery = refreshed
        .discovery
        .as_ref()
        .expect("Core persists the re-inventory result");
    assert!(discovery
        .signals
        .contains(&thala_domain::agent::DiscoverySignalKind::LoginStatus));
    assert_eq!(discovery.login, LoginState::LoggedOut);
    assert!(discovery
        .login_failure_valid_until_unix
        .is_some_and(|until| until > now));
    assert_eq!(
        refreshed.decision,
        thala_domain::resource::AvailabilityDecision::UnavailableDoctor
    );
    daemon.kill().expect("stop daemon supervision");
    daemon.wait().expect("daemon exits");
    core.request_stop().expect("request Core shutdown");
    assert!(core.wait().expect("Core shutdown").success());
}

#[test]
fn s17_2_real_job_quota_error_marks_exhausted() {
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_domain::decision::{Decision, DecisionKind};
    use thala_domain::ids::{DecisionId, Seq};
    use thala_domain::resource::SubscriptionAvailability;
    use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
    use thala_testkit::builders::{builder_model, reviewer_model, ClaimFactsBuilder};

    let runtime = common::TestRuntime::new().expect("isolated F-A9 runtime");
    let mut config = common::daemon_config(&runtime).expect("injected daemon config");
    config.tick_interval_ms = 10;
    let primary_model = builder_model();
    let scenario = runtime
        .write_scenario(&serde_json::json!({
            "paid_call": false,
            "model": primary_model.model,
            "stderr": "weekly quota exhausted",
            "exit_code": 1
        }))
        .expect("write isolated quota failure scenario");
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime
            .fake_harness_env("codex", &scenario)
            .expect("build fake Codex environment"),
    );

    let connection = common::launch::open_test_store(&runtime).expect("open fixture store");
    let head = thala_git::cli::GitCli::open(&runtime.repo_dir)
        .expect("open fixture repository")
        .head_commit(&runtime.repo_dir)
        .expect("read fixture HEAD")
        .expect("fixture has an initial commit");
    let alternate_model = reviewer_model();
    let mut facts = ClaimFactsBuilder::new("claim-f-a9-core").build();
    facts.authorization.same_uid_opt_in = true;
    facts.authorization.allowed_agent_models = vec![primary_model.clone(), alternate_model.clone()];
    facts.jobs.clear();
    facts.merge_queue.current_tip = head.clone();
    facts
        .gate_sources
        .values_mut()
        .for_each(|source| *source = head.clone());
    facts.resources.subscriptions = vec![
        SubscriptionAvailability {
            subscription: "primary".into(),
            agent_model: primary_model.clone(),
            weekly_remaining_pct: None,
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: None,
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: None,
            five_hour_reset_unix: None,
            observed_unix: None,
            valid_until_unix: None,
            weekly_observed_unix: None,
            five_hour_observed_unix: None,
        },
        SubscriptionAvailability {
            subscription: "alternate".into(),
            agent_model: alternate_model.clone(),
            weekly_remaining_pct: Some(50),
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: None,
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: None,
            five_hour_reset_unix: None,
            observed_unix: None,
            valid_until_unix: None,
            weekly_observed_unix: None,
            five_hour_observed_unix: None,
        },
    ];
    let observed_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time follows Unix epoch")
        .as_secs()
        .saturating_sub(60);
    let primary_discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fake-codex".into()),
        available_models: vec![primary_model.model.clone()],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix,
        login_failure_valid_until_unix: None,
    };
    let alternate_discovery = DiscoveryRecord {
        harness: HarnessKind::Claude,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fake-claude".into()),
        available_models: vec![alternate_model.model.clone()],
        login: LoginState::LoggedIn,
        quota_readable: true,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix,
        login_failure_valid_until_unix: None,
    };
    let job = common::launch::install_ready_builder_fixture(
        &connection,
        &mut facts,
        head,
        primary_discovery.clone(),
        None,
    )
    .expect("install the current Ready builder job");
    let capability = Snapshot::new(
        SnapshotKind::AgentCapability,
        Seq(facts.observed_seq.0.saturating_add(50)),
        SnapshotBody::AgentCapability {
            available: vec![primary_model.clone(), alternate_model.clone()],
            discovered: vec![primary_discovery, alternate_discovery],
        },
    )
    .expect("two-harness capability snapshot");
    thala_store::write::insert_snapshot(&connection, &capability)
        .expect("persist the alternative agent model");

    let plan = facts.plan.as_ref().expect("fixture has a plan");
    let next_seq: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .expect("read next facts sequence");
    let adoption = Decision {
        id: DecisionId::from("f-a9-plan-adoption"),
        claim: Some(job.claim.clone()),
        kind: DecisionKind::PlanAdopted {
            plan: plan.id.clone(),
            revision: plan.revision,
            plan_review: None,
        },
        seq: Seq(u64::try_from(next_seq).expect("facts sequence is non-negative")),
    };
    thala_store::write::insert_decision(&connection, &adoption)
        .expect("persist plan adoption decision");
    thala_store::write::adopt_plan(&connection, &plan.id, plan.revision, &adoption.id, &|_| {
        true
    })
    .expect("adopt the builder plan");
    let runtime_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-f-a9-core",
        observed_unix,
    )
    .expect("record runtime instance");

    // Let the regular Codex adapter parse the checked-in quota marker table. The executable is
    // still the isolated fake harness; without this opt-in, test-support selects its deliberately
    // smaller marker parser, which does not model weekly quota errors.
    config.inherited_env.remove("THALA_FAKE_AS");
    let wrappers = common::core_loop::launch_fake_ready_job(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        &job,
    )
    .expect("launch the fake job that reports weekly quota exhaustion");
    assert_eq!(wrappers.len(), 1);
    assert!(wrappers
        .into_iter()
        .next()
        .unwrap()
        .wait()
        .unwrap()
        .success());

    let mut core =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn real Core to collect the quota result");
    core.wait_for_runtime_identity()
        .expect("Core publishes runtime identity");
    wait_for_job_collection(&connection, &job.r#ref);

    let collected_failure: String = connection
        .query_row(
            "SELECT failure_class FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("read collected quota failure");
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    assert_eq!(
        collected_failure,
        "weekly_quota_exhausted",
        "terminal={}, stderr={}, stdout={}",
        fs::read_to_string(runtime_dir.join("terminal.json")).unwrap_or_default(),
        fs::read_to_string(runtime_dir.join("stderr.log")).unwrap_or_default(),
        fs::read_to_string(runtime_dir.join("stdout.log")).unwrap_or_default(),
    );
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim)
        .expect("load facts after Core harvest");
    assert!(
        facts.resources.subscriptions.iter().any(|availability| {
            availability.agent_model == primary_model
                && availability.weekly_remaining_pct == Some(0)
        }),
        "Core harvest must persist the primary model's exhausted quota"
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    let reassigned = loop {
        let jobs = thala_store::facts::load_jobs(&connection, &job.claim)
            .expect("load jobs after Core reassignment");
        if let Some(reassigned) = jobs
            .iter()
            .find(|candidate| candidate.stage == job.stage && candidate.r#ref.attempt == 2)
        {
            break reassigned.clone();
        }
        let view = thala_store::facts::load_derived_view(&connection, &job.claim)
            .expect("load derived view while waiting for retry");
        assert!(
            Instant::now() < deadline,
            "quota exhaustion did not dispatch the next builder attempt; jobs={jobs:#?}; view={view:#?}"
        );
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(reassigned.agent_model, alternate_model);

    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());
}

#[test]
fn s11_12_external_ready_binding_survives_daemon_launch_and_core_tick() {
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_domain::decision::{Decision, DecisionKind};
    use thala_domain::ids::{DecisionId, Seq};

    struct ReleaseOnDrop(std::path::PathBuf);
    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            let _ = fs::write(&self.0, b"release");
        }
    }

    let runtime = common::TestRuntime::new().expect("isolated daemon runtime");
    let mut config = common::daemon_config(&runtime).expect("injected daemon config");
    config.tick_interval_ms = 10;
    let release_path = runtime.root.path().join("release-external-ready");
    let scenario = runtime
        .write_scenario(&serde_json::json!({
            "paid_call": false,
            "wait_for_release_file": release_path,
            "wait_timeout_ms": 60_000
        }))
        .expect("write harness scenario with an injected release barrier");
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );
    let pause_path = runtime.root.path().join("pause-before-harvest");
    fs::write(&pause_path, b"pause").expect("pause Core at the harvest boundary");
    config.inherited_env.insert(
        "THALA_TEST_CORE_PAUSE_BEFORE_HARVEST".into(),
        pause_path.to_string_lossy().into_owned(),
    );
    let _release_on_failure = ReleaseOnDrop(release_path.clone());

    let connection = common::launch::open_test_store(&runtime).expect("open fixture store");
    let git = thala_git::cli::GitCli::open(&runtime.repo_dir).expect("open fixture repository");
    let head = git
        .head_commit(&runtime.repo_dir)
        .expect("read fixture HEAD")
        .expect("fixture repository has an initial commit");
    let mut facts =
        thala_testkit::builders::ClaimFactsBuilder::new("claim-r5-external-ready").build();
    // The plan's gate sources must be commits on the live target branch (plan validation
    // checks them against Git); the builder's placeholder commits are not in this repository.
    facts
        .gate_sources
        .values_mut()
        .for_each(|source| *source = head.clone());
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .expect("fixture authorizes Codex")
        .model
        .clone();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock follows Unix epoch")
        .as_secs()
        .saturating_sub(60);
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fake-codex".into()),
        available_models: vec![model],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix: now,
        login_failure_valid_until_unix: None,
    };
    let job = common::wp7::install_ready_builder_claim(
        &connection,
        &mut facts,
        "job-r5-external-ready",
        "reservation-r5-external-ready",
        "budget-r5-external-ready",
        head,
        discovery,
        8,
        None,
    )
    .expect("write an externally assigned current Ready row");
    let plan = facts.plan.as_ref().expect("fixture has a plan");
    let next_seq: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .expect("read next facts sequence");
    let adoption_id = DecisionId::from("decision-r5-external-ready-adopt");
    thala_store::write::insert_decision(
        &connection,
        &Decision {
            id: adoption_id.clone(),
            claim: Some(job.claim.clone()),
            kind: DecisionKind::PlanAdopted {
                plan: plan.id.clone(),
                revision: plan.revision,
                plan_review: None,
            },
            seq: Seq(u64::try_from(next_seq).unwrap()),
        },
    )
    .expect("persist plan adoption");
    thala_store::write::adopt_plan(&connection, &plan.id, plan.revision, &adoption_id, &|_| {
        true
    })
    .expect("adopt fixture plan");
    let previous_view_seq = thala_store::facts::load_derived_view(&connection, &job.claim)
        .expect("read fixture view")
        .map(|view| view.facts_seq.0)
        .unwrap_or_default();
    assert_eq!(job.r#ref.job.as_ref(), "job-r5-external-ready");

    let mut daemon =
        common::daemon::spawn_daemon(&runtime, &config).expect("spawn daemon with the real Core");
    let ready_path = Path::new(&config.paths.state_dir).join("daemon-ready.json");
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if ready_path.is_file() {
            break;
        }
        if let Some(status) = daemon.try_wait().expect("probe daemon startup") {
            panic!(
                "daemon exited before ready ({status}): {}",
                common::daemon::stderr_text(&daemon)
            );
        }
        assert!(Instant::now() < deadline, "daemon did not become ready");
        thread::sleep(Duration::from_millis(10));
    }
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    loop {
        let jobs = thala_store::facts::load_jobs(&connection, &job.claim).unwrap();
        if jobs.iter().any(|row| {
            row.r#ref == job.r#ref
                && row.current
                && matches!(row.state, thala_domain::job::JobState::Launched(_))
        }) && runtime_dir.join("runtime.json").is_file()
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "daemon did not launch the external Ready row; {}",
            common::wp10_core::core_diagnostics(&runtime, &mut daemon)
        );
        thread::sleep(Duration::from_millis(10));
    }
    let target_seq: u64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .expect("read sequence after daemon launch")
        .try_into()
        .unwrap();
    fs::remove_file(&pause_path).expect("resume Core after launch");
    loop {
        let view = thala_store::facts::load_derived_view(&connection, &job.claim)
            .expect("read Core projection");
        let jobs =
            thala_store::facts::load_jobs(&connection, &job.claim).expect("read job history");
        if view
            .as_ref()
            .is_some_and(|view| view.facts_seq.0 >= target_seq.saturating_sub(1))
        {
            assert_eq!(jobs.len(), 1, "Core does not dispatch a duplicate attempt");
            assert!(
                jobs[0].current,
                "Core keeps the launched external row current"
            );
            assert!(matches!(
                jobs[0].state,
                thala_domain::job::JobState::Launched(_)
            ));
            let cancel_requests: i64 = connection
                .query_row(
                    "SELECT count(*) FROM job_cancel_requests WHERE job_id = ?1 AND attempt = ?2",
                    rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                    |row| row.get(0),
                )
                .expect("query stale-attempt cancellation requests");
            assert_eq!(cancel_requests, 0, "matching current job is not cancelled");
            assert!(view.as_ref().unwrap().facts_seq.0 > previous_view_seq);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not reconcile the external Ready binding; {}",
            common::daemon::stderr_text(&daemon)
        );
        thread::sleep(Duration::from_millis(10));
    }
    fs::write(&release_path, b"release").expect("release fake harness before daemon guard drops");
}

#[test]
fn m3_wp10_r11_real_daemon_launches_conflict_builder_from_ship_candidate_ref() {
    use std::process::Command;
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_domain::authorization::AgentModel;
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind};
    use thala_domain::candidate::CandidateRefRecord;
    use thala_domain::decision::{Decision, DecisionKind};
    use thala_domain::evidence::{EvidenceProducer, EvidenceSubject, EvidenceVerdict};
    use thala_domain::git_operation::{
        ExpectedResult, GitOperation, GitOperationFailure, GitOperationKind, GitOperationResult,
    };
    use thala_domain::ids::{
        BudgetId, DecisionId, JobId, LedgerEntryId, OperationId, ReservationId, Seq, TreeId,
    };
    use thala_domain::job::{JobRef, JobState};
    use thala_domain::plan::StageInput;
    use thala_domain::ship_candidate::{MergeStrategy, ShipCandidate, TargetTip};
    use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};

    struct ReleaseOnDrop(std::path::PathBuf);
    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            let _ = fs::write(&self.0, b"release");
        }
    }

    let runtime = common::TestRuntime::new().expect("isolated conflict-builder runtime");
    let mut config = common::daemon_config(&runtime).expect("injected daemon config");
    config.tick_interval_ms = 10;
    let release_path = runtime.root.path().join("release-conflict-builder");
    let scenario = runtime
        .write_scenario(&serde_json::json!({
            "paid_call": false,
            "wait_for_release_file": release_path,
            "wait_timeout_ms": 60_000
        }))
        .expect("write isolated fake harness scenario");
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime
            .fake_harness_env("codex", &scenario)
            .expect("fake Codex environment"),
    );

    let git_output = |arguments: &[&str]| {
        let output = Command::new("git")
            .args(arguments)
            .current_dir(&runtime.repo_dir)
            .output()
            .expect("Git is available to prepare the isolated conflict fixture");
        assert!(
            output.status.success(),
            "git {arguments:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .expect("Git output is UTF-8")
            .trim()
            .to_owned()
    };
    git_output(&["config", "user.name", "WP10 conflict fixture"]);
    git_output(&["config", "user.email", "wp10@example.invalid"]);
    fs::write(
        runtime.repo_dir.join(".gitattributes"),
        "conflict.txt merge=binary\n",
    )
    .expect("write binary merge attribute");
    git_output(&["add", ".gitattributes"]);
    git_output(&[
        "commit",
        "--quiet",
        "-m",
        "configure binary conflict handling",
    ]);
    let git = thala_git::cli::GitCli::open(&runtime.repo_dir).expect("open fixture Git repo");
    let base = git
        .head_commit(&runtime.repo_dir)
        .expect("read base commit")
        .expect("fixture has an initial commit");
    git_output(&["checkout", "-b", "wp10-conflict-source"]);
    fs::write(runtime.repo_dir.join("conflict.txt"), "source version\n")
        .expect("write source side");
    git_output(&["add", "--all"]);
    git_output(&["commit", "--quiet", "-m", "source side"]);
    let source_commit = thala_domain::ids::CommitId::from(git_output(&["rev-parse", "HEAD"]));
    let source_tree = TreeId::from(git_output(&["rev-parse", "HEAD^{tree}"]));
    git_output(&["checkout", "main"]);
    fs::write(
        runtime.repo_dir.join("conflict.txt"),
        "<<<<<<< incomplete marker\n",
    )
    .expect("write target side");
    git_output(&["add", "--all"]);
    git_output(&["commit", "--quiet", "-m", "target side"]);
    let target_commit = thala_domain::ids::CommitId::from(git_output(&["rev-parse", "HEAD"]));
    let (result_tree, conflict) = git
        .form_ship_candidate_preview_with_conflicts(&source_commit, &target_commit)
        .expect("preview source against target");
    assert!(
        conflict.is_some(),
        "fixture creates an actual merge conflict"
    );
    assert_eq!(
        conflict.as_ref().unwrap().hunks,
        vec![thala_domain::ship_candidate::ConflictHunk {
            file: "conflict.txt".into(),
            start: 0,
            end: 0,
        }],
        "Git's merge=binary conflict type takes precedence over the incomplete UTF-8 marker"
    );

    let connection = common::launch::open_test_store(&runtime).expect("open fixture store");
    let mut facts = thala_testkit::builders::ClaimFactsBuilder::development_m3()
        .accepted_candidate(source_tree.as_ref(), base.as_ref())
        .build();
    facts.authorization.same_uid_opt_in = true;
    facts.claim.target_branch = thala_domain::ids::BranchName::from("main");
    facts.merge_queue.current_tip = target_commit.clone();
    facts.merge_queue.position = Some(0);
    facts.merge_queue.is_head = true;
    facts.merge_queue.ahead.clear();
    facts
        .gate_sources
        .values_mut()
        .for_each(|source| *source = target_commit.clone());
    let target_snapshot = facts.snapshots[&SnapshotKind::GitTargetTip].clone();
    let SnapshotBody::GitTargetTip(mut target) = target_snapshot.body else {
        panic!("fixture target-tip snapshot has Git body");
    };
    target.commit = target_commit.clone();
    facts.snapshots.insert(
        SnapshotKind::GitTargetTip,
        Snapshot::new(
            SnapshotKind::GitTargetTip,
            target_snapshot.observed_seq,
            SnapshotBody::GitTargetTip(target),
        )
        .expect("updated target-tip snapshot"),
    );
    // The development plan's skill list and gate sources must match the fixture repository and the
    // skill root the Core rescans; otherwise the Core plans again and the one codex slot is taken.
    common::launch_recovery::make_gate_configuration_valid(&mut facts, &runtime, &target_commit)
        .expect("conflict fixture gets a valid gate configuration");
    facts
        .authorization
        .allowed_git_operations
        .insert(GitOperationKind::FormShipCandidate);
    facts
        .plan
        .as_mut()
        .expect("development plan")
        .stages
        .iter_mut()
        .find(|stage| stage.id.as_ref() == "build")
        .expect("builder stage")
        .inputs
        .push(StageInput::ShipCandidate);
    let candidate = facts.candidates[0].clone();
    facts.candidate_touched_paths.insert(
        candidate.id.clone(),
        std::collections::BTreeSet::from(["conflict.txt".to_owned()]),
    );
    let target = TargetTip {
        repo: facts.claim.repo.clone(),
        branch: facts.claim.target_branch.clone(),
        commit: target_commit.clone(),
    };
    let ship = ShipCandidate::new(
        facts.claim.id.clone(),
        candidate.id.clone(),
        target.clone(),
        MergeStrategy::MergeCommit,
        result_tree.clone(),
        conflict,
        Seq(30_002),
    );
    let candidate_ref_operation = OperationId::from("wp10-conflict-builder-candidate-ref");
    facts.git_operations.push(GitOperation {
        id: candidate_ref_operation.clone(),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: Some(source_commit.clone()),
        expected_target: None,
        strategy: None,
        expected_result: Some(ExpectedResult::ResultTree(source_tree.clone())),
        ship_candidate: None,
        candidate: Some(candidate.id.clone()),
        child_candidate: None,
        requested_seq: Seq(30_000),
        result: Some(GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: None,
            archive: None,
            completed_seq: Seq(30_001),
        }),
    });
    facts.candidate_refs.push(CandidateRefRecord {
        claim: facts.claim.id.clone(),
        candidate: candidate.id.clone(),
        ref_name: format!("refs/thala/candidates/{}/{}", facts.claim.id, candidate.id),
        created_by: candidate_ref_operation,
        recycled_by: None,
        retain_until_unix: None,
    });
    // The candidate's live ref must exist in Git: the builder checks out the candidate's commit
    // through it (launch.rs checkout_for_job), and the candidate is the source commit.
    git_output(&[
        "update-ref",
        &format!("refs/thala/candidates/{}/{}", facts.claim.id, candidate.id),
        source_commit.as_ref(),
    ]);
    let form_ship_operation = OperationId::from("wp10-conflict-builder-form-ship");
    facts.git_operations.push(GitOperation {
        id: form_ship_operation,
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::FormShipCandidate,
        expected_source: Some(source_commit.clone()),
        expected_target: Some(target),
        strategy: Some(MergeStrategy::MergeCommit),
        expected_result: Some(ExpectedResult::ResultTree(result_tree.clone())),
        ship_candidate: Some(ship.id.clone()),
        candidate: Some(candidate.id.clone()),
        child_candidate: None,
        requested_seq: Seq(30_003),
        result: Some(GitOperationResult::Failed {
            failure: GitOperationFailure::Conflict,
            completed_seq: Seq(30_004),
        }),
    });
    facts.ship_candidates.push(ship.clone());
    let ship_ref = format!("refs/thala/ship/{}/{}", facts.claim.id, ship.id);
    git_output(&["update-ref", &ship_ref, source_commit.as_ref()]);

    let spec_digest = facts
        .latest_spec
        .as_ref()
        .unwrap_or(&facts.spec)
        .content_digest();
    let surfaces = ship.surfaces(&candidate, spec_digest).surfaces;
    for (gate_id, criterion_id) in [
        ("integration", "AC-3"),
        ("conventions", "AC-4"),
        ("preflight-ci", "AC-5"),
    ] {
        let gate = facts
            .gates
            .iter()
            .find(|gate| gate.id.as_ref() == gate_id)
            .expect("ship gate definition");
        let mut evidence = facts.evidence[0].clone();
        evidence.id = thala_domain::ids::EvidenceId::from(format!("wp10-ship-gate-{gate_id}"));
        evidence.subject = EvidenceSubject::ShipCandidate(ship.id.clone());
        evidence.producer = EvidenceProducer::Gate {
            identity: gate.identity(),
        };
        evidence.origin = JobRef {
            job: JobId::from(format!("wp10-ship-gate-{gate_id}")),
            attempt: 1,
        };
        evidence.criteria =
            std::collections::BTreeSet::from([thala_domain::ids::AcceptanceCriterionId::from(
                criterion_id,
            )]);
        evidence.required_surfaces = gate
            .evidence_surfaces
            .iter()
            .map(|surface| (*surface, *surfaces.get(surface).expect("ship surface")))
            .collect();
        evidence.verdict = EvidenceVerdict::Pass;
        evidence.accepted = true;
        facts.evidence.push(evidence);
    }

    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .expect("fixture authorizes Codex")
        .model
        .clone();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock follows Unix epoch")
        .as_secs()
        .saturating_sub(60);
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fake-codex".into()),
        available_models: vec![model.clone()],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix: now,
        login_failure_valid_until_unix: None,
    };
    facts.snapshots.insert(
        SnapshotKind::AgentCapability,
        Snapshot::new(
            SnapshotKind::AgentCapability,
            Seq(30_005),
            SnapshotBody::AgentCapability {
                available: vec![AgentModel {
                    harness: "codex".into(),
                    model,
                }],
                discovered: vec![discovery],
            },
        )
        .expect("fresh fake Codex snapshot"),
    );
    let budget_id = BudgetId::from("wp10-conflict-builder-budget");
    let reservation = ReservationId::from("wp10-conflict-builder-reservation");
    facts.budgets.push(
        Budget::new(
            budget_id.clone(),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(1_000),
        )
        .expect("conflict builder budget"),
    );
    facts.ledger.extend([
        LedgerEntry {
            id: LedgerEntryId::from("wp10-conflict-builder-estimate"),
            budget: budget_id.clone(),
            reservation: reservation.clone(),
            kind: LedgerKind::Estimate,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(30_006),
        },
        LedgerEntry {
            id: LedgerEntryId::from("wp10-conflict-builder-reserve"),
            budget: budget_id,
            reservation,
            kind: LedgerKind::Reserve,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(30_007),
        },
    ]);
    let plan = facts.plan.as_ref().expect("fixture plan");
    let adoption = Decision {
        id: DecisionId::from("wp10-conflict-builder-plan-adopted"),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::PlanAdopted {
            plan: plan.id.clone(),
            revision: plan.revision,
            plan_review: None,
        },
        seq: Seq(30_008),
    };
    facts.decisions.push(adoption.clone());
    thala_testkit::builders::write_claim_facts_fixture(&connection, &facts)
        .expect("persist conflict and gate facts");
    thala_store::write::adopt_plan(&connection, &plan.id, plan.revision, &adoption.id, &|_| {
        true
    })
    .expect("adopt conflict builder plan");

    let mut daemon = common::daemon::spawn_daemon(&runtime, &config)
        .expect("spawn daemon with supervised real Core");
    let _release_on_failure = ReleaseOnDrop(release_path.clone());
    let deadline = Instant::now() + Duration::from_secs(30);
    let launched = loop {
        let jobs = thala_store::facts::load_jobs(&connection, &facts.claim.id)
            .expect("read conflict builder jobs");
        if let Some(job) = jobs.into_iter().find(|job| {
            job.current
                && job.input.ship_candidate_input.as_ref() == Some(&ship.id)
                && matches!(job.state, JobState::Launched(_))
        }) {
            break job;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not launch a ShipCandidate builder; {}",
            common::wp10_core::core_diagnostics(&runtime, &mut daemon)
        );
        if let Some(status) = daemon.try_wait().expect("probe daemon") {
            panic!(
                "daemon exited before conflict builder launch ({status}): {}",
                common::wp10_core::core_diagnostics(&runtime, &mut daemon)
            );
        }
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(launched.persona, thala_domain::persona::Persona::Builder);
    let runtime_dir = Path::new(&config.paths.runtime_root).join(format!(
        "job-{}@{}",
        launched.r#ref.job, launched.r#ref.attempt
    ));
    let launch: thala_domain::job::LaunchRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("launch.json"))
            .expect("read conflict builder launch record");
    assert_eq!(launch.input_manifest_digest, launched.input.digest());
    let worktree = Path::new(launch.worktree_path.as_deref().expect("builder worktree"));
    assert_eq!(
        git.head_commit(worktree)
            .expect("read conflict builder checkout")
            .as_ref(),
        Some(&source_commit),
        "conflict builder checks out the source commit held by the ShipCandidate ref"
    );
    fs::write(&release_path, b"release").expect("release fake builder before daemon shutdown");
}

#[test]
fn m3_wp10_r16_real_core_rejects_stale_conflict_approval_after_harvesting_new_resolution() {
    use rusqlite::OptionalExtension;
    use std::process::Command;
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};
    use thala_domain::candidate::{CandidateIdentity, CandidateOrigin, CandidateRefRecord};
    use thala_domain::decision::{
        AnswerRecord, AnswerRequest, Decision, DecisionKind, DecisionOrigin,
    };
    use thala_domain::evidence::{EvidenceProducer, EvidenceSubject, EvidenceVerdict};
    use thala_domain::git_operation::{
        ExpectedResult, GitOperation, GitOperationFailure, GitOperationKind, GitOperationResult,
    };
    use thala_domain::ids::{
        AcceptanceCriterionId, BudgetId, DecisionId, EvidenceId, JobId, LedgerEntryId, OperationId,
        ReservationId, Seq, TreeId, WorkDiffId,
    };
    use thala_domain::job::{JobRef, JobState, RuntimeInstanceSource};
    use thala_domain::ship_candidate::{MergeStrategy, ShipCandidate, TargetTip};
    use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};

    let runtime = common::TestRuntime::new().expect("isolated conflict approval runtime");
    let mut config = common::daemon_config(&runtime).expect("injected daemon config");
    config.tick_interval_ms = 10;
    config.worktree_capacity = 8;
    if let Some(table) = config
        .harness_tables
        .iter_mut()
        .find(|table| table.harness == thala_domain::agent::HarnessKind::Claude)
    {
        table.skill_usage_reporting = true;
        table.skill_support = thala_domain::agent::SkillSupport::MaterializedDirectory;
    }
    let git_output = |arguments: &[&str]| {
        let output = Command::new("git")
            .args(arguments)
            .current_dir(&runtime.repo_dir)
            .output()
            .expect("Git is available to prepare the conflict approval fixture");
        assert!(
            output.status.success(),
            "git {arguments:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .expect("Git output is UTF-8")
            .trim()
            .to_owned()
    };
    git_output(&["config", "user.name", "WP10 r16 fixture"]);
    git_output(&["config", "user.email", "wp10-r16@example.invalid"]);
    fs::create_dir_all(runtime.repo_dir.join("tests")).expect("create local gate fixture");
    fs::write(
        runtime.repo_dir.join("Cargo.toml"),
        "[package]\nname = \"wp10-r16-gate-fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("write local gate package manifest");
    fs::write(
        runtime.repo_dir.join("tests/gate_fixture.rs"),
        "#[test]\nfn local_gate_fixture_passes() {}\n",
    )
    .expect("write local gate test");
    git_output(&["add", "Cargo.toml", "tests/gate_fixture.rs"]);
    git_output(&["commit", "--quiet", "-m", "add local gate fixture"]);
    let git = thala_git::cli::GitCli::open(&runtime.repo_dir).expect("open fixture Git repo");
    let base = git
        .head_commit(&runtime.repo_dir)
        .expect("read fixture base")
        .expect("fixture repository has an initial commit");

    git_output(&["checkout", "-b", "wp10-r16-source"]);
    fs::write(runtime.repo_dir.join("conflict.txt"), "source side\n").expect("write source side");
    git_output(&["add", "--all"]);
    git_output(&["commit", "--quiet", "-m", "source side"]);
    let source_commit = thala_domain::ids::CommitId::from(git_output(&["rev-parse", "HEAD"]));
    let source_tree = TreeId::from(git_output(&["rev-parse", "HEAD^{tree}"]));

    git_output(&["checkout", "main"]);
    fs::write(runtime.repo_dir.join("conflict.txt"), "target side\n").expect("write target side");
    git_output(&["add", "--all"]);
    git_output(&["commit", "--quiet", "-m", "target side"]);
    let target_commit = thala_domain::ids::CommitId::from(git_output(&["rev-parse", "HEAD"]));

    let (conflict_tree, conflict) = git
        .form_ship_candidate_preview_with_conflicts(&source_commit, &target_commit)
        .expect("preview the initial source and target conflict");
    let conflict = conflict.expect("fixture contains a merge conflict");
    assert!(!conflict.hunks.is_empty());
    let mut facts = thala_testkit::builders::ClaimFactsBuilder::development_m3()
        .accepted_candidate_identity(CandidateIdentity::Git {
            tree: source_tree.clone(),
            base: base.clone(),
            work_diff: WorkDiffId::from("placeholder-before-git-identity"),
        })
        .build();
    facts.authorization.max_concurrent_jobs_global = 16;
    facts.authorization.max_concurrent_jobs_per_subscription = 16;
    facts.authorization.same_uid_opt_in = true;
    facts.candidates[0].identity = git
        .candidate_identity_of(&facts.claim.id, &source_commit, &base)
        .expect("compute source candidate identity from its real Git commit");
    let source_surface_map = facts.candidates[0]
        .surfaces(facts.spec.content_digest())
        .surfaces;
    for evidence in &mut facts.evidence {
        if evidence.subject == EvidenceSubject::Candidate(facts.candidates[0].id.clone()) {
            for (surface, digest) in &mut evidence.required_surfaces {
                if let Some(current) = source_surface_map.get(surface) {
                    *digest = *current;
                }
            }
        }
    }
    facts.claim.target_branch = thala_domain::ids::BranchName::from("main");
    facts.merge_queue.current_tip = target_commit.clone();
    facts.merge_queue.position = Some(0);
    facts.merge_queue.is_head = true;
    facts.merge_queue.ahead.clear();
    facts
        .authorization
        .allowed_git_operations
        .insert(GitOperationKind::FormShipCandidate);
    facts
        .authorization
        .allowed_git_operations
        .insert(GitOperationKind::CreateCandidateRef);
    facts
        .gate_sources
        .values_mut()
        .for_each(|source| *source = target_commit.clone());
    let target_snapshot = facts.snapshots[&SnapshotKind::GitTargetTip].clone();
    let SnapshotBody::GitTargetTip(mut target_snapshot_body) = target_snapshot.body else {
        panic!("fixture target-tip snapshot has Git body");
    };
    target_snapshot_body.commit = target_commit.clone();
    facts.snapshots.insert(
        SnapshotKind::GitTargetTip,
        Snapshot::new(
            SnapshotKind::GitTargetTip,
            target_snapshot.observed_seq,
            SnapshotBody::GitTargetTip(target_snapshot_body),
        )
        .expect("updated target-tip snapshot"),
    );
    common::launch_recovery::make_gate_configuration_valid(&mut facts, &runtime, &target_commit)
        .expect("conflict approval fixture has valid gate configuration");
    facts
        .plan
        .as_mut()
        .expect("fixture plan")
        .stages
        .iter_mut()
        .find(|stage| stage.id.as_ref() == "build")
        .expect("fixture builder stage")
        .inputs
        .push(thala_domain::plan::StageInput::ShipCandidate);
    for gate in facts
        .gates
        .iter_mut()
        .filter(|gate| gate.id.as_ref() == "unit")
    {
        gate.how_to_execute = "cargo test -p wp10-r16-gate-fixture --test gate_fixture".into();
        gate.required_environment = "runner=cargo-test".into();
    }

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock follows Unix epoch")
        .as_secs()
        .saturating_sub(60);
    let available_models = facts.authorization.allowed_agent_models.clone();
    let mut discovered = Vec::new();
    for (harness, version) in [
        (thala_domain::agent::HarnessKind::Codex, "fake-codex"),
        (thala_domain::agent::HarnessKind::Claude, "fake-claude"),
    ] {
        let harness_name = match harness {
            thala_domain::agent::HarnessKind::Pi => "pi",
            thala_domain::agent::HarnessKind::Codex => "codex",
            thala_domain::agent::HarnessKind::Claude => "claude",
            thala_domain::agent::HarnessKind::Agy => "agy",
            thala_domain::agent::HarnessKind::Copilot => "copilot",
        };
        let models = available_models
            .iter()
            .filter(|model| model.harness == harness_name)
            .map(|model| model.model.clone())
            .collect::<Vec<_>>();
        if !models.is_empty() {
            discovered.push(thala_domain::agent::DiscoveryRecord {
                harness,
                unavailable_reason: None,
                cli_present: true,
                version: Some(version.into()),
                available_models: models,
                login: LoginState::LoggedIn,
                quota_readable: false,
                skill_support: SkillSupport::MaterializedDirectory,
                signals: Default::default(),
                observed_unix: now,
                login_failure_valid_until_unix: None,
            });
        }
    }
    let capability_seq = facts.observed_seq.0.saturating_add(1);
    facts.snapshots.insert(
        SnapshotKind::AgentCapability,
        Snapshot::new(
            SnapshotKind::AgentCapability,
            Seq(capability_seq),
            SnapshotBody::AgentCapability {
                available: available_models,
                discovered,
            },
        )
        .expect("fresh two-harness capability snapshot"),
    );

    let connection = common::launch::open_test_store(&runtime).expect("open fixture store");
    let source = facts.candidates[0].clone();
    let unit_gate = facts
        .gates
        .iter()
        .find(|gate| gate.id.as_ref() == "unit")
        .expect("fixture unit gate");
    let source_surfaces = source.surfaces(facts.spec.content_digest()).surfaces;
    let mut source_unit_evidence = facts.evidence[0].clone();
    source_unit_evidence.id = EvidenceId::from("wp10-r16-source-unit-pass");
    source_unit_evidence.subject = EvidenceSubject::Candidate(source.id.clone());
    source_unit_evidence.producer = EvidenceProducer::Gate {
        identity: unit_gate.identity(),
    };
    source_unit_evidence.criteria =
        std::collections::BTreeSet::from([AcceptanceCriterionId::from("AC-1")]);
    source_unit_evidence.origin = JobRef {
        job: JobId::from("wp10-r16-source-unit-job"),
        attempt: 1,
    };
    source_unit_evidence.required_surfaces = unit_gate
        .evidence_surfaces
        .iter()
        .map(|surface| {
            (
                *surface,
                *source_surfaces.get(surface).expect("source surface"),
            )
        })
        .collect();
    source_unit_evidence.verdict = EvidenceVerdict::Pass;
    source_unit_evidence.accepted = true;
    facts
        .evidence_seq
        .insert(source_unit_evidence.id.clone(), Seq(30_013));
    facts.evidence.push(source_unit_evidence);

    let source_ref_operation = OperationId::from("wp10-r16-source-candidate-ref");
    facts.git_operations.push(GitOperation {
        id: source_ref_operation.clone(),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: Some(source_commit.clone()),
        expected_target: None,
        strategy: None,
        expected_result: Some(ExpectedResult::ResultTree(source_tree)),
        ship_candidate: None,
        candidate: Some(source.id.clone()),
        child_candidate: None,
        requested_seq: Seq(30_000),
        result: Some(GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: None,
            archive: None,
            completed_seq: Seq(30_001),
        }),
    });
    facts.candidate_refs.push(CandidateRefRecord {
        claim: facts.claim.id.clone(),
        candidate: source.id.clone(),
        ref_name: format!("refs/thala/candidates/{}/{}", facts.claim.id, source.id),
        created_by: source_ref_operation,
        recycled_by: None,
        retain_until_unix: None,
    });
    git_output(&[
        "update-ref",
        &format!("refs/thala/candidates/{}/{}", facts.claim.id, source.id),
        source_commit.as_ref(),
    ]);

    facts.candidate_touched_paths.insert(
        source.id.clone(),
        std::collections::BTreeSet::from(["conflict.txt".to_owned()]),
    );
    let target = TargetTip {
        repo: facts.claim.repo.clone(),
        branch: facts.claim.target_branch.clone(),
        commit: target_commit.clone(),
    };
    let conflict_ship = ShipCandidate::new(
        facts.claim.id.clone(),
        source.id.clone(),
        target.clone(),
        MergeStrategy::MergeCommit,
        conflict_tree,
        Some(conflict),
        Seq(30_002),
    );
    facts.ship_candidates.push(conflict_ship.clone());
    facts.git_operations.push(GitOperation {
        id: OperationId::from("wp10-r16-initial-conflict"),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::FormShipCandidate,
        expected_source: Some(source_commit.clone()),
        expected_target: Some(target.clone()),
        strategy: Some(MergeStrategy::MergeCommit),
        expected_result: Some(ExpectedResult::ResultTree(
            conflict_ship.result_tree.clone(),
        )),
        ship_candidate: Some(conflict_ship.id.clone()),
        candidate: Some(source.id.clone()),
        child_candidate: None,
        requested_seq: Seq(30_003),
        result: Some(GitOperationResult::Failed {
            failure: GitOperationFailure::Conflict,
            completed_seq: Seq(30_004),
        }),
    });
    git_output(&[
        "update-ref",
        &format!("refs/thala/ship/{}/{}", facts.claim.id, conflict_ship.id),
        source_commit.as_ref(),
    ]);

    let spec_digest = facts.spec.content_digest();
    let ship_surfaces = conflict_ship.surfaces(&source, spec_digest).surfaces;
    for (gate_id, criterion_id) in [
        ("integration", "AC-3"),
        ("conventions", "AC-4"),
        ("preflight-ci", "AC-5"),
    ] {
        let gate = facts
            .gates
            .iter()
            .find(|gate| gate.id.as_ref() == gate_id)
            .expect("fixture has the ship gate");
        let mut evidence = facts.evidence[0].clone();
        evidence.id = EvidenceId::from(format!("wp10-r16-s0-gate-{gate_id}"));
        evidence.subject = EvidenceSubject::ShipCandidate(conflict_ship.id.clone());
        evidence.origin = JobRef {
            job: JobId::from(format!("wp10-r16-s0-gate-job-{gate_id}")),
            attempt: 1,
        };
        evidence.producer = EvidenceProducer::Gate {
            identity: gate.identity(),
        };
        evidence.criteria =
            std::collections::BTreeSet::from([AcceptanceCriterionId::from(criterion_id)]);
        evidence.required_surfaces = gate
            .evidence_surfaces
            .iter()
            .map(|surface| (*surface, *ship_surfaces.get(surface).expect("ship surface")))
            .collect();
        evidence.verdict = EvidenceVerdict::Pass;
        evidence.accepted = true;
        facts.evidence.push(evidence);
    }

    let budget_id = BudgetId::from("wp10-r16-budget");
    let reservation = ReservationId::from("wp10-r16-budget-reservation");
    facts.budgets.push(
        Budget::new(
            budget_id.clone(),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .expect("fixture budget is valid"),
    );
    facts.ledger.extend([
        LedgerEntry {
            id: LedgerEntryId::from("wp10-r16-estimate"),
            budget: budget_id.clone(),
            reservation: reservation.clone(),
            kind: LedgerKind::Estimate,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(30_009),
        },
        LedgerEntry {
            id: LedgerEntryId::from("wp10-r16-reserve"),
            budget: budget_id,
            reservation,
            kind: LedgerKind::Reserve,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(30_010),
        },
    ]);

    let plan = facts.plan.as_ref().expect("fixture plan");
    let adopted = Decision {
        id: DecisionId::from("wp10-r16-plan-adopted"),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::PlanAdopted {
            plan: plan.id.clone(),
            revision: plan.revision,
            plan_review: None,
        },
        seq: Seq(30_011),
    };
    facts.decisions.push(adopted.clone());
    thala_testkit::builders::write_claim_facts_fixture(&connection, &facts)
        .expect("persist source, conflict and gate facts without a resolution result");
    thala_store::write::adopt_plan(&connection, &plan.id, plan.revision, &adopted.id, &|_| true)
        .expect("adopt fixture plan");

    let sequence_path = runtime.root.path().join("wp10-r16-launch-sequence.state");
    let review_required_skills = facts
        .plan
        .as_ref()
        .and_then(|plan| {
            plan.stages
                .iter()
                .find(|stage| stage.id.as_ref() == "review")
        })
        .expect("fixture review stage")
        .required_skill_digests
        .clone();
    let review_skill_list = match &facts.snapshots[&SnapshotKind::SkillList].body {
        SnapshotBody::SkillList(list) => list,
        _ => panic!("fixture skill-list snapshot has the expected body"),
    };
    let review_used_skills = serde_json::json!(review_skill_list
        .entries
        .iter()
        .filter(|skill| review_required_skills.contains(&skill.digest))
        .map(|skill| serde_json::json!({"name": skill.name, "digest": skill.digest}))
        .collect::<Vec<_>>());
    let scenario = runtime
        .write_scenario(&serde_json::json!({
            "paid_call": false,
            "launch_sequence_state": sequence_path,
            "launch_sequence": [
                {
                    "status": "builder_r1",
                    "model": "gpt-6-luna",
                    "write_file": "conflict.txt",
                    "write_content": "resolved side one\n",
                    "git_actions": [["add", "conflict.txt"], ["commit", "--quiet", "-m", "resolve conflict R1"]]
                },
                {
                    "status": "reviewer_r1",
                    "model": "haiku",
                    "payload": {"findings": []},
                    "used_skills": review_used_skills,
                    "skill_usage_reported": true
                },
                {
                    "status": "builder_r2",
                    "model": "gpt-6-luna",
                    "write_file": "conflict.txt",
                    "write_content": "resolved side two\n",
                    "git_actions": [["add", "conflict.txt"]],
                    "merge_target": target_commit
                },
                {
                    "status": "reviewer_r2",
                    "model": "haiku",
                    "payload": {"findings": []},
                    "used_skills": review_used_skills,
                    "skill_usage_reported": true
                }
            ]
        }))
        .expect("write free fake-harness scenario");
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime
            .fake_harness_env("codex", &scenario)
            .expect("fake Codex harness environment"),
    );

    let runtime_instance_id = "ri-wp10-r16-conflict-approval";
    thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        runtime_instance_id,
        now,
    )
    .expect("record isolated runtime instance");
    let mut core = common::core_loop::spawn_core(&runtime, &config, runtime_instance_id)
        .expect("spawn real Core");
    core.wait_for_runtime_identity()
        .expect("Core publishes identity after acquiring its lock");

    let wait_ready = |stage: &str,
                      candidate: Option<&thala_domain::ids::CandidateId>,
                      ship: Option<&thala_domain::ids::ShipCandidateId>| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let current = thala_store::facts::load_claim_facts(&connection, &facts.claim.id)
                .expect("read Core conflict fixture");
            if let Some(job) = current.jobs.iter().find(|job| {
                job.current
                    && job.stage.as_ref() == stage
                    && matches!(job.state, JobState::Ready)
                    && candidate.is_none_or(|candidate| {
                        job.input.candidate_input.as_ref() == Some(candidate)
                    })
                    && ship.is_none_or(|ship| job.input.ship_candidate_input.as_ref() == Some(ship))
            }) {
                return job.clone();
            }
            let derived = thala_domain::next_step::derive_next_step(
                &current,
                &git,
                &thala_domain::ports::DeterministicFallback,
            );
            assert!(
                Instant::now() < deadline,
                "Core did not dispatch {stage} for candidate={candidate:?} ship={ship:?}; derived={derived:?}; jobs={:#?}; {}",
                current.jobs.iter().map(|job| (&job.stage, &job.state, &job.input)).collect::<Vec<_>>(),
                core.stderr_diagnostics()
            );
            thread::sleep(Duration::from_millis(10));
        }
    };
    let builder_r1 = wait_ready("build", Some(&source.id), Some(&conflict_ship.id));
    launch_conflict_fixture_job(
        &runtime,
        &mut config,
        &connection,
        runtime_instance_id,
        &scenario,
        &builder_r1,
        true,
    );
    let harvested_r1 = wait_for_conflict_resolution_candidate(
        &connection,
        &facts.claim.id,
        &conflict_ship.id,
        &builder_r1.r#ref,
    );
    assert!(harvested_r1.accepted.is_some(), "Core harvest accepts R1");
    assert!(matches!(
        harvested_r1.lineage.origin,
        CandidateOrigin::ConflictResolution { ref ship_candidate, .. }
            if ship_candidate == &conflict_ship.id
    ));
    let question_r1 = drive_conflict_candidate_to_question(
        &runtime,
        &mut config,
        &connection,
        runtime_instance_id,
        &scenario,
        &facts.claim.id,
        &conflict_ship.id,
        &harvested_r1.id,
        &git,
    );
    assert!(matches!(
        &question_r1,
        thala_domain::next_step::Question::ConflictScopeNeedsApproval {
            ship_candidate_id,
            resolution_candidate,
        } if ship_candidate_id == &conflict_ship.id && resolution_candidate == &harvested_r1.id
    ));
    core.request_stop()
        .expect("stop Core before preparing R2 job");
    assert!(core
        .wait()
        .expect("Core stops before R2 dispatch")
        .success());

    let mut builder_r2 = builder_r1.clone();
    builder_r2.r#ref.attempt = builder_r1.r#ref.attempt.saturating_add(1);
    builder_r2.reservation = ReservationId::from("wp10-r16-r2-reservation");
    builder_r2.state = JobState::Ready;
    builder_r2.last_runtime_envelope = None;
    builder_r2.current = true;
    let estimate = LedgerEntry {
        id: LedgerEntryId::from("wp10-r16-r2-estimate"),
        budget: BudgetId::from("wp10-r16-budget"),
        reservation: builder_r2.reservation.clone(),
        kind: LedgerKind::Estimate,
        amount: Units(1),
        job: None,
        settlement_key: None,
        seq: Seq(0),
    };
    let reserve = LedgerEntry {
        id: LedgerEntryId::from("wp10-r16-r2-reserve"),
        kind: LedgerKind::Reserve,
        ..estimate.clone()
    };
    let outcome = thala_store::write::dispatch_job(
        &connection,
        &thala_store::write::DispatchRecord {
            job: builder_r2.clone(),
            estimate,
            reserve,
        },
        config.worktree_capacity,
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock follows Unix epoch")
            .as_secs(),
    )
    .expect("dispatch second conflict-resolution builder");
    assert_eq!(outcome, thala_store::write::DispatchOutcome::Dispatched);
    launch_conflict_fixture_job(
        &runtime,
        &mut config,
        &connection,
        runtime_instance_id,
        &scenario,
        &builder_r2,
        false,
    );
    core = common::core_loop::spawn_core(&runtime, &config, runtime_instance_id)
        .expect("restart real Core to harvest R2 builder");
    core.wait_for_runtime_identity()
        .expect("replacement Core publishes runtime identity");
    let harvested_r2 = wait_for_conflict_resolution_candidate(
        &connection,
        &facts.claim.id,
        &conflict_ship.id,
        &builder_r2.r#ref,
    );
    assert_ne!(harvested_r2.id, harvested_r1.id);
    assert!(harvested_r2.accepted.is_some(), "Core harvest accepts R2");
    assert!(matches!(
        harvested_r2.lineage.origin,
        CandidateOrigin::ConflictResolution { ref ship_candidate, .. }
            if ship_candidate == &conflict_ship.id
    ));
    let question_r2 = drive_conflict_candidate_to_question(
        &runtime,
        &mut config,
        &connection,
        runtime_instance_id,
        &scenario,
        &facts.claim.id,
        &conflict_ship.id,
        &harvested_r2.id,
        &git,
    );
    assert!(matches!(
        &question_r2,
        thala_domain::next_step::Question::ConflictScopeNeedsApproval {
            ship_candidate_id,
            resolution_candidate,
        } if ship_candidate_id == &conflict_ship.id && resolution_candidate == &harvested_r2.id
    ));
    let current_after_r2 = thala_store::facts::load_claim_facts(&connection, &facts.claim.id)
        .expect("read R2 candidate after true Core collection");
    assert!(
        current_after_r2.evidence.iter().any(|evidence| {
            evidence.subject == EvidenceSubject::Candidate(harvested_r2.id.clone())
                && evidence.origin.job != builder_r2.r#ref.job
                && matches!(evidence.producer, EvidenceProducer::Reviewer { .. })
                && evidence.verdict == EvidenceVerdict::Pass
                && evidence.accepted
        }),
        "R2 review evidence must be produced by a separately harvested reviewer job"
    );
    assert!(
        current_after_r2.evidence.iter().any(|evidence| {
            evidence.subject == EvidenceSubject::Candidate(harvested_r1.id.clone())
                && evidence.origin.job != builder_r1.r#ref.job
                && matches!(evidence.producer, EvidenceProducer::Reviewer { .. })
                && evidence.verdict == EvidenceVerdict::Pass
                && evidence.accepted
        }),
        "R1 review evidence must also pass through Core harvest"
    );

    let old_request_id = thala_store::write::request_answer(
        &connection,
        &AnswerRequest {
            claim: facts.claim.id.clone(),
            question: question_r1.clone(),
            answer: AnswerRecord::Approve,
            origin: DecisionOrigin::MainAgentCli,
        },
    )
    .expect("persist approval request bound to R1");
    let deadline = Instant::now() + Duration::from_secs(20);
    let old_outcome = loop {
        let outcome = connection
            .query_row(
                "SELECT outcome FROM answer_requests WHERE request_id = ?1",
                [&old_request_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()
            .expect("read R1 approval outcome")
            .flatten();
        if let Some(outcome) = outcome {
            break outcome;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not consume old R1 answer"
        );
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(old_outcome, "answer_not_applicable");
    let refreshed_question = drive_conflict_candidate_to_question(
        &runtime,
        &mut config,
        &connection,
        runtime_instance_id,
        &scenario,
        &facts.claim.id,
        &conflict_ship.id,
        &harvested_r2.id,
        &git,
    );
    assert_eq!(refreshed_question, question_r2);
    let facts_after_old_answer = thala_store::facts::load_claim_facts(&connection, &facts.claim.id)
        .expect("read state after stale R1 approval");
    assert!(
        !facts_after_old_answer.decisions.iter().any(|decision| {
            matches!(&decision.kind, DecisionKind::FinalApproval(approval)
            if approval.ship_candidate_id.as_ref() == Some(&conflict_ship.id))
        }),
        "the old approval must not create a FinalApproval for S0"
    );

    let new_request_id = thala_store::write::request_answer(
        &connection,
        &AnswerRequest {
            claim: facts.claim.id.clone(),
            question: question_r2.clone(),
            answer: AnswerRecord::Approve,
            origin: DecisionOrigin::MainAgentCli,
        },
    )
    .expect("persist approval request bound to R2");
    let deadline = Instant::now() + Duration::from_secs(30);
    let resolved_ship_id = loop {
        let outcome = connection
            .query_row(
                "SELECT outcome FROM answer_requests WHERE request_id = ?1",
                [&new_request_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()
            .expect("read R2 approval request outcome")
            .flatten();
        let current = thala_store::facts::load_claim_facts(&connection, &facts.claim.id)
            .expect("read Core conflict approval facts");
        let resolved_ship = current.ship_candidates.iter().find(|ship| {
            ship.source == harvested_r2.id
                && ship.expected_target.commit == target_commit
                && ship.conflict.is_none()
        });
        let integration_dispatched = resolved_ship.is_some_and(|ship| {
            current.jobs.iter().any(|job| {
                job.stage.as_ref() == "integration-gate"
                    && job.input.ship_candidate_input.as_ref() == Some(&ship.id)
            })
        });
        if outcome.as_deref() == Some("applied") && integration_dispatched {
            break resolved_ship.expect("ship was formed").id.clone();
        }
        assert!(
            outcome.as_deref().is_none_or(|outcome| outcome == "applied"),
            "Core rejected R2 conflict-scope approval: outcome={outcome:?}; ships={:#?}; decisions={:#?}; {}",
            current.ship_candidates.iter().map(|ship| (&ship.id, &ship.source, &ship.conflict)).collect::<Vec<_>>(),
            current.decisions,
            core.stderr_diagnostics()
        );
        assert!(
            Instant::now() < deadline,
            "Core did not apply R2 approval, form S1, and dispatch its integration gate; jobs={:#?}; {}",
            current.jobs.iter().map(|job| (&job.stage, &job.state, &job.input)).collect::<Vec<_>>(),
            core.stderr_diagnostics()
        );
        thread::sleep(Duration::from_millis(10));
    };
    core.request_stop().expect("stop real Core");
    assert!(core.wait().expect("Core shutdown").success());

    let current = thala_store::facts::load_claim_facts(&connection, &facts.claim.id)
        .expect("read final Core facts");
    let decision = current
        .decisions
        .iter()
        .find_map(|decision| match &decision.kind {
            DecisionKind::FinalApproval(approval) => Some(approval),
            _ => None,
        })
        .expect("Core applied a final approval");
    assert_eq!(decision.source_candidate, harvested_r2.id);
    assert_eq!(decision.ship_candidate_id.as_ref(), Some(&conflict_ship.id));
    assert!(current.ship_candidates.iter().any(|ship| {
        ship.id == resolved_ship_id
            && ship.source == harvested_r2.id
            && ship.expected_target.commit == target_commit
            && ship.conflict.is_none()
    }));
    assert!(current.jobs.iter().any(|job| {
        job.stage.as_ref() == "integration-gate"
            && job.input.ship_candidate_input.as_ref() == Some(&resolved_ship_id)
    }));
    let step = match thala_domain::next_step::derive_next_step(
        &current,
        &git,
        &thala_domain::ports::DeterministicFallback,
    ) {
        thala_domain::next_step::Derivation::Continue(step) => step,
        thala_domain::next_step::Derivation::Close(_) => panic!("claim remains open"),
    };
    assert!(
        !step.actions().iter().any(|action| matches!(
            action,
            thala_domain::next_step::NextAction::AskMainAgent(
                thala_domain::next_step::Question::ConflictScopeNeedsApproval { .. }
            )
        )),
        "the conflict-scope question must not reappear after S1 is formed"
    );
}

fn wait_for_conflict_resolution_candidate(
    connection: &thala_store::connection::Connection,
    claim: &thala_domain::ids::ClaimId,
    ship_candidate: &thala_domain::ids::ShipCandidateId,
    builder: &thala_domain::job::JobRef,
) -> thala_domain::candidate::Candidate {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let facts = thala_store::facts::load_claim_facts(connection, claim)
            .expect("read collected conflict-resolution facts");
        if let Some(candidate) = facts.candidates.iter().find(|candidate| {
            candidate
                .accepted
                .as_ref()
                .is_some_and(|accepted| accepted.by_job.as_ref() == Some(builder))
                && matches!(
                    &candidate.lineage.origin,
                    thala_domain::candidate::CandidateOrigin::ConflictResolution {
                        ship_candidate: source_ship,
                        ..
                    } if source_ship == ship_candidate
                )
        }) {
            return candidate.clone();
        }
        assert!(
            Instant::now() < deadline,
            "Core did not harvest conflict-resolution output from {builder:?}; candidates={:#?}; jobs={:#?}",
            facts.candidates.iter().map(|candidate| (&candidate.id, &candidate.accepted, &candidate.lineage)).collect::<Vec<_>>(),
            facts.jobs.iter().map(|job| (&job.r#ref, &job.stage, &job.state)).collect::<Vec<_>>()
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn launch_conflict_fixture_job(
    runtime: &common::TestRuntime,
    config: &mut thala_daemon::config::DaemonConfig,
    connection: &thala_store::connection::Connection,
    runtime_instance_id: &str,
    scenario: &Path,
    job: &thala_domain::job::Job,
    wait_for_collection: bool,
) {
    let (wrappers, doctor_entries) = if job.agent_model.harness == "local" {
        let mut wrappers = Vec::new();
        let mut doctor_entries = Vec::new();
        thala_daemon::launch::launch_ready_jobs(
            config,
            connection,
            runtime_instance_id,
            Some(thala_domain::job::JobIsolation::SameUidOptIn),
            &std::collections::BTreeMap::new(),
            &mut doctor_entries,
            &mut wrappers,
            &common::launch::TestProcessTree::new(),
        )
        .expect("launch fixture's local gate runner");
        (wrappers, doctor_entries)
    } else {
        let harness = match job.agent_model.harness.as_str() {
            "codex" => "codex",
            "claude" => "claude",
            other => panic!("unexpected fixture harness {other}"),
        };
        common::launch::add_fake_harness_environment(
            config,
            runtime
                .fake_harness_env(harness, scenario)
                .expect("fake harness environment"),
        );
        let harness_kind = match job.agent_model.harness.as_str() {
            "codex" => thala_domain::agent::HarnessKind::Codex,
            "claude" => thala_domain::agent::HarnessKind::Claude,
            _ => unreachable!(),
        };
        let facts = thala_store::facts::load_claim_facts(connection, &job.claim)
            .expect("load fake job discovery");
        let discovery = facts
            .snapshots
            .get(&thala_domain::snapshot::SnapshotKind::AgentCapability)
            .and_then(|snapshot| match &snapshot.body {
                thala_domain::snapshot::SnapshotBody::AgentCapability { discovered, .. } => {
                    discovered
                        .iter()
                        .find(|record| record.harness == harness_kind)
                        .cloned()
                }
                _ => None,
            })
            .expect("fake harness discovery exists");
        let mut wrappers = Vec::new();
        let mut doctor_entries = Vec::new();
        thala_daemon::launch::launch_ready_jobs(
            config,
            connection,
            runtime_instance_id,
            Some(thala_domain::job::JobIsolation::SameUidOptIn),
            &std::collections::BTreeMap::from([(harness_kind, discovery)]),
            &mut doctor_entries,
            &mut wrappers,
            &common::launch::TestProcessTree::new(),
        )
        .expect("launch fake ready fixture job");
        (wrappers, doctor_entries)
    };
    assert_eq!(
        wrappers.len(),
        1,
        "one fixture job launches once: {job:#?}; doctor={doctor_entries:#?}; refusals={:#?}",
        thala_store::facts::load_launch_refusals(connection, &job.claim)
            .expect("read fake launch refusals")
    );
    for mut wrapper in wrappers {
        assert!(wrapper.wait().expect("fake job exits").success());
    }
    if wait_for_collection {
        wait_for_job_collection(connection, &job.r#ref);
    }
}

#[allow(clippy::too_many_arguments)]
fn drive_conflict_candidate_to_question(
    runtime: &common::TestRuntime,
    config: &mut thala_daemon::config::DaemonConfig,
    connection: &thala_store::connection::Connection,
    runtime_instance_id: &str,
    scenario: &Path,
    claim: &thala_domain::ids::ClaimId,
    ship_candidate: &thala_domain::ids::ShipCandidateId,
    resolution_candidate: &thala_domain::ids::CandidateId,
    git: &thala_git::cli::GitCli,
) -> thala_domain::next_step::Question {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let facts = thala_store::facts::load_claim_facts(connection, claim)
            .expect("read harvested conflict candidate");
        let derivation = thala_domain::next_step::derive_next_step(
            &facts,
            git,
            &thala_domain::ports::DeterministicFallback,
        );
        if let thala_domain::next_step::Derivation::Continue(step) = &derivation {
            if let Some(question) = step.actions().iter().find_map(|action| match action {
                thala_domain::next_step::NextAction::AskMainAgent(
                    thala_domain::next_step::Question::ConflictScopeNeedsApproval {
                        ship_candidate_id,
                        resolution_candidate: candidate_id,
                    },
                ) if ship_candidate_id == ship_candidate
                    && candidate_id == resolution_candidate =>
                {
                    Some(
                        thala_domain::next_step::Question::ConflictScopeNeedsApproval {
                            ship_candidate_id: ship_candidate_id.clone(),
                            resolution_candidate: candidate_id.clone(),
                        },
                    )
                }
                _ => None,
            }) {
                return question;
            }
        }
        assert!(Instant::now() < deadline, "{}", {
            let actions = match &derivation {
                thala_domain::next_step::Derivation::Continue(step) => {
                    format!("{:?}", step.actions())
                }
                thala_domain::next_step::Derivation::Close(close) => format!("Close({close:?})"),
            };
            let jobs = facts
                .jobs
                .iter()
                .map(|job| {
                    (
                        &job.r#ref,
                        &job.stage,
                        match &job.state {
                            thala_domain::job::JobState::Ready => "ready",
                            thala_domain::job::JobState::Launched(_) => "launched",
                            thala_domain::job::JobState::Terminal { collected: true } => {
                                "collected"
                            }
                            thala_domain::job::JobState::Terminal { collected: false } => {
                                "terminal"
                            }
                        },
                        job.current,
                        &job.input.candidate_input,
                        &job.input.ship_candidate_input,
                    )
                })
                .collect::<Vec<_>>();
            format!(
                "Core did not derive conflict approval for {resolution_candidate}; actions={actions}; workspace_capacity={}; jobs={jobs:#?}; operations={:#?}; refs={:#?}",
                facts.resources.workspace_capacity,
                facts.git_operations.iter().map(|operation| (&operation.kind, &operation.candidate, &operation.expected_source, &operation.result)).collect::<Vec<_>>(),
                facts.candidate_refs.iter().map(|reference| (&reference.candidate, &reference.ref_name, &reference.recycled_by)).collect::<Vec<_>>()
            )
        });
        let candidate_job = facts.jobs.iter().find(|job| {
            job.current
                && matches!(job.state, thala_domain::job::JobState::Ready)
                && job.input.candidate_input.as_ref() == Some(resolution_candidate)
        });
        let candidate_ref_ready = candidate_job.is_some_and(|_| {
            facts.candidate_refs.iter().any(|candidate_ref| {
                candidate_ref.candidate == *resolution_candidate
                    && candidate_ref.recycled_by.is_none()
            })
        });
        if let Some(job) = candidate_job.filter(|_| candidate_ref_ready) {
            launch_conflict_fixture_job(
                runtime,
                config,
                connection,
                runtime_instance_id,
                scenario,
                job,
                true,
            );
        } else {
            thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn m3_wp10_real_core_tick_stats_are_read_by_monitor_doctor() {
    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let mut config = common::daemon_config(&runtime).expect("injected daemon config");
    config
        .inherited_env
        .insert("THALA_TEST_CORE_TICK_ELAPSED_MS".into(), "6001".into());
    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-core-doctor-tick-stats")
        .expect("spawn real Core binary");
    core.wait_for_runtime_identity()
        .expect("Core publishes identity after acquiring core.lock");

    let tick_path = Path::new(&config.paths.state_dir).join("core-tick.json");
    let first_tick = wait_for_core_tick_after(&tick_path, None);
    let second_tick = wait_for_core_tick_after(&tick_path, Some(first_tick));
    wait_for_core_tick_after(&tick_path, Some(second_tick));
    let tick: serde_json::Value =
        serde_json::from_slice(&fs::read(&tick_path).expect("read third Core tick statistics"))
            .expect("parse third Core tick statistics");
    assert_eq!(tick["slow_tick_streak"].as_u64(), Some(3));

    let _monitor = common::wp10_core::RunningMonitor::start(&config.paths);
    let reply = common::wp10_core::request(
        &config.paths.monitor_endpoint,
        thala_domain::projection::MonitorQuery::Doctor,
    )
    .expect("request monitor Doctor");
    match reply {
        thala_domain::projection::MonitorReply::Doctor(view) => assert!(view
            .entries
            .iter()
            .any(|entry| entry.kind == thala_domain::projection::DoctorKind::TickSlow)),
        other => panic!("Doctor reply expected, got {other:?}"),
    }
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());
}

#[test]
fn e7_f_w4_builder_head_commit_creates_branch_ref_and_candidate() {
    use thala_domain::candidate::{CandidateIdentity, CandidateOrigin};
    use thala_domain::job::LaunchRecord;
    use thala_git::cli::GitCli;

    let (runtime, mut config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let runtime_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-f-w4-core-harvest",
        1_800_000_000,
    )
    .expect("record runtime instance");
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture provides a fake harness scenario");
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    scenario["model"] = serde_json::json!(job.agent_model.model);
    scenario["write_file"] = serde_json::json!("builder-output.txt");
    scenario["write_content"] = serde_json::json!("candidate output\n");
    scenario["git_actions"] = serde_json::json!([
        ["add", "builder-output.txt"],
        ["commit", "--quiet", "-m", "builder output"],
        [
            "commit",
            "--allow-empty",
            "--quiet",
            "-m",
            "builder follow-up"
        ]
    ]);
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();

    let mut wrappers = common::core_loop::launch_fake_ready_job(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        &job,
    )
    .expect("launch builder in its detached worktree");
    assert_eq!(wrappers.len(), 1);
    assert!(wrappers.remove(0).wait().unwrap().success());

    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let launch: LaunchRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("launch.json")).unwrap();
    config.inherited_env.insert(
        "THALA_TEST_CRASH_AT".into(),
        "core_harvest_before_commit".into(),
    );
    let mut core =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn real Core to collect builder output");
    core.wait_for_runtime_identity()
        .expect("Core publishes runtime identity");
    assert!(
        !core
            .wait()
            .expect("Core aborts at harvest commit failpoint")
            .success(),
        "the first harvest is interrupted after the branch ref is installed"
    );
    config.inherited_env.remove("THALA_TEST_CRASH_AT");
    let branch = format!(
        "refs/heads/thala/{}/{}/{}",
        job.claim, job.stage, job.r#ref.attempt
    );
    let git = GitCli::open(&runtime.repo_dir).unwrap();
    let branch_target = git
        .for_each_ref(&branch)
        .unwrap()
        .into_iter()
        .find_map(|(name, commit)| (name == branch).then_some(commit));
    let interrupted_facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    assert!(
        branch_target.is_some(),
        "Core installs the candidate ref before harvest commit; refs={:?}; launch worktree_path={:?}; \
         intent worktree paths={:?}; job outcome records={:?}\n{}",
        git.for_each_ref("refs/heads/").unwrap_or_default(),
        launch.worktree_path,
        interrupted_facts
            .worktrees
            .iter()
            .map(|record| (&record.intent.job, &record.intent.path, &record.intent.branch))
            .collect::<Vec<_>>(),
        interrupted_facts.pending_results,
        core.stderr_diagnostics()
    );

    let mut core =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn replacement Core to retry builder harvest");
    core.wait_for_runtime_identity()
        .expect("replacement Core publishes runtime identity");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let collected: bool = connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .unwrap();
        if collected {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not harvest builder output"
        );
        thread::sleep(Duration::from_millis(10));
    }
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());

    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let candidate = facts
        .candidates
        .iter()
        .find(|candidate| {
            matches!(candidate.lineage.origin, CandidateOrigin::JobOutput(ref origin) if origin == &job.r#ref)
        })
        .unwrap_or_else(|| {
            panic!(
                "accepted builder output is persisted as a candidate; pending_results={:#?}; worktrees={:#?}",
                facts.pending_results, facts.worktrees
            )
        });
    assert!(matches!(candidate.identity, CandidateIdentity::Git { .. }));
    let accepted = candidate
        .accepted
        .as_ref()
        .expect("builder candidate is accepted in the harvest transaction");
    assert_eq!(accepted.by_job.as_ref(), Some(&job.r#ref));
    assert!(accepted.checks.commit_exists);
    assert!(accepted.checks.lineage_ok);
    assert!(accepted.checks.within_allowed_scope);
    assert!(accepted.checks.branch_rules_ok);
    assert!(accepted.checks.terminal_collected);
    assert!(facts
        .candidate_touched_paths
        .get(&candidate.id)
        .is_some_and(|paths| paths.contains("builder-output.txt")));

    let branch_targets = git
        .for_each_ref(&branch)
        .unwrap()
        .into_iter()
        .filter_map(|(name, commit)| (name == branch).then_some(commit))
        .collect::<Vec<_>>();
    let candidate_commit = match &candidate.identity {
        CandidateIdentity::Git { .. } => git
            .head_commit(Path::new(launch.worktree_path.as_deref().unwrap()))
            .unwrap()
            .unwrap(),
        CandidateIdentity::Blob { .. } => unreachable!("builder output is a Git candidate"),
    };
    assert_eq!(branch_targets, vec![candidate_commit.clone()]);
    assert_eq!(branch_target.as_ref(), Some(&candidate_commit));
}

#[test]
fn c8_a_core_kill_reattaches_same_attempt_same_generation() {
    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let runtime_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp7-test",
        1_800_000_000,
    )
    .expect("record runtime instance");
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture provides a fake harness scenario");
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    let release_path = runtime.root.path().join("release-core-restart-harness");
    scenario["wait_for_release_file"] = serde_json::json!(release_path);
    scenario["wait_timeout_ms"] = serde_json::json!(30_000);
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let discovery = facts
        .snapshots
        .get(&thala_domain::snapshot::SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            thala_domain::snapshot::SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness == HarnessKind::Codex)
                .cloned(),
            _ => None,
        })
        .expect("fixture has Codex discovery");
    let mut wrappers = Vec::new();
    let mut doctor = Vec::new();
    let process_tree = common::launch::TestProcessTree::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut doctor,
        &mut wrappers,
        &process_tree,
    )
    .expect("launch the fake harness job");
    assert_eq!(wrappers.len(), 1);
    let exec_count_path = Path::new(
        config
            .inherited_env
            .get("THALA_FAKE_EXEC_COUNT")
            .expect("fixture provides fake harness execution count"),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if fs::read_to_string(exec_count_path)
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .is_some_and(|count| count >= 1)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "fake harness did not reach its release-file synchronization point"
        );
        thread::sleep(Duration::from_millis(10));
    }

    let mut first =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn first real Core");
    first
        .wait_for_runtime_identity()
        .expect("first Core publishes identity");
    first.kill().expect("kill only the first Core process");
    let _ = first.wait().expect("first Core exits");
    assert!(
        wrappers[0]
            .try_wait()
            .expect("probe fake harness process")
            .is_none(),
        "the launched job must remain alive after its Core exits"
    );
    let jobs_while_core_is_down = thala_store::facts::load_jobs(&connection, &job.claim).unwrap();
    assert!(matches!(
        jobs_while_core_is_down[0].state,
        thala_domain::job::JobState::Launched(_)
    ));

    fs::write(&release_path, b"continue").expect("release fake harness after Core death");

    let wrapper_status = wrappers.remove(0).wait().expect("fake wrapper exits");
    assert!(wrapper_status.success());
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let stdout = fs::read_to_string(runtime_dir.join("stdout.log"))
        .expect("completed wrapper retains complete stdout log");
    assert!(
        stdout.contains("fake_harness"),
        "stdout written by the live job must survive Core restart"
    );

    let mut replacement =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn replacement real Core");
    replacement
        .wait_for_runtime_identity()
        .expect("replacement Core publishes identity");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let jobs = thala_store::facts::load_jobs(&connection, &job.claim).unwrap();
        if jobs.iter().any(|current| {
            current.r#ref == job.r#ref
                && matches!(
                    current.state,
                    thala_domain::job::JobState::Terminal {
                        collected: true,
                        ..
                    }
                )
        }) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "replacement Core did not harvest the job"
        );
        thread::sleep(Duration::from_millis(10));
    }
    replacement.request_stop().expect("stop replacement Core");
    assert!(replacement
        .wait()
        .expect("replacement Core shuts down")
        .success());

    let jobs = thala_store::facts::load_jobs(&connection, &job.claim).unwrap();
    assert_eq!(
        jobs.len(),
        1,
        "Core restart must not create another attempt"
    );
    assert_eq!(jobs[0].r#ref, job.r#ref);
    assert_eq!(jobs[0].generation, job.generation);
    let result_count: i64 = connection
        .query_row(
            "SELECT count(*) FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("count harvested results");
    assert_eq!(result_count, 1);
}

/// What Core derived and recorded for a claim, for a wait in a real-Core test that never completes.
fn claim_derivation_diagnostic(
    connection: &thala_store::connection::Connection,
    claim: &thala_domain::ids::ClaimId,
) -> String {
    let jobs = thala_store::facts::load_jobs(connection, claim)
        .map(|jobs| {
            jobs.iter()
                .map(|job| format!("{}@{}:{:?}", job.stage, job.r#ref.attempt, job.state))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_else(|error| format!("<jobs unreadable: {error}>"));
    let operations: Option<String> = connection
        .query_row(
            "SELECT group_concat(kind || '/' || ifnull(result_kind, '-') || '/' || ifnull(failure_json, '-'), ' | ')
             FROM git_operations WHERE claim_id = ?1",
            rusqlite::params![claim.as_ref()],
            |row| row.get(0),
        )
        .unwrap_or(None);
    let view: String = connection
        .query_row(
            "SELECT view_json FROM derived_views WHERE claim_id = ?1",
            rusqlite::params![claim.as_ref()],
            |row| row.get(0),
        )
        .unwrap_or_else(|error| format!("<view unreadable: {error}>"));
    format!(
        "jobs=[{jobs}]; git_operations=[{}]; view={view}",
        operations.unwrap_or_default()
    )
}

/// Installs a builder claim whose plan the real Core adopts, as `c8_no_expected_build_job_...` does,
/// and returns its Ready builder job. `closing` is the plan's required closing operations, and the
/// authorization allows each of them.
fn install_adopted_builder_claim(
    runtime: &common::TestRuntime,
    connection: &thala_store::connection::Connection,
    claim_id: &str,
    closing: std::collections::BTreeSet<thala_domain::git_operation::GitOperationKind>,
    global_capacity: u32,
) -> thala_domain::job::Job {
    let head = thala_git::cli::GitCli::open(&runtime.repo_dir)
        .expect("open fixture repository")
        .head_commit(&runtime.repo_dir)
        .expect("read fixture HEAD")
        .expect("fixture repository has an initial commit");
    let mut facts = thala_testkit::builders::ClaimFactsBuilder::new(claim_id).build();
    facts.authorization.same_uid_opt_in = true;
    facts.authorization.max_concurrent_jobs_global = global_capacity;
    facts.authorization.max_concurrent_jobs_per_subscription = global_capacity;
    facts
        .authorization
        .allowed_git_operations
        .extend(closing.iter().cloned());
    {
        let plan = facts.plan.as_mut().expect("builder fixture has a plan");
        plan.spec_version = facts.spec.version;
        plan.required_closing_operations = closing;
    }
    facts
        .gate_sources
        .values_mut()
        .for_each(|source| *source = head.clone());
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .expect("builder fixture authorizes Codex")
        .model
        .clone();
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fake-codex".into()),
        available_models: vec![model],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        // A minute in the past: a wall-clock step on WSL2 must not leave the inventory future-dated.
        observed_unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after the epoch")
            .as_secs()
            .saturating_sub(60),
        login_failure_valid_until_unix: None,
    };
    let job = common::launch::install_ready_builder_fixture(
        connection, &mut facts, head, discovery, None,
    )
    .expect("install the builder fixture");
    let plan = facts.plan.as_ref().expect("builder fixture has a plan");
    let next_seq: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .expect("read next facts sequence");
    let adoption = thala_domain::decision::Decision {
        id: thala_domain::ids::DecisionId::from(format!("{claim_id}-plan-adoption")),
        claim: Some(job.claim.clone()),
        kind: thala_domain::decision::DecisionKind::PlanAdopted {
            plan: plan.id.clone(),
            revision: plan.revision,
            plan_review: None,
        },
        seq: Seq(u64::try_from(next_seq).expect("facts sequence is non-negative")),
    };
    thala_store::write::insert_decision(connection, &adoption)
        .expect("persist plan adoption decision");
    thala_store::write::adopt_plan(connection, &plan.id, plan.revision, &adoption.id, &|_| true)
        .expect("adopt the builder plan for Core dispatch");
    job
}

/// Rewrites the fake builder's scenario: the model it reports, and the git actions it runs in its
/// detached worktree.
fn set_builder_scenario(
    config: &thala_daemon::config::DaemonConfig,
    job: &thala_domain::job::Job,
    git_actions: serde_json::Value,
) {
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture provides a fake harness scenario");
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    scenario["model"] = serde_json::json!(job.agent_model.model);
    scenario["git_actions"] = git_actions;
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();
}

/// m3-wp10-r2 item 5. A builder commits on its detached HEAD and is collected. Core then creates the
/// candidate ref as a git operation. The operation carries the candidate's result tree, which the
/// 0003 guard requires, and it succeeds.
#[test]
fn m3_wp10_r2_collected_builder_commit_creates_candidate_ref_with_result_tree() {
    use rusqlite::OptionalExtension;
    use std::collections::BTreeSet;
    use thala_domain::candidate::CandidateIdentity;
    use thala_domain::git_operation::GitOperationKind;
    use thala_domain::job::LaunchRecord;
    use thala_git::cli::GitCli;

    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let mut config = common::daemon_config(&runtime).expect("injected daemon config");
    config.worktree_capacity = 16;
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .expect("write non-paid fake harness scenario");
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );
    let connection = common::launch::open_test_store(&runtime).expect("open fixture store");
    let job = install_adopted_builder_claim(
        &runtime,
        &connection,
        "claim-wp10-r2-candidate-ref",
        BTreeSet::from([GitOperationKind::CreateCandidateRef]),
        8,
    );
    let runtime_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp10-r2-candidate-ref",
        1_800_000_000,
    )
    .expect("record runtime instance");
    set_builder_scenario(
        &config,
        &job,
        serde_json::json!([
            ["add", "builder-output.txt"],
            ["commit", "--quiet", "-m", "builder output"]
        ]),
    );
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture provides a fake harness scenario");
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    scenario["write_file"] = serde_json::json!("builder-output.txt");
    scenario["write_content"] = serde_json::json!("candidate output\n");
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();

    let mut wrappers = common::core_loop::launch_fake_ready_job(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        &job,
    )
    .expect("launch builder in its detached worktree");
    assert_eq!(wrappers.len(), 1);
    assert!(wrappers.remove(0).wait().unwrap().success());

    config.inherited_env.insert(
        "THALA_TEST_CRASH_AT".into(),
        "core_candidate_accepted_before_ref_intent".into(),
    );
    let mut accepted_without_intent =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn Core with candidate-accepted-before-intent crash point");
    accepted_without_intent
        .wait_for_runtime_identity()
        .expect("Core publishes runtime identity before collecting the builder");
    assert!(
        !accepted_without_intent
            .wait()
            .expect("Core exits after accepting the candidate")
            .success(),
        "the crash point interrupts Core after candidate acceptance but before ref intent"
    );
    config.inherited_env.remove("THALA_TEST_CRASH_AT");
    wait_for_job_collection(&connection, &job.r#ref);

    let (accepted_candidates, candidate_refs, candidate_ref_operations): (i64, i64, i64) =
        connection
            .query_row(
                "SELECT (SELECT count(*) FROM candidates WHERE claim_id = ?1),
                        (SELECT count(*) FROM candidate_refs WHERE claim_id = ?1),
                        (SELECT count(*) FROM git_operations
                         WHERE claim_id = ?1 AND kind = 'create_candidate_ref')",
                rusqlite::params![job.claim.as_ref()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
    assert_eq!(
        accepted_candidates, 1,
        "harvest accepts the builder candidate once"
    );
    assert_eq!(candidate_refs, 0, "the ref has not been created yet");
    assert_eq!(
        candidate_ref_operations, 0,
        "the crash preceded the ref intent"
    );

    config.inherited_env.insert(
        "THALA_TEST_CRASH_AT".into(),
        "git_after_ref_update_before_result".into(),
    );
    let mut interrupted =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn Core with K7 result-write crash point");
    interrupted
        .wait_for_runtime_identity()
        .expect("Core publishes runtime identity before harvesting");
    assert!(
        !interrupted
            .wait()
            .expect("K7 Core exits at crash point")
            .success(),
        "K7 interrupts Core after ref update and before result persistence"
    );
    config.inherited_env.remove("THALA_TEST_CRASH_AT");

    let candidate_ref_before_reconcile: i64 = connection
        .query_row(
            "SELECT count(*) FROM candidate_refs WHERE claim_id = ?1",
            rusqlite::params![job.claim.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(candidate_ref_before_reconcile, 0);
    let operation_without_result: i64 = connection
        .query_row(
            "SELECT count(*) FROM git_operations
             WHERE claim_id = ?1 AND kind = 'create_candidate_ref' AND result_kind IS NULL",
            rusqlite::params![job.claim.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(operation_without_result, 1);
    connection
        .execute_batch(
            "CREATE TRIGGER fail_wp10_candidate_ref_result
             BEFORE INSERT ON candidate_refs
             BEGIN SELECT RAISE(FAIL, 'injected candidate ref result transaction failure'); END;",
        )
        .unwrap();

    let mut core =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn replacement Core to reconcile K7");
    core.wait_for_runtime_identity()
        .expect("replacement Core publishes runtime identity");
    let tick_path = Path::new(&config.paths.state_dir).join("core-tick.json");
    let previous_tick_unix = fs::read(&tick_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|tick| tick.get("tick_unix").and_then(serde_json::Value::as_u64));
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let current_tick_unix = fs::read(&tick_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .and_then(|tick| tick.get("tick_unix").and_then(serde_json::Value::as_u64));
        if current_tick_unix.is_some() && current_tick_unix != previous_tick_unix {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "replacement Core did not publish its first reconciliation tick"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let (failed_result_count, candidate_ref_count): (i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM git_operations WHERE claim_id = ?1 AND kind = 'create_candidate_ref' AND result_kind IS NOT NULL),
                    (SELECT count(*) FROM candidate_refs WHERE claim_id = ?1)",
            rusqlite::params![job.claim.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        failed_result_count, 0,
        "the injected result transaction rolled back"
    );
    assert_eq!(
        candidate_ref_count, 0,
        "candidate_refs shares the result transaction"
    );
    connection
        .execute_batch("DROP TRIGGER fail_wp10_candidate_ref_result;")
        .unwrap();
    wait_for_job_collection(&connection, &job.r#ref);

    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let launch: LaunchRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("launch.json")).unwrap();
    let git = GitCli::open(&runtime.repo_dir).unwrap();
    let builder_head = git
        .head_commit(Path::new(launch.worktree_path.as_deref().unwrap()))
        .unwrap()
        .expect("builder worktree has a HEAD commit");
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let candidate = facts
        .candidates
        .first()
        .unwrap_or_else(|| {
            panic!(
                "harvest accepted the builder candidate; jobs={:#?}; pending_results={:#?}; diagnostic={}",
                facts.jobs,
                facts.pending_results,
                claim_derivation_diagnostic(&connection, &job.claim)
            )
        });
    let CandidateIdentity::Git { tree, .. } = &candidate.identity else {
        panic!("the builder candidate has a Git identity");
    };
    let tree = tree.to_string();

    // Core creates the candidate ref on a later tick, recorded as a git operation.
    let deadline = Instant::now() + Duration::from_secs(15);
    let operation = loop {
        let row = connection
            .query_row(
                "SELECT expected_result_kind, expected_result_id, result_kind
                 FROM git_operations
                 WHERE claim_id = ?1 AND kind = 'create_candidate_ref' AND result_kind IS NOT NULL",
                rusqlite::params![job.claim.as_ref()],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .optional()
            .unwrap();
        if let Some(row) = row {
            break row;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not complete the candidate ref operation; {}",
            claim_derivation_diagnostic(&connection, &job.claim)
        );
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(operation.0.as_deref(), Some("result_tree"));
    assert_eq!(operation.1.as_deref(), Some(tree.as_str()));
    assert_eq!(operation.2.as_deref(), Some("succeeded"));
    let candidate_ref: Option<(String, String, String)> = connection
        .query_row(
            "SELECT ref_name, candidate_id, created_by FROM candidate_refs WHERE claim_id = ?1",
            rusqlite::params![job.claim.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .unwrap();
    assert_eq!(
        candidate_ref,
        Some((
            format!("refs/thala/candidates/{}/{}", job.claim, candidate.id),
            candidate.id.to_string(),
            connection
                .query_row(
                    "SELECT operation_id FROM git_operations WHERE claim_id = ?1 AND kind = 'create_candidate_ref' AND result_kind = 'succeeded'",
                    rusqlite::params![job.claim.as_ref()],
                    |row| row.get::<_, String>(0),
                )
                .unwrap(),
        )),
        "candidate ref ownership must be committed with the successful Git operation"
    );
    let refs = git.for_each_ref("refs/thala/candidates/").unwrap();
    assert!(
        refs.iter().any(|(_, commit)| commit == &builder_head),
        "the candidate ref points at the builder commit; refs={refs:?}"
    );

    let reviewer_scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .expect("write non-paid fake reviewer scenario");
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime
            .fake_harness_env("claude", &reviewer_scenario)
            .unwrap(),
    );
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let reviewer_model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "claude")
        .expect("builder fixture authorizes a Claude reviewer")
        .model
        .clone();
    let existing_capability = facts
        .snapshots
        .get(&SnapshotKind::AgentCapability)
        .expect("fixture has a capability snapshot");
    let (mut available, mut discovered) = match &existing_capability.body {
        SnapshotBody::AgentCapability {
            available,
            discovered,
        } => (available.clone(), discovered.clone()),
        _ => panic!("fixture capability snapshot has the right body"),
    };
    available.push(thala_domain::authorization::AgentModel {
        harness: "claude".into(),
        model: reviewer_model,
    });
    discovered.push(DiscoveryRecord {
        harness: HarnessKind::Claude,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fake-claude".into()),
        available_models: vec!["haiku".into()],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after the epoch")
            .as_secs()
            .saturating_sub(60),
        login_failure_valid_until_unix: None,
    });
    thala_store::write::insert_snapshot_if_changed(
        &connection,
        SnapshotKind::AgentCapability,
        SnapshotBody::AgentCapability {
            available,
            discovered,
        },
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after the epoch")
            .as_secs(),
    )
    .expect("add a fake Claude discovery for the reviewer stage");

    let reviewer = {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
            if let Some(reviewer) = facts.jobs.iter().find(|candidate_job| {
                candidate_job.persona == thala_domain::persona::Persona::Reviewer
                    && candidate_job.agent_model.harness == "claude"
                    && candidate_job.input.candidate_input.as_ref() == Some(&candidate.id)
                    && matches!(candidate_job.state, thala_domain::job::JobState::Ready)
            }) {
                break reviewer.clone();
            }
            assert!(
                Instant::now() < deadline,
                "Core did not dispatch a CurrentCandidate reviewer job; {}",
                claim_derivation_diagnostic(&connection, &job.claim)
            );
            thread::sleep(Duration::from_millis(10));
        }
    };
    assert_eq!(reviewer.input.candidate_input.as_ref(), Some(&candidate.id));
    assert_eq!(reviewer.stage.as_ref(), "review");
    core.request_stop()
        .expect("stop Core after deriving reviewer job");
    assert!(core.wait().expect("Core shutdown").success());
}

/// m3-wp10-r6-rulings (b) and §10.2 condition (3). A builder that leaves no new commit retains no
/// candidate. Its collection records CandidateNotRetained and creates no candidate ref. The
/// derivation counts the unretained output as one failed builder attempt, and Core dispatches the
/// next attempt.
#[test]
fn m3_wp10_r6_uncommitted_builder_records_candidate_not_retained_and_retries() {
    use std::collections::BTreeSet;
    use thala_git::cli::GitCli;

    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let mut config = common::daemon_config(&runtime).expect("injected daemon config");
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .expect("write non-paid fake harness scenario");
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );
    let connection = common::launch::open_test_store(&runtime).expect("open fixture store");
    let job = install_adopted_builder_claim(
        &runtime,
        &connection,
        "claim-wp10-r6-not-retained",
        BTreeSet::new(),
        2,
    );
    let runtime_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp10-r6-not-retained",
        1_800_000_000,
    )
    .expect("record runtime instance");
    set_builder_scenario(&config, &job, serde_json::json!([]));

    let mut wrappers = common::core_loop::launch_fake_ready_job(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        &job,
    )
    .expect("launch builder that makes no commit");
    assert_eq!(wrappers.len(), 1);
    assert!(wrappers.remove(0).wait().unwrap().success());

    let mut core =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn real Core to collect builder output");
    core.wait_for_runtime_identity()
        .expect("Core publishes runtime identity");
    wait_for_job_collection(&connection, &job.r#ref);

    let not_retained: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM decisions
             WHERE kind = 'candidate_not_retained' AND not_retained_job_id = ?1 AND not_retained_attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        not_retained, 1,
        "collecting the builder records CandidateNotRetained once"
    );
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    assert!(
        facts.candidates.is_empty(),
        "a builder without a new commit retains no candidate"
    );
    let git = GitCli::open(&runtime.repo_dir).unwrap();
    assert!(
        git.for_each_ref("refs/thala/candidates/")
            .unwrap()
            .is_empty(),
        "no candidate ref is created for an unretained output"
    );

    // The unretained output counts as one failed builder attempt, so the next attempt is dispatched.
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let retry_dispatched = thala_store::facts::load_jobs(&connection, &job.claim)
            .unwrap()
            .iter()
            .any(|row| row.stage == job.stage && row.r#ref.attempt == job.r#ref.attempt + 1);
        if retry_dispatched {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not dispatch the retry attempt after CandidateNotRetained; {}",
            claim_derivation_diagnostic(&connection, &job.claim)
        );
        thread::sleep(Duration::from_millis(10));
    }

    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());
}

/// m5-owner-R58 2026-11-17 issue #40. A repair builder whose result tree and base equal a candidate
/// the claim already holds must not insert a duplicate candidate row. Harvest keeps the existing
/// candidate, records CandidateNotRetained (one failed builder attempt), collects the job as
/// terminal and creates no new candidate ref, so the next attempt is dispatched.
#[test]
fn m5_r58_issue40_repair_with_identical_tree_reuses_candidate_and_counts_one_retry() {
    use std::collections::BTreeSet;
    use std::process::Command;
    use thala_domain::candidate::{Candidate, CandidateOrigin, Lineage};
    use thala_git::cli::GitCli;

    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let mut config = common::daemon_config(&runtime).expect("injected daemon config");
    config.worktree_capacity = 16;
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .expect("write non-paid fake harness scenario");
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );
    let connection = common::launch::open_test_store(&runtime).expect("open fixture store");
    let job = install_adopted_builder_claim(
        &runtime,
        &connection,
        "claim-r58-issue40",
        BTreeSet::new(),
        2,
    );
    let runtime_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-r58-issue40",
        1_800_000_000,
    )
    .expect("record runtime instance");
    set_builder_scenario(
        &config,
        &job,
        serde_json::json!([
            ["add", "builder-output.txt"],
            ["commit", "--quiet", "-m", "builder output"]
        ]),
    );
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture provides a fake harness scenario");
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    scenario["write_file"] = serde_json::json!("builder-output.txt");
    scenario["write_content"] = serde_json::json!("candidate output\n");
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();

    // An earlier candidate of the same claim with exactly the tree the repair will produce:
    // base tree plus builder-output.txt, built with plumbing in a scratch index.
    let git = GitCli::open(&runtime.repo_dir).unwrap();
    let base = git
        .head_commit(&runtime.repo_dir)
        .unwrap()
        .expect("fixture repository has an initial commit");
    let run_git = |args: &[&str], index: &Path, stdin: Option<&str>| -> String {
        use std::io::Write;
        let mut command = Command::new("git");
        command
            .arg("-C")
            .arg(&runtime.repo_dir)
            .args(args)
            .env("GIT_INDEX_FILE", index)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped());
        let mut child = command.spawn().expect("spawn git");
        if let Some(text) = stdin {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(text.as_bytes())
                .unwrap();
        }
        let output = child.wait_with_output().expect("git output");
        assert!(output.status.success(), "git {args:?} failed");
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    };
    let index_path = runtime.root.path().join("r58-scratch-index");
    run_git(&["read-tree", base.as_ref()], &index_path, None);
    let blob = run_git(
        &["hash-object", "-w", "--stdin"],
        &index_path,
        Some("candidate output\n"),
    );
    run_git(
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("100644,{blob},builder-output.txt"),
        ],
        &index_path,
        None,
    );
    let tree = run_git(&["write-tree"], &index_path, None);
    let earlier_commit = run_git(
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit-tree",
            &tree,
            "-p",
            base.as_ref(),
            "-m",
            "earlier",
        ],
        &index_path,
        None,
    );
    let identity = git
        .candidate_identity_of(
            &job.claim,
            &thala_domain::ids::CommitId::from(earlier_commit),
            &base,
        )
        .unwrap();
    let earlier = Candidate::new(
        job.claim.clone(),
        identity,
        1,
        Lineage {
            parent: None,
            origin: CandidateOrigin::Imported,
        },
        None,
    );
    thala_store::write::insert_candidate(&connection, &earlier).expect("seed earlier candidate");

    let mut wrappers = common::core_loop::launch_fake_ready_job(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        &job,
    )
    .expect("launch repair builder");
    assert_eq!(wrappers.len(), 1);
    assert!(wrappers.remove(0).wait().unwrap().success());

    let mut core =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn real Core to collect the repair");
    core.wait_for_runtime_identity()
        .expect("Core publishes runtime identity");
    wait_for_job_collection(&connection, &job.r#ref);

    let (candidates, not_retained, reservations_open): (i64, i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM candidates WHERE claim_id = ?1),
                    (SELECT count(*) FROM decisions WHERE kind = 'candidate_not_retained'
                       AND not_retained_job_id = ?2 AND not_retained_attempt = ?3),
                    (SELECT count(*) FROM jobs WHERE job_id = ?2 AND attempt = ?3
                       AND state = 'launched')",
            rusqlite::params![
                job.claim.as_ref(),
                job.r#ref.job.as_ref(),
                job.r#ref.attempt
            ],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        candidates, 1,
        "the existing candidate is reused, no duplicate row"
    );
    assert_eq!(
        not_retained, 1,
        "the repair counts as one unretained attempt"
    );
    assert_eq!(reservations_open, 0, "the job is no longer launched");
    assert!(
        git.for_each_ref("refs/thala/candidates/")
            .unwrap()
            .is_empty(),
        "no new candidate ref is created"
    );

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let retry_dispatched = thala_store::facts::load_jobs(&connection, &job.claim)
            .unwrap()
            .iter()
            .any(|row| row.stage == job.stage && row.r#ref.attempt == job.r#ref.attempt + 1);
        if retry_dispatched {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not dispatch the next attempt; {}",
            claim_derivation_diagnostic(&connection, &job.claim)
        );
        thread::sleep(Duration::from_millis(10));
    }
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());
}

/// m3-wp12b-r6-rulings (c). A terminal Failed builder can still leave a commit in its worktree.
/// Harvest records that output as CandidateNotRetained so the worktree deletion condition (3) is
/// satisfied without accepting or referencing the commit.
#[test]
fn m3_wp12b_r6_failed_builder_commit_records_candidate_not_retained() {
    use std::collections::BTreeSet;
    use thala_git::cli::GitCli;

    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let mut config = common::daemon_config(&runtime).expect("injected daemon config");
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .expect("write non-paid fake harness scenario");
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );
    let connection = common::launch::open_test_store(&runtime).expect("open fixture store");
    let job = install_adopted_builder_claim(
        &runtime,
        &connection,
        "claim-wp12b-r6-failed-commit",
        BTreeSet::new(),
        2,
    );
    let runtime_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp12b-r6-failed-commit",
        1_800_000_000,
    )
    .expect("record runtime instance");
    set_builder_scenario(
        &config,
        &job,
        serde_json::json!([
            ["add", "builder-output.txt"],
            ["commit", "--quiet", "-m", "failed builder output"]
        ]),
    );
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture provides a fake harness scenario");
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    scenario["write_file"] = serde_json::json!("builder-output.txt");
    scenario["write_content"] = serde_json::json!("unaccepted builder output\n");
    scenario["exit_code"] = serde_json::json!(1);
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();

    let mut wrappers = common::core_loop::launch_fake_ready_job(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        &job,
    )
    .expect("launch builder that commits then fails");
    assert_eq!(wrappers.len(), 1);
    assert!(wrappers.remove(0).wait().unwrap().success());

    let mut core =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn real Core to collect failed builder output");
    core.wait_for_runtime_identity()
        .expect("Core publishes runtime identity");
    wait_for_job_collection(&connection, &job.r#ref);
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());

    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    assert!(facts.pending_results.iter().any(|result| {
        result.binding.job == job.r#ref
            && matches!(result.outcome, thala_domain::job::JobOutcome::Failed(_))
    }));
    assert!(facts.decisions.iter().any(|decision| matches!(
        &decision.kind,
        thala_domain::decision::DecisionKind::CandidateNotRetained { job: retained, .. }
            if retained == &job.r#ref
    )));
    assert!(
        facts.candidates.is_empty(),
        "failed output is not a candidate"
    );
    assert!(
        facts.candidate_refs.is_empty(),
        "failed output gets no candidate ref"
    );
    let worktree = facts
        .worktrees
        .iter()
        .find(|record| record.intent.job == job.r#ref)
        .expect("builder worktree record persists");
    assert!(
        thala_domain::worktree::worktree_condition(&facts, worktree).output_preserved,
        "CandidateNotRetained satisfies deletion condition (3)"
    );
    let git = GitCli::open(&runtime.repo_dir).unwrap();
    assert!(git
        .for_each_ref("refs/thala/candidates/")
        .unwrap()
        .is_empty());
}

#[test]
fn c8_a_core_kill_mid_harvest_is_atomic() {
    let (runtime, mut config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let runtime_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-c8-harvest-atomic",
        1_800_000_000,
    )
    .expect("record runtime instance");
    let mut wrappers = common::core_loop::launch_fake_ready_job(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        &job,
    )
    .expect("launch the isolated fake harness job");
    assert_eq!(wrappers.len(), 1);
    assert!(wrappers.remove(0).wait().unwrap().success());

    config.inherited_env.insert(
        "THALA_TEST_CRASH_AT".into(),
        "core_harvest_before_commit".into(),
    );
    let mut crashing =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn Core with the harvest transaction crash point");
    crashing
        .wait_for_runtime_identity()
        .expect("Core publishes identity before harvesting");
    let status = crashing.wait().expect("crashed Core exits");
    assert!(!status.success(), "the armed crash point must abort Core");

    let collected: bool = connection
        .query_row(
            "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("read job collection state after recovery");
    let result_count: i64 = connection
        .query_row(
            "SELECT count(*) FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("count result rows after recovery");
    assert!(
        !collected,
        "uncommitted harvest must not mark terminal collected"
    );
    assert_eq!(
        result_count, 0,
        "uncommitted result row must be rolled back"
    );

    config.inherited_env.remove("THALA_TEST_CRASH_AT");
    let mut replacement =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn replacement Core");
    replacement
        .wait_for_runtime_identity()
        .expect("replacement Core publishes identity");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let collected: bool = connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .unwrap();
        if collected {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "replacement Core did not collect job"
        );
        thread::sleep(Duration::from_millis(10));
    }
    replacement.request_stop().expect("stop replacement Core");
    assert!(replacement
        .wait()
        .expect("replacement Core shuts down")
        .success());
    let result_count: i64 = connection
        .query_row(
            "SELECT count(*) FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("count committed results after retry");
    assert_eq!(
        result_count, 1,
        "recovery must collect the result exactly once"
    );
}

#[test]
fn c8_c_confirmed_absent_job_is_harvested_and_next_attempt_generation_plus_one() {
    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .expect("write fake harness scenario");
    let mut config = common::daemon_config(&runtime).expect("injected daemon config");
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );
    config.tick_interval_ms = 50;
    let connection = common::launch::open_test_store(&runtime).expect("open fixture store");
    let head = thala_git::cli::GitCli::open(&runtime.repo_dir)
        .expect("open fixture repository")
        .head_commit(&runtime.repo_dir)
        .expect("read fixture HEAD")
        .expect("fixture repository has an initial commit");
    let mut facts = thala_testkit::builders::ClaimFactsBuilder::new("claim-wp10-c8-c3").build();
    facts.authorization.same_uid_opt_in = true;
    let plan = facts.plan.as_mut().expect("fixture plan");
    plan.spec_version = plan.spec_version.saturating_sub(1);
    plan.stages.push(thala_domain::plan::Stage {
        id: thala_domain::ids::StageId::from("planning"),
        persona: thala_domain::persona::Persona::Planner,
        inputs: vec![thala_domain::plan::StageInput::Spec],
        outputs: vec![thala_domain::plan::StageOutput::Plan],
        required_skill_digests: Default::default(),
        required_skill_names: Default::default(),
    });
    facts.merge_queue.current_tip = head.clone();
    facts
        .gate_sources
        .values_mut()
        .for_each(|source| *source = head.clone());
    let target_snapshot = facts
        .snapshots
        .get(&SnapshotKind::GitTargetTip)
        .expect("fixture has target tip snapshot");
    let SnapshotBody::GitTargetTip(mut target) = target_snapshot.body.clone() else {
        panic!("fixture target snapshot has the declared body");
    };
    target.commit = head;
    facts.snapshots.insert(
        SnapshotKind::GitTargetTip,
        Snapshot::new(
            SnapshotKind::GitTargetTip,
            target_snapshot.observed_seq,
            SnapshotBody::GitTargetTip(target),
        )
        .expect("valid target tip snapshot"),
    );
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .expect("fixture authorizes Codex")
        .model
        .clone();
    let observed_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is after Unix epoch")
        .as_secs();
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fake-codex".into()),
        available_models: vec![model.clone()],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix,
        login_failure_valid_until_unix: None,
    };
    facts.snapshots.insert(
        SnapshotKind::AgentCapability,
        Snapshot::new(
            SnapshotKind::AgentCapability,
            Seq(facts.observed_seq.0 + 1),
            SnapshotBody::AgentCapability {
                available: vec![thala_domain::authorization::AgentModel {
                    harness: "codex".into(),
                    model,
                }],
                discovered: vec![discovery],
            },
        )
        .expect("valid agent capability snapshot"),
    );
    facts.budgets.push(
        Budget::new(
            BudgetId::from("budget-wp10-c8-c3"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .expect("fixture claim budget"),
    );
    let claim = facts.claim.id.clone();
    thala_testkit::builders::write_claim_facts_fixture(&connection, &facts)
        .expect("persist open claim without jobs");
    thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-c8-c3-old",
        observed_unix,
    )
    .expect("record initial runtime instance");

    let mut initial_core = common::core_loop::spawn_core(&runtime, &config, "ri-c8-c3-old")
        .expect("spawn Core to dispatch the bootstrap Planner stage");
    initial_core
        .wait_for_runtime_identity()
        .expect("Core publishes its locked runtime identity");
    let deadline = Instant::now() + Duration::from_secs(10);
    let planner = loop {
        let jobs = thala_store::facts::load_jobs(&connection, &claim).unwrap();
        if let Some(planner) = jobs.iter().find(|candidate| {
            candidate.stage.as_ref() == "planning"
                && matches!(candidate.state, thala_domain::job::JobState::Ready)
        }) {
            break planner.clone();
        }
        if Instant::now() >= deadline {
            let facts = thala_store::facts::load_claim_facts_with_runtime(
                &connection,
                &claim,
                "ri-c8-c3-old",
                observed_unix + 1,
            )
            .unwrap();
            let actions = match thala_domain::next_step::derive_next_step(
                &facts,
                &thala_git::cli::GitCli::open(&runtime.repo_dir).unwrap(),
                &thala_domain::ports::DeterministicFallback,
            ) {
                thala_domain::next_step::Derivation::Continue(step) => {
                    format!("{:?}", step.actions())
                }
                thala_domain::next_step::Derivation::Close(closure) => {
                    format!("close: {closure:?}")
                }
            };
            panic!(
                "Core did not dispatch bootstrap Planner job; jobs={:#?}; actions={actions}",
                facts.jobs
            );
        }
        thread::sleep(Duration::from_millis(10));
    };
    initial_core
        .request_stop()
        .expect("stop Core before launching the Planner job");
    assert!(initial_core
        .wait()
        .expect("initial Core shutdown")
        .success());
    let mut wrappers =
        common::core_loop::launch_fake_ready_job(&config, &connection, "ri-c8-c3-old", &planner)
            .expect("launch the fake bootstrap Planner attempt");
    assert_eq!(wrappers.len(), 1);
    assert!(wrappers.remove(0).wait().unwrap().success());

    let runtime_dir = Path::new(&config.paths.runtime_root).join(format!(
        "job-{}@{}",
        planner.r#ref.job, planner.r#ref.attempt
    ));
    fs::remove_file(runtime_dir.join("terminal.json"))
        .expect("simulate a lost terminal after the old process is confirmed absent");
    let launched = thala_store::facts::load_jobs(&connection, &claim)
        .unwrap()
        .into_iter()
        .find(|loaded| loaded.r#ref == planner.r#ref)
        .expect("load launched Planner attempt");
    let thala_domain::job::JobState::Launched(envelope) = &launched.state else {
        panic!("attempt is launched until Core harvests the exit observation");
    };
    thala_store::write::record_process_tree_exit(
        &connection,
        &planner.r#ref,
        &envelope.runtime_instance_id,
        "runtime_instance_changed",
    )
    .expect("persist daemon's mechanical runtime-instance exit observation");
    let new_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-c8-c3-new",
        1_800_000_001,
    )
    .expect("record replacement runtime instance after confirmed exit");

    let mut core =
        common::core_loop::spawn_core(&runtime, &config, &new_instance.runtime_instance_id)
            .expect("spawn real Core to harvest and dispatch the next attempt");
    core.wait_for_runtime_identity()
        .expect("Core publishes its locked runtime identity");
    let deadline = Instant::now() + Duration::from_secs(10);
    let jobs = loop {
        let jobs = thala_store::facts::load_jobs(&connection, &claim).unwrap();
        if jobs.iter().any(|candidate| {
            candidate.stage == planner.stage && candidate.r#ref.attempt == planner.r#ref.attempt + 1
        }) {
            break jobs;
        }
        if Instant::now() >= deadline {
            let facts = thala_store::facts::load_claim_facts_with_runtime(
                &connection,
                &claim,
                &new_instance.runtime_instance_id,
                1_800_000_002,
            )
            .unwrap();
            let stages = facts.plan.as_ref().map(|plan| {
                plan.stages
                    .iter()
                    .map(|stage| stage.id.to_string())
                    .collect::<Vec<_>>()
            });
            let jobs = facts
                .jobs
                .iter()
                .map(|candidate| (&candidate.r#ref, &candidate.state, candidate.generation))
                .collect::<Vec<_>>();
            let actions = match thala_domain::next_step::derive_next_step(
                &facts,
                &thala_git::cli::GitCli::open(&runtime.repo_dir).unwrap(),
                &thala_domain::ports::DeterministicFallback,
            ) {
                thala_domain::next_step::Derivation::Continue(step) => {
                    format!("{:?}", step.actions())
                }
                thala_domain::next_step::Derivation::Close(closure) => {
                    format!("close: {closure:?}")
                }
            };
            let attempt_files = fs::read_dir(&runtime_dir)
                .map(|entries| {
                    entries
                        .filter_map(|entry| entry.ok().map(|entry| entry.file_name()))
                        .map(|name| name.to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let wrapper_stderr = fs::read_to_string(runtime_dir.join("wrapper.stderr.log"))
                .unwrap_or_else(|error| format!("<unavailable: {error}>"));
            panic!(
                "Core did not dispatch the next attempt; plan_stages={stages:?}; jobs={jobs:#?}; pending_results={:#?}; actions={actions}\nplanner runtime files={attempt_files:?}\nplanner wrapper.stderr.log:\n{wrapper_stderr}\n{}",
                facts.pending_results,
                core.stderr_diagnostics()
            );
        }
        thread::sleep(Duration::from_millis(10));
    };
    core.request_stop().expect("stop Core after retry dispatch");
    assert!(core.wait().expect("Core shutdown").success());

    assert_eq!(jobs.len(), 2, "one retry follows the confirmed exit");
    let old = jobs
        .iter()
        .find(|candidate| candidate.r#ref == planner.r#ref)
        .unwrap();
    let retry = jobs
        .iter()
        .find(|candidate| {
            candidate.stage == planner.stage && candidate.r#ref.attempt == planner.r#ref.attempt + 1
        })
        .unwrap();
    assert!(matches!(
        old.state,
        thala_domain::job::JobState::Terminal {
            collected: true,
            ..
        }
    ));
    assert_eq!(retry.generation, old.generation + 1);
    let (failure, collected): (Option<String>, bool) = connection
        .query_row(
            "SELECT r.failure_class, j.terminal_collected FROM job_results r JOIN jobs j USING (job_id, attempt) WHERE r.job_id = ?1 AND r.attempt = ?2",
            rusqlite::params![planner.r#ref.job.as_ref(), planner.r#ref.attempt],
            |row| Ok((row.get(0)?, row.get::<_, i64>(1)? != 0)),
        )
        .expect("read collected process-crash result");
    assert_eq!(failure.as_deref(), Some("process_crash"));
    assert!(collected);
}

#[test]
fn c8_no_expected_build_job_continues_after_confirmed_exit() {
    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .expect("write non-paid fake harness scenario");
    let mut config = common::daemon_config(&runtime).expect("injected daemon config");
    config.tick_interval_ms = 5;
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );
    let head = thala_git::cli::GitCli::open(&runtime.repo_dir)
        .expect("open fixture repository")
        .head_commit(&runtime.repo_dir)
        .expect("read fixture HEAD")
        .expect("fixture repository has an initial commit");
    let mut initial_facts =
        thala_testkit::builders::ClaimFactsBuilder::new("claim-wp10-kconfirm5").build();
    initial_facts.authorization.same_uid_opt_in = true;
    initial_facts
        .plan
        .as_mut()
        .expect("builder fixture has a plan")
        .spec_version = initial_facts.spec.version;
    initial_facts
        .gate_sources
        .values_mut()
        .for_each(|source| *source = head.clone());
    let model = initial_facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .expect("builder fixture authorizes Codex")
        .model
        .clone();
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fake-codex".into()),
        available_models: vec![model],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time is after Unix epoch")
            .as_secs(),
        login_failure_valid_until_unix: None,
    };
    let connection = common::launch::open_test_store(&runtime).expect("open fixture store");
    let job = common::launch::install_ready_builder_fixture(
        &connection,
        &mut initial_facts,
        head,
        discovery,
        None,
    )
    .expect("install builder with no expected build");
    assert!(job.input.expected_build.is_none());
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim)
        .expect("load builder claim facts");
    let plan = facts.plan.as_ref().expect("builder fixture has a plan");
    let next_seq: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .expect("read next facts sequence");
    let adoption = thala_domain::decision::Decision {
        id: thala_domain::ids::DecisionId::from("wp10-kconfirm5-plan-adoption"),
        claim: Some(job.claim.clone()),
        kind: thala_domain::decision::DecisionKind::PlanAdopted {
            plan: plan.id.clone(),
            revision: plan.revision,
            plan_review: None,
        },
        seq: Seq(u64::try_from(next_seq).expect("facts sequence is non-negative")),
    };
    thala_store::write::insert_decision(&connection, &adoption)
        .expect("persist plan adoption decision");
    thala_store::write::adopt_plan(&connection, &plan.id, plan.revision, &adoption.id, &|_| {
        true
    })
    .expect("adopt the builder plan for Core dispatch");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time is after Unix epoch")
        .as_secs();
    let runtime_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp10-kconfirm5",
        now,
    )
    .expect("record Core runtime instance");
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture has a fake harness scenario");
    let mut launch = common::daemon::prompt_launch(&runtime, Path::new(scenario_path))
        .expect("build persisted launch record");
    launch.job = job.r#ref.clone();
    launch.claim = job.claim.clone();
    launch.stage = job.stage.clone();
    launch.persona = job.persona;
    launch.agent_model = job.agent_model.clone();
    launch.stage_contract_digest = job.stage_contract_digest;
    launch.input_manifest_digest = job.input.digest();
    launch.skill_list_digest = job.input.skill_list_digest;
    launch.runtime_instance_id = runtime_instance.runtime_instance_id.clone();
    launch.nonce = "nonce-wp10-kconfirm5".into();
    launch.timeout_secs = 3600;
    let envelope = thala_domain::job::RuntimeEnvelope {
        runtime_instance_id: runtime_instance.runtime_instance_id.clone(),
        pid: 41,
        process_start_time: 42,
        process_group_id: 41,
        nonce: launch.nonce.clone(),
    };
    let process_tree = if cfg!(windows) {
        thala_domain::job::ProcessTreeRef::JobObject {
            name: "thala-test-kconfirm5".into(),
        }
    } else {
        thala_domain::job::ProcessTreeRef::ProcessGroup { pgid: 41 }
    };
    let runtime_record = thala_domain::job::RuntimeRecord {
        format_version: 1,
        job: job.r#ref.clone(),
        envelope: envelope.clone(),
        resolved_agent_model: job.agent_model.clone(),
        process_tree,
        isolation: JobIsolation::SameUidOptIn,
        launched_unix: now,
    };
    thala_store::write::launch_job(&connection, &job.r#ref, &envelope, now)
        .expect("persist launched job");
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    fs::create_dir_all(&runtime_dir).expect("create isolated runtime directory");
    thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("launch.json"), &launch)
        .expect("persist launch record");
    thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("runtime.json"), &runtime_record)
        .expect("persist runtime record");
    thala_store::write::record_process_tree_exit(
        &connection,
        &job.r#ref,
        &runtime_instance.runtime_instance_id,
        "tree_exited",
    )
    .expect("record mechanical process-tree exit");

    let mut core =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn real Core to harvest confirmed exit");
    core.wait_for_runtime_identity()
        .expect("Core publishes its runtime identity");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let collected: bool = connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .expect("read Core collection state");
        let jobs = thala_store::facts::load_jobs(&connection, &job.claim)
            .expect("load builder jobs after Core harvest");
        let retry_dispatched = jobs.iter().any(|candidate| {
            candidate.stage == job.stage && candidate.r#ref.attempt == job.r#ref.attempt + 1
        });
        if collected && retry_dispatched {
            break;
        }
        assert!(jobs.iter().any(|candidate| candidate.r#ref == job.r#ref));
        assert!(
            Instant::now() < deadline,
            "Core did not collect confirmed exit and dispatch the builder retry"
        );
        thread::sleep(Duration::from_millis(10));
    }
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());

    let result = thala_store::facts::load_job_results(&connection, &job.claim)
        .expect("load harvested result")
        .into_iter()
        .find(|result| result.binding.job == job.r#ref)
        .expect("confirmed exit produces a durable result");
    assert_eq!(
        result.outcome,
        thala_domain::job::JobOutcome::Failed(thala_domain::job::FailureClass::ProcessCrash)
    );
    assert_eq!(result.binding.actual_build, None);
    let facts = thala_store::facts::load_claim_facts_with_runtime(
        &connection,
        &job.claim,
        &runtime_instance.runtime_instance_id,
        now.saturating_add(1),
    )
    .expect("load Core facts after harvest");
    let retry = facts
        .jobs
        .iter()
        .find(|candidate| {
            candidate.stage == job.stage && candidate.r#ref.attempt == job.r#ref.attempt + 1
        })
        .expect("Core dispatches the same builder stage at attempt+1");
    assert_eq!(retry.persona, thala_domain::persona::Persona::Builder);
    let mut pre_dispatch_facts = facts.clone();
    pre_dispatch_facts
        .jobs
        .retain(|candidate| candidate.r#ref != retry.r#ref);
    let step = match thala_domain::next_step::derive_next_step(
        &pre_dispatch_facts,
        &thala_git::cli::GitCli::open(&runtime.repo_dir).expect("open fixture Git"),
        &thala_domain::ports::DeterministicFallback,
    ) {
        thala_domain::next_step::Derivation::Continue(step) => step,
        thala_domain::next_step::Derivation::Close(closure) => {
            panic!("open claim unexpectedly closed: {closure:?}")
        }
    };
    assert_eq!(facts.authorization.retry_limit, 2);
    assert!(facts
        .jobs
        .iter()
        .any(|candidate| candidate.r#ref == job.r#ref && candidate.stage == job.stage));
    assert!(step.actions().iter().any(|action| matches!(
        action,
        thala_domain::next_step::NextAction::ReadyJob(ready)
            if ready.stage == job.stage && ready.attempt == job.r#ref.attempt + 1
    )));
    assert!(step.trace.producers.iter().any(|producer| matches!(
        producer,
        thala_domain::next_step::Producer::Stage {
            stage,
            reason: thala_domain::next_step::ProduceReason::Retry,
            ..
        } if stage == &job.stage
    )));
    assert!(!step.actions().iter().any(|action| matches!(
        action,
        thala_domain::next_step::NextAction::Blocked {
            reason: thala_domain::next_step::BlockedReason::JobRecoveryBlocked(_)
        }
    )));
}

#[test]
fn m2_adv_08_resync_child_ref_written_in_same_operation() {
    use std::process::Command;
    use thala_domain::candidate::{
        AcceptanceRecord, Candidate, CandidateChecks, CandidateIdentity, CandidateOrigin,
        CandidateRefRecord, Lineage,
    };
    use thala_domain::git_operation::{ExpectedResult, GitOperation, GitOperationKind};
    use thala_domain::ids::{CommitId, OperationId, Seq};
    use thala_domain::ports::{GitHistoryPort, GitOperationPort};
    use thala_domain::ship_candidate::TargetTip;

    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let connection = common::launch::open_test_store(&runtime).expect("open fixture store");
    let mut git =
        thala_git::cli::GitCli::open(&runtime.repo_dir).expect("open fixture Git adapter");
    let base = git
        .head_commit(&runtime.repo_dir)
        .expect("read initial commit")
        .expect("fixture repository has an initial commit");
    let branch_output = Command::new("git")
        .arg("-C")
        .arg(&runtime.repo_dir)
        .args(["branch", "--show-current"])
        .output()
        .expect("read fixture branch");
    assert!(branch_output.status.success());
    let base_branch = String::from_utf8(branch_output.stdout)
        .expect("branch name is UTF-8")
        .trim()
        .to_owned();
    let mut facts = thala_testkit::builders::ClaimFactsBuilder::new("claim-m2-adv08-core").build();
    facts.authorization.same_uid_opt_in = true;
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .expect("fixture authorizes Codex")
        .model
        .clone();
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fake-codex".into()),
        available_models: vec![model],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix: 1_800_000_000,
        login_failure_valid_until_unix: None,
    };
    let source_job = common::launch::install_ready_builder_fixture(
        &connection,
        &mut facts,
        base.clone(),
        discovery,
        None,
    )
    .expect("install an origin job for the accepted source candidate");
    let claim = facts.claim.id.clone();
    let run_git = |args: &[&str]| {
        let output = Command::new("git")
            .arg("-C")
            .arg(&runtime.repo_dir)
            .args(args)
            .output()
            .expect("git executable is available");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .expect("git output is UTF-8")
            .trim()
            .to_owned()
    };
    run_git(&["switch", "-c", "wp10-resync-source"]);
    fs::write(runtime.repo_dir.join("source.txt"), "source\n").expect("write source commit");
    run_git(&["add", "--", "source.txt"]);
    run_git(&["commit", "--quiet", "-m", "source candidate"]);
    let source_commit = CommitId::from(run_git(&["rev-parse", "HEAD"]));
    run_git(&["switch", &base_branch]);
    fs::write(runtime.repo_dir.join("target.txt"), "target\n").expect("write target commit");
    run_git(&["add", "--", "target.txt"]);
    run_git(&["commit", "--quiet", "-m", "advance target"]);
    let target_commit = CommitId::from(run_git(&["rev-parse", "HEAD"]));

    let source_identity = git
        .candidate_identity_of(&claim, &source_commit, &base)
        .expect("derive source candidate identity");
    let source_tree =
        GitHistoryPort::tree_of(&git, &source_commit).expect("source candidate tree exists");
    let next_seq: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .expect("read next facts sequence");
    let source = Candidate::new(
        claim.clone(),
        source_identity,
        facts.spec.version,
        Lineage {
            parent: None,
            origin: CandidateOrigin::JobOutput(source_job.r#ref.clone()),
        },
        Some(
            AcceptanceRecord::new(
                Some(source_job.r#ref.clone()),
                None,
                Seq(u64::try_from(next_seq + 1).expect("sequence is non-negative")),
                CandidateChecks {
                    commit_exists: true,
                    lineage_ok: true,
                    within_allowed_scope: true,
                    branch_rules_ok: true,
                    terminal_collected: true,
                },
            )
            .expect("valid accepted source candidate"),
        ),
    );
    thala_store::write::insert_candidate(&connection, &source)
        .expect("persist accepted source candidate");

    let target_tip = |commit: CommitId| TargetTip {
        repo: facts.claim.repo.clone(),
        branch: facts.claim.target_branch.clone(),
        commit,
    };
    let create_ref = GitOperation {
        id: OperationId::from("m2-adv08-source-ref"),
        claim: claim.clone(),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: Some(source_commit.clone()),
        expected_target: Some(target_tip(base.clone())),
        strategy: None,
        expected_result: Some(ExpectedResult::ResultTree(source_tree.clone())),
        ship_candidate: None,
        candidate: Some(source.id.clone()),
        child_candidate: None,
        requested_seq: Seq(u64::try_from(next_seq + 2).expect("sequence is non-negative")),
        result: None,
    };
    thala_store::write::insert_git_operation(&connection, &create_ref)
        .expect("persist source ref operation");
    let create_result = git
        .execute(&create_ref)
        .expect("execute source ref operation");
    thala_store::write::record_git_operation_result(&connection, &create_ref.id, &create_result)
        .expect("persist source ref receipt");
    thala_store::write::insert_candidate_ref(
        &connection,
        &CandidateRefRecord {
            claim: claim.clone(),
            candidate: source.id.clone(),
            ref_name: format!("refs/thala/candidates/{claim}/{}", source.id),
            created_by: create_ref.id.clone(),
            recycled_by: None,
            retain_until_unix: None,
        },
    )
    .expect("record canonical source ref in the store");

    let preview = git
        .resync_preview(&source_commit, &target_commit)
        .expect("Core preview returns resync result");
    assert_eq!(preview.2, base, "merge base must match candidate base");
    let child = Candidate::new(
        claim.clone(),
        CandidateIdentity::Git {
            tree: preview.0.clone(),
            base: target_commit.clone(),
            work_diff: preview.1.clone(),
        },
        source.spec_version,
        Lineage {
            parent: Some(source.id.clone()),
            origin: CandidateOrigin::Resync {
                from: source.id.clone(),
                new_base: target_commit.clone(),
            },
        },
        None,
    );
    let resync = GitOperation {
        id: OperationId::from("m2-adv08-resync-operation"),
        claim: claim.clone(),
        kind: GitOperationKind::Resync,
        expected_source: Some(source_commit),
        expected_target: Some(target_tip(target_commit.clone())),
        strategy: None,
        expected_result: Some(ExpectedResult::ResultTree(preview.0.clone())),
        ship_candidate: None,
        candidate: Some(source.id.clone()),
        child_candidate: Some(child.id.clone()),
        requested_seq: Seq(u64::try_from(next_seq + 3).expect("sequence is non-negative")),
        result: None,
    };
    assert_eq!(resync.child_candidate, Some(child.id.clone()));
    thala_store::write::insert_git_operation(&connection, &resync)
        .expect("persist Resync intent with child candidate identity");
    let result = git
        .execute(&resync)
        .expect("execute Resync adapter operation");
    thala_store::write::record_git_operation_result(&connection, &resync.id, &result)
        .expect("persist Resync receipt and child ref atomically");

    let facts = thala_store::facts::load_claim_facts(&connection, &claim)
        .expect("reload child candidate and canonical ref");
    let stored_child = facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == child.id)
        .expect("store writes child candidate in the receipt transaction");
    assert!(matches!(
        &stored_child.lineage.origin,
        CandidateOrigin::Resync { from, new_base }
            if from == &source.id && new_base == &target_commit
    ));
    assert!(facts.candidate_refs.iter().any(|record| {
        record.candidate == child.id
            && record.created_by == resync.id
            && record.ref_name == format!("refs/thala/candidates/{claim}/{}", child.id)
    }));
    let ref_name = format!("refs/thala/candidates/{claim}/{}", child.id);
    let child_commit = git
        .for_each_ref(&ref_name)
        .expect("read adapter-created child ref")
        .into_iter()
        .find_map(|(name, commit)| (name == ref_name).then_some(commit))
        .expect("adapter created child candidate ref");
    let gc = Command::new("git")
        .arg("-C")
        .arg(&runtime.repo_dir)
        .args(["gc", "--prune=now"])
        .status()
        .expect("run isolated git garbage collection");
    assert!(gc.success(), "git gc succeeds");
    assert_eq!(
        GitHistoryPort::tree_of(&git, &child_commit),
        Some(preview.0),
        "child result remains reachable after garbage collection"
    );
}

#[test]
fn s7_2_duplicate_dispatch_is_idempotent() {
    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let mut config = common::daemon_config(&runtime).expect("injected daemon config");
    let connection = common::launch::open_test_store(&runtime).expect("open fixture store");
    let head = thala_git::cli::GitCli::open(&runtime.repo_dir)
        .expect("open fixture repository")
        .head_commit(&runtime.repo_dir)
        .expect("read fixture HEAD")
        .expect("fixture repository has an initial commit");
    let mut facts = thala_testkit::builders::ClaimFactsBuilder::new("claim-wp10-f-l5").build();
    facts.authorization.same_uid_opt_in = true;
    facts.merge_queue.current_tip = head.clone();
    facts
        .gate_sources
        .values_mut()
        .for_each(|source| *source = head.clone());
    let target_snapshot = facts
        .snapshots
        .get(&SnapshotKind::GitTargetTip)
        .expect("fixture has a target tip snapshot");
    let SnapshotBody::GitTargetTip(mut target) = target_snapshot.body.clone() else {
        panic!("target tip snapshot has its declared body");
    };
    target.commit = head;
    facts.snapshots.insert(
        SnapshotKind::GitTargetTip,
        Snapshot::new(
            SnapshotKind::GitTargetTip,
            target_snapshot.observed_seq,
            SnapshotBody::GitTargetTip(target),
        )
        .expect("real target tip snapshot"),
    );
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .expect("fixture authorizes Codex")
        .model
        .clone();
    let observed_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is after Unix epoch")
        .as_secs();
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fake-codex".into()),
        available_models: vec![model.clone()],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix,
        login_failure_valid_until_unix: None,
    };
    facts.snapshots.insert(
        SnapshotKind::AgentCapability,
        Snapshot::new(
            SnapshotKind::AgentCapability,
            Seq(facts.observed_seq.0 + 1),
            SnapshotBody::AgentCapability {
                available: vec![thala_domain::authorization::AgentModel {
                    harness: "codex".into(),
                    model,
                }],
                discovered: vec![discovery],
            },
        )
        .expect("fixture capability snapshot"),
    );
    facts.budgets.push(
        Budget::new(
            BudgetId::from("budget-wp10-f-l5"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .expect("fixture claim budget"),
    );
    thala_testkit::builders::write_claim_facts_fixture(&connection, &facts)
        .expect("persist initial open claim without dispatched jobs");
    thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp10-f-l5",
        observed_unix,
    )
    .expect("record Core runtime instance");

    config.inherited_env.insert(
        "THALA_TEST_CRASH_AT".into(),
        "core_dispatch_after_commit".into(),
    );
    let mut crashing = common::core_loop::spawn_core(&runtime, &config, "ri-wp10-f-l5")
        .expect("spawn Core with dispatch commit crash point");
    crashing
        .wait_for_runtime_identity()
        .expect("Core publishes identity after locking");
    let status = crashing
        .wait()
        .expect("Core exits after committed dispatch");
    assert!(
        !status.success(),
        "dispatch crash point must terminate Core"
    );

    let (jobs_after_crash, reserves_after_crash): (i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM jobs WHERE claim_id = ?1),
                    (SELECT count(*) FROM budget_ledger WHERE kind = 'reserve')",
            [facts.claim.id.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read committed dispatch rows");
    assert_eq!(jobs_after_crash, 1, "first dispatch commits one Ready job");
    assert_eq!(
        reserves_after_crash, 1,
        "first dispatch commits one Reserve"
    );
    let (dispatched_job_id, dispatched_attempt, dispatched_reservation): (String, u32, String) =
        connection
            .query_row(
                "SELECT job_id, attempt, reservation_id FROM jobs WHERE claim_id = ?1",
                [facts.claim.id.as_ref()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("read the committed Ready attempt identity");

    config.inherited_env.remove("THALA_TEST_CRASH_AT");
    let mut replacement = common::core_loop::spawn_core(&runtime, &config, "ri-wp10-f-l5")
        .expect("spawn replacement Core");
    replacement
        .wait_for_runtime_identity()
        .expect("replacement Core publishes identity");
    let tick_path = Path::new(&config.paths.state_dir).join("core-tick.json");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !tick_path.is_file() {
        assert!(
            Instant::now() < deadline,
            "replacement Core did not finish a tick"
        );
        thread::sleep(Duration::from_millis(10));
    }
    replacement.request_stop().expect("stop replacement Core");
    assert!(replacement
        .wait()
        .expect("replacement Core shuts down")
        .success());

    let (same_attempt_rows, same_attempt_reserves): (i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM jobs WHERE job_id = ?1),
                    (SELECT count(*) FROM budget_ledger WHERE reservation_id = ?2 AND kind = 'reserve')",
            rusqlite::params![dispatched_job_id, dispatched_reservation],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read rows after recovered Core tick");
    assert_eq!(
        same_attempt_rows, 1,
        "recovery must keep the same Ready attempt"
    );
    assert_eq!(
        same_attempt_reserves, 1,
        "recovery must not duplicate Reserve"
    );
    let recovered_attempt: u32 = connection
        .query_row(
            "SELECT attempt FROM jobs WHERE job_id = ?1",
            [&dispatched_job_id],
            |row| row.get(0),
        )
        .expect("read recovered Ready attempt number");
    assert_eq!(recovered_attempt, dispatched_attempt);
}

#[test]
fn s7_2_pending_ready_job_not_redispatched() {
    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let (mut config, connection, claim) = core_loop_open_claim_fixture(&runtime, "claim-wp10-f-l6");
    config.tick_interval_ms = 10;
    thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp10-f-l6",
        1_800_000_000,
    )
    .expect("record Core runtime instance");

    let mut initial = common::core_loop::spawn_core(&runtime, &config, "ri-wp10-f-l6")
        .expect("spawn initial Core");
    initial
        .wait_for_runtime_identity()
        .expect("Core publishes runtime identity");
    let tick_path = Path::new(&config.paths.state_dir).join("core-tick.json");
    let mut observed_tick = Some(wait_for_core_tick_after(&tick_path, None));
    initial.request_stop().expect("stop initial Core");
    assert!(initial.wait().expect("initial Core shuts down").success());

    let (jobs_before_restart, reserves_before_restart): (i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM jobs WHERE claim_id = ?1),
                    (SELECT count(*) FROM budget_ledger WHERE kind = 'reserve' AND reservation_id IN (SELECT reservation_id FROM jobs WHERE claim_id = ?1))",
            [claim.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read first Core dispatch");
    assert!(
        jobs_before_restart > 0,
        "initial tick dispatches Ready jobs"
    );
    assert_eq!(jobs_before_restart, reserves_before_restart);

    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-wp10-f-l6")
        .expect("spawn replacement Core while daemon is stopped");
    core.wait_for_runtime_identity()
        .expect("replacement Core publishes runtime identity");
    for _ in 0..5 {
        observed_tick = Some(wait_for_core_tick_after(&tick_path, observed_tick));
    }
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shuts down").success());

    let (job_rows, current_rows, reserve_rows): (i64, i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM jobs WHERE claim_id = ?1),
                    (SELECT count(*) FROM jobs WHERE claim_id = ?1 AND is_current = 1),
                    (SELECT count(*) FROM budget_ledger WHERE kind = 'reserve' AND reservation_id IN (SELECT reservation_id FROM jobs WHERE claim_id = ?1))",
            [claim.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("read pending Ready and ledger rows");
    assert_eq!(
        job_rows, jobs_before_restart,
        "five Core ticks add no attempts"
    );
    assert_eq!(
        current_rows, jobs_before_restart,
        "all pending Ready rows remain current"
    );
    assert_eq!(
        reserve_rows, reserves_before_restart,
        "Core does not duplicate Reserve"
    );

    let view_json: String = connection
        .query_row(
            "SELECT view_json FROM derived_views WHERE claim_id = ?1",
            [claim.as_ref()],
            |row| row.get(0),
        )
        .expect("Core persisted the latest claim projection");
    let view: serde_json::Value = serde_json::from_str(&view_json).unwrap();
    assert!(view["rendered"]["actions"]
        .as_array()
        .is_some_and(|actions| actions.iter().any(|action| action
            .as_str()
            .is_some_and(|text| text.contains("啟動 job")))));
}

#[test]
fn s9_6_1_new_skill_visible_to_next_job_without_restart_core_half() {
    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let (mut config, connection, claim) =
        core_loop_open_claim_fixture(&runtime, "claim-wp10-s2-core");
    config.tick_interval_ms = 10;
    thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp10-s2-core",
        1_800_000_000,
    )
    .expect("record Core runtime instance");

    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-wp10-s2-core")
        .expect("spawn Core before the new skill is installed");
    core.wait_for_runtime_identity()
        .expect("Core publishes runtime identity");
    let tick_path = Path::new(&config.paths.state_dir).join("core-tick.json");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !tick_path.is_file() {
        assert!(
            Instant::now() < deadline,
            "Core did not complete its first tick"
        );
        thread::sleep(Duration::from_millis(1));
    }

    let initial_jobs =
        thala_store::facts::load_jobs(&connection, &claim).expect("load initial pending jobs");
    let initial_refs = initial_jobs
        .iter()
        .map(|job| job.r#ref.clone())
        .collect::<std::collections::BTreeSet<_>>();
    let initial_ready = initial_jobs
        .iter()
        .find(|job| job.current && job.state == thala_domain::job::JobState::Ready)
        .expect("Core created a pending Ready job");
    let initial_ref = initial_ready.r#ref.clone();
    let initial_digest = initial_ready.input.skill_list_digest;

    common::skills::create_skill(Path::new(&config.paths.skills_root), "wp10-new-skill")
        .expect("create a skill while Core remains running");
    let deadline = Instant::now() + Duration::from_secs(10);
    let (latest_jobs, latest_skills) = loop {
        let facts = thala_store::facts::load_claim_facts(&connection, &claim)
            .expect("load claim facts after skill scan");
        let skills = facts
            .snapshots
            .get(&SnapshotKind::SkillList)
            .and_then(|snapshot| match &snapshot.body {
                SnapshotBody::SkillList(list) => Some(list.clone()),
                _ => None,
            });
        let jobs = thala_store::facts::load_jobs(&connection, &claim)
            .expect("load Core jobs after skill scan");
        if skills.as_ref().is_some_and(|list| {
            list.entries
                .iter()
                .any(|entry| entry.name == "wp10-new-skill")
        }) && jobs.iter().any(|job| {
            job.current
                && job.state == thala_domain::job::JobState::Ready
                && !initial_refs.contains(&job.r#ref)
        }) {
            break (jobs, skills.expect("skill list matched above"));
        }
        assert!(
            Instant::now() < deadline,
            "Core did not rescan and rebind the next job"
        );
        thread::sleep(Duration::from_millis(1));
    };

    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shuts down").success());

    let original = latest_jobs
        .iter()
        .find(|job| job.r#ref == initial_ref)
        .expect("original dispatched job remains in history");
    assert_eq!(original.input.skill_list_digest, initial_digest);
    let next = latest_jobs
        .iter()
        .find(|job| {
            job.current
                && job.state == thala_domain::job::JobState::Ready
                && !initial_refs.contains(&job.r#ref)
        })
        .expect("Core formed a new Ready job after rescanning");
    assert_eq!(next.input.skill_list_digest, latest_skills.list_digest());
    assert!(latest_skills
        .entries
        .iter()
        .any(|entry| entry.name == "wp10-new-skill"));
}

#[test]
fn s7_2_pending_ready_projection_includes_current_job() {
    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let (mut config, connection, claim) =
        core_loop_open_claim_fixture(&runtime, "claim-wp10-f-l6-status");
    config.tick_interval_ms = 10;
    thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp10-f-l6-status",
        1_800_000_000,
    )
    .expect("record Core runtime instance");
    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-wp10-f-l6-status")
        .expect("spawn real Core");
    core.wait_for_runtime_identity()
        .expect("Core runtime identity");
    wait_for_core_tick_after(
        &Path::new(&config.paths.state_dir).join("core-tick.json"),
        None,
    );
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());

    let _monitor = common::wp10_core::RunningMonitor::start(&config.paths);
    let reply = common::wp10_core::request(
        &config.paths.monitor_endpoint,
        thala_domain::projection::MonitorQuery::Status {
            claim: Some(claim.clone()),
        },
    )
    .expect("request monitor status");
    let jobs = thala_store::facts::load_jobs(&connection, &claim).unwrap();
    let mut ready = jobs
        .iter()
        .filter(|job| job.current && job.state == thala_domain::job::JobState::Ready)
        .map(|job| job.r#ref.clone())
        .collect::<Vec<_>>();
    assert!(
        !ready.is_empty(),
        "Core leaves current Ready jobs for daemon launch"
    );
    ready.sort_by(|left, right| {
        left.job
            .cmp(&right.job)
            .then_with(|| left.attempt.cmp(&right.attempt))
    });
    match reply {
        thala_domain::projection::MonitorReply::Status(status) => {
            let view = status
                .claims
                .iter()
                .find(|item| item.claim == claim)
                .expect("status contains this claim");
            let mut projected = view.pending_launch.clone();
            projected.sort_by(|left, right| {
                left.job
                    .cmp(&right.job)
                    .then_with(|| left.attempt.cmp(&right.attempt))
            });
            assert_eq!(projected, ready);
        }
        other => panic!("Status reply expected, got {other:?}"),
    }
}

#[test]
fn s7_2_stage_with_unconfirmed_exit_is_not_redispatched() {
    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let (mut config, connection, claim) =
        core_loop_open_claim_fixture(&runtime, "claim-wp10-f-k-hold");
    config.tick_interval_ms = 10;
    thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp10-f-k-hold",
        1_800_000_000,
    )
    .expect("record Core runtime instance");
    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-wp10-f-k-hold")
        .expect("spawn Core to create current Ready job");
    core.wait_for_runtime_identity()
        .expect("Core runtime identity");
    let tick_path = Path::new(&config.paths.state_dir).join("core-tick.json");
    let mut last_tick = wait_for_core_tick_after(&tick_path, None);
    let ready = thala_store::facts::load_jobs(&connection, &claim)
        .expect("load dispatched job")
        .into_iter()
        .find(|job| {
            job.current
                && job.state == thala_domain::job::JobState::Ready
                && job.agent_model.harness == "codex"
        })
        .expect("first Core tick dispatches a Codex Ready job");
    assert!(thala_store::write::begin_launch(
        &connection,
        &ready.r#ref,
        thala_domain::job::JobIsolation::UidSeparated,
    )
    .expect("mark launch pending"));
    for _ in 0..5 {
        last_tick = wait_for_core_tick_after(&tick_path, Some(last_tick));
    }
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());

    let jobs = thala_store::facts::load_jobs(&connection, &claim).unwrap();
    let current = jobs
        .iter()
        .filter(|job| job.current && job.stage == ready.stage)
        .collect::<Vec<_>>();
    assert_eq!(current.len(), 1, "held stage keeps exactly one current job");
    assert_eq!(
        current[0].r#ref, ready.r#ref,
        "no replacement attempt is dispatched"
    );
}

/// WP10 re-runs the WP7 F-L16 pending-launch race with the real Core process. A binding change
/// lets Core supersede the old Ready row, but the daemon's launch-pending fact must keep the stage
/// occupied until the still-live wrapper is mechanically stopped.
#[cfg(unix)]
#[test]
fn linux_s11_7_real_core_spawned_before_launched_window_never_redispatches_stage() {
    use std::path::PathBuf;
    use thala_daemon::platform::ProcessTreePort;
    use thala_domain::authorization::AgentModel;
    use thala_domain::job::LaunchRecord;
    use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};

    struct RunningWrapperCleanup {
        launch: LaunchRecord,
        release: PathBuf,
        inherited_env: BTreeMap<String, String>,
    }
    impl Drop for RunningWrapperCleanup {
        fn drop(&mut self) {
            let _ = fs::write(&self.release, b"release");
            let process_tree =
                thala_daemon::platform::unix::process_tree_port(self.inherited_env.clone());
            let _ = process_tree.kill_by_nonce(&self.launch, 1);
        }
    }

    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let (mut config, connection, claim) =
        core_loop_open_claim_fixture(&runtime, "claim-wp10-f-l16-real-core");
    config.tick_interval_ms = 10;
    let release = runtime.root.path().join("release-f-l16-wrapper");
    let scenario_path = runtime
        .write_scenario(&serde_json::json!({
            "paid_call": false,
            "wait_for_release_file": release,
            "wait_timeout_ms": 60_000
        }))
        .expect("write fake harness release barrier");
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario_path).unwrap(),
    );

    let mut first_core =
        common::core_loop::spawn_core(&runtime, &config, "ri-wp10-f-l16-real-core")
            .expect("spawn Core to dispatch the initial Ready row");
    first_core
        .wait_for_runtime_identity()
        .expect("initial Core publishes identity");
    let tick_path = Path::new(&config.paths.state_dir).join("core-tick.json");
    let first_tick = wait_for_core_tick_after(&tick_path, None);
    let old_job = thala_store::facts::load_jobs(&connection, &claim)
        .expect("load initial Core dispatch")
        .into_iter()
        .find(|job| {
            job.current
                && job.state == thala_domain::job::JobState::Ready
                && job.agent_model.harness == "codex"
        })
        .expect("Core dispatches the Codex Ready row");
    first_core
        .request_stop()
        .expect("stop Core before changing the binding");
    assert!(first_core.wait().expect("initial Core shutdown").success());

    let facts = thala_store::facts::load_claim_facts(&connection, &claim)
        .expect("load the claim's current facts");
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
        .expect("fixture has Codex discovery");
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(&scenario_path).unwrap()).unwrap();
    scenario["wait_for_release_file"] = serde_json::json!(release);
    fs::write(&scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();
    let launch_status = common::launch_recovery::crash_launch_subprocess_with_real_wrapper(
        &runtime,
        &config,
        &discovery,
        thala_daemon::crash_point::CrashPoint::LaunchAfterSpawn,
    )
    .expect("launch helper reaches the post-spawn failpoint");
    assert!(
        !launch_status.success(),
        "launch helper must stop after spawning the wrapper"
    );

    let runtime_dir = Path::new(&config.paths.runtime_root).join(format!(
        "job-{}@{}",
        old_job.r#ref.job, old_job.r#ref.attempt
    ));
    let launch: LaunchRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("launch.json"))
            .expect("post-spawn launch record is durable");
    let cleanup = RunningWrapperCleanup {
        launch: launch.clone(),
        release: release.clone(),
        inherited_env: config.inherited_env.clone(),
    };
    let exec_count = Path::new(
        config
            .inherited_env
            .get("THALA_FAKE_EXEC_COUNT")
            .expect("fixture configures the fake harness execution counter"),
    );
    let process_tree =
        thala_daemon::platform::unix::process_tree_port(config.inherited_env.clone());
    let spawned_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if process_tree.nonce_process_exists(&launch.nonce, &launch) == Some(true)
            && exec_count.is_file()
        {
            break;
        }
        assert!(
            Instant::now() < spawned_deadline,
            "post-spawn wrapper did not remain alive"
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        fs::read_to_string(exec_count).unwrap().lines().count(),
        1,
        "the fake harness was spawned once"
    );

    let mut authorization = facts.authorization.clone();
    authorization.version += 1;
    let alternate = AgentModel {
        harness: "codex".into(),
        model: "gpt-6-wp10-f-l16-alternate".into(),
    };
    authorization.allowed_agent_models = vec![alternate.clone()];
    thala_store::write::insert_authorization_version(
        &connection,
        &claim,
        authorization.version,
        &authorization,
    )
    .expect("persist changed builder binding");
    let mut alternate_discovery = discovery;
    alternate_discovery.available_models = vec![alternate.model.clone()];
    alternate_discovery.observed_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time follows Unix epoch")
        .as_secs()
        .saturating_sub(60);
    thala_store::write::insert_snapshot(
        &connection,
        &Snapshot::new(
            SnapshotKind::AgentCapability,
            Seq(facts.observed_seq.0.saturating_add(100)),
            SnapshotBody::AgentCapability {
                available: vec![alternate.clone()],
                discovered: vec![alternate_discovery],
            },
        )
        .expect("alternate discovery snapshot"),
    )
    .expect("persist alternate discovery");

    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-wp10-f-l16-real-core")
        .expect("restart real Core against the changed binding");
    core.wait_for_runtime_identity()
        .expect("replacement Core publishes identity");
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut last_tick = first_tick;
    loop {
        last_tick = wait_for_core_tick_after(&tick_path, Some(last_tick));
        let jobs = thala_store::facts::load_jobs(&connection, &claim)
            .expect("load jobs after real Core tick");
        if jobs
            .iter()
            .any(|job| job.r#ref == old_job.r#ref && !job.current)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "real Core did not reconcile the changed binding"
        );
    }
    for _ in 0..3 {
        last_tick = wait_for_core_tick_after(&tick_path, Some(last_tick));
        let jobs = thala_store::facts::load_jobs(&connection, &claim)
            .expect("load history while the old wrapper is alive");
        assert_eq!(
            jobs.len(),
            1,
            "real Core must not dispatch a new attempt while launch is pending"
        );
        assert!(
            process_tree.nonce_process_exists(&launch.nonce, &launch) == Some(true),
            "the original wrapper remains alive during the occupied-stage window"
        );
        let facts = thala_store::facts::load_claim_facts_with_runtime(
            &connection,
            &claim,
            &launch.runtime_instance_id,
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system time follows Unix epoch")
                .as_secs(),
        )
        .expect("load launch-pending Core facts");
        assert_eq!(
            thala_domain::job::stage_dispatch_holds(&facts).get(&old_job.stage),
            Some(&thala_domain::job::DispatchHoldReason::ExitUnconfirmed(
                old_job.r#ref.clone()
            )),
            "the real Core preserves the occupied-stage hold"
        );
    }
    core.request_stop().expect("stop replacement Core");
    assert!(core.wait().expect("Core shutdown").success());
    drop(cleanup);
}

#[test]
fn s7_2_superseded_ready_job_releases_reservation() {
    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let (mut config, connection, claim) = core_loop_open_claim_fixture(&runtime, "claim-wp10-f-l7");
    config.tick_interval_ms = 10;
    thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp10-f-l7",
        1_800_000_000,
    )
    .expect("record Core runtime instance");
    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-wp10-f-l7")
        .expect("spawn Core to dispatch Ready jobs");
    core.wait_for_runtime_identity()
        .expect("Core runtime identity");
    let tick_path = Path::new(&config.paths.state_dir).join("core-tick.json");
    let mut last_tick = wait_for_core_tick_after(&tick_path, None);
    let old = thala_store::facts::load_jobs(&connection, &claim)
        .expect("load first dispatch")
        .into_iter()
        .find(|job| {
            job.current
                && job.state == thala_domain::job::JobState::Ready
                && job.agent_model.harness == "codex"
        })
        .expect("Core dispatches a Codex job");
    core.request_stop()
        .expect("stop Core before atomic fixture update");
    assert!(core.wait().expect("initial Core shutdown").success());

    let facts = thala_store::facts::load_claim_facts(&connection, &claim).unwrap();
    let mut authorization = facts.authorization.clone();
    authorization.version += 1;
    authorization.allowed_agent_models = vec![thala_domain::authorization::AgentModel {
        harness: "codex".into(),
        model: "gpt-6-wp10-alternate".into(),
    }];
    thala_store::write::insert_authorization_version(
        &connection,
        &claim,
        authorization.version,
        &authorization,
    )
    .expect("persist tightened model binding");
    let alternate = authorization.allowed_agent_models[0].clone();
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fake-codex".into()),
        available_models: vec![alternate.model.clone()],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix: 1_800_000_000,
        login_failure_valid_until_unix: None,
    };
    thala_store::write::insert_snapshot(
        &connection,
        &Snapshot::new(
            SnapshotKind::AgentCapability,
            Seq(facts.observed_seq.0 + 100),
            SnapshotBody::AgentCapability {
                available: vec![alternate.clone()],
                discovered: vec![discovery],
            },
        )
        .expect("alternate model discovery snapshot"),
    )
    .expect("persist alternate model discovery");

    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-wp10-f-l7")
        .expect("restart Core with changed authorization");
    core.wait_for_runtime_identity()
        .expect("replacement Core runtime identity");
    for _ in 0..4 {
        last_tick = wait_for_core_tick_after(&tick_path, Some(last_tick));
    }
    core.request_stop().expect("stop Core after binding change");
    assert!(core.wait().expect("Core shutdown").success());

    let jobs = thala_store::facts::load_jobs(&connection, &claim).unwrap();
    let old_after = jobs
        .iter()
        .find(|job| job.r#ref == old.r#ref)
        .expect("retain old job as history");
    assert!(
        !old_after.current,
        "changed authorization supersedes the old Ready row"
    );
    let replacement = jobs
        .iter()
        .find(|job| job.current && job.stage == old.stage)
        .expect("Core dispatches a replacement for the same stage");
    assert_eq!(replacement.r#ref.attempt, old.r#ref.attempt + 1);
    assert_eq!(replacement.agent_model, alternate);
    let ledger = thala_store::facts::load_ledger(&connection, &claim).unwrap();
    let old_kinds = ledger
        .iter()
        .filter(|entry| entry.reservation == old.reservation)
        .map(|entry| entry.kind)
        .collect::<Vec<_>>();
    assert!(old_kinds.ends_with(&[
        thala_domain::budget::LedgerKind::Bind,
        thala_domain::budget::LedgerKind::Settle,
        thala_domain::budget::LedgerKind::Release,
    ]));
    let replacement_kinds = ledger
        .iter()
        .filter(|entry| entry.reservation == replacement.reservation)
        .map(|entry| entry.kind)
        .collect::<Vec<_>>();
    assert_eq!(
        replacement_kinds,
        vec![
            thala_domain::budget::LedgerKind::Estimate,
            thala_domain::budget::LedgerKind::Reserve,
        ]
    );
}

#[test]
fn s12_reserve_not_duplicated_on_refused_launch() {
    use thala_domain::resource::SubscriptionAvailability;

    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let (mut config, connection, claim) = core_loop_open_claim_fixture(&runtime, "claim-wp10-f-l8");
    config.tick_interval_ms = 10;
    thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp10-f-l8",
        1_800_000_000,
    )
    .expect("record Core runtime instance");
    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-wp10-f-l8")
        .expect("spawn Core to create current Ready job");
    core.wait_for_runtime_identity()
        .expect("Core runtime identity");
    let tick_path = Path::new(&config.paths.state_dir).join("core-tick.json");
    let mut last_tick = wait_for_core_tick_after(&tick_path, None);
    let ready = thala_store::facts::load_jobs(&connection, &claim)
        .expect("load dispatched job")
        .into_iter()
        .find(|job| {
            job.current
                && job.state == thala_domain::job::JobState::Ready
                && job.agent_model.harness == "codex"
        })
        .expect("first Core tick dispatches a Codex Ready job");
    let quota_snapshot = |seq, exhausted| {
        let observed_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after Unix epoch")
            .as_secs();
        Snapshot::new(
            SnapshotKind::Quota,
            Seq(seq),
            SnapshotBody::Quota(SubscriptionAvailability {
                subscription: "codex".into(),
                agent_model: ready.agent_model.clone(),
                weekly_remaining_pct: Some(80),
                five_hour_exhausted: exhausted,
                rate_limited_retry_after_secs: None,
                credential_ok: true,
                cli_present: true,
                weekly_reset_unix: None,
                five_hour_reset_unix: None,
                observed_unix: Some(observed_unix),
                valid_until_unix: Some(observed_unix.saturating_add(3600)),
                weekly_observed_unix: None,
                five_hour_observed_unix: None,
            }),
        )
        .expect("quota snapshot identity")
    };
    let initial_facts = thala_store::facts::load_claim_facts(&connection, &claim).unwrap();
    thala_store::write::insert_snapshot(
        &connection,
        &quota_snapshot(initial_facts.observed_seq.0 + 100, true),
    )
    .expect("record exhausted five-hour quota");
    let facts = thala_store::facts::load_claim_facts(&connection, &claim).unwrap();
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
        .expect("fake Codex discovery snapshot");
    let process_tree = common::launch::TestProcessTree::new();
    let mut doctors = Vec::new();
    let mut wrappers = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-wp10-f-l8",
        Some(thala_domain::job::JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut doctors,
        &mut wrappers,
        &process_tree,
    )
    .expect("launch recheck conservatively refuses exhausted quota");
    let launch_refusals = thala_store::facts::load_launch_refusals(&connection, &claim)
        .expect("read quota refusal facts");
    assert!(
        launch_refusals
            .iter()
            .any(|(job, _)| job == &ready.r#ref),
        "selected job {:?} with model {:?} was not refused; jobs={:?}; refusals={launch_refusals:?}",
        ready.r#ref,
        ready.agent_model,
        thala_store::facts::load_jobs(&connection, &claim).unwrap()
    );

    for _ in 0..5 {
        last_tick = wait_for_core_tick_after(&tick_path, Some(last_tick));
    }
    core.request_stop()
        .expect("stop Core after ResourceRace ticks");
    assert!(core.wait().expect("Core shutdown").success());
    let jobs = thala_store::facts::load_jobs(&connection, &claim).unwrap();
    assert_eq!(
        jobs.iter()
            .filter(|job| job.current && job.stage == ready.stage)
            .map(|job| job.r#ref.clone())
            .collect::<Vec<_>>(),
        vec![ready.r#ref.clone()]
    );
    let reserve_count: i64 = connection
        .query_row(
            "SELECT count(*) FROM budget_ledger WHERE reservation_id = ?1 AND kind = 'reserve'",
            [ready.reservation.as_ref()],
            |row| row.get(0),
        )
        .expect("count the current reservation");
    assert_eq!(reserve_count, 1, "ResourceRace preserves one Reserve");

    let restored_facts = thala_store::facts::load_claim_facts(&connection, &claim).unwrap();
    thala_store::write::insert_snapshot(
        &connection,
        &quota_snapshot(restored_facts.observed_seq.0 + 100, false),
    )
    .expect("record recovered quota");
    let restored_facts = thala_store::facts::load_claim_facts(&connection, &claim).unwrap();
    let discovery = restored_facts
        .snapshots
        .get(&SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness == HarnessKind::Codex)
                .cloned(),
            _ => None,
        })
        .expect("fake Codex discovery remains present");
    let spawned_before_recovery = process_tree.spawn_count();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-wp10-f-l8",
        Some(thala_domain::job::JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut doctors,
        &mut wrappers,
        &process_tree,
    )
    .expect("recovered quota permits launch of the original Ready job");
    assert_eq!(process_tree.spawn_count(), spawned_before_recovery + 1);
    assert!(thala_store::facts::load_jobs(&connection, &claim)
        .unwrap()
        .iter()
        .any(|job| job.r#ref == ready.r#ref
            && matches!(job.state, thala_domain::job::JobState::Launched(_))));
}

fn wait_for_core_tick_after(path: &Path, previous: Option<SystemTime>) -> SystemTime {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(modified) = fs::metadata(path).and_then(|metadata| metadata.modified()) {
            if previous.map_or(true, |previous| modified > previous) {
                return modified;
            }
        }
        if Instant::now() >= deadline {
            // The tick file's own stats separate a stopped Core (tick_unix stale) from a slow tick
            // (large last_tick_ms) on platforms where this wait times out.
            let stats =
                fs::read_to_string(path).unwrap_or_else(|error| format!("<unreadable: {error}>"));
            panic!("Core did not publish its next tick; core-tick.json={stats}");
        }
        thread::sleep(Duration::from_millis(1));
    }
}

fn core_loop_open_claim_fixture(
    runtime: &common::TestRuntime,
    claim_id: &str,
) -> (
    thala_daemon::config::DaemonConfig,
    thala_store::connection::StoreConnectionReceipt,
    thala_domain::ids::ClaimId,
) {
    core_loop_open_claim_fixture_with(runtime, claim_id, |_| {})
}

/// [`core_loop_open_claim_fixture`] with `customize` applied to the claim facts before they are
/// persisted.
fn core_loop_open_claim_fixture_with(
    runtime: &common::TestRuntime,
    claim_id: &str,
    customize: impl FnOnce(&mut thala_domain::facts::ClaimFacts),
) -> (
    thala_daemon::config::DaemonConfig,
    thala_store::connection::StoreConnectionReceipt,
    thala_domain::ids::ClaimId,
) {
    let config = common::daemon_config(runtime).expect("injected daemon config");
    let connection = common::launch::open_test_store(runtime).expect("open fixture store");
    let git = thala_git::cli::GitCli::open(&runtime.repo_dir).expect("open fixture repository");
    let head = git
        .head_commit(&runtime.repo_dir)
        .expect("read fixture HEAD")
        .expect("fixture repository has an initial commit");
    let mut facts = thala_testkit::builders::ClaimFactsBuilder::new(claim_id).build();
    facts.authorization.same_uid_opt_in = true;
    facts.merge_queue.current_tip = head.clone();
    facts
        .gate_sources
        .values_mut()
        .for_each(|source| *source = head.clone());
    let target_snapshot = facts
        .snapshots
        .get(&SnapshotKind::GitTargetTip)
        .expect("fixture has a target tip snapshot");
    let SnapshotBody::GitTargetTip(mut target) = target_snapshot.body.clone() else {
        panic!("target tip snapshot has its declared body");
    };
    target.commit = head;
    facts.snapshots.insert(
        SnapshotKind::GitTargetTip,
        Snapshot::new(
            SnapshotKind::GitTargetTip,
            target_snapshot.observed_seq,
            SnapshotBody::GitTargetTip(target),
        )
        .expect("real target tip snapshot"),
    );
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .expect("fixture authorizes Codex")
        .model
        .clone();
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fake-codex".into()),
        available_models: vec![model],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        // Keep the fixture safely inside the freshness window despite a wall-clock step.
        observed_unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after Unix epoch")
            .as_secs()
            .saturating_sub(60),
        login_failure_valid_until_unix: None,
    };
    facts.snapshots.insert(
        SnapshotKind::AgentCapability,
        Snapshot::new(
            SnapshotKind::AgentCapability,
            Seq(facts.observed_seq.0 + 1),
            SnapshotBody::AgentCapability {
                available: vec![thala_domain::authorization::AgentModel {
                    harness: "codex".into(),
                    model: discovery.available_models[0].clone(),
                }],
                discovered: vec![discovery],
            },
        )
        .expect("fixture capability snapshot"),
    );
    facts.budgets.push(
        Budget::new(
            BudgetId::from("budget-wp10-f-l6"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .expect("fixture claim budget"),
    );
    customize(&mut facts);
    let claim = facts.claim.id.clone();
    thala_testkit::builders::write_claim_facts_fixture(&connection, &facts)
        .expect("persist initial open claim without dispatched jobs");
    (config, connection, claim)
}

#[test]
fn s7_2_capacity_global_one_two_ready_claims_launch_one_at_a_time() {
    for core_first in [true, false] {
        run_wp10_capacity_core_case(2, core_first);
    }
}

#[test]
fn s7_2_capacity_tightened_existing_ready_advance_one_by_one() {
    for core_first in [true, false] {
        run_wp10_capacity_core_case(3, core_first);
    }
}

fn run_wp10_capacity_core_case(job_count: usize, core_first: bool) {
    use std::process::Child;
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_domain::budget::{LedgerEntry, LedgerKind};
    use thala_domain::decision::{Decision, DecisionKind};
    use thala_domain::ids::{BudgetId, DecisionId, JobId, LedgerEntryId, ReservationId};
    use thala_domain::job::{Job, JobState};
    use thala_testkit::builders::ClaimFactsBuilder;

    assert!(matches!(job_count, 2 | 3));
    let runtime = common::TestRuntime::new().expect("isolated capacity runtime");
    let release_paths = (0..job_count)
        .map(|index| {
            runtime
                .root
                .path()
                .join(format!("release-capacity-{index}"))
        })
        .collect::<Vec<_>>();
    let scenario = runtime
        .write_scenario(&serde_json::json!({
            "paid_call": false,
            "wait_for_release_file": release_paths[0],
            "wait_timeout_ms": 30_000,
            "write_file": "capacity-output.txt",
            "write_content": "capacity fixture output\n",
            "git_actions": [
                ["add", "capacity-output.txt"],
                ["commit", "--quiet", "-m", "capacity fixture output"]
            ]
        }))
        .expect("write isolated fake harness scenario");
    let mut config = common::daemon_config(&runtime).expect("injected daemon config");
    config.tick_interval_ms = 10;
    // 容量由全域預留（授權收緊為 1）擋住第四張，而非 worktree 容量：收取後 worktree 仍為 live（刪除序列屬 WP12b），
    // 故 worktree 容量多留一格，使最後一次收取後第四張的 dispatch 只受預留總量約束（F-CAP3）。
    config.worktree_capacity = u32::try_from(job_count + 1).expect("small worktree capacity");
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime
            .fake_harness_env("codex", &scenario)
            .expect("fake Codex environment"),
    );
    let head = thala_git::cli::GitCli::open(&runtime.repo_dir)
        .expect("open fixture repository")
        .head_commit(&runtime.repo_dir)
        .expect("read fixture HEAD")
        .expect("fixture repository has an initial commit");
    let connection = common::launch::open_test_store(&runtime).expect("open fixture store");
    let facts = ClaimFactsBuilder::new("claim-wp10-capacity-1").build();
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .expect("fixture authorizes Codex")
        .model
        .clone();
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fake-codex".into()),
        available_models: vec![model],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        // 盤點時戳必須早於 launch 時的現在：新鮮度把晚於現在的時戳視為過期而靜默略過 job，而 WSL2 時鐘
        // 可能回跳，故退後一段餘裕（新鮮度窗口為 3600 秒）。
        observed_unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after Unix epoch")
            .as_secs()
            .saturating_sub(60),
        login_failure_valid_until_unix: None,
    };
    let mut jobs = Vec::<Job>::new();
    for ordinal in 1..=job_count {
        let mut claim_facts = if ordinal == 1 {
            facts.clone()
        } else {
            ClaimFactsBuilder::new(&format!("claim-wp10-capacity-{ordinal}")).build()
        };
        claim_facts.merge_queue.current_tip = head.clone();
        claim_facts
            .gate_sources
            .values_mut()
            .for_each(|source| *source = head.clone());
        let job = common::wp7::install_ready_builder_claim(
            &connection,
            &mut claim_facts,
            &format!("job-wp10-capacity-{ordinal}"),
            &format!("reservation-wp10-capacity-{ordinal}"),
            &format!("budget-wp10-capacity-{ordinal}"),
            head.clone(),
            discovery.clone(),
            u32::try_from(job_count).expect("small capacity"),
            None,
        )
        .expect("install preexisting Ready claim");
        let persisted = thala_store::facts::load_claim_facts(&connection, &job.claim)
            .expect("load claim for plan adoption");
        let plan = persisted.plan.expect("fixture plan");
        let adoption_id = DecisionId::from(format!("decision-wp10-capacity-adopt-{ordinal}"));
        thala_store::write::insert_decision(
            &connection,
            &Decision {
                id: adoption_id.clone(),
                claim: Some(job.claim.clone()),
                kind: DecisionKind::PlanAdopted {
                    plan: plan.id.clone(),
                    revision: plan.revision,
                    plan_review: None,
                },
                seq: Seq(persisted.observed_seq.0.saturating_add(100)),
            },
        )
        .expect("record the plan required by a real Core tick");
        thala_store::write::adopt_plan(&connection, &plan.id, plan.revision, &adoption_id, &|_| {
            true
        })
        .expect("adopt the fixture plan before Core ticks");
        let mut authorization = thala_store::facts::load_claim_facts(&connection, &job.claim)
            .expect("load Ready claim")
            .authorization;
        authorization.version += 1;
        authorization.max_concurrent_jobs_global = 1;
        thala_store::write::insert_authorization_version(
            &connection,
            &job.claim,
            authorization.version,
            &authorization,
        )
        .expect("tighten global capacity after Ready dispatch");
        jobs.push(job);
    }

    let git = thala_git::cli::GitCli::open(&runtime.repo_dir).expect("open fixture Git port");
    for job in &jobs {
        let facts = thala_store::facts::load_claim_facts(&connection, &job.claim)
            .expect("load pending capacity facts");
        let neutral = thala_domain::job::capacity_neutral_facts(&facts);
        let thala_domain::next_step::Derivation::Continue(binding_step) =
            thala_domain::next_step::derive_next_step(
                &neutral,
                &git,
                &thala_domain::ports::DeterministicFallback,
            )
        else {
            panic!("capacity-neutral pending claim remains open");
        };
        let binding = binding_step
            .actions()
            .iter()
            .find_map(|action| match action {
                thala_domain::next_step::NextAction::ReadyJob(ready)
                    if ready.stage == job.stage =>
                {
                    Some(ready)
                }
                _ => None,
            });
        assert!(
            binding.is_some_and(|ready| thala_domain::job::ready_binding_eq(job, ready)),
            "fixture Ready binding must match the capacity-neutral next step for {}: {:?}",
            job.claim,
            binding_step.actions()
        );
    }

    let fourth_dispatch = if job_count == 3 {
        let mut fourth_facts = ClaimFactsBuilder::new("claim-wp10-capacity-fourth").build();
        common::wp7::install_capacity_claim(
            &connection,
            &mut fourth_facts,
            head,
            discovery.clone(),
            1,
            "budget-wp10-capacity-fourth",
        )
        .expect("install fourth open claim");
        let stored = thala_store::facts::load_claim_facts(&connection, &fourth_facts.claim.id)
            .expect("load fourth claim facts");
        let budget = stored.budgets.first().expect("fourth claim budget");
        let mut fourth_job = jobs[0].clone();
        fourth_job.r#ref.job = JobId::from("job-wp10-capacity-fourth");
        fourth_job.claim = stored.claim.id.clone();
        fourth_job.reservation = ReservationId::from("reservation-wp10-capacity-fourth");
        Some(thala_store::write::DispatchRecord {
            job: fourth_job.clone(),
            estimate: LedgerEntry {
                id: LedgerEntryId::from("ledger-wp10-capacity-fourth-estimate"),
                budget: BudgetId::from("budget-wp10-capacity-fourth"),
                reservation: fourth_job.reservation.clone(),
                kind: LedgerKind::Estimate,
                amount: Units(1),
                job: None,
                settlement_key: None,
                seq: Seq(0),
            },
            reserve: LedgerEntry {
                id: LedgerEntryId::from("ledger-wp10-capacity-fourth-reserve"),
                budget: budget.id.clone(),
                reservation: fourth_job.reservation.clone(),
                kind: LedgerKind::Reserve,
                amount: Units(1),
                job: None,
                settlement_key: None,
                seq: Seq(0),
            },
        })
    } else {
        None
    };

    let runtime_instance_id = format!("ri-wp10-capacity-{job_count}-{core_first}");
    let observed_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock after Unix epoch")
        .as_secs();
    thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        &runtime_instance_id,
        observed_unix,
    )
    .expect("record Core runtime instance");
    let process_tree = common::launch::TestProcessTree::new();
    let mut wrappers = Vec::<Child>::new();
    let mut doctors = Vec::new();
    let discoveries = BTreeMap::from([(HarnessKind::Codex, discovery)]);
    let mut core = None;
    let tick_path = Path::new(&config.paths.state_dir).join("core-tick.json");
    let mut last_tick = None;
    if core_first {
        core = Some(
            common::core_loop::spawn_core(&runtime, &config, &runtime_instance_id)
                .expect("spawn real Core before launcher"),
        );
        core.as_mut()
            .expect("Core process")
            .wait_for_runtime_identity()
            .expect("Core runtime identity");
        for _ in 0..3 {
            last_tick = Some(wait_for_core_tick_after(&tick_path, last_tick));
            assert_wp10_capacity_rows_preserved(&connection, &jobs);
        }
    }

    let mut sequence_rows = jobs
        .iter()
        .map(|job| {
            let seq: i64 = connection
                .query_row(
                    "SELECT min(created_seq) FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                    rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                    |row| row.get(0),
                )
                .expect("read original dispatch sequence");
            (seq, job.clone())
        })
        .collect::<Vec<_>>();
    sequence_rows.sort_by_key(|(seq, _)| *seq);
    let dispatch_order = sequence_rows
        .into_iter()
        .map(|(_, job)| job)
        .collect::<Vec<_>>();

    for (index, expected_job) in dispatch_order.iter().enumerate() {
        let release_path = &release_paths[index];
        let mut scenario_value: serde_json::Value = serde_json::from_slice(
            &fs::read(
                config
                    .inherited_env
                    .get("THALA_FAKE_SCENARIO")
                    .expect("fake scenario path"),
            )
            .expect("read fake scenario"),
        )
        .expect("decode fake scenario");
        scenario_value["wait_for_release_file"] = serde_json::json!(release_path);
        fs::write(
            config
                .inherited_env
                .get("THALA_FAKE_SCENARIO")
                .expect("fake scenario path"),
            serde_json::to_vec(&scenario_value).expect("encode fake scenario"),
        )
        .expect("select this launch's release signal");

        thala_daemon::launch::launch_ready_jobs(
            &config,
            &connection,
            &runtime_instance_id,
            Some(JobIsolation::SameUidOptIn),
            &discoveries,
            &mut doctors,
            &mut wrappers,
            &process_tree,
        )
        .expect("daemon launcher advances the next available slot");
        assert_eq!(process_tree.spawn_count(), index + 1);
        wait_for_fake_harness_count(&config, index + 1);
        if index == 0 && !core_first {
            core = Some(
                common::core_loop::spawn_core(&runtime, &config, &runtime_instance_id)
                    .expect("daemon launcher runs before first Core tick"),
            );
            core.as_mut()
                .expect("Core process")
                .wait_for_runtime_identity()
                .expect("Core runtime identity");
        }
        if !core_first && index == 0 {
            for _ in 0..3 {
                last_tick = Some(wait_for_core_tick_after(&tick_path, last_tick));
                assert_wp10_capacity_rows_preserved(&connection, &jobs);
            }
        }

        let active = jobs
            .iter()
            .filter(|job| {
                let stored = thala_store::facts::load_jobs(&connection, &job.claim)
                    .expect("load capacity job");
                stored.iter().any(|stored| {
                    stored.r#ref == job.r#ref
                        && stored.current
                        && matches!(stored.state, JobState::Launched(_))
                        && !is_terminal_collected(&connection, &stored.r#ref)
                })
            })
            .map(|job| job.r#ref.clone())
            .collect::<Vec<_>>();
        assert_eq!(active, vec![expected_job.r#ref.clone()]);
        assert_wp10_capacity_rows_preserved(&connection, &jobs);

        if let Some(dispatch) = fourth_dispatch.as_ref() {
            assert_eq!(
                thala_store::write::dispatch_job(
                    &connection,
                    dispatch,
                    config.worktree_capacity,
                    observed_unix,
                )
                .expect("fourth dispatch observes reserved slots"),
                thala_store::write::DispatchOutcome::CapacityFull,
                "fourth claim stays blocked until the three original Ready jobs are collected"
            );
        }
        // 最後一列 launch 後已無待 launch 的 Ready job；投影斷言只在仍有未執行的 Ready 列時成立。
        if index + 1 < jobs.len() {
            assert_wp10_capacity_projection(&config, &connection, &jobs);
        }

        fs::write(release_path, b"continue").expect("release fake harness");
        wait_for_job_collection(&connection, &expected_job.r#ref);
        last_tick = Some(wait_for_core_tick_after(&tick_path, last_tick));
        for wrapper in wrappers.drain(..) {
            assert!(
                common::wait_for_child(wrapper, Duration::from_secs(10))
                    .expect("fake wrapper exits")
                    .success(),
                "fake harness should finish successfully"
            );
        }
        assert_wp10_capacity_rows_preserved(&connection, &jobs);

        if let Some(dispatch) = fourth_dispatch.as_ref() {
            let expected = if index + 1 == jobs.len() {
                thala_store::write::DispatchOutcome::Dispatched
            } else {
                thala_store::write::DispatchOutcome::CapacityFull
            };
            assert_eq!(
                thala_store::write::dispatch_job(
                    &connection,
                    dispatch,
                    config.worktree_capacity,
                    observed_unix,
                )
                .expect("retry fourth dispatch after collection"),
                expected
            );
        }
    }

    assert!(
        doctors.iter().all(|entry| {
            !matches!(
                entry.kind,
                thala_domain::projection::DoctorKind::JobUndetermined
                    | thala_domain::projection::DoctorKind::WorktreeAddFailed
            )
        }),
        "{doctors:?}"
    );
    let core = core.as_mut().expect("real Core ran in each ordering");
    core.request_stop().expect("stop real Core");
    assert!(core.wait().expect("Core shutdown").success());
}

fn assert_wp10_capacity_rows_preserved(
    connection: &thala_store::connection::Connection,
    jobs: &[thala_domain::job::Job],
) {
    for original in jobs {
        let stored = thala_store::facts::load_jobs(connection, &original.claim)
            .expect("load original capacity job");
        assert_eq!(
            stored.len(),
            1,
            "original job row was superseded: {original:?}"
        );
        assert_eq!(stored[0].r#ref, original.r#ref);
        assert!(
            stored[0].current,
            "original Ready job must remain current for {}: stored={stored:?}, view={:?}, plan_stages={:?}",
            original.claim,
            thala_store::facts::load_derived_view(connection, &original.claim)
                .expect("load Core derived view")
                .map(|view| view.rendered.actions),
            thala_store::facts::load_claim_facts(connection, &original.claim)
                .expect("load current capacity facts")
                .plan
                .map(|plan| plan.stages.iter().map(|stage| stage.id.clone()).collect::<Vec<_>>())
        );
        let reserve_count: i64 = connection
            .query_row(
                "SELECT count(*) FROM budget_ledger WHERE reservation_id = ?1 AND kind = 'reserve'",
                [original.reservation.as_ref()],
                |row| row.get(0),
            )
            .expect("count original Reserve");
        assert_eq!(reserve_count, 1, "one Reserve remains for {original:?}");
    }
}

fn assert_wp10_capacity_projection(
    config: &thala_daemon::config::DaemonConfig,
    connection: &thala_store::connection::Connection,
    jobs: &[thala_domain::job::Job],
) {
    let pending = jobs
        .iter()
        .find(|job| {
            thala_store::facts::load_jobs(connection, &job.claim)
                .expect("load pending claim jobs")
                .iter()
                .any(|stored| {
                    stored.r#ref == job.r#ref
                        && stored.current
                        && matches!(stored.state, thala_domain::job::JobState::Ready)
                })
        })
        .expect("a non-running Ready job remains");
    let _monitor = common::wp10_core::RunningMonitor::start(&config.paths);
    let reply = common::wp10_core::request(
        &config.paths.monitor_endpoint,
        thala_domain::projection::MonitorQuery::Status {
            claim: Some(pending.claim.clone()),
        },
    )
    .expect("read pending Ready monitor projection");
    match reply {
        thala_domain::projection::MonitorReply::Status(status) => {
            let claim = status
                .claims
                .iter()
                .find(|claim| claim.claim == pending.claim)
                .expect("status contains pending claim");
            assert_eq!(claim.pending_launch, vec![pending.r#ref.clone()]);
            assert!(
                claim
                    .rendered
                    .actions
                    .iter()
                    .any(|action| action == "等待 agent 容量"),
                "claim should display capacity waiting: {:?}",
                claim.rendered.actions
            );
        }
        other => panic!("Status reply expected, got {other:?}"),
    }
}

fn wait_for_fake_harness_count(config: &thala_daemon::config::DaemonConfig, expected: usize) {
    let path = Path::new(
        config
            .inherited_env
            .get("THALA_FAKE_EXEC_COUNT")
            .expect("fake harness launch counter path"),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let actual = fs::read_to_string(path)
            .ok()
            .and_then(|value| value.trim().parse::<usize>().ok())
            .unwrap_or_default();
        if actual >= expected {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "fake harness launch did not start"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

fn is_terminal_collected(
    connection: &thala_store::connection::Connection,
    job: &thala_domain::job::JobRef,
) -> bool {
    connection
        .query_row(
            "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.job.as_ref(), job.attempt],
            |row| row.get(0),
        )
        .expect("read terminal collection state")
}

fn wait_for_job_collection(
    connection: &thala_store::connection::Connection,
    job: &thala_domain::job::JobRef,
) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !is_terminal_collected(connection, job) {
        assert!(Instant::now() < deadline, "Core did not collect {job:?}");
        thread::sleep(Duration::from_millis(5));
    }
}

/// Runs one real Core generation until it completes a tick, optionally lets it run longer, stops it,
/// and returns its stderr.
#[cfg(unix)]
fn run_one_real_core_tick(
    runtime: &common::TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
    connection: &thala_store::connection::Connection,
    instance: &str,
    extra_run: Duration,
) -> String {
    let runtime_instance = thala_store::write::record_runtime_instance(
        connection,
        RuntimeInstanceSource::Injected,
        instance,
        1_800_000_000,
    )
    .expect("record runtime instance");
    let mut core =
        common::core_loop::spawn_core(runtime, config, &runtime_instance.runtime_instance_id)
            .expect("spawn real Core");
    core.wait_for_runtime_identity()
        .expect("Core publishes identity");
    core.wait_for_first_tick().expect("Core completes a tick");
    thread::sleep(extra_run);
    core.request_stop().expect("request Core stop");
    assert!(core.wait().expect("Core shutdown").success());
    core.stderr_diagnostics()
}

#[cfg(unix)]
#[test]
fn s17c_10_core_tick_reconciles_stale_down_gate_without_ready_jobs() {
    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let mut config = common::daemon_config(&runtime).expect("injected daemon config");
    config.tick_interval_ms = 1_000;
    let connection = common::launch::open_test_store(&runtime).expect("open empty fixture store");
    let previous = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "stale-down-gate-epoch",
        1_800_000_000,
    )
    .expect("record previous runtime identity");
    let current = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "current-down-gate-epoch",
        1_800_000_001,
    )
    .expect("record current runtime identity");
    assert_ne!(previous.runtime_instance_id, current.runtime_instance_id);

    let mut core = common::core_loop::spawn_core(&runtime, &config, &current.runtime_instance_id)
        .expect("spawn real Core");
    core.wait_for_runtime_identity()
        .expect("Core publishes runtime identity");
    core.wait_for_first_tick()
        .expect("Core completes first tick");
    let tick_path = Path::new(&config.paths.state_dir).join("core-tick.json");
    let first_tick = fs::metadata(&tick_path)
        .and_then(|metadata| metadata.modified())
        .expect("first Core tick timestamp");

    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM jobs WHERE state = 'ready'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        0,
        "fixture has no ReadyJob"
    );
    thala_store::write::set_dispatch_gate(
        &connection,
        DispatchGateReason::Drain,
        "down",
        &format!(
            "reason=down;runtime_instance_id={}",
            previous.runtime_instance_id
        ),
        true,
    )
    .expect("reopen stale down gate after startup reconciliation");
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM dispatch_gates
                 WHERE reason = 'drain' AND origin = 'down' AND closed_seq IS NULL",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        1,
        "the stale down gate is reopened before the next tick"
    );

    wait_for_core_tick_after(&tick_path, Some(first_tick));
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM dispatch_gates
                 WHERE reason = 'drain' AND origin = 'down' AND closed_seq IS NULL",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        0,
        "the next tick closes the stale down gate even without ReadyJob"
    );

    core.request_stop().expect("request Core stop");
    assert!(core.wait().expect("Core shutdown").success());
}

#[cfg(unix)]
fn head_of_fixture_repository(runtime: &common::TestRuntime) -> thala_domain::ids::CommitId {
    thala_git::cli::GitCli::open(&runtime.repo_dir)
        .expect("open fixture repository")
        .head_commit(&runtime.repo_dir)
        .expect("read fixture HEAD")
        .expect("fixture repository has a commit")
}

/// Rows of the snapshot table with the target-tip kind, whatever their branch.
#[cfg(unix)]
fn git_target_tip_rows(connection: &thala_store::connection::Connection) -> i64 {
    connection
        .query_row(
            "SELECT count(*) FROM snapshots WHERE kind = 'git_target_tip'",
            [],
            |row| row.get(0),
        )
        .expect("count target-tip snapshot rows")
}

/// The commit of the claim's target-tip snapshot, as the claim facts see it.
#[cfg(unix)]
fn claim_target_tip_snapshot_commit(
    connection: &thala_store::connection::Connection,
    claim: &thala_domain::ids::ClaimId,
) -> thala_domain::ids::CommitId {
    let facts = thala_store::facts::load_claim_facts(connection, claim)
        .expect("claim facts load with a target-tip snapshot");
    let SnapshotBody::GitTargetTip(target) = &facts
        .snapshots
        .get(&SnapshotKind::GitTargetTip)
        .expect("target-tip snapshot is present")
        .body
    else {
        panic!("target-tip snapshot has the target-tip body");
    };
    target.commit.clone()
}

#[cfg(unix)]
#[test]
fn s7_1_core_seeds_missing_target_tip_snapshot_and_claim_progresses() {
    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let (config, connection, claim) =
        core_loop_open_claim_fixture_with(&runtime, "claim-s7-1-seed-tip", |facts| {
            facts.snapshots.remove(&SnapshotKind::GitTargetTip);
        });
    assert_eq!(
        git_target_tip_rows(&connection),
        0,
        "the fixture starts without a row"
    );
    let head = head_of_fixture_repository(&runtime);

    let stderr = run_one_real_core_tick(
        &runtime,
        &config,
        &connection,
        "ri-s7-1-seed-tip",
        Duration::ZERO,
    );

    assert_eq!(claim_target_tip_snapshot_commit(&connection, &claim), head);
    assert_eq!(git_target_tip_rows(&connection), 1);
    assert!(
        !stderr.contains("缺少目標分支 snapshot") && !stderr.contains("狀態資料無法載入"),
        "claim facts load on the tick: {stderr}"
    );
    let ready = thala_store::facts::load_jobs(&connection, &claim)
        .expect("load claim jobs")
        .into_iter()
        .filter(|job| job.current && matches!(job.state, thala_domain::job::JobState::Ready))
        .count();
    assert!(
        ready >= 1,
        "the claim progresses to a Ready job after the seed; stderr: {stderr}"
    );
}

#[cfg(unix)]
#[test]
fn s7_1_core_missing_target_branch_is_diagnosed_once_and_writes_nothing() {
    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let (config, connection, claim) =
        core_loop_open_claim_fixture_with(&runtime, "claim-s7-1-missing-branch", |facts| {
            facts.snapshots.remove(&SnapshotKind::GitTargetTip);
            facts.claim.target_branch = thala_domain::ids::BranchName::from("absent-branch");
        });

    // The extra run lets several ticks happen, so the throttle is observable.
    let stderr = run_one_real_core_tick(
        &runtime,
        &config,
        &connection,
        "ri-s7-1-missing",
        Duration::from_millis(600),
    );

    assert_eq!(
        git_target_tip_rows(&connection),
        0,
        "no snapshot is fabricated"
    );
    assert!(
        stderr.matches("狀態資料無法載入").count() >= 2,
        "several ticks ran and the claim stayed blocked: {stderr}"
    );
    assert_eq!(
        stderr.matches("無法讀取目標分支 tip").count(),
        1,
        "the unreadable-tip diagnostic prints once per state change: {stderr}"
    );
    assert!(
        stderr.contains("absent-branch"),
        "the diagnostic names the branch: {stderr}"
    );
    assert!(
        thala_store::facts::load_open_claims(&connection)
            .expect("open claims")
            .iter()
            .any(|candidate| candidate.id == claim),
        "the claim stays open"
    );
}

#[cfg(unix)]
#[test]
fn s7_1_target_tip_snapshot_follows_live_tip_after_branch_advances() {
    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let (config, connection, claim) =
        core_loop_open_claim_fixture_with(&runtime, "claim-s7-1-follow-tip", |_| {});
    assert_eq!(git_target_tip_rows(&connection), 1);
    let old_head = head_of_fixture_repository(&runtime);
    runtime
        .git_fixture(&["commit", "--quiet", "--allow-empty", "-m", "advance main"])
        .expect("advance the target branch past the snapshot");
    let new_head = head_of_fixture_repository(&runtime);
    assert_ne!(old_head, new_head);

    run_one_real_core_tick(
        &runtime,
        &config,
        &connection,
        "ri-s7-1-follow",
        Duration::ZERO,
    );

    assert_eq!(
        claim_target_tip_snapshot_commit(&connection, &claim),
        new_head
    );
    assert_eq!(
        git_target_tip_rows(&connection),
        2,
        "exactly one new row for the new tip"
    );
    let facts = thala_store::facts::load_claim_facts(&connection, &claim).expect("claim facts");
    assert_eq!(
        facts.merge_queue.current_tip, new_head,
        "facts (and checkout_for_job's non-candidate path) read the advanced tip"
    );
}

#[cfg(unix)]
#[test]
fn s7_1_target_tip_rows_stay_put_while_tip_is_unchanged() {
    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let (config, connection, claim) =
        core_loop_open_claim_fixture_with(&runtime, "claim-s7-1-unchanged", |_| {});
    let head = head_of_fixture_repository(&runtime);

    run_one_real_core_tick(
        &runtime,
        &config,
        &connection,
        "ri-s7-1-unchanged-a",
        Duration::ZERO,
    );
    run_one_real_core_tick(
        &runtime,
        &config,
        &connection,
        "ri-s7-1-unchanged-b",
        Duration::ZERO,
    );

    assert_eq!(
        git_target_tip_rows(&connection),
        1,
        "equal tips write nothing"
    );
    assert_eq!(claim_target_tip_snapshot_commit(&connection, &claim), head);
}

#[cfg(unix)]
#[test]
fn s7_1_target_tip_rows_do_not_flip_between_claims_on_different_branches() {
    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let (config, connection, main_claim) =
        core_loop_open_claim_fixture_with(&runtime, "claim-s7-1-main", |_| {});
    assert_eq!(git_target_tip_rows(&connection), 1);
    // A second claim on another branch has already recorded its row. The two claims cannot share
    // one store through the fixture writer (fixed snapshot ids), so only its row is seeded here.
    let repo = thala_store::facts::load_claim_facts(&connection, &main_claim)
        .expect("main claim facts")
        .claim
        .repo;
    let head = head_of_fixture_repository(&runtime);
    thala_store::write::insert_snapshot_if_changed(
        &connection,
        SnapshotKind::GitTargetTip,
        SnapshotBody::GitTargetTip(thala_domain::ship_candidate::TargetTip {
            repo,
            branch: thala_domain::ids::BranchName::from("other"),
            commit: head.clone(),
        }),
        1_800_000_000,
    )
    .expect("seed the other branch's row");
    assert_eq!(git_target_tip_rows(&connection), 2);

    run_one_real_core_tick(
        &runtime,
        &config,
        &connection,
        "ri-s7-1-two-a",
        Duration::ZERO,
    );
    run_one_real_core_tick(
        &runtime,
        &config,
        &connection,
        "ri-s7-1-two-b",
        Duration::ZERO,
    );

    assert_eq!(
        git_target_tip_rows(&connection),
        2,
        "each (repo, branch) keeps one row; the kind-wide latest row (other's) must not decide"
    );
    assert_eq!(
        claim_target_tip_snapshot_commit(&connection, &main_claim),
        head
    );
}

#[cfg(unix)]
#[test]
fn s9_6_periodic_scan_new_skill_visible_to_next_job() {
    use rusqlite::OptionalExtension;
    use std::os::unix::fs::symlink;
    let runtime = common::TestRuntime::new().unwrap();
    let (mut config, connection, claim) =
        core_loop_open_claim_fixture(&runtime, "wp5-periodic-skill");
    config.skill_scan_interval_secs = 1;
    config.tick_interval_ms = 10;
    let root = Path::new(&config.paths.skills_root);
    common::skills::create_skill(&root.join("gen-1"), "initial-skill").unwrap();
    fs::write(root.join("gen-1/.complete"), b"empty").unwrap();
    symlink("gen-1", root.join("current")).unwrap();
    thala_daemon::gates::set_gate(&connection, "Drain", true).unwrap();
    thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp5-skill",
        1_800_000_000,
    )
    .unwrap();
    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-wp5-skill").unwrap();
    core.wait_for_runtime_identity().unwrap();
    let list = || {
        let id: Option<String> = connection.query_row("SELECT snapshot_id FROM snapshots WHERE kind='skill_list' ORDER BY observed_seq DESC LIMIT 1", [], |row| row.get(0)).optional().unwrap();
        id.and_then(|id| {
            match thala_store::facts::load_snapshot(
                &connection,
                &thala_domain::ids::SnapshotId::from(id),
            )
            .unwrap()
            .body
            {
                SnapshotBody::SkillList(list) => Some(list),
                _ => None,
            }
        })
    };
    assert!(common::poll_until(Duration::from_secs(10), || list()
        .is_some_and(|list| list
            .source
            .is_some_and(|source| source.generation == "gen-1"))));
    assert!(thala_store::facts::load_jobs(&connection, &claim)
        .unwrap()
        .is_empty());
    common::skills::create_skill(&root.join("gen-2"), "periodic-new").unwrap();
    fs::write(root.join("gen-2/.complete"), b"second").unwrap();
    symlink("gen-2", root.join("current.next")).unwrap();
    let started = Instant::now();
    fs::rename(root.join("current.next"), root.join("current")).unwrap();
    assert!(common::poll_until(Duration::from_secs(5), || list()
        .is_some_and(|list| list
            .entries
            .iter()
            .any(|entry| entry.name == "periodic-new"))));
    assert!(started.elapsed() < Duration::from_secs(config.skill_scan_interval_secs + 4));
    let list = list().unwrap();
    assert!(
        thala_store::facts::load_jobs(&connection, &claim)
            .unwrap()
            .is_empty(),
        "scan depended on a Ready action"
    );
    thala_daemon::gates::set_gate(&connection, "Drain", false).unwrap();
    assert!(common::poll_until(Duration::from_secs(10), || {
        thala_store::facts::load_jobs(&connection, &claim)
            .unwrap()
            .iter()
            .any(|job| job.current && job.input.skill_list_digest == list.list_digest())
    }));
    core.request_stop().unwrap();
    assert!(core.wait().unwrap().success());
}

/// Adopts the fixture plan already written for `claim`, as [`install_adopted_builder_claim`] does.
#[cfg(unix)]
fn m5_exit_adopt_fixture_plan(
    connection: &thala_store::connection::Connection,
    plan: &thala_domain::plan::Plan,
) {
    let next_seq: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .expect("read next facts sequence");
    let adoption = thala_domain::decision::Decision {
        id: thala_domain::ids::DecisionId::from(format!("{}-plan-adoption", plan.claim)),
        claim: Some(plan.claim.clone()),
        kind: thala_domain::decision::DecisionKind::PlanAdopted {
            plan: plan.id.clone(),
            revision: plan.revision,
            plan_review: None,
        },
        seq: Seq(u64::try_from(next_seq).expect("facts sequence is non-negative")),
    };
    thala_store::write::insert_decision(connection, &adoption)
        .expect("persist plan adoption decision");
    thala_store::write::adopt_plan(connection, &plan.id, plan.revision, &adoption.id, &|_| true)
        .expect("adopt the fixture plan for Core dispatch");
}

/// M5 出關整合修正包 P1（owner R61，issue #38），真 Core：candidate 的 unit gate evidence 是 Fail，Core 先派
/// builder 修復；builder 判斷不需修改（沒有新 commit）→ harvest 記 CandidateNotRetained（計一次 build 重試）→
/// Core 改派 unit gate 在同一個 candidate 上重跑，不再第三次派 builder。
#[cfg(unix)]
#[test]
fn m5_exit_b01_real_core_reruns_unit_gate_after_unchanged_builder() {
    use std::collections::BTreeSet;
    use std::process::Command;
    use thala_domain::candidate::CandidateRefRecord;
    use thala_domain::evidence::{EvidenceProducer, EvidenceVerdict, Finding, FindingDisposition};
    use thala_domain::git_operation::{
        ExpectedResult, GitOperation, GitOperationKind, GitOperationResult,
    };
    use thala_domain::ids::{ClaimId, CommitId, OperationId, StageId, TreeId};
    use thala_domain::job::{Job, JobState};
    use thala_git::cli::GitCli;

    const CLAIM: &str = "claim-exit-b01-unit";
    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let git = GitCli::open(&runtime.repo_dir).unwrap();
    let head = git
        .head_commit(&runtime.repo_dir)
        .unwrap()
        .expect("fixture repository has an initial commit");

    // The earlier builder's commit on top of the target tip, held by its live candidate ref.
    let run_git = |args: &[&str], index: &Path, stdin: Option<&str>| -> String {
        use std::io::Write;
        let mut command = Command::new("git");
        command
            .arg("-C")
            .arg(&runtime.repo_dir)
            .args(args)
            .env("GIT_INDEX_FILE", index)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped());
        let mut child = command.spawn().expect("spawn git");
        if let Some(text) = stdin {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(text.as_bytes())
                .unwrap();
        }
        let output = child.wait_with_output().expect("git output");
        assert!(output.status.success(), "git {args:?} failed");
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    };
    let index_path = runtime.root.path().join("b01-scratch-index");
    run_git(&["read-tree", head.as_ref()], &index_path, None);
    let blob = run_git(
        &["hash-object", "-w", "--stdin"],
        &index_path,
        Some("earlier builder output\n"),
    );
    run_git(
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("100644,{blob},b01-candidate.txt"),
        ],
        &index_path,
        None,
    );
    let tree = run_git(&["write-tree"], &index_path, None);
    let commit = run_git(
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit-tree",
            &tree,
            "-p",
            head.as_ref(),
            "-m",
            "earlier builder output",
        ],
        &index_path,
        None,
    );
    let commit = CommitId::from(commit);
    let identity = git
        .candidate_identity_of(&ClaimId::from(CLAIM), &commit, &head)
        .unwrap();
    let seeded = thala_testkit::builders::ClaimFactsBuilder::new(CLAIM)
        .accepted_candidate_identity(identity)
        .build();
    let candidate = seeded.candidates[0].id.clone();
    let ref_name = format!("refs/thala/candidates/{CLAIM}/{candidate}");
    assert!(git.update_ref_cas(&ref_name, &commit, None).unwrap());
    let create_ref = GitOperation {
        id: OperationId::from("op-exit-b01-create-candidate-ref"),
        claim: ClaimId::from(CLAIM),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: Some(commit.clone()),
        expected_target: None,
        strategy: None,
        expected_result: Some(ExpectedResult::ResultTree(TreeId::from(tree.as_str()))),
        ship_candidate: None,
        candidate: Some(candidate.clone()),
        child_candidate: None,
        requested_seq: Seq(seeded.observed_seq.0 + 20),
        result: Some(GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: None,
            archive: None,
            completed_seq: Seq(seeded.observed_seq.0 + 21),
        }),
    };

    let mut plan = None;
    let (mut config, connection, claim) =
        core_loop_open_claim_fixture_with(&runtime, CLAIM, |facts| {
            facts.authorization.max_concurrent_jobs_global = 8;
            facts.authorization.max_concurrent_jobs_per_subscription = 8;
            facts.candidates = seeded.candidates.clone();
            facts.jobs = seeded.jobs.clone();
            facts.evidence = seeded.evidence.clone();
            facts.candidate_touched_paths.insert(
                candidate.clone(),
                BTreeSet::from(["b01-candidate.txt".to_owned()]),
            );
            facts.git_operations.push(create_ref.clone());
            facts.candidate_refs.push(CandidateRefRecord {
                claim: ClaimId::from(CLAIM),
                candidate: candidate.clone(),
                ref_name: ref_name.clone(),
                created_by: create_ref.id.clone(),
                recycled_by: None,
                retain_until_unix: None,
            });
            let unit = facts
                .evidence
                .iter_mut()
                .find(|evidence| matches!(evidence.producer, EvidenceProducer::Gate { .. }))
                .expect("seeded candidate has unit gate evidence");
            unit.verdict = EvidenceVerdict::Fail {
                findings: vec![Finding {
                    id: "test s12a_ref_names_disjoint_across_concurrent_claims ... FAILED".into(),
                    disposition: FindingDisposition::Repair,
                }],
            };
            plan = facts.plan.clone();
        });
    m5_exit_adopt_fixture_plan(&connection, plan.as_ref().expect("fixture plan"));
    config.worktree_capacity = 16;
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .expect("write non-paid fake harness scenario");
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );
    let runtime_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-exit-b01-unit",
        1_800_000_000,
    )
    .expect("record runtime instance");

    let ready_in_stage = |stage: &str, attempt: Option<u32>| -> Option<Job> {
        thala_store::facts::load_jobs(&connection, &claim)
            .unwrap()
            .into_iter()
            .find(|job| {
                job.stage == StageId::from(stage)
                    && job.current
                    && matches!(job.state, JobState::Ready)
                    && attempt.is_none_or(|attempt| job.r#ref.attempt == attempt)
            })
    };

    // First failure: Core keeps the existing order and sends the candidate back to the builder.
    let mut core =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn real Core");
    core.wait_for_runtime_identity()
        .expect("Core publishes runtime identity");
    let deadline = Instant::now() + Duration::from_secs(15);
    let repair = loop {
        if let Some(job) = ready_in_stage("build", Some(2)) {
            break job;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not dispatch the repair builder; {}",
            claim_derivation_diagnostic(&connection, &claim)
        );
        thread::sleep(Duration::from_millis(10));
    };
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());
    assert_eq!(repair.input.candidate_input.as_ref(), Some(&candidate));
    assert!(ready_in_stage("unit-gate", None).is_none());

    // The builder judges the failure flaky and leaves no new commit.
    set_builder_scenario(&config, &repair, serde_json::json!([]));
    let mut wrappers = common::core_loop::launch_fake_ready_job(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        &repair,
    )
    .expect("launch the repair builder");
    assert_eq!(wrappers.len(), 1, "the repair builder launches once");
    assert!(wrappers.remove(0).wait().unwrap().success());

    let mut core =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn real Core to collect the repair");
    core.wait_for_runtime_identity()
        .expect("Core publishes runtime identity");
    wait_for_job_collection(&connection, &repair.r#ref);
    let (not_retained, outcome): (i64, String) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM decisions WHERE kind = 'candidate_not_retained'
                       AND not_retained_job_id = ?1 AND not_retained_attempt = ?2),
                    (SELECT outcome FROM job_results WHERE job_id = ?1 AND attempt = ?2)",
            rusqlite::params![repair.r#ref.job.as_ref(), repair.r#ref.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(not_retained, 1, "the unchanged repair is not retained");
    assert_eq!(
        outcome, "completed",
        "the unchanged repair itself completed"
    );

    // Core now reruns the unit gate on the same candidate instead of a third builder attempt.
    let deadline = Instant::now() + Duration::from_secs(15);
    let next = loop {
        if let Some(job) =
            ready_in_stage("unit-gate", None).or_else(|| ready_in_stage("build", Some(3)))
        {
            break job;
        }
        assert!(
            Instant::now() < deadline,
            "Core dispatched neither the gate nor the builder; {}",
            claim_derivation_diagnostic(&connection, &claim)
        );
        thread::sleep(Duration::from_millis(10));
    };
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());
    assert_eq!(
        next.stage,
        StageId::from("unit-gate"),
        "an unchanged builder after a gate failure must rerun the gate; {}",
        claim_derivation_diagnostic(&connection, &claim)
    );
    assert_eq!(next.input.candidate_input.as_ref(), Some(&candidate));
    assert!(ready_in_stage("build", Some(3)).is_none());
}

/// M5 出關整合修正包 P1（B-11），真 Core：planner 把授權外的 closing op（archive）寫進 plan 時，收取階段就判
/// OutputInvalid、不採納 plan，Core 走既有 SemanticRepair 再派同一模型的 planner；不會等到 merge 之後才問
/// 沒有回答入口的 RejectOrAdjustAuthorization。
#[cfg(unix)]
#[test]
fn m5_exit_b11_planner_unauthorized_closing_operation_is_output_invalid_at_harvest() {
    use std::collections::BTreeSet;
    use thala_domain::git_operation::GitOperationKind;

    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let mut skeleton = None;
    let (mut config, connection, claim) =
        core_loop_open_claim_fixture_with(&runtime, "claim-exit-b11", |facts| {
            skeleton = facts.plan.take();
        });
    let facts = thala_store::facts::load_claim_facts(&connection, &claim).unwrap();
    assert!(facts.plan.is_none(), "the claim starts without a plan");
    assert!(!facts
        .authorization
        .allowed_git_operations
        .contains(&GitOperationKind::Archive));
    let mut plan = skeleton.expect("fixture carries a plan skeleton");
    plan.required_closing_operations = BTreeSet::from([GitOperationKind::Archive]);
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .expect("fixture authorizes Codex")
        .clone();
    // Report the model on stdout only, so the payload stays exactly the Plan.
    let scenario = runtime
        .write_scenario(&serde_json::json!({
            "paid_call": false,
            "payload": plan,
            "stdout": format!(
                "{}\n",
                serde_json::json!({"type": "agent_model", "agent_model": model})
            ),
        }))
        .expect("write planner scenario");
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );
    let runtime_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-exit-b11",
        1_800_000_000,
    )
    .expect("record runtime instance");

    let mut core =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn real Core");
    core.wait_for_runtime_identity()
        .expect("Core publishes runtime identity");
    let planning = wait_for_bootstrap_planning_job(&connection, &claim);
    core.request_stop().expect("stop Core after dispatch");
    assert!(core.wait().expect("Core shutdown").success());

    let mut wrappers = common::core_loop::launch_fake_ready_job(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        &planning,
    )
    .expect("launch the planner");
    assert_eq!(wrappers.len(), 1, "the planner launches once");
    assert!(wrappers.remove(0).wait().unwrap().success());

    let mut core =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn real Core to collect the planner");
    core.wait_for_runtime_identity()
        .expect("Core publishes runtime identity");
    wait_for_job_collection(&connection, &planning.r#ref);
    let (outcome, failure): (String, Option<String>) = connection
        .query_row(
            "SELECT outcome, failure_class FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![planning.r#ref.job.as_ref(), planning.r#ref.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        (outcome.as_str(), failure.as_deref()),
        ("failed", Some("output_invalid")),
        "an unauthorized closing operation makes the planner output invalid; {}",
        claim_derivation_diagnostic(&connection, &claim)
    );

    // Semantic repair: the same model plans again; the invalid plan is never adopted.
    let deadline = Instant::now() + Duration::from_secs(15);
    let replan = loop {
        let replan = thala_store::facts::load_jobs(&connection, &claim)
            .unwrap()
            .into_iter()
            .find(|job| {
                job.stage == planning.stage && job.r#ref.attempt == planning.r#ref.attempt + 1
            });
        if let Some(job) = replan {
            break job;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not dispatch the planner again; {}",
            claim_derivation_diagnostic(&connection, &claim)
        );
        thread::sleep(Duration::from_millis(10));
    };
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());
    assert_eq!(replan.agent_model, planning.agent_model);
    let adopted: i64 = connection
        .query_row(
            "SELECT count(*) FROM plans WHERE claim_id = ?1 AND adopted_decision_id IS NOT NULL",
            rusqlite::params![claim.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(adopted, 0, "the invalid plan is not adopted");
}
