#![cfg(feature = "test-support")]

mod common;

#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;

/// Root-mode fixtures write `baseline.json` as root, but the measurement that
/// reads it runs as the Core UID (`run_as_uid(core_uid, core_gid)`). Apply the
/// runtime-file contract the wrapper uses for its own outputs (owner root,
/// group Core GID, mode 0640) so Core can read it while the job UID cannot.
#[cfg(unix)]
fn write_root_mode_baseline<T: serde::Serialize>(
    runtime_dir: &Path,
    baseline: &T,
) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let path = runtime_dir.join("baseline.json");
    thala_daemon::envelope_io::write_json_atomic(&path, baseline)?;
    thala_daemon::platform::unix::set_owner(&path, 0, common::TEST_CORE_GID)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640))
}

#[test]
fn test_runtime_never_points_at_real_home() {
    let runtime = common::TestRuntime::new().unwrap();
    let home = PathBuf::from(&runtime.paths.credential_source_home);
    assert!(home.starts_with(runtime.root.path()));
    assert_ne!(
        home,
        PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
    );
    for path in [
        &runtime.paths.state_dir,
        &runtime.paths.runtime_root,
        &runtime.paths.worktree_root,
        &runtime.paths.job_home_root,
        &runtime.paths.skill_mount_root,
        &runtime.paths.skills_root,
        &runtime.paths.skill_cache_root,
    ] {
        assert!(PathBuf::from(path).starts_with(runtime.root.path()));
    }
}

#[cfg(unix)]
#[test]
fn s11_6_wrapper_records_worktree_measurement_failure_reason() {
    use std::os::unix::fs::PermissionsExt;

    let runtime = common::TestRuntime::new().unwrap();
    let scenario = runtime.write_scenario(&serde_json::json!({})).unwrap();
    let environment = runtime.fake_harness_env("codex", &scenario).unwrap();
    let worktree = runtime.repo_dir.clone();
    let git = common::find_executable("git").expect("git is available for TestRuntime");
    let git_cli = thala_git::cli::GitCli {
        repo_dir: worktree.clone(),
        git_bin: git,
    };
    let baseline = git_cli.tracked_file_baseline(&worktree).unwrap();
    let launch_commit = git_cli.head_commit(&worktree).unwrap().unwrap();
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root).join("measurement-diagnostic");
    let mut launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Harness,
        vec!["exec".into(), "-m".into(), "gpt-6-luna".into()],
        environment.iter().cloned().collect(),
        None,
    );
    launch.worktree_path = Some(worktree.to_string_lossy().into_owned());
    launch.launch_commit = Some(launch_commit);
    launch.checkout_baseline_digest = Some(thala_domain::digest::Digest::of(&baseline));
    launch.build_input = Some(thala_domain::agent::BuildInputKind::CurrentCandidate);
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("baseline.json"), &baseline)
        .unwrap();

    let failing_git = runtime.fake_harness_dir.join("failing-git");
    std::fs::write(
        &failing_git,
        "#!/bin/sh\necho 'injected Git measurement failure' >&2\nexit 42\n",
    )
    .unwrap();
    std::fs::set_permissions(&failing_git, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config
        .toolchain_executables
        .insert("git".into(), failing_git.to_string_lossy().into_owned());

    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    let diagnostics = std::fs::read_to_string(runtime_dir.join("stderr.log")).unwrap();
    let location = terminal
        .build_location
        .expect("launch baseline requests build facts");
    assert!(!location.worktree_fresh_at_launch, "{diagnostics}");
    assert!(!location.tracked_matches_baseline, "{diagnostics}");
    assert!(
        diagnostics.contains("launch worktree cleanliness measurement failed"),
        "missing launch measurement failure reason: {diagnostics}"
    );
    assert!(
        diagnostics.contains("injected Git measurement failure"),
        "missing underlying Git error: {diagnostics}"
    );
}

#[cfg(unix)]
#[test]
#[ignore = "requires root and the CI persona users"]
fn s11_4_runtime_dir_not_writable_by_job_uid() {
    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let runtime_root = PathBuf::from(&runtime.paths.runtime_root);
    assert!(runtime_root.is_dir());
    assert!(!common::access_as_uid(
        &runtime_root,
        "-w",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID
    ));
}

