#![cfg(feature = "test-support")]

mod common;

use std::fs;

use common::daemon::{prompt_launch, write_prompt};
use common::{gate_launch, write_launch, TestRuntime};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;
use thala_domain::agent::BuildInputKind;
use thala_domain::agent::FailureMarker;
use thala_domain::digest::Digest;
use thala_domain::ids::{CandidateId, ShipCandidateId};
use thala_domain::job::{InputManifest, ProcessTreeRef, RuntimeEnvelope, RuntimeRecord};

#[test]
fn s11_7_harness_missing_prompt_fails_closed_without_starting_harness() {
    let runtime = TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let launch = prompt_launch(&runtime, &scenario).unwrap();
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("missing-prompt");
    write_launch(&runtime_dir, &launch).unwrap();
    write_prompt(&runtime_dir, "required prompt").unwrap();
    fs::remove_file(runtime_dir.join("prompt.md")).unwrap();

    let terminal = common::run_wrapper(
        runtime_dir.join("launch.json"),
        &common::daemon_config(&runtime).unwrap(),
    )
    .expect("missing prompt must produce a terminal record");

    assert_eq!(terminal.exit_code, Some(101));
    assert!(terminal
        .failure_markers
        .contains(&FailureMarker::ConfigInvalid));
    assert!(!runtime
        .root
        .path()
        .join("job-homes/job-test/argv.log")
        .exists());
}

#[test]
fn s11_7_gate_launch_does_not_require_prompt_file() {
    let runtime = TestRuntime::new().unwrap();
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("gate-no-prompt");
    let launch = gate_launch(&runtime, "printf gate-without-prompt");
    write_launch(&runtime_dir, &launch).unwrap();

    let terminal = common::run_wrapper(
        runtime_dir.join("launch.json"),
        &common::daemon_config(&runtime).unwrap(),
    )
    .expect("gate launch must keep empty stdin without a prompt file");

    assert_eq!(terminal.exit_code, Some(0));
    assert!(fs::read_to_string(runtime_dir.join("stdout.log"))
        .unwrap()
        .contains("gate-without-prompt"));
}

#[test]
fn s11_7_harness_receives_prompt_on_stdin_without_prompt_in_argv() {
    let runtime = TestRuntime::new().unwrap();
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("prompt-job");
    let prompt = "Review this exact request: quotes \"\", percent %, and unicode 東京.";
    write_prompt(&runtime_dir, prompt).unwrap();
    let capture = runtime.root.path().join("prompt.stdin");
    let scenario = runtime
        .write_scenario(&serde_json::json!({"stdin_capture_path": capture}))
        .unwrap();
    let launch = prompt_launch(&runtime, &scenario).unwrap();
    write_launch(&runtime_dir, &launch).unwrap();

    let config = common::daemon_config(&runtime).unwrap();
    let terminal = common::run_wrapper(runtime_dir.join("launch.json"), &config).unwrap();

    assert_eq!(terminal.exit_code, Some(0));
    assert_eq!(
        fs::read(runtime.root.path().join("prompt.stdin")).unwrap(),
        prompt.as_bytes()
    );
    let argv_log =
        fs::read_to_string(runtime.root.path().join("job-homes/job-test/argv.log")).unwrap();
    let event: serde_json::Value = serde_json::from_str(argv_log.lines().next().unwrap()).unwrap();
    assert!(event["argv"].as_array().unwrap().iter().all(|argument| {
        argument
            .as_str()
            .is_some_and(|value| value != prompt && !value.contains("prompt-job/prompt.md"))
    }));
}

#[test]
fn s11_7_launch_build_input_is_derived_from_job_input() {
    let manifest = |candidate_input, ship_candidate_input| InputManifest {
        skill_list_digest: Digest::of(&"skills"),
        required_skill_digests: BTreeSet::new(),
        seed_inputs: BTreeMap::new(),
        candidate_input,
        ship_candidate_input,
        memory_bundle: None,
        expected_build: None,
    };

    assert_eq!(
        thala_daemon::launch::build_input_kind(&manifest(
            Some(CandidateId::from("candidate")),
            None
        )),
        BuildInputKind::CurrentCandidate
    );
    assert_eq!(
        thala_daemon::launch::build_input_kind(&manifest(
            None,
            Some(ShipCandidateId::from("ship"))
        )),
        BuildInputKind::ShipCandidate
    );
    assert_eq!(
        thala_daemon::launch::build_input_kind(&manifest(None, None)),
        BuildInputKind::NoCandidate
    );
}

