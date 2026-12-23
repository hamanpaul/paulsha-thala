#![cfg(all(target_os = "linux", feature = "test-support"))]
mod common;
use std::{collections::BTreeMap, fs, path::Path, sync::Mutex};
use thala_daemon::{
    config::resolve_harness_executables,
    platform::{LaunchError, ProcessTreePort},
};
use thala_domain::{
    agent::HarnessKind,
    job::{LaunchRecord, ProcessFacts, RuntimeRecord},
};

#[derive(Default)]
struct Capture(Mutex<Vec<LaunchRecord>>);
impl ProcessTreePort for Capture {
    fn spawn_wrapper(
        &self,
        _: &str,
        _: &str,
        launch: &LaunchRecord,
    ) -> Result<std::process::Child, LaunchError> {
        self.0.lock().unwrap().push(launch.clone());
        Err(LaunchError::Spawn("測試注入".into()))
    }
    fn probe(&self, _: &RuntimeRecord) -> ProcessFacts {
        unreachable!()
    }
    fn nonce_process_exists(&self, _: &str, _: &LaunchRecord) -> Option<bool> {
        Some(false)
    }
    fn kill_tree(&self, _: &RuntimeRecord, _: u64) -> Result<(), LaunchError> {
        unreachable!()
    }
    fn kill_by_nonce(&self, _: &LaunchRecord, _: u64) -> Result<(), LaunchError> {
        unreachable!()
    }
}
#[test]
fn managed_same_uid_claude_launch_permissions() {
    use thala_domain::{
        authorization::AgentModel,
        job::JobIsolation,
        snapshot::{Snapshot, SnapshotBody, SnapshotKind},
    };
    for (managed, opt_in) in [(true, true), (false, true), (true, false)] {
        let harness = HarnessKind::Claude;
        let runtime = common::TestRuntime::new().unwrap();
        let mut config = common::daemon_config(&runtime).unwrap();
        config.managed_release = managed;
        let name = "claude";
        let scenario = runtime
            .write_scenario(&serde_json::json!({"paid_call":false}))
            .unwrap();
        common::launch::add_fake_harness_environment(
            &mut config,
            runtime.fake_harness_env(name, &scenario).unwrap(),
        );
        let mut environment = BTreeMap::new();
        for table in &config.harness_tables {
            let path = if matches!(table.harness, HarnessKind::Agy | HarnessKind::Pi) {
                runtime
                    .root
                    .path()
                    .join("missing-cli")
                    .to_string_lossy()
                    .into_owned()
            } else {
                config.harness_executables[&table.harness].clone()
            };
            environment.insert(table.executable_env.clone(), path);
        }
        config.harness_executables =
            resolve_harness_executables(&config.harness_tables, &environment).unwrap();
        let table = config
            .harness_tables
            .iter()
            .find(|table| table.harness == harness)
            .unwrap();
        for file in &table.credential_files {
            let path = Path::new(&config.paths.credential_source_home).join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"test-only fake credential").unwrap();
        }
        let mut facts = thala_testkit::builders::ClaimFactsBuilder::new("wp14b-available").build();
        facts.authorization.same_uid_opt_in = opt_in;
        let model = AgentModel {
            harness: name.into(),
            model: table.models[0].clone(),
        };
        let record = thala_domain::agent::DiscoveryRecord {
            harness,
            unavailable_reason: None,
            cli_present: true,
            version: Some("fake-only".into()),
            available_models: vec![model.model.clone()],
            login: thala_domain::agent::LoginState::LoggedIn,
            quota_readable: false,
            skill_support: table.skill_support,
            signals: Default::default(),
            observed_unix: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs(),
            login_failure_valid_until_unix: None,
        };
        let git = thala_git::cli::GitCli::open(&runtime.repo_dir).unwrap();
        let scratch = thala_store::connection::open_in_memory().unwrap();
        let mut job = common::launch::install_ready_builder_fixture(
            &scratch,
            &mut facts,
            git.head_commit(&runtime.repo_dir).unwrap().unwrap(),
            record.clone(),
            None,
        )
        .unwrap();
        job.agent_model = model.clone();
        facts.jobs = vec![job.clone()];
        if !facts.authorization.allowed_agent_models.contains(&model) {
            facts.authorization.allowed_agent_models.push(model.clone());
        }
        facts.snapshots.insert(
            SnapshotKind::AgentCapability,
            Snapshot::new(
                SnapshotKind::AgentCapability,
                facts.observed_seq,
                SnapshotBody::AgentCapability {
                    available: vec![model],
                    discovered: vec![record.clone()],
                },
            )
            .unwrap(),
        );
        let connection = common::launch::open_test_store(&runtime).unwrap();
        thala_testkit::builders::write_claim_facts_fixture(&connection, &facts).unwrap();
        let process_tree = Capture::default();
        let mut wrappers = vec![];
        let mut doctor = vec![];
        thala_daemon::launch::launch_ready_jobs(
            &config,
            &connection,
            "wp14b-available",
            Some(JobIsolation::SameUidOptIn),
            &BTreeMap::from([(harness, record)]),
            &mut doctor,
            &mut wrappers,
            &process_tree,
        )
        .unwrap();
        let records = process_tree.0.lock().unwrap();
        if !opt_in {
            assert!(records.is_empty());
        } else {
            assert_eq!(records.len(), 1, "{doctor:?}");
            let argv = &records[0].argv;
            assert!(
                argv.iter().any(|arg| arg
                    == if managed {
                        "bypassPermissions"
                    } else {
                        "acceptEdits"
                    }),
                "{argv:?}"
            );
            assert_eq!(argv.iter().any(|arg| arg == "acceptEdits"), !managed);
        }
    }
}
