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

    assert_eq!(terminal.exit_code, Some(0), "terminal={terminal:?}");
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
fn s11_7_launch_refused_when_any_recheck_fails() {
    use thala_domain::job::{JobIsolation, LaunchRecheck, LaunchRefusal};

    let (runtime, mut config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let discovery = facts
        .snapshots
        .get(&thala_domain::snapshot::SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            thala_domain::snapshot::SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness == thala_domain::agent::HarnessKind::Codex)
                .cloned(),
            _ => None,
        })
        .unwrap();
    config
        .harness_tables
        .iter_mut()
        .find(|table| table.harness == thala_domain::agent::HarnessKind::Codex)
        .unwrap()
        .dispatch_enabled = false;
    let process_tree = common::launch::TestProcessTree::new();
    let mut doctor_entries = Vec::new();
    let mut wrappers = Vec::new();
    for _ in 0..2 {
        thala_daemon::launch::launch_ready_jobs(
            &config,
            &connection,
            "ri-launch-refusal",
            Some(JobIsolation::SameUidOptIn),
            &BTreeMap::from([(thala_domain::agent::HarnessKind::Codex, discovery.clone())]),
            &mut doctor_entries,
            &mut wrappers,
            &process_tree,
        )
        .unwrap();
    }

    assert_eq!(process_tree.spawn_count(), 0);
    assert!(!Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt))
        .exists());
    let refusal_rows = thala_store::facts::load_launch_refusals(&connection, &job.claim).unwrap();
    assert_eq!(refusal_rows.len(), 1, "identical refusal is written once");
    assert_eq!(
        refusal_rows[0],
        (job.r#ref.clone(), vec![LaunchRefusal::AgentModelIneligible])
    );
    assert!(matches!(
        thala_store::facts::load_jobs(&connection, &job.claim)
            .unwrap()
            .into_iter()
            .find(|candidate| candidate.r#ref == job.r#ref)
            .unwrap()
            .state,
        thala_domain::job::JobState::Ready
    ));

    let expected = [
        (0, LaunchRefusal::JobNotCurrent),
        (1, LaunchRefusal::AuthorizationDoesNotApply),
        (2, LaunchRefusal::AgentModelIneligible),
        (3, LaunchRefusal::ReservationInvalid),
        (4, LaunchRefusal::PinnedSnapshotMissing),
    ];
    for (field, refusal) in expected {
        let mut check = LaunchRecheck {
            job_current: true,
            authorization_applies: true,
            agent_model_eligible: true,
            reservation_valid: true,
            pinned_snapshots_present: true,
        };
        match field {
            0 => check.job_current = false,
            1 => check.authorization_applies = false,
            2 => check.agent_model_eligible = false,
            3 => check.reservation_valid = false,
            _ => check.pinned_snapshots_present = false,
        }
        assert_eq!(check.may_launch(), Err(vec![refusal]));
    }
}

#[test]
fn s11_6_launch_refuses_when_same_uid_opt_in_was_withdrawn() {
    use thala_domain::agent::HarnessKind;
    use thala_domain::job::{JobIsolation, LaunchRefusal};

    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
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
        .unwrap();
    assert!(facts.authorization.same_uid_opt_in);
    let mut withdrawn = facts.authorization.clone();
    withdrawn.version += 1;
    withdrawn.same_uid_opt_in = false;
    thala_store::write::insert_authorization_version(
        &connection,
        &job.claim,
        withdrawn.version,
        &withdrawn,
    )
    .unwrap();
    let process_tree = common::launch_recovery::RecoveryProcessTree::new(false, true, false);
    let mut doctor_entries = Vec::new();
    let mut wrappers = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-same-uid-launch-recheck",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
    )
    .unwrap();

    assert_eq!(process_tree.spawn_count(), 0);
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    assert!(!runtime_dir.exists());
    let refusals = thala_store::facts::load_launch_refusals(&connection, &job.claim).unwrap();
    assert_eq!(
        refusals,
        vec![(
            job.r#ref.clone(),
            vec![LaunchRefusal::AuthorizationDoesNotApply]
        )]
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
    let mut doctor_entries = Vec::new();
    let process_tree = common::launch::TestProcessTree::new();
    let refresh = thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-launch-e2e",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut doctor_entries,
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

#[cfg(unix)]
#[test]
fn s11_7_linux_launch_resolves_harness_interpreter_from_toolchain_executables() {
    use std::os::unix::fs::PermissionsExt;

    let runtime = TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let mut launch = common::daemon::prompt_launch(&runtime, &scenario).unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    let interpreter = config
        .toolchain_executables
        .get("python3")
        .expect("the configured harness interpreter is explicitly declared");
    let shim = runtime.fake_harness_dir.join("codex-python-shim");
    fs::write(
        &shim,
        "#!/usr/bin/env python3\nimport os, pathlib, sys\npathlib.Path(os.environ['FAKE_SHIM_RESULT']).write_bytes(sys.stdin.buffer.read())\n",
    )
    .unwrap();
    fs::set_permissions(&shim, fs::Permissions::from_mode(0o755)).unwrap();
    let shim_path = shim.canonicalize().unwrap().to_string_lossy().into_owned();
    config
        .harness_executables
        .insert(thala_domain::agent::HarnessKind::Codex, shim_path.clone());
    let result_path = runtime.root.path().join("shim-stdin.bin");
    launch.argv = vec![shim_path];
    launch.env.insert(
        "FAKE_SHIM_RESULT".into(),
        result_path.to_string_lossy().into_owned(),
    );
    let runtime_dir = Path::new(&runtime.paths.runtime_root).join("python-shim-launch");
    common::write_launch(&runtime_dir, &launch).unwrap();
    let prompt = "launch prompt delivered to interpreter shim\n";
    common::daemon::write_prompt(&runtime_dir, prompt).unwrap();

    let terminal = common::run_wrapper(runtime_dir.join("launch.json"), &config).unwrap();

    assert_eq!(terminal.exit_code, Some(0), "terminal={terminal:?}");
    assert_eq!(fs::read(&result_path).unwrap(), prompt.as_bytes());
    let job_python = Path::new(&launch.job_home).join(".thala-bin/python3");
    assert_eq!(fs::read_link(job_python).unwrap(), Path::new(interpreter));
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
    let mut doctor_entries = Vec::new();
    let process_tree = common::launch::TestProcessTree::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-k2-launch",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut doctor_entries,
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
    let mut doctor_entries = Vec::new();
    let process_tree = common::launch::TestProcessTree::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-gitlink-launch",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
    )
    .unwrap();

    assert_eq!(process_tree.spawn_count(), 0);
    assert!(doctor_entries.iter().any(|entry| {
        entry.kind == thala_domain::projection::DoctorKind::WorktreeAddFailed
            && entry.claim.as_ref() == Some(&job.claim)
            && entry.detail.contains("gitlink")
    }));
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

#[test]
fn s11_7_keep_for_doctor_ready_job_not_relaunched() {
    let (runtime, config, connection, job) =
        common::launch_recovery::pending_ready_launch_fixture();
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    fs::create_dir_all(&runtime_dir).unwrap();
    fs::write(runtime_dir.join("launch.json"), b"not a launch record").unwrap();

    let mut doctor_entries = Vec::new();
    let process_tree = common::launch::TestProcessTree::new();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        "ri-ready-doctor",
        &mut doctor_entries,
        &process_tree,
    )
    .unwrap();

    assert_eq!(process_tree.spawn_count(), 0);
    assert!(doctor_entries.iter().any(|entry| {
        entry.kind == thala_domain::projection::DoctorKind::JobUndetermined
            && entry.job.as_ref() == Some(&job.r#ref)
    }));
    assert!(matches!(
        thala_store::facts::load_jobs(&connection, &job.claim)
            .unwrap()
            .into_iter()
            .find(|candidate| candidate.r#ref == job.r#ref)
            .unwrap()
            .state,
        thala_domain::job::JobState::Ready
    ));
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert!(pending.is_some(), "undetermined launch must remain pending");
    let launch_bytes = fs::read(runtime_dir.join("launch.json")).unwrap();
    let mut wrappers = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-ready-doctor",
        Some(thala_domain::job::JobIsolation::SameUidOptIn),
        &BTreeMap::new(),
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
    )
    .unwrap();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        "ri-ready-doctor",
        &mut doctor_entries,
        &process_tree,
    )
    .unwrap();
    assert_eq!(process_tree.spawn_count(), 0);
    assert_eq!(
        fs::read(runtime_dir.join("launch.json")).unwrap(),
        launch_bytes
    );

    let (runtime, config, connection, job) =
        common::launch_recovery::pending_ready_launch_fixture();
    let (runtime_dir, launch) = persist_ready_launch(&runtime, &config, &job);
    let launch_bytes = fs::read(runtime_dir.join("launch.json")).unwrap();
    let process_tree = common::launch_recovery::RecoveryProcessTree::new(true, true, false);
    let mut doctor_entries = Vec::new();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        &launch.runtime_instance_id,
        &mut doctor_entries,
        &process_tree,
    )
    .unwrap();
    let mut wrappers = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        &launch.runtime_instance_id,
        Some(thala_domain::job::JobIsolation::SameUidOptIn),
        &BTreeMap::new(),
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
    )
    .unwrap();
    assert_eq!(process_tree.spawn_count(), 0);
    assert_eq!(process_tree.kill_count(), 0);
    assert!(doctor_entries.iter().any(|entry| {
        entry.kind == thala_domain::projection::DoctorKind::JobUndetermined
            && entry.job.as_ref() == Some(&job.r#ref)
    }));
    assert!(runtime_dir.is_dir());
    assert_eq!(
        fs::read(runtime_dir.join("launch.json")).unwrap(),
        launch_bytes
    );
}