#[test]
fn s11_7_launch_argv_uses_resolved_absolute_executable_env_path() {
    let runtime = TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let launch = prompt_launch(&runtime, &scenario).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let table = config
        .harness_tables
        .iter()
        .find(|table| table.harness == thala_domain::agent::HarnessKind::Codex)
        .unwrap();
    let executable = runtime.harness_executables.get(&table.harness).unwrap();

    let argv = thala_daemon::launch::harness_launch_argv(
        &launch,
        table,
        executable,
        "/tmp/prompt.md",
        true,
    )
    .unwrap();

    assert_eq!(argv[0], *executable);
    assert!(std::path::Path::new(&argv[0]).is_absolute());
    assert!(argv[1..].iter().any(|argument| argument == "gpt-6-luna"));
    assert!(argv[1..]
        .iter()
        .all(|argument| argument != "/tmp/prompt.md"));
}

#[test]
fn s11_7_bin_main_resolves_executable_env_to_absolute_argv_zero() {
    let runtime = TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let launch = prompt_launch(&runtime, &scenario).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let table = config
        .harness_tables
        .iter()
        .find(|table| table.harness == thala_domain::agent::HarnessKind::Codex)
        .unwrap();
    let configured = runtime.harness_executables.get(&table.harness).unwrap();
    let environment = BTreeMap::from([(table.executable_env.clone(), configured.clone())]);

    let resolved = thala_daemon::config::resolve_harness_executables(
        std::slice::from_ref(table),
        &environment,
    )
    .unwrap();
    let executable = resolved.get(&table.harness).unwrap();
    let argv = thala_daemon::launch::harness_launch_argv(
        &launch,
        table,
        executable,
        "/tmp/prompt.md",
        true,
    )
    .unwrap();

    assert!(std::path::Path::new(executable).is_absolute());
    assert_eq!(&argv[0], executable);
    assert!(argv[1..]
        .iter()
        .all(|argument| !argument.contains("prompt.md")));
}

#[cfg(unix)]
#[test]
fn s11_7_linux_launch_runs_fake_harness_with_prompt_stdin_and_absolute_argv_zero() {
    use std::collections::BTreeMap;
    use std::thread;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_domain::job::{JobIsolation, JobState};
    use thala_testkit::builders::ClaimFactsBuilder;

    let runtime = TestRuntime::new().unwrap();
    let capture = runtime.root.path().join("launch-prompt.stdin");
    let scenario = runtime
        .write_scenario(&serde_json::json!({
            "paid_call": false,
            "stdin_capture_path": capture,
        }))
        .unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );
    let head = thala_git::cli::GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .head_commit(&runtime.repo_dir)
        .unwrap()
        .unwrap();
    let mut facts = ClaimFactsBuilder::new("claim-launch-e2e").build();
    facts.authorization.same_uid_opt_in = true;
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .unwrap()
        .model
        .clone();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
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
    let connection = common::launch::open_test_store(&runtime).unwrap();
    let job = common::launch::install_ready_builder_fixture(
        &connection,
        &mut facts,
        head,
        discovery.clone(),
        None,
    )
    .unwrap();
    let mut wrappers = Vec::new();
    let process_tree = common::launch::TestProcessTree::new();
    let refresh = thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-launch-e2e",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut wrappers,
        &process_tree,
    )
    .unwrap();

    assert!(refresh.is_empty());
    assert_eq!(process_tree.spawn_count(), 1);
    let jobs = thala_store::facts::load_jobs(&connection, &job.claim).unwrap();
    assert!(matches!(
        jobs.iter()
            .find(|candidate| candidate.r#ref == job.r#ref)
            .unwrap()
            .state,
        JobState::Launched(_)
    ));
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let launch: thala_domain::job::LaunchRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("launch.json")).unwrap();
    let executable = config.harness_executables.get(&HarnessKind::Codex).unwrap();
    assert_eq!(launch.argv[0], *executable);
    assert!(std::path::Path::new(&launch.argv[0]).is_absolute());
    assert_eq!(launch.build_input, Some(BuildInputKind::NoCandidate));
    let prompt = fs::read(runtime_dir.join("prompt.md")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !runtime.root.path().join("launch-prompt.stdin").exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        fs::read(runtime.root.path().join("launch-prompt.stdin")).unwrap(),
        prompt
    );
    let argv_log =
        fs::read_to_string(runtime.root.path().join("job-homes/job-test/argv.log")).unwrap();
    let event: serde_json::Value = serde_json::from_str(argv_log.lines().next().unwrap()).unwrap();
    assert!(event["argv"].as_array().unwrap().iter().all(|argument| {
        argument.as_str().is_some_and(|value| {
            !value.contains("launch-prompt.stdin") && !value.contains("prompt.md")
        })
    }));
}