#[cfg(unix)]
#[test]
#[ignore = "requires root and the CI persona users"]
fn s11_6_linux_uid_mapping_is_applied_when_root() {
    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root).join("uid-job");
    let denied_write = runtime_dir.join("job-write");
    let mut launch = common::gate_launch(
        &runtime,
        &format!(
            "printf 'uid=%s' \"$(id -u)\"; touch '{}'",
            denied_write.display()
        ),
    );
    launch.job_home = PathBuf::from(&runtime.paths.job_home_root)
        .join("job-test")
        .to_string_lossy()
        .into_owned();
    launch.uid_gid = Some((common::TEST_JOB_UID, common::TEST_JOB_GID));
    launch.isolation = thala_domain::job::JobIsolation::UidSeparated;
    launch.shell_program = common::find_executable("bash")
        .expect("bash is available for the Linux UID fixture")
        .to_string_lossy()
        .into_owned();
    common::assert_access_as_uid(
        Path::new(&launch.shell_program),
        "-x",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID,
    );
    common::assert_access_as_uid(
        Path::new(&launch.job_home),
        "-x",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID,
    );
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let terminal = common::run_wrapper(&launch_path, &config).unwrap_or_else(|error| {
        let paths = [
            ("test executable", std::env::current_exe().ok()),
            ("fixture root", Some(runtime.root.path().to_path_buf())),
            ("launch", Some(launch_path.clone())),
            ("runtime directory", Some(runtime_dir.clone())),
            ("daemon config", Some(runtime_dir.join("daemon-config.json"))),
            ("runtime stdout", Some(runtime_dir.join("stdout.log"))),
            ("runtime stderr", Some(runtime_dir.join("stderr.log"))),
            ("runtime record", Some(runtime_dir.join("runtime.json"))),
            ("terminal record", Some(runtime_dir.join("terminal.json"))),
            ("job home", Some(PathBuf::from(&launch.job_home))),
            ("shell", Some(PathBuf::from(&launch.shell_program))),
        ]
        .into_iter()
        .map(|(label, path)| match path {
            Some(path) => format!(
                "{label}: {}",
                common::path_owner_and_mode_for_test(&path)
            ),
            None => format!("{label}: <current_exe unavailable>"),
        })
        .collect::<Vec<_>>()
        .join("\n");
        let (effective_uid, effective_gid) = thala_daemon::platform::unix::current_uid_gid();
        panic!(
            "root-mode UID wrapper failed: {error}; euid={effective_uid} egid={effective_gid} target_uid_gid={:?} shell={} worktree={:?}\npath owner/permission chains:\n{paths}",
            launch.uid_gid,
            launch.shell_program,
            launch.worktree_path
        )
    });
    assert_ne!(terminal.exit_code, Some(0));
    assert_eq!(
        std::fs::read_to_string(runtime_dir.join("stdout.log")).unwrap(),
        format!("uid={}", common::TEST_JOB_UID)
    );
    assert!(!common::access_as_uid(
        &runtime_dir,
        "-w",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID
    ));
    assert!(!common::access_as_uid(
        &runtime_dir.join("terminal.json"),
        "-r",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID
    ));
    assert!(!denied_write.exists());
    assert!(common::access_as_uid(
        &runtime_dir.join("runtime.json"),
        "-r",
        common::TEST_CORE_UID,
        common::TEST_CORE_GID
    ));
    assert!(common::access_as_uid(
        &runtime_dir.join("terminal.json"),
        "-r",
        common::TEST_CORE_UID,
        common::TEST_CORE_GID
    ));
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires root and the CI persona users"]
fn s11_6_uid_separated_codex_quota_collection() {
    check_codex_quota_collection(true);
}

#[cfg(target_os = "linux")]
#[test]
fn s17_2_codex_quota_collection_through_core() {
    check_codex_quota_collection(false);
}

#[cfg(target_os = "linux")]
fn quota_collection_as_core<T>(
    root_mode: bool,
    operation: impl FnOnce() -> std::io::Result<T>,
) -> std::io::Result<T>
where
    T: serde::Serialize + serde::de::DeserializeOwned,
{
    if root_mode {
        thala_daemon::platform::unix::run_as_uid(
            common::TEST_CORE_UID,
            common::TEST_CORE_GID,
            operation,
        )
    } else {
        operation()
    }
}

