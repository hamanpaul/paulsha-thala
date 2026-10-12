use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::TestRuntime;
use thala_daemon::platform::{LaunchError, ProcessTreePort};
use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
use thala_domain::job::{LaunchRecord, ProcessFacts, RuntimeRecord};
use thala_testkit::builders::ClaimFactsBuilder;

/// A deterministic process-tree observation for launch recovery fixtures.
pub struct RecoveryProcessTree {
    alive: AtomicBool,
    scan_readable: bool,
    fail_kill: bool,
    spawns: AtomicUsize,
    kills: AtomicUsize,
}

impl RecoveryProcessTree {
    pub fn new(alive: bool, scan_readable: bool, fail_kill: bool) -> Self {
        Self {
            alive: AtomicBool::new(alive),
            scan_readable,
            fail_kill,
            spawns: AtomicUsize::new(0),
            kills: AtomicUsize::new(0),
        }
    }

    pub fn spawn_count(&self) -> usize {
        self.spawns.load(Ordering::SeqCst)
    }

    pub fn kill_count(&self) -> usize {
        self.kills.load(Ordering::SeqCst)
    }
}

impl ProcessTreePort for RecoveryProcessTree {
    fn spawn_wrapper(
        &self,
        _launch_path: &str,
        _config_path: &str,
        _launch: &LaunchRecord,
    ) -> Result<Child, LaunchError> {
        self.spawns.fetch_add(1, Ordering::SeqCst);
        Err(LaunchError::Spawn(
            "recovery fixture must not launch a wrapper".into(),
        ))
    }

    fn probe(&self, _runtime: &RuntimeRecord) -> ProcessFacts {
        let alive = self.alive.load(Ordering::SeqCst);
        ProcessFacts {
            readable: true,
            leader_present: alive,
            leader_start_time_matches: alive.then_some(true),
            nonce_matches: alive.then_some(true),
            tree_member_count: Some(u32::from(alive)),
        }
    }

    fn nonce_process_exists(&self, _nonce: &str, _launch: &LaunchRecord) -> Option<bool> {
        self.scan_readable
            .then(|| self.alive.load(Ordering::SeqCst))
    }

    fn kill_tree(&self, _runtime: &RuntimeRecord, _grace_secs: u64) -> Result<(), LaunchError> {
        Err(LaunchError::Platform(
            "recovery fixture must not kill a runtime tree".into(),
        ))
    }

    fn kill_by_nonce(&self, _launch: &LaunchRecord, _grace_secs: u64) -> Result<(), LaunchError> {
        self.kills.fetch_add(1, Ordering::SeqCst);
        if self.fail_kill {
            return Err(LaunchError::Platform("injected nonce kill failure".into()));
        }
        self.alive.store(false, Ordering::SeqCst);
        Ok(())
    }
}

pub fn pending_ready_launch_fixture() -> (
    TestRuntime,
    thala_daemon::config::DaemonConfig,
    thala_store::connection::Connection,
    thala_domain::job::Job,
) {
    build_ready_launch_fixture(true)
}

pub fn ready_launch_fixture() -> (
    TestRuntime,
    thala_daemon::config::DaemonConfig,
    thala_store::connection::Connection,
    thala_domain::job::Job,
) {
    build_ready_launch_fixture(false)
}

fn build_ready_launch_fixture(
    mark_pending: bool,
) -> (
    TestRuntime,
    thala_daemon::config::DaemonConfig,
    thala_store::connection::Connection,
    thala_domain::job::Job,
) {
    let runtime = TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let mut config = super::daemon_config(&runtime).unwrap();
    super::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );
    let head = thala_git::cli::GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .head_commit(&runtime.repo_dir)
        .unwrap()
        .unwrap();
    let mut facts = ClaimFactsBuilder::new("claim-ready-launch-recovery").build();
    facts.authorization.same_uid_opt_in = true;
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .unwrap()
        .model
        .clone();
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        cli_present: true,
        version: Some("fake-codex".into()),
        available_models: vec![model],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs(),
        login_failure_valid_until_unix: None,
    };
    let connection = super::launch::open_test_store(&runtime).unwrap();
    let job = super::launch::install_ready_builder_fixture(
        &connection,
        &mut facts,
        head,
        discovery,
        None,
    )
    .unwrap();
    if mark_pending {
        assert!(thala_store::write::begin_launch(
            &connection,
            &job.r#ref,
            thala_domain::job::JobIsolation::SameUidOptIn,
        )
        .unwrap());
    }
    (runtime, config, connection, job)
}