#[test]
fn s11_7_wrapper_delayed_runtime_json_is_adopted_not_relaunched() {
    let (runtime, config, connection, job) =
        common::launch_recovery::pending_ready_launch_fixture();
    let (runtime_dir, launch) = persist_ready_launch(&runtime, &config, &job);
    let runtime_path = runtime_dir.join("runtime.json");
    let record = runtime_record_for_launch(&launch);
    let record_path = runtime_path.clone();
    let delayed_record = record.clone();
    let writer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        thala_daemon::envelope_io::write_json_atomic(record_path, &delayed_record).unwrap();
    });

    #[cfg(unix)]
    let mut wrapper = Command::new("/bin/sleep")
        .arg("2")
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
        .args(["-NoProfile", "-Command", "Start-Sleep -Seconds 2"])
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
    };
    let timeout = thala_daemon::launch::wait_for_spawned_wrapper_runtime(
        &mut wrapper,
        &runtime_path,
        Duration::from_millis(10),
    )
    .expect_err("the delayed runtime record must first time out");
    assert_eq!(timeout.kind(), std::io::ErrorKind::TimedOut);
    assert!(
        wrapper.try_wait().unwrap().is_none(),
        "timeout killed wrapper"
    );
    writer.join().unwrap();
    assert_eq!(
        thala_daemon::launch::wait_for_runtime_record(&runtime_path, Duration::from_secs(1))
            .unwrap(),
        record
    );

    let process_tree = common::launch_recovery::RecoveryProcessTree::new(true, true, false);
    let mut doctor_entries = Vec::new();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        &launch.runtime_instance_id,
        &mut doctor_entries,
        &process_tree,
    )
    .unwrap();
    let recovered = thala_store::facts::load_jobs(&connection, &job.claim)
        .unwrap()
        .into_iter()
        .find(|candidate| candidate.r#ref == job.r#ref)
        .unwrap();
    assert_eq!(
        recovered.state,
        thala_domain::job::JobState::Launched(record.envelope)
    );
    assert!(doctor_entries.is_empty());
    assert_eq!(process_tree.spawn_count(), 0);
    assert_eq!(process_tree.kill_count(), 0);
    wrapper.kill().unwrap();
    wrapper.wait().unwrap();
}