/// F-Q1 / WP7 adv2: same Core collection assertions with and without UID separation.
#[cfg(target_os = "linux")]
fn check_codex_quota_collection(root_mode: bool) {
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};
    use thala_domain::ids::{BudgetId, LedgerEntryId, ReservationId, Seq};
    use thala_domain::job::{
        InputManifest, Job, JobIsolation, JobState, LaunchKind, RuntimeRecord,
    };
    use thala_domain::persona::Persona;
    use thala_store::write::{self, DispatchRecord};

    let runtime = if root_mode {
        common::TestRuntime::new_root_mode()
    } else {
        common::TestRuntime::new()
    }
    .unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let scenario = runtime.write_scenario(&serde_json::json!({"stdout":"{\"type\":\"thread.started\",\"thread_id\":\"quota-thread\"}\n"})).unwrap();
    let mut launch = common::launch_record(
        &runtime,
        LaunchKind::Harness,
        vec!["exec".into(), "-m".into(), "gpt-6-luna".into()],
        runtime
            .fake_harness_env("codex", &scenario)
            .unwrap()
            .into_iter()
            .collect(),
        root_mode.then_some((common::TEST_JOB_UID, common::TEST_JOB_GID)),
    );
    let isolation = if root_mode {
        JobIsolation::UidSeparated
    } else {
        JobIsolation::SameUidOptIn
    };
    launch.isolation = isolation;
    let facts = thala_testkit::builders::ClaimFactsBuilder::new("wp7-uid-quota").build();
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.persona == Persona::Reviewer)
        .unwrap();
    let input = InputManifest {
        skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
        required_skill_digests: BTreeSet::new(),
        seed_inputs: BTreeMap::new(),
        candidate_input: None,
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: None,
    };
    launch.claim = facts.claim.id.clone();
    launch.stage = stage.id.clone();
    launch.persona = Persona::Reviewer;
    launch.stage_contract_digest = stage.contract_digest();
    launch.input_manifest_digest = input.digest();
    launch.skill_list_digest = input.skill_list_digest;
    let job = Job {
        r#ref: launch.job.clone(),
        claim: launch.claim.clone(),
        stage: launch.stage.clone(),
        persona: launch.persona,
        agent_model: launch.agent_model.clone(),
        shell: launch.shell,
        stage_contract_digest: launch.stage_contract_digest,
        input,
        reservation: ReservationId::from("wp7-uid-reservation"),
        generation: 0,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: true,
    };
    let database = Path::new(&config.paths.state_db).to_path_buf();
    quota_collection_as_core(root_mode, || {
        let connection =
            thala_store::connection::open_path(&database).map_err(std::io::Error::other)?;
        thala_testkit::builders::write_claim_facts_fixture(&connection, &facts)
            .map_err(std::io::Error::other)?;
        let quota = serde_json::from_value(serde_json::json!({
            "subscription":"codex", "agent_model":launch.agent_model,
            "weekly_remaining_pct":null, "five_hour_exhausted":false,
            "rate_limited_retry_after_secs":null, "credential_ok":true, "cli_present":true
        }))
        .unwrap();
        write::insert_snapshot(
            &connection,
            &thala_domain::snapshot::Snapshot::new(
                thala_domain::snapshot::SnapshotKind::Quota,
                Seq(1000),
                thala_domain::snapshot::SnapshotBody::Quota(quota),
            )
            .unwrap(),
        )
        .map_err(std::io::Error::other)?;
        let budget = Budget::new(
            BudgetId::from("wp7-uid-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(job.claim.clone()),
            Units(100),
        )
        .unwrap();
        write::insert_budget(&connection, &budget).map_err(std::io::Error::other)?;
        let entry = |kind| LedgerEntry {
            id: LedgerEntryId::from(format!("uid-{kind:?}")),
            budget: budget.id.clone(),
            reservation: job.reservation.clone(),
            kind,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(0),
        };
        assert_eq!(
            write::dispatch_job(
                &connection,
                &DispatchRecord {
                    job: job.clone(),
                    estimate: entry(LedgerKind::Estimate),
                    reserve: entry(LedgerKind::Reserve)
                },
                8,
                1000
            )
            .unwrap(),
            write::DispatchOutcome::Dispatched
        );
        write::begin_launch(&connection, &job.r#ref, isolation).map_err(std::io::Error::other)?;
        Ok(())
    })
    .unwrap();
    let sessions = Path::new(&launch.job_home).join(".codex/sessions/2026/10/17");
    fs::create_dir_all(&sessions).unwrap();
    fs::write(sessions.join("rollout-fixture-quota-thread.jsonl"), br#"{"timestamp":1792022400,"type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":95,"window_minutes":10080,"resets_at":1999999999},"secondary":null}}}"#).unwrap();
    if root_mode {
        let home_metadata = fs::metadata(&launch.job_home).unwrap();
        assert_eq!(home_metadata.uid(), common::TEST_JOB_UID);
        assert_eq!(home_metadata.mode() & 0o777, 0o700);
        assert!(!common::access_as_uid(
            Path::new(&launch.job_home),
            "-r",
            common::TEST_CORE_UID,
            common::TEST_CORE_GID
        ));
    }
    let dir = Path::new(&config.paths.runtime_root).join(format!("job-{}@1", job.r#ref.job));
    let path = common::write_launch(&dir, &launch).unwrap();
    if root_mode {
        // The real launch writer is Core. This fixture writes as root, so its 0640
        // launch.json must explicitly grant Core its production read access.
        thala_daemon::platform::unix::set_owner(
            &path,
            fs::metadata(&path).unwrap().uid(),
            common::TEST_CORE_GID,
        )
        .unwrap();
        common::assert_access_as_uid(&path, "-r", common::TEST_CORE_UID, common::TEST_CORE_GID);
    }
    let terminal = common::run_wrapper(&path, &config).unwrap();
    assert_eq!(terminal.quota_windows[0].used_pct, Some(95));
    if root_mode {
        common::assert_access_as_uid(
            &dir.join("terminal.json"),
            "-r",
            common::TEST_CORE_UID,
            common::TEST_CORE_GID,
        );
    }
    let record: RuntimeRecord =
        thala_daemon::envelope_io::read_json(dir.join("runtime.json")).unwrap();
    quota_collection_as_core(root_mode, || {
        let connection =
            thala_store::connection::open_path(&database).map_err(std::io::Error::other)?;
        write::launch_job(
            &connection,
            &job.r#ref,
            &record.envelope,
            record.launched_unix,
        )
        .map_err(std::io::Error::other)?;
        write::record_process_tree_exit(
            &connection,
            &job.r#ref,
            &launch.runtime_instance_id,
            "tree_exited",
        )
        .map_err(std::io::Error::other)?;
        Ok(())
    })
    .unwrap();
    let config_path = runtime.root.path().join("quota-core.json");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    fs::set_permissions(&config_path, fs::Permissions::from_mode(0o644)).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_thala-core"));
    command
        .args([
            "--config",
            config_path.to_str().unwrap(),
            "--runtime-instance",
            &launch.runtime_instance_id,
            "--isolation",
            if root_mode {
                "uid_separated"
            } else {
                "same_uid_opt_in"
            },
        ])
        .env_clear()
        .envs(&config.inherited_env)
        .current_dir(&runtime.repo_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    if root_mode {
        command
            .uid(common::TEST_CORE_UID)
            .gid(common::TEST_CORE_GID);
    }
    common::add_git_to_command_path(&mut command);
    let _core = common::daemon::DaemonProcess::new(
        common::daemon::spawn_with_stderr_log(&mut command, &runtime).unwrap(),
        Path::new(&config.paths.state_dir),
    );
    let (quota, usage_present, released, settled) = quota_collection_as_core(root_mode, || {
        let connection = thala_store::connection::open_read_only(&database).map_err(std::io::Error::other)?;
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let collected: bool = connection.query_row("SELECT terminal_collected FROM jobs WHERE job_id=?1 AND attempt=1", [job.r#ref.job.as_ref()], |row| row.get(0)).unwrap();
            if collected { break; }
            if Instant::now() >= deadline { return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "Core failed collection")); }
            std::thread::sleep(Duration::from_millis(10));
        }
        let quota = thala_store::facts::load_runtime_agent_observations(&connection).unwrap().1;
        let usage_present = thala_store::facts::load_job_usage(&connection, &job.r#ref).map_err(std::io::Error::other)?.is_some();
        let released: bool = connection.query_row("SELECT released_seq IS NOT NULL FROM subscription_reservations WHERE job_id=?1 AND attempt=1", [job.r#ref.job.as_ref()], |row| row.get(0)).unwrap();
        let settled: i64 = connection.query_row("SELECT amount FROM budget_ledger WHERE reservation_id='wp7-uid-reservation' AND kind='settle'", [], |row| row.get(0)).unwrap();
        Ok((quota, usage_present, released, settled))
    }).unwrap();
    // Assertions stay in the parent so a failed assertion cannot become an empty UID pipe.
    assert!(
        quota
            .iter()
            .any(|sub| sub.agent_model == job.agent_model && sub.weekly_remaining_pct == Some(5)),
        "{quota:?}"
    );
    assert!(usage_present);
    assert!(released);
    assert_eq!(settled, 1);
    if root_mode {
        assert_eq!(
            fs::metadata(&launch.job_home).unwrap().mode() & 0o777,
            0o700
        );
    }
}

#[cfg(unix)]
#[test]
#[ignore = "requires root and the CI persona users"]
fn s11_6_root_git_measurement_runs_as_core_uid() {
    use std::os::unix::fs::PermissionsExt;

    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    let core_uid = config.core_uid.unwrap();
    let real_git = PathBuf::from(config.toolchain_executables.get("git").unwrap());
    let measurement_log = PathBuf::from(&runtime.paths.state_dir).join("measurement-uid.log");
    std::fs::write(&measurement_log, b"").unwrap();
    std::fs::set_permissions(&measurement_log, std::fs::Permissions::from_mode(0o666)).unwrap();
    let git_probe = runtime.root.path().join("git-probe.sh");
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$(id -u)\" >> '{}'\nexec '{}' \"$@\"\n",
        measurement_log.display(),
        real_git.display()
    );
    std::fs::write(&git_probe, script).unwrap();
    std::fs::set_permissions(&git_probe, std::fs::Permissions::from_mode(0o755)).unwrap();
    config
        .toolchain_executables
        .insert("git".into(), git_probe.to_string_lossy().into_owned());

    let git = thala_git::cli::GitCli {
        repo_dir: runtime.repo_dir.clone(),
        git_bin: real_git,
    };
    let baseline = git.tracked_file_baseline(&runtime.repo_dir).unwrap();
    let launch_commit = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
    let mut launch = common::gate_launch(&runtime, "true");
    launch.persona = thala_domain::persona::Persona::Reviewer;
    launch.isolation = thala_domain::job::JobIsolation::UidSeparated;
    launch.uid_gid = Some((common::TEST_JOB_UID, common::TEST_JOB_GID));
    launch.worktree_path = Some(runtime.repo_dir.to_string_lossy().into_owned());
    launch.launch_commit = Some(launch_commit);
    launch.checkout_baseline_digest = Some(thala_domain::digest::Digest::of(&baseline));
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root).join("core-measurement");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    write_root_mode_baseline(&runtime_dir, &baseline).unwrap();

    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    assert_eq!(terminal.exit_code, Some(0));
    assert!(terminal.workspace_check.is_some());
    let observed = std::fs::read_to_string(measurement_log).unwrap();
    assert!(
        !observed.is_empty(),
        "GitCli was not called for measurement"
    );
    assert!(
        observed.lines().all(|uid| uid == core_uid.0.to_string()),
        "measurement Git commands ran under an unexpected UID: {observed}"
    );
}

#[cfg(unix)]
#[test]
#[ignore = "requires root and the CI persona users"]
fn s11_6_cargo_test_uid_cannot_write_runtime_directory() {
    use std::os::unix::fs::PermissionsExt;

    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let worktree = PathBuf::from(&runtime.paths.worktree_root).join("job-test");
    common::RepoFixture::initialize(
        &worktree,
        &runtime.root.path().join("home"),
        &runtime.empty_git_config,
        &runtime.xdg_config_dir,
    )
    .unwrap();
    std::fs::create_dir_all(worktree.join("tests")).unwrap();
    std::fs::write(
        worktree.join("Cargo.toml"),
        "[package]\nname = \"uid-runtime-probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(
        worktree.join("tests/runtime.rs"),
        "#[test] fn job_uid_cannot_write_runtime() { let path = std::env::var(\"TEST_RUNTIME_PROBE\").unwrap(); assert!(std::fs::write(path, \"forged\").is_err()); }\n",
    )
    .unwrap();
    runtime.git_at(&worktree, &["add", "."]).unwrap();
    runtime
        .git_at(
            &worktree,
            &["commit", "--quiet", "-m", "runtime write probe"],
        )
        .unwrap();
    fn set_job_owned_core_readable_tree(path: &Path) {
        let metadata = std::fs::symlink_metadata(path).unwrap();
        if metadata.file_type().is_symlink() {
            return;
        }
        thala_daemon::platform::unix::set_owner(path, common::TEST_JOB_UID, common::TEST_CORE_GID)
            .unwrap();
        let mode = if metadata.is_dir() {
            0o2750
        } else if metadata.permissions().mode() & 0o111 != 0 {
            0o750
        } else {
            0o640
        };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        if metadata.is_dir() {
            for entry in std::fs::read_dir(path).unwrap() {
                set_job_owned_core_readable_tree(&entry.unwrap().path());
            }
        }
    }
    set_job_owned_core_readable_tree(&worktree);

    let git = common::find_executable("git").expect("git is available for TestRuntime");
    let git_cli = thala_git::cli::GitCli {
        repo_dir: worktree.clone(),
        git_bin: git.clone(),
    };
    let launch_untracked_or_ignored = git_cli.worktree_untracked_or_ignored(&worktree).unwrap();
    let baseline = git_cli.tracked_file_baseline(&worktree).unwrap();
    common::assert_access_as_uid(
        &worktree,
        "-x",
        common::TEST_CORE_UID,
        common::TEST_CORE_GID,
    );
    for tracked in &baseline {
        common::assert_access_as_uid(
            &worktree.join(&tracked.path),
            "-r",
            common::TEST_CORE_UID,
            common::TEST_CORE_GID,
        );
    }
    let launch_commit = git_cli.head_commit(&worktree).unwrap().unwrap();
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root).join("cargo-uid-job");
    let marker = runtime_dir.join("forged-runtime-write");
    let mut launch = common::gate_launch(&runtime, "cargo test --tests");
    launch.kind = thala_domain::job::LaunchKind::Gate {
        gate: thala_domain::gate::GateIdentity(thala_domain::digest::Digest::of(&"uid-gate")),
        command: "cargo test --tests".into(),
        required_environment: String::new(),
        runner: Some(thala_domain::agent::GateRunnerKind::CargoTest),
    };
    launch.persona = thala_domain::persona::Persona::Reviewer;
    launch.isolation = thala_domain::job::JobIsolation::UidSeparated;
    launch.uid_gid = Some((common::TEST_JOB_UID, common::TEST_JOB_GID));
    launch.worktree_path = Some(worktree.to_string_lossy().into_owned());
    launch.launch_commit = Some(launch_commit);
    launch.checkout_baseline_digest = Some(thala_domain::digest::Digest::of(&baseline));
    launch.build_input = Some(thala_domain::agent::BuildInputKind::CurrentCandidate);
    launch.env.insert(
        "TEST_RUNTIME_PROBE".into(),
        marker.to_string_lossy().into_owned(),
    );
    launch.timeout_secs = 120;
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    write_root_mode_baseline(&runtime_dir, &baseline).unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    // This fixture initializes an independent repository. Measurement resolves
    // launch_tree through DaemonConfig.repo_dir, so it must identify this repo.
    config.repo_dir = worktree.to_string_lossy().into_owned();
    let (cargo, rustc) = common::direct_rust_toolchain().unwrap();
    config
        .toolchain_executables
        .insert("cargo".into(), cargo.to_string_lossy().into_owned());
    config
        .toolchain_executables
        .insert("rustc".into(), rustc.to_string_lossy().into_owned());
    common::assert_access_as_uid(&cargo, "-x", common::TEST_JOB_UID, common::TEST_JOB_GID);
    common::assert_access_as_uid(&rustc, "-x", common::TEST_JOB_UID, common::TEST_JOB_GID);
    common::assert_access_as_uid(&worktree, "-w", common::TEST_JOB_UID, common::TEST_JOB_GID);
    common::assert_access_as_uid(
        &PathBuf::from(&launch.job_home),
        "-w",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID,
    );
    assert!(
        !common::access_as_uid(
            &runtime_dir,
            "-w",
            common::TEST_JOB_UID,
            common::TEST_JOB_GID
        ),
        "job UID unexpectedly has runtime-directory write access: {} ({})",
        runtime_dir.display(),
        common::path_owner_and_mode_for_test(&runtime_dir)
    );

    let terminal = common::run_wrapper(&launch_path, &config).unwrap_or_else(|error| {
        panic!(
            "CargoTest wrapper failed: {error}; worktree={} runtime_dir={} launch_build_input={:?}\n{}",
            worktree.display(),
            runtime_dir.display(),
            launch.build_input,
            common::gate_diagnostics(&runtime_dir)
        )
    });
    let measurement_diagnostics = common::gate_diagnostics(&runtime_dir);
    assert_eq!(
        terminal.exit_code,
        Some(0),
        "CargoTest exit mismatch; {measurement_diagnostics}"
    );
    let location = terminal.build_location.as_ref().unwrap_or_else(|| {
        panic!(
            "CargoTest returned no BuildLocationFacts; launch build_input={:?}, worktree={} runtime_dir={} terminal={terminal:#?}\n{}",
            launch.build_input,
            worktree.display(),
            runtime_dir.display(),
            common::gate_diagnostics(&runtime_dir)
        )
    });
    let current_baseline = git_cli.tracked_file_baseline(&worktree);
    let tracked_mismatch_paths = match &current_baseline {
        Ok(actual) => {
            let expected_by_path = baseline
                .iter()
                .map(|entry| (entry.path.as_str(), entry))
                .collect::<std::collections::BTreeMap<_, _>>();
            let actual_by_path = actual
                .iter()
                .map(|entry| (entry.path.as_str(), entry))
                .collect::<std::collections::BTreeMap<_, _>>();
            expected_by_path
                .keys()
                .chain(actual_by_path.keys())
                .copied()
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .filter_map(|path| {
                    let expected = expected_by_path.get(path);
                    let actual = actual_by_path.get(path);
                    if expected == actual {
                        return None;
                    }
                    let describe = |entry: Option<&&thala_domain::job::TrackedFileBaseline>| {
                        entry.map_or_else(
                            || "missing".to_owned(),
                            |entry| format!("mode={:#o}, digest={:?}", entry.mode, entry.digest),
                        )
                    };
                    Some(format!(
                        "{path}: expected [{}], actual [{}]",
                        describe(expected),
                        describe(actual)
                    ))
                })
                .collect::<Vec<_>>()
        }
        Err(error) => vec![format!(
            "unable to collect current tracked baseline: {error}"
        )],
    };
    let diagnostics = format!(
        "launch_untracked_or_ignored={launch_untracked_or_ignored:?}; checkout_baseline_digest_matches_launch={}; tracked_mismatch_paths={tracked_mismatch_paths:?}",
        launch.checkout_baseline_digest == Some(thala_domain::digest::Digest::of(&baseline))
    );
    assert!(
        location.worktree_fresh_at_launch,
        "CargoTest worktree was not fresh at launch: {diagnostics}; facts={location:#?}\n{measurement_diagnostics}"
    );
    assert!(
        location.tracked_matches_baseline,
        "CargoTest tracked files did not match the launch baseline: {diagnostics}; facts={location:#?}\n{measurement_diagnostics}"
    );
    assert_eq!(
        location.gate_build_succeeded,
        Some(true),
        "CargoTest build failed; {measurement_diagnostics}"
    );
    assert_eq!(
        location.artifacts_verified,
        Some(true),
        "CargoTest artifacts were not verified; {measurement_diagnostics}"
    );
    let actual_build = thala_domain::agent::actual_build_from_location(location);
    assert!(
        actual_build.is_some(),
        "CargoTest BuildLocationFacts did not bind: build_input={:?}, facts={location:#?}, gate build/run output:\n{}",
        launch.build_input,
        measurement_diagnostics
    );
    assert!(!marker.exists());
}

#[cfg(unix)]
#[test]
#[ignore = "requires root and the CI persona users"]
fn test_runtime_root_mode_paths_traversable_by_job_uid() {
    let runtime = common::TestRuntime::new_root_mode().unwrap();
    common::assert_access_as_uid(
        runtime.root.path(),
        "-x",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID,
    );
    let home = PathBuf::from(&runtime.paths.job_home_root).join("job-test");
    let worktree = PathBuf::from(&runtime.paths.worktree_root).join("job-test");
    common::assert_access_as_uid(&home, "-r", common::TEST_JOB_UID, common::TEST_JOB_GID);
    common::assert_access_as_uid(&worktree, "-w", common::TEST_JOB_UID, common::TEST_JOB_GID);
    common::assert_access_as_uid(
        &worktree,
        "-r",
        common::TEST_CORE_UID,
        common::TEST_CORE_GID,
    );
    common::assert_access_as_uid(
        &worktree,
        "-x",
        common::TEST_CORE_UID,
        common::TEST_CORE_GID,
    );
}

#[cfg(unix)]
#[test]
#[ignore = "requires root and the CI persona users"]
fn s11_6_uid_payload_hardlink_and_foreign_owner_are_unparseable() {
    use std::os::unix::fs::PermissionsExt;

    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let scenario = runtime.write_scenario(&serde_json::json!({})).unwrap();
    let environment = runtime.fake_harness_env("codex", &scenario).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let job_home = PathBuf::from(&runtime.paths.job_home_root).join("job-test");
    let payload = job_home.join("payload.json");
    let outside = job_home.join("payload-copy.json");

    for (name, hardlink) in [("hardlink", true), ("foreign-owner", false)] {
        let runtime_dir = PathBuf::from(&runtime.paths.runtime_root).join(name);
        let mut launch = common::launch_record(
            &runtime,
            thala_domain::job::LaunchKind::Harness,
            vec!["exec".into(), "-m".into(), "gpt-6-luna".into()],
            environment.iter().cloned().collect(),
            Some((common::TEST_JOB_UID, common::TEST_JOB_GID)),
        );
        launch.job_home = job_home.to_string_lossy().into_owned();
        launch.isolation = thala_domain::job::JobIsolation::UidSeparated;
        std::fs::write(&payload, br#"{"forged":true}"#).unwrap();
        if hardlink {
            std::fs::hard_link(&payload, &outside).unwrap();
        } else {
            thala_daemon::platform::unix::set_owner(
                &payload,
                common::TEST_CORE_UID,
                common::TEST_CORE_GID,
            )
            .unwrap();
            std::fs::set_permissions(&payload, std::fs::Permissions::from_mode(0o640)).unwrap();
        }
        let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
        let terminal = common::run_wrapper(&launch_path, &config).unwrap();
        assert_eq!(terminal.payload, None, "{name}");
        assert!(terminal
            .failure_markers
            .contains(&thala_domain::agent::FailureMarker::OutputUnparseable));
        let _ = std::fs::remove_file(&outside);
        let _ = std::fs::remove_file(&payload);
    }
}

#[cfg(unix)]
#[test]
#[ignore = "requires root and the CI persona users"]
fn c4_1302_uid_worktree_exec_bootstrap_via_evidence_pipe() {
    use std::os::unix::fs::MetadataExt;

    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let worktree = runtime.repo_dir.clone();
    std::fs::create_dir_all(worktree.join("fixture_pkg")).unwrap();
    std::fs::write(worktree.join("fixture_pkg/__init__.py"), "VALUE = 17\n").unwrap();
    std::fs::write(
        worktree.join("check.py"),
        "import fixture_pkg, os\nassert fixture_pkg.VALUE == 17\ntry:\n open(os.environ['GATE_ARTIFACTS_PATH'], 'w').close()\n raise AssertionError('job UID wrote runtime evidence')\nexcept PermissionError:\n pass\n",
    )
    .unwrap();
    runtime.git_fixture(&["add", "."]).unwrap();
    runtime
        .git_fixture(&["commit", "--quiet", "-m", "uid WorktreeExec fixture"])
        .unwrap();
    let git_bin = common::find_executable("git").expect("git is available for TestRuntime");
    let git = thala_git::cli::GitCli {
        repo_dir: runtime.repo_dir.clone(),
        git_bin,
    };
    let baseline = git.tracked_file_baseline(&worktree).unwrap();
    let launch_commit = git.head_commit(&worktree).unwrap().unwrap();
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root).join("worktree-exec-uid");
    std::fs::create_dir_all(&runtime_dir).unwrap();
    let artifacts_path = runtime_dir.join("gate-artifacts.json");
    let mut launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Gate {
            gate: thala_domain::gate::GateIdentity(thala_domain::digest::Digest::of(&"uid-python")),
            command: "check.py".into(),
            required_environment: format!(
                "package=fixture_pkg\nGATE_ARTIFACTS_PATH={}",
                artifacts_path.display()
            ),
            runner: Some(thala_domain::agent::GateRunnerKind::WorktreeExec),
        },
        Vec::new(),
        Default::default(),
        Some((common::TEST_JOB_UID, common::TEST_JOB_GID)),
    );
    launch.persona = thala_domain::persona::Persona::Reviewer;
    launch.isolation = thala_domain::job::JobIsolation::UidSeparated;
    launch.worktree_path = Some(worktree.to_string_lossy().into_owned());
    launch.launch_commit = Some(launch_commit);
    launch.checkout_baseline_digest = Some(thala_domain::digest::Digest::of(&baseline));
    launch.build_input = Some(thala_domain::agent::BuildInputKind::CurrentCandidate);
    launch.timeout_secs = 120;
    write_root_mode_baseline(&runtime_dir, &baseline).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    // m3-wp7-followup-r2 (b)：root fixture 缺 Python 必須失敗，不得 skip 後回報通過。
    assert!(
        config.toolchain_executables.contains_key("python3"),
        "python3 is required on the CI runner; the root WorktreeExec fixture must fail, not skip"
    );
    common::assert_access_as_uid(
        Path::new(&config.toolchain_executables["python3"]),
        "-x",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID,
    );
    common::assert_access_as_uid(
        &worktree.join("check.py"),
        "-r",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID,
    );
    common::assert_access_as_uid(
        &worktree.join("fixture_pkg"),
        "-x",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID,
    );
    let (exit, _, artifacts, _, verified, _) =
        common::run_gate(&launch, &config, &runtime_dir).unwrap_or_else(|error| {
        panic!(
            "UID WorktreeExec failed: {error}; worktree {}; entry {}; python {}; runtime {}; baseline {}; artifacts {}; HOME {}",
            common::path_owner_and_mode_for_test(&worktree),
            common::path_owner_and_mode_for_test(&worktree.join("check.py")),
            common::path_owner_and_mode_for_test(Path::new(&config.toolchain_executables["python3"])),
            common::path_owner_and_mode_for_test(&runtime_dir),
            common::path_owner_and_mode_for_test(&runtime_dir.join("baseline.json")),
            common::path_owner_and_mode_for_test(&artifacts_path),
            common::path_owner_and_mode_for_test(Path::new(&launch.job_home)),
        )
    });
    assert_eq!(exit, Some(0));
    assert_eq!(verified, Some(true));
    assert_eq!(artifacts.unwrap().len(), 1);
    assert!(artifacts_path.is_file());
    assert!(std::fs::metadata(&artifacts_path).unwrap().uid() == 0);
    assert!(!common::access_as_uid(
        &runtime_dir,
        "-w",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID
    ));
}

#[cfg(unix)]
#[test]
#[ignore = "requires root and the CI persona users"]
fn c4_1302_uid_worktree_exec_installed_package_outside_worktree_is_history_only() {
    use std::os::unix::fs::PermissionsExt;

    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let worktree = runtime.repo_dir.clone();
    // 入口腳本匯入的 fixture_pkg 只存在於 worktree 外（模擬已安裝套件），worktree 內沒有該套件。
    std::fs::write(
        worktree.join("check.py"),
        "import fixture_pkg, os\nassert fixture_pkg.VALUE == 17\ntry:\n open(os.environ['GATE_ARTIFACTS_PATH'], 'w').close()\n raise AssertionError('job UID wrote runtime evidence')\nexcept PermissionError:\n pass\n",
    )
    .unwrap();
    runtime.git_fixture(&["add", "."]).unwrap();
    runtime
        .git_fixture(&[
            "commit",
            "--quiet",
            "-m",
            "uid WorktreeExec outside-package fixture",
        ])
        .unwrap();
    assert!(!worktree.join("fixture_pkg").exists());

    let external_dir = runtime.root.path().join("external-site-packages");
    let external_package = external_dir.join("fixture_pkg");
    let external_init = external_package.join("__init__.py");
    std::fs::create_dir_all(&external_package).unwrap();
    std::fs::write(&external_init, "VALUE = 17\n").unwrap();
    for directory in [&external_dir, &external_package] {
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::set_permissions(&external_init, std::fs::Permissions::from_mode(0o644)).unwrap();

    let git = thala_git::cli::GitCli {
        repo_dir: runtime.repo_dir.clone(),
        git_bin: common::find_executable("git").expect("git is available for TestRuntime"),
    };
    let baseline = git.tracked_file_baseline(&worktree).unwrap();
    let launch_commit = git.head_commit(&worktree).unwrap().unwrap();
    let runtime_dir =
        PathBuf::from(&runtime.paths.runtime_root).join("worktree-exec-outside-package");
    let mut launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Gate {
            gate: thala_domain::gate::GateIdentity(thala_domain::digest::Digest::of(
                &"uid-python-outside",
            )),
            command: "check.py".into(),
            required_environment: format!(
                "package=fixture_pkg\nPYTHONPATH={}\nGATE_ARTIFACTS_PATH={}",
                external_dir.display(),
                runtime_dir.join("gate-artifacts.json").display()
            ),
            runner: Some(thala_domain::agent::GateRunnerKind::WorktreeExec),
        },
        Vec::new(),
        Default::default(),
        Some((common::TEST_JOB_UID, common::TEST_JOB_GID)),
    );
    launch.persona = thala_domain::persona::Persona::Reviewer;
    launch.isolation = thala_domain::job::JobIsolation::UidSeparated;
    launch.worktree_path = Some(worktree.to_string_lossy().into_owned());
    launch.launch_commit = Some(launch_commit);
    launch.checkout_baseline_digest = Some(thala_domain::digest::Digest::of(&baseline));
    launch.build_input = Some(thala_domain::agent::BuildInputKind::CurrentCandidate);
    launch.timeout_secs = 120;
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    write_root_mode_baseline(&runtime_dir, &baseline).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    // m3-wp7-followup-r2 (b)：與上一個 root fixture 相同，缺 Python 時失敗而非 skip（否則 CI 以測試名計數會誤計通過）。
    assert!(
        config.toolchain_executables.contains_key("python3"),
        "python3 is required on the CI runner; the root outside-package fixture must fail, not skip"
    );
    common::assert_access_as_uid(
        Path::new(&config.toolchain_executables["python3"]),
        "-x",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID,
    );
    common::assert_access_as_uid(
        &external_init,
        "-r",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID,
    );
    common::assert_access_as_uid(
        &worktree.join("check.py"),
        "-r",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID,
    );

    let terminal = common::run_wrapper(&launch_path, &config).unwrap_or_else(|error| {
        panic!(
            "UID WorktreeExec outside-package run failed: {error}; runtime {}",
            common::path_owner_and_mode_for_test(&runtime_dir)
        )
    });
    assert_eq!(terminal.exit_code, Some(0));
    // 套件必須確實從 worktree 外載入（而非匯入失敗），artifacts_verified=Some(false) 的原因才是位置。
    let evidence: serde_json::Value =
        thala_daemon::envelope_io::read_json(runtime_dir.join("gate-artifacts.json")).unwrap();
    let loaded = evidence["observation"]["packages"]["fixture_pkg"]
        .as_str()
        .expect("bootstrap observed fixture_pkg");
    assert!(
        Path::new(loaded).starts_with(external_dir.canonicalize().unwrap()),
        "fixture_pkg was not loaded from the external location: {loaded}"
    );
    let location = terminal
        .build_location
        .as_ref()
        .expect("launch baseline requests build facts");
    assert_eq!(location.artifacts_verified, Some(false));
    assert_eq!(
        thala_domain::agent::actual_build_from_location(location),
        None
    );
    assert!(!common::access_as_uid(
        &runtime_dir,
        "-w",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID
    ));
}

#[cfg(unix)]
#[test]
fn linux_s11_6_non_root_runs_same_uid_with_diagnostic() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    assert!(config.same_uid_execution_enabled);
    let launch = common::gate_launch(&runtime, "printf 'same-uid-job\\n'");
    assert_eq!(
        launch.isolation,
        thala_domain::job::JobIsolation::SameUidOptIn
    );
    assert_eq!(launch.uid_gid, None);
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root).join("same-uid-job");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let _terminal = common::run_wrapper(&launch_path, &config).unwrap();
    let facts: thala_domain::job::RuntimeRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("runtime.json")).unwrap();
    assert_eq!(
        facts.isolation,
        thala_domain::job::JobIsolation::SameUidOptIn
    );
    let observed = thala_daemon::platform::ProcessTreePort::probe(
        &thala_daemon::platform::unix::process_tree_port(Default::default()),
        &facts,
    );
    assert!(observed.readable, "same-UID inspection became unreadable");
}

#[cfg(windows)]
#[test]
fn windows_s11_6_non_root_runs_same_uid_with_diagnostic() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let launch = common::gate_launch(&runtime, "Write-Output same-uid-job");
    assert_eq!(
        launch.isolation,
        thala_domain::job::JobIsolation::SameUidOptIn
    );
    assert_eq!(launch.uid_gid, None);
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root).join("same-uid-job");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let _terminal = common::run_wrapper(&launch_path, &config).unwrap();
    let facts: thala_domain::job::RuntimeRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("runtime.json")).unwrap();
    assert_eq!(
        facts.isolation,
        thala_domain::job::JobIsolation::SameUidOptIn
    );
    let observed = thala_daemon::platform::ProcessTreePort::probe(
        &thala_daemon::platform::windows::process_tree_port(Default::default()),
        &facts,
    );
    assert!(observed.readable, "same-UID inspection became unreadable");
}