#[test]
fn s11_7_runtime_json_timeout_returns_without_killing_wrapper() {
    let runtime = TestRuntime::new().unwrap();
    let path = runtime.root.path().join("runtime.json");
    let started = std::time::Instant::now();
    #[cfg(unix)]
    let mut wrapper = Command::new("/bin/sleep")
        .arg("30")
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    #[cfg(windows)]
    let mut wrapper = {
        let system_root = std::env::var("SystemRoot").unwrap();
        Command::new(
            std::path::Path::new(&system_root)
                .join("System32/WindowsPowerShell/v1.0/powershell.exe"),
        )
        .args(["-NoProfile", "-Command", "Start-Sleep -Seconds 30"])
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
    };

    let error = thala_daemon::launch::wait_for_spawned_wrapper_runtime(
        &mut wrapper,
        &path,
        Duration::from_millis(5),
    )
    .expect_err("missing runtime.json must time out");

    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(!path.exists());
    assert!(
        wrapper.try_wait().unwrap().is_none(),
        "timeout must not kill the wrapper"
    );
    wrapper.kill().unwrap();
    wrapper.wait().unwrap();
}

#[test]
fn s11_7_runtime_json_must_match_launch_nonce_and_instance() {
    let runtime = TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let launch = prompt_launch(&runtime, &scenario).unwrap();
    let record = RuntimeRecord {
        format_version: 1,
        job: launch.job.clone(),
        envelope: RuntimeEnvelope {
            runtime_instance_id: launch.runtime_instance_id.clone(),
            pid: 17,
            process_start_time: 19,
            process_group_id: 17,
            nonce: launch.nonce.clone(),
        },
        resolved_agent_model: launch.agent_model.clone(),
        process_tree: ProcessTreeRef::ProcessGroup { pgid: 17 },
        isolation: launch.isolation,
        launched_unix: 100,
    };

    thala_daemon::launch::validate_runtime_identity(&launch, &record).unwrap();
    let mut wrong_nonce = record.clone();
    wrong_nonce.envelope.nonce.push_str("-wrong");
    assert!(thala_daemon::launch::validate_runtime_identity(&launch, &wrong_nonce).is_err());
    let mut wrong_instance = record;
    wrong_instance.envelope.runtime_instance_id.push_str("-old");
    assert!(thala_daemon::launch::validate_runtime_identity(&launch, &wrong_instance).is_err());
}

#[test]
fn s11_7_k2_launch_rejects_index_lock_before_spawning_wrapper() {
    assert_k2_launch_rejects_incomplete_index("index-lock");
}

#[test]
fn s11_7_k2_launch_rejects_index_tree_different_from_head() {
    assert_k2_launch_rejects_incomplete_index("index-tree");
}

#[test]
fn s11_7_k2_launch_rejects_nonzero_index_stage() {
    assert_k2_launch_rejects_incomplete_index("nonzero-stage");
}