#[test]
fn s11_7_runtime_json_timeout_with_unreadable_scan_keeps_for_doctor() {
    let (runtime, config, connection, job) =
        common::launch_recovery::pending_ready_launch_fixture();
    let (runtime_dir, launch) = persist_ready_launch(&runtime, &config, &job);
    let process_tree = common::launch_recovery::RecoveryProcessTree::new(true, false, false);
    let mut doctor_entries = Vec::new();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        &launch.runtime_instance_id,
        &mut doctor_entries,
        &process_tree,
    )
    .unwrap();
    let mut wrappers = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        &launch.runtime_instance_id,
        Some(thala_domain::job::JobIsolation::SameUidOptIn),
        &BTreeMap::new(),
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
    )
    .unwrap();

    assert_eq!(process_tree.spawn_count(), 0);
    assert_eq!(process_tree.kill_count(), 0);
    assert!(doctor_entries.iter().any(|entry| {
        entry.kind == thala_domain::projection::DoctorKind::JobUndetermined
            && entry.job.as_ref() == Some(&job.r#ref)
    }));
    assert!(runtime_dir.is_dir());
    assert!(runtime_dir.join("launch.json").is_file());
    assert!(!runtime_dir.join("runtime.json").exists());
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert!(pending.is_some());
}

#[test]
fn s11_7_runtime_json_timeout_never_kills_live_wrapper() {
    // (a) Current Ready wrapper remains alive and launch_pending continues to hold the stage.
    let (runtime, config, connection, job) =
        common::launch_recovery::pending_ready_launch_fixture();
    let (runtime_dir, launch) = persist_ready_launch(&runtime, &config, &job);
    let process_tree = common::launch_recovery::RecoveryProcessTree::new(true, true, false);
    let mut doctor_entries = Vec::new();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        &launch.runtime_instance_id,
        &mut doctor_entries,
        &process_tree,
    )
    .unwrap();
    assert_eq!(process_tree.kill_count(), 0);
    assert!(runtime_dir.is_dir());
    assert!(!runtime_dir.join("cancel.json").exists());
    assert!(doctor_entries.iter().any(|entry| {
        entry.kind == thala_domain::projection::DoctorKind::JobUndetermined
            && entry.job.as_ref() == Some(&job.r#ref)
    }));
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert!(pending.is_some());

    // (b) Superseding makes the still-running wrapper cancellable by its durable nonce.
    let (runtime, config, connection, job) =
        common::launch_recovery::pending_ready_launch_fixture();
    let (runtime_dir, launch) = persist_ready_launch(&runtime, &config, &job);
    thala_store::write::supersede_ready_job(&connection, &job.r#ref, 1_800_000_001).unwrap();
    let process_tree = common::launch_recovery::RecoveryProcessTree::new(true, true, false);
    let mut doctor_entries = Vec::new();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        &launch.runtime_instance_id,
        &mut doctor_entries,
        &process_tree,
    )
    .unwrap();
    assert_eq!(process_tree.kill_count(), 1);
    assert!(doctor_entries.is_empty());
    assert!(!runtime_dir.exists());
    let isolated = fs::read_dir(&runtime.paths.isolation_root)
        .unwrap()
        .filter_map(Result::ok)
        .next()
        .unwrap()
        .path();
    let cancel: thala_domain::job::CancelIntent =
        thala_daemon::envelope_io::read_json(isolated.join("cancel.json")).unwrap();
    assert_eq!(cancel.job, job.r#ref);
    assert_eq!(cancel.reason, thala_domain::job::CancelReason::StaleAttempt);
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(pending, None);

    // (c) Kill failure is fail-closed: preserve both directory and pending state for Doctor.
    let (runtime, config, connection, job) =
        common::launch_recovery::pending_ready_launch_fixture();
    let (runtime_dir, launch) = persist_ready_launch(&runtime, &config, &job);
    thala_store::write::supersede_ready_job(&connection, &job.r#ref, 1_800_000_001).unwrap();
    let process_tree = common::launch_recovery::RecoveryProcessTree::new(true, true, true);
    let mut doctor_entries = Vec::new();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        &launch.runtime_instance_id,
        &mut doctor_entries,
        &process_tree,
    )
    .unwrap();
    assert_eq!(process_tree.kill_count(), 1);
    assert!(runtime_dir.is_dir());
    assert!(runtime_dir.join("cancel.json").is_file());
    assert!(doctor_entries.iter().any(|entry| {
        entry.kind == thala_domain::projection::DoctorKind::JobUndetermined
            && entry.job.as_ref() == Some(&job.r#ref)
    }));
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert!(pending.is_some());
}

fn persist_ready_launch(
    runtime: &TestRuntime,
    _config: &thala_daemon::config::DaemonConfig,
    job: &thala_domain::job::Job,
) -> (std::path::PathBuf, thala_domain::job::LaunchRecord) {
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let mut launch = prompt_launch(runtime, &scenario).unwrap();
    launch.job = job.r#ref.clone();
    launch.claim = job.claim.clone();
    launch.stage = job.stage.clone();
    launch.agent_model = job.agent_model.clone();
    launch.runtime_instance_id = "ri-wp7-ready-recovery".into();
    launch.isolation = thala_domain::job::JobIsolation::SameUidOptIn;
    launch.job_home = Path::new(&runtime.paths.job_home_root)
        .join(format!("{}@{}", job.r#ref.job, job.r#ref.attempt))
        .to_string_lossy()
        .into_owned();
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    common::write_launch(&runtime_dir, &launch).unwrap();
    (runtime_dir, launch)
}

fn runtime_record_for_launch(launch: &thala_domain::job::LaunchRecord) -> RuntimeRecord {
    RuntimeRecord {
        format_version: 1,
        job: launch.job.clone(),
        envelope: RuntimeEnvelope {
            runtime_instance_id: launch.runtime_instance_id.clone(),
            pid: 9021,
            process_start_time: 9022,
            process_group_id: 9023,
            nonce: launch.nonce.clone(),
        },
        resolved_agent_model: launch.agent_model.clone(),
        process_tree: ProcessTreeRef::ProcessGroup { pgid: 9023 },
        isolation: launch.isolation,
        launched_unix: 100,
    }
}

#[test]
fn s11_7_crash_during_launch_preparation_resumes_or_reclaims() {
    for point in [
        thala_daemon::crash_point::CrashPoint::LaunchAfterRuntimeDirCreated,
        thala_daemon::crash_point::CrashPoint::LaunchAfterJobHomeCreated,
        thala_daemon::crash_point::CrashPoint::WorktreeAfterAdd,
        thala_daemon::crash_point::CrashPoint::LaunchAfterSkillsMaterialized,
        thala_daemon::crash_point::CrashPoint::LaunchAfterLaunchPendingRecorded,
        thala_daemon::crash_point::CrashPoint::LaunchAfterLaunchJson,
    ] {
        assert_launch_crash_recovers_once(point);
    }

    let (runtime, config, connection, job) =
        common::launch_recovery::pending_ready_launch_fixture();
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let job_home = Path::new(&runtime.paths.job_home_root)
        .join(format!("{}@{}", job.r#ref.job, job.r#ref.attempt));
    let skill_mount = Path::new(&runtime.paths.skill_mount_root)
        .join(format!("{}@{}", job.r#ref.job, job.r#ref.attempt));
    for path in [&runtime_dir, &job_home, &skill_mount] {
        fs::create_dir_all(path).unwrap();
        fs::write(path.join("partial"), b"interrupted preparation").unwrap();
    }

    let mut doctor_entries = Vec::new();
    let process_tree = common::launch::TestProcessTree::new();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        "ri-launch-preparation-recovery",
        &mut doctor_entries,
        &process_tree,
    )
    .unwrap();

    assert_eq!(process_tree.spawn_count(), 0);
    assert!(doctor_entries.is_empty());
    assert!(!runtime_dir.exists());
    assert!(!job_home.exists());
    assert!(!skill_mount.exists());
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        pending, None,
        "abandoned preparation must clear pending state"
    );
    let isolated = fs::read_dir(&runtime.paths.isolation_root)
        .unwrap()
        .filter_map(Result::ok)
        .count();
    assert_eq!(isolated, 3, "all partial launch paths must be isolated");

    let (runtime, config, connection, job) =
        common::launch_recovery::pending_ready_launch_fixture();
    let job_home = Path::new(&runtime.paths.job_home_root)
        .join(format!("{}@{}", job.r#ref.job, job.r#ref.attempt));
    fs::create_dir_all(&job_home).unwrap();
    fs::write(job_home.join("partial"), b"runtime dir was already moved").unwrap();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        "ri-launch-preparation-recovery",
        &mut Vec::new(),
        &process_tree,
    )
    .unwrap();
    assert!(!job_home.exists());
    assert_eq!(
        fs::read_dir(&runtime.paths.isolation_root)
            .unwrap()
            .filter_map(Result::ok)
            .count(),
        1,
        "a leftover HOME is isolated after runtime-dir relocation"
    );
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        pending, None,
        "relocated preparation must clear pending state"
    );
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let discovery = facts
        .snapshots
        .get(&thala_domain::snapshot::SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            thala_domain::snapshot::SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness == thala_domain::agent::HarnessKind::Codex)
                .cloned(),
            _ => None,
        })
        .unwrap();
    let process_tree = common::launch::TestProcessTree::new();
    let mut wrappers = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-launch-preparation-recovery",
        Some(thala_domain::job::JobIsolation::SameUidOptIn),
        &std::collections::BTreeMap::from([(thala_domain::agent::HarnessKind::Codex, discovery)]),
        &mut Vec::new(),
        &mut wrappers,
        &process_tree,
    )
    .unwrap();
    assert_eq!(process_tree.spawn_count(), 1);
    for mut wrapper in wrappers {
        let _ = wrapper.wait();
    }
    let count_path = Path::new(
        config
            .inherited_env
            .get("THALA_FAKE_EXEC_COUNT")
            .expect("fake harness invocation counter"),
    );
    assert_eq!(fs::read_to_string(count_path).unwrap().trim(), "1");
}

#[test]
fn s11_7_launch_crash_subprocess_helper() {
    let Some(input_path) = std::env::var_os("THALA_TEST_LAUNCH_CRASH_INPUT") else {
        return;
    };
    use thala_domain::agent::{DiscoveryRecord, HarnessKind};

    let input: serde_json::Value = serde_json::from_slice(&fs::read(input_path).unwrap()).unwrap();
    let config: thala_daemon::config::DaemonConfig =
        serde_json::from_value(input["config"].clone()).unwrap();
    let point: thala_daemon::crash_point::CrashPoint =
        serde_json::from_value(input["crash_point"].clone()).unwrap();
    let discovery: DiscoveryRecord = serde_json::from_value(input["discovery"].clone()).unwrap();
    let runtime_instance_id = input["runtime_instance_id"].as_str().unwrap();
    let connection = thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
    thala_daemon::crash_point::arm(Some(point));
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        runtime_instance_id,
        Some(thala_domain::job::JobIsolation::SameUidOptIn),
        &std::collections::BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut Vec::new(),
        &mut Vec::new(),
        &common::launch::TestProcessTree::new(),
    )
    .expect("launch process should reach the armed crash point");
    panic!("launch process returned without crashing at {point:?}");
}

fn assert_launch_crash_recovers_once(point: thala_daemon::crash_point::CrashPoint) {
    use thala_domain::agent::HarnessKind;
    use thala_domain::snapshot::{SnapshotBody, SnapshotKind};

    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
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
        .expect("ready fixture includes fake Codex discovery");
    let input_path = runtime.root.path().join("launch-crash-input.json");
    fs::write(
        &input_path,
        serde_json::to_vec(&serde_json::json!({
            "config": &config,
            "crash_point": point,
            "discovery": &discovery,
            "runtime_instance_id": "ri-launch-preparation-crash",
        }))
        .unwrap(),
    )
    .unwrap();

    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "s11_7_launch_crash_subprocess_helper",
            "--nocapture",
        ])
        .env_clear()
        .env(
            "THALA_TEST_LAUNCH_CRASH_INPUT",
            input_path.to_string_lossy().as_ref(),
        )
        .current_dir(runtime.root.path())
        .status()
        .unwrap();
    assert!(
        !status.success(),
        "test subprocess did not abort at {point:?}: {status}"
    );

    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let job_home = Path::new(&runtime.paths.job_home_root)
        .join(format!("{}@{}", job.r#ref.job, job.r#ref.attempt));
    let skill_mount = Path::new(&runtime.paths.skill_mount_root)
        .join(format!("{}@{}", job.r#ref.job, job.r#ref.attempt));
    let recovery_tree = common::launch_recovery::RecoveryProcessTree::new(false, true, false);
    let mut doctor_entries = Vec::new();
    thala_daemon::launch::rediscover_ready_jobs(
        &config,
        &connection,
        "ri-launch-preparation-crash",
        &mut doctor_entries,
        &recovery_tree,
    )
    .unwrap_or_else(|error| {
        panic!(
            "{point:?}: rediscovery failed: {error}; remaining runtime={}, home={}, skills={}",
            runtime_dir.exists(),
            job_home.exists(),
            skill_mount.exists()
        )
    });
    assert!(doctor_entries.is_empty(), "{point:?}: {doctor_entries:?}");
    assert!(
        !runtime_dir.exists(),
        "{point:?}: runtime dir was not isolated"
    );
    assert!(!job_home.exists(), "{point:?}: job HOME was not isolated");
    assert!(
        !skill_mount.exists(),
        "{point:?}: skill mount was not isolated"
    );
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(pending, None, "{point:?}: launch_pending was not cleared");

    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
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
        .unwrap();
    let process_tree = common::launch::TestProcessTree::new();
    let mut wrappers = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-launch-preparation-crash",
        Some(thala_domain::job::JobIsolation::SameUidOptIn),
        &std::collections::BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut Vec::new(),
        &mut wrappers,
        &process_tree,
    )
    .unwrap();
    assert_eq!(process_tree.spawn_count(), 1, "{point:?}");
    for mut wrapper in wrappers {
        let _ = wrapper.wait();
    }
    let count_path = Path::new(
        config
            .inherited_env
            .get("THALA_FAKE_EXEC_COUNT")
            .expect("fake harness invocation counter"),
    );
    assert_eq!(
        fs::read_to_string(count_path).unwrap().trim(),
        "1",
        "{point:?}"
    );
}
