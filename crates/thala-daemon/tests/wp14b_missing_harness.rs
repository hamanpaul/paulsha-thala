//! F-X0a / FM-09: an absent optional CLI must not stop the daemon or other harnesses.
#![cfg(all(target_os = "linux", feature = "test-support"))]

mod common;

use std::{
    collections::BTreeMap,
    fs, io,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};
use thala_daemon::config::resolve_harness_executables;
use thala_domain::agent::HarnessKind;

#[test]
fn x0_missing_agy_pi_keeps_discovery_and_other_harnesses_available() {
    for missing in [
        vec![HarnessKind::Agy],
        vec![HarnessKind::Pi],
        vec![HarnessKind::Agy, HarnessKind::Pi],
    ] {
        let runtime = common::TestRuntime::new().unwrap();
        let mut config = common::daemon_config(&runtime).unwrap();
        config.core_uid = None;
        config.persona_uids.clear();
        let scenario = runtime
            .write_scenario(&serde_json::json!({
                "harness_from_executable": true, "paid_call": false,
                "codex_login_status": "Logged in using ChatGPT",
                "claude_login_status": "{\"loggedIn\":true}"
            }))
            .unwrap();
        common::launch::add_fake_harness_environment(
            &mut config,
            runtime.fake_harness_env("codex", &scenario).unwrap(),
        );
        let mut environment = config.inherited_env.clone();
        for table in &config.harness_tables {
            let executable = if missing.contains(&table.harness) {
                runtime
                    .root
                    .path()
                    .join(format!("missing-{:?}", table.harness))
                    .to_string_lossy()
                    .into_owned()
            } else {
                config.harness_executables[&table.harness].clone()
            };
            environment.insert(table.executable_env.clone(), executable);
        }
        let executables = resolve_harness_executables(&config.harness_tables, &environment)
            .expect("NotFound must only disable the missing harness");
        for harness in &missing {
            assert!(!executables.contains_key(harness));
        }
        let records = thala_daemon::discovery::queue_discovery(
            config.harness_tables.clone(),
            executables,
            environment.clone(),
            config.paths.credential_source_home.clone(),
            config.api_profiles.clone(),
            config.paths.state_dir.clone(),
            config.toolchain_executables.clone(),
            2,
        );
        let records = (0..config.harness_tables.len())
            .map(|_| records.recv_timeout(Duration::from_secs(30)).unwrap())
            .collect::<Vec<_>>();
        for harness in &missing {
            let record = records
                .iter()
                .find(|record| &record.harness == harness)
                .unwrap();
            assert!(
                !record.cli_present && record.version.is_none(),
                "{record:?}"
            );
        }
        for harness in [HarnessKind::Codex, HarnessKind::Claude] {
            let record = records
                .iter()
                .find(|record| record.harness == harness)
                .unwrap();
            assert!(record.cli_present && record.version.is_some(), "{record:?}");
            assert_eq!(record.login, thala_domain::agent::LoginState::LoggedIn);
            assert!(config
                .harness_tables
                .iter()
                .any(|table| table.harness == harness && table.dispatch_enabled));
        }
    }
}

#[test]
fn x0_missing_agy_pi_daemon_starts() {
    for missing in [
        vec![HarnessKind::Agy],
        vec![HarnessKind::Pi],
        vec![HarnessKind::Agy, HarnessKind::Pi],
    ] {
        let runtime = common::TestRuntime::new().unwrap();
        let mut config = common::daemon_config(&runtime).unwrap();
        config.core_uid = None;
        config.persona_uids.clear();
        let mut environment = config.inherited_env.clone();
        for table in &config.harness_tables {
            let path = if missing.contains(&table.harness) {
                runtime
                    .root
                    .path()
                    .join(format!("missing-{:?}", table.harness))
                    .to_string_lossy()
                    .into_owned()
            } else {
                config.harness_executables[&table.harness].clone()
            };
            environment.insert(table.executable_env.clone(), path);
        }
        common::initialize_test_store(&config).unwrap();
        let path = runtime.root.path().join("wp14b-daemon.json");
        fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_thala-daemon"));
        command
            .args(["--config", path.to_str().unwrap()])
            .env_clear()
            .envs(environment)
            .env("THALA_RUNTIME_INSTANCE_ID", "wp14b-missing-cli");
        let child = common::daemon::spawn_with_stderr_log(&mut command, &runtime).unwrap();
        let mut daemon =
            common::daemon::DaemonProcess::new(child, Path::new(&config.paths.state_dir));
        let deadline = Instant::now() + Duration::from_secs(15);
        while !Path::new(&config.paths.state_dir)
            .join("daemon-ready.json")
            .is_file()
        {
            assert!(
                daemon.try_wait().unwrap().is_none(),
                "{}",
                common::daemon::stderr_text(&daemon)
            );
            assert!(
                Instant::now() < deadline,
                "{}",
                common::daemon::stderr_text(&daemon)
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
fn x0_missing_cli_does_not_hide_invalid_executable_configuration() {
    let runtime = common::TestRuntime::new().unwrap();
    let mut tables = common::discovery::harness_tables().unwrap();
    tables.retain(|table| table.harness == HarnessKind::Agy);
    let key = tables[0].executable_env.clone();
    for (invalid, kind) in [
        ("relative/agy".to_owned(), io::ErrorKind::InvalidData),
        (
            runtime.root.path().to_string_lossy().into_owned(),
            io::ErrorKind::InvalidInput,
        ),
    ] {
        let error = resolve_harness_executables(&tables, &BTreeMap::from([(key.clone(), invalid)]))
            .unwrap_err();
        assert_eq!(error.kind(), kind);
    }
    tables.push(tables[0].clone());
    let error = resolve_harness_executables(
        &tables,
        &BTreeMap::from([(
            key,
            runtime
                .root
                .path()
                .join("absent")
                .to_string_lossy()
                .into_owned(),
        )]),
    )
    .unwrap_err();
    assert_eq!(
        error.kind(),
        io::ErrorKind::InvalidData,
        "duplicate missing CLI configuration is still invalid"
    );
}

#[test]
fn x0_missing_agy_pi_codex_and_claude_jobs_still_launch() {
    use thala_domain::{
        authorization::AgentModel,
        job::{JobIsolation, JobState, LaunchRecord},
        snapshot::{Snapshot, SnapshotBody, SnapshotKind},
    };
    for harness in [HarnessKind::Codex, HarnessKind::Claude] {
        let runtime = common::TestRuntime::new().unwrap();
        let mut config = common::daemon_config(&runtime).unwrap();
        let name = if harness == HarnessKind::Codex {
            "codex"
        } else {
            "claude"
        };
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
        facts.authorization.same_uid_opt_in = true;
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
        let process_tree = common::launch::TestProcessTree::new();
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
        assert_eq!(process_tree.spawn_count(), 1, "{name}: {doctor:?}");
        let jobs = thala_store::facts::load_jobs(&connection, &job.claim).unwrap();
        assert!(matches!(jobs[0].state, JobState::Launched(_)), "{jobs:?}");
        let launch: LaunchRecord = thala_daemon::envelope_io::read_json(
            Path::new(&config.paths.runtime_root)
                .join(format!("job-{}@1/launch.json", job.r#ref.job)),
        )
        .unwrap();
        assert_eq!(launch.argv[0], config.harness_executables[&harness]);
        for wrapper in wrappers {
            assert!(common::wait_for_child(wrapper, Duration::from_secs(10))
                .unwrap()
                .success());
        }
    }
}