fn assert_k2_launch_rejects_incomplete_index(corruption: &str) {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_domain::job::{JobIsolation, JobState};
    use thala_testkit::builders::ClaimFactsBuilder;

    let runtime = TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );
    let git = thala_git::cli::GitCli::open(runtime.repo_dir.clone()).unwrap();
    let head = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
    let mut facts = ClaimFactsBuilder::new("claim-k2-launch").build();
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
    let connection = common::launch::open_test_store(&runtime).unwrap();
    let job = common::launch::install_ready_builder_fixture(
        &connection,
        &mut facts,
        head.clone(),
        discovery.clone(),
        None,
    )
    .unwrap();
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
        None,
        &config.paths.worktree_root,
    );
    let worktree_path = Path::new(&intent.path);
    let mut diagnostics = Vec::new();
    let mut doctor = Vec::new();
    thala_daemon::worktree::ensure_worktree_created(
        &config,
        &connection,
        &job,
        &intent,
        &head,
        JobIsolation::SameUidOptIn,
        &mut diagnostics,
        &mut doctor,
    )
    .unwrap();
    assert!(
        diagnostics.is_empty(),
        "initial K1 worktree creation: {diagnostics:?}"
    );
    assert!(
        doctor.is_empty(),
        "initial K1 worktree creation: {doctor:?}"
    );

    match corruption {
        "index-lock" => {
            fs::write(worktree_admin_dir(worktree_path).join("index.lock"), b"").unwrap();
        }
        "index-tree" => {
            fs::write(worktree_path.join("README.md"), "staged change\n").unwrap();
            git.run_with_timeout_in_worktree(
                worktree_path,
                ["add", "README.md"],
                Duration::from_secs(5),
            )
            .unwrap();
        }
        "nonzero-stage" => {
            let blob = git
                .run_with_timeout_in_worktree(
                    worktree_path,
                    ["rev-parse", "HEAD:README.md"],
                    Duration::from_secs(5),
                )
                .unwrap();
            let blob = String::from_utf8(blob.stdout).unwrap().trim().to_owned();
            let git_executable = &config.toolchain_executables["git"];
            let mut remove = Command::new(git_executable);
            remove
                .current_dir(worktree_path)
                .args(["update-index", "--force-remove", "README.md"])
                .env_clear()
                .envs(&config.inherited_env)
                .env("HOME", &runtime.paths.credential_source_home)
                .env("USERPROFILE", &runtime.paths.credential_source_home)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", &runtime.empty_git_config);
            assert!(remove.status().unwrap().success());

            let mut update = Command::new(git_executable);
            update
                .current_dir(worktree_path)
                .args(["update-index", "--index-info"])
                .env_clear()
                .envs(&config.inherited_env)
                .env("HOME", &runtime.paths.credential_source_home)
                .env("USERPROFILE", &runtime.paths.credential_source_home)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", &runtime.empty_git_config)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped());
            let mut child = update.spawn().unwrap();
            let index_info = format!(
                "100644 {blob} 1\tREADME.md\n100644 {blob} 2\tREADME.md\n100644 {blob} 3\tREADME.md\n"
            );
            child
                .stdin
                .take()
                .unwrap()
                .write_all(index_info.as_bytes())
                .unwrap();
            let output = child.wait_with_output().unwrap();
            assert!(
                output.status.success(),
                "could not create nonzero index stages: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        _ => panic!("unknown K2 corruption fixture: {corruption}"),
    }

    let mut wrappers = Vec::new();
    let process_tree = common::launch::TestProcessTree::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-k2-launch",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut wrappers,
        &process_tree,
    )
    .unwrap();

    assert_eq!(
        process_tree.spawn_count(),
        0,
        "invalid K2 index was launched"
    );
    assert!(matches!(
        thala_store::facts::load_jobs(&connection, &job.claim)
            .unwrap()
            .into_iter()
            .find(|candidate| candidate.r#ref == job.r#ref)
            .unwrap()
            .state,
        JobState::Ready
    ));
    assert!(!runtime
        .root
        .path()
        .join("job-homes/job-test/exec.count")
        .exists());
}

fn worktree_admin_dir(worktree: &Path) -> std::path::PathBuf {
    let git_file = fs::read_to_string(worktree.join(".git")).unwrap();
    let git_dir = Path::new(git_file.trim().strip_prefix("gitdir: ").unwrap());
    if git_dir.is_absolute() {
        git_dir.to_path_buf()
    } else {
        worktree.join(git_dir)
    }
}

#[test]
fn s11_7_gitlink_baseline_error_is_doctor_and_does_not_spawn() {
    use std::time::{SystemTime, UNIX_EPOCH};
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_domain::ids::BuildId;
    use thala_domain::job::{JobIsolation, JobState};
    use thala_testkit::builders::ClaimFactsBuilder;

    let runtime = TestRuntime::new().unwrap();
    let prior = thala_git::cli::GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .head_commit(&runtime.repo_dir)
        .unwrap()
        .unwrap();
    runtime
        .git_fixture(&[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{},submodule", prior),
        ])
        .unwrap();
    runtime
        .git_fixture(&["commit", "--quiet", "-m", "record gitlink"])
        .unwrap();

    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime.fake_harness_env("codex", &scenario).unwrap(),
    );
    let head = thala_git::cli::GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .head_commit(&runtime.repo_dir)
        .unwrap()
        .unwrap();
    let mut facts = ClaimFactsBuilder::new("claim-gitlink-launch").build();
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
    let connection = common::launch::open_test_store(&runtime).unwrap();
    let job = common::launch::install_ready_builder_fixture(
        &connection,
        &mut facts,
        head,
        discovery.clone(),
        Some(BuildId(Digest::of(&"gitlink-build"))),
    )
    .unwrap();
    let mut wrappers = Vec::new();
    let process_tree = common::launch::TestProcessTree::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-gitlink-launch",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut wrappers,
        &process_tree,
    )
    .unwrap();

    assert_eq!(process_tree.spawn_count(), 0);
    assert!(matches!(
        thala_store::facts::load_jobs(&connection, &job.claim)
            .unwrap()
            .into_iter()
            .find(|candidate| candidate.r#ref == job.r#ref)
            .unwrap()
            .state,
        JobState::Ready
    ));
    assert!(!runtime
        .root
        .path()
        .join("job-homes/job-test/exec.count")
        .exists());
}
