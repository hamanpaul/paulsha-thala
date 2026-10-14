#![cfg(feature = "test-support")]

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
#[cfg(feature = "test-support")]
use std::process::Command;

use thala_daemon::envelope_io::{read_json, write_json_atomic};
use thala_domain::agent::BuildInputKind;
use thala_domain::job::{LaunchRecord, RuntimeEnvelope};

#[test]
fn s11_3_envelope_wire_round_trip_and_deny_unknown_fields() {
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "instance-1".into(),
        pid: 123,
        process_start_time: 456,
        process_group_id: 123,
        nonce: "nonce-1".into(),
    };
    let bytes = serde_json::to_vec(&envelope).unwrap();
    let decoded: RuntimeEnvelope = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(decoded, envelope);
    assert!(serde_json::from_slice::<RuntimeEnvelope>(
        br#"{"runtime_instance_id":"i","pid":1,"process_start_time":2,"process_group_id":1,"nonce":"n","extra":true}"#
    )
    .is_err());
}

#[test]
fn s11_3_envelope_five_files_written_durably() {
    let runtime = common::TestRuntime::new().unwrap();
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("job-test");
    let command = if cfg!(windows) {
        "Write-Output wrapper-output"
    } else {
        "printf 'wrapper-output\\n'"
    };
    let launch = common::gate_launch(&runtime, command);
    common::write_launch(&runtime_dir, &launch).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let terminal = common::run_wrapper(runtime_dir.join("launch.json"), &config).unwrap();
    assert_eq!(terminal.exit_code, Some(0));
    for name in [
        "launch.json",
        "runtime.json",
        "stdout.log",
        "stderr.log",
        "terminal.json",
    ] {
        assert!(runtime_dir.join(name).is_file(), "missing {name}");
    }
    assert!(fs::read_to_string(runtime_dir.join("stdout.log"))
        .unwrap()
        .contains("wrapper-output"));
}

#[test]
fn c4_fake_harness_executable_is_resolved_into_argv_zero() {
    let runtime = common::TestRuntime::new().unwrap();
    let scenario = runtime.write_scenario(&serde_json::json!({})).unwrap();
    let environment = runtime.fake_harness_env("codex", &scenario).unwrap();
    let launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Harness,
        vec!["exec".into(), "-m".into(), "gpt-6-luna".into()],
        environment.into_iter().collect(),
        None,
    );

    let executable = std::path::Path::new(
        launch
            .argv
            .first()
            .expect("harness argv must contain executable"),
    );
    assert!(executable.is_absolute(), "argv[0]={executable:?}");
    assert!(
        executable.is_file(),
        "harness executable is missing: {executable:?}"
    );
    assert_eq!(&launch.argv[1..], ["exec", "-m", "gpt-6-luna"]);
    assert!(launch
        .env
        .keys()
        .all(|key| !key.to_ascii_lowercase().ends_with("_bin")));
    let config = common::daemon_config(&runtime).unwrap();
    assert_eq!(
        config.harness_executables[&thala_domain::agent::HarnessKind::Codex],
        launch.argv[0]
    );
}

#[test]
fn c4_fake_harness_argv_zero_is_compared_after_path_canonicalization() {
    let runtime = common::TestRuntime::new().unwrap();
    let scenario = runtime.write_scenario(&serde_json::json!({})).unwrap();
    let environment = runtime.fake_harness_env("codex", &scenario).unwrap();
    let mut launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Harness,
        vec!["exec".into(), "-m".into(), "gpt-6-luna".into()],
        environment.into_iter().collect(),
        None,
    );
    let config = common::daemon_config(&runtime).unwrap();
    let configured = std::path::PathBuf::from(
        &config.harness_executables[&thala_domain::agent::HarnessKind::Codex],
    );
    let parent = configured.parent().expect("fake harness has a parent");
    let parent_parent = parent.parent().expect("fake harness parent has a parent");
    let executable = configured.file_name().expect("fake harness has a name");
    let alternate = parent_parent
        .join(parent.file_name().expect("fake bin has a name"))
        .join("..")
        .join(parent.file_name().unwrap())
        .join(executable)
        .to_string_lossy()
        .into_owned();
    #[cfg(windows)]
    let alternate = alternate.to_ascii_lowercase();
    launch.argv[0] = alternate;
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("canonical-argv-zero");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();

    let terminal = common::run_wrapper(&launch_path, &config).unwrap();

    assert_eq!(terminal.exit_code, Some(0));
    assert!(!terminal
        .failure_markers
        .contains(&thala_domain::agent::FailureMarker::ConfigInvalid));
}

#[cfg(unix)]
#[test]
fn linux_c4_argv_zero_mismatch_writes_config_invalid_without_running_job() {
    let runtime = common::TestRuntime::new().unwrap();
    let scenario = runtime.write_scenario(&serde_json::json!({})).unwrap();
    let environment = runtime.fake_harness_env("codex", &scenario).unwrap();
    let mut launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Harness,
        vec!["exec".into(), "-m".into(), "gpt-6-luna".into()],
        environment.into_iter().collect(),
        None,
    );
    launch.argv[0] = "/bin/true".into();
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("argv-mismatch");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let config = common::daemon_config(&runtime).unwrap();

    let terminal = common::run_wrapper(&launch_path, &config).unwrap();

    assert_eq!(terminal.exit_code, Some(101));
    assert!(terminal
        .failure_markers
        .contains(&thala_domain::agent::FailureMarker::ConfigInvalid));
    assert!(!runtime_dir.join("runtime.json").exists());
}

#[test]
fn c4_harness_executable_environment_key_is_rejected_case_insensitively() {
    let runtime = common::TestRuntime::new().unwrap();
    let scenario = runtime.write_scenario(&serde_json::json!({})).unwrap();
    let environment = runtime
        .fake_harness_env("codex", &scenario)
        .unwrap()
        .into_iter()
        .collect();
    let mut launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Harness,
        vec!["exec".into(), "-m".into(), "gpt-6-luna".into()],
        environment,
        None,
    );
    launch
        .env
        .insert("tHaLa_CoDeX_BiN".into(), "/invalid/executable".into());
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("reserved-harness");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    assert_eq!(terminal.exit_code, Some(101));
    assert!(terminal
        .failure_markers
        .contains(&thala_domain::agent::FailureMarker::ConfigInvalid));
    assert!(!std::path::Path::new(&launch.job_home)
        .join("argv.log")
        .exists());
}

#[test]
fn c4_relative_harness_executable_config_is_rejected() {
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config
        .harness_executables
        .insert(thala_domain::agent::HarnessKind::Codex, "codex".into());
    let error = config
        .validate()
        .expect_err("a relative harness executable must be rejected");
    assert!(
        error
            .to_string()
            .contains("harness executable must have an absolute path"),
        "{error}"
    );
}

#[test]
fn c4_fake_harness_native_model_skills_and_quota_scenarios_are_observed() {
    let runtime = common::TestRuntime::new().unwrap();
    let skill_digest = thala_domain::digest::Digest::of(&"used-skill");
    let scenario = runtime
        .write_scenario(&serde_json::json!({
            "model": "gpt-6-luna",
            "used_skills": [{"name": "fixture-skill", "digest": skill_digest}],
            "skill_usage_reported": true,
            "quota_output": "quota-limit-fixture"
        }))
        .unwrap();
    let env = runtime
        .fake_harness_env("codex", &scenario)
        .unwrap()
        .into_iter()
        .collect();
    let launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Harness,
        vec!["exec".into(), "-m".into(), "gpt-6-luna".into()],
        env,
        None,
    );
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("agent-facts");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    assert_eq!(terminal.exit_code, Some(0));
    assert_eq!(
        terminal.observed_agent_model,
        Some(thala_domain::authorization::AgentModel {
            harness: "codex".into(),
            model: "gpt-6-luna".into(),
        })
    );
    assert_eq!(
        terminal.used_skills,
        vec![("fixture-skill".into(), skill_digest)]
    );
    assert!(terminal.skill_usage_reported);

    let output = common::spawn_fake_harness(&runtime, &["usage"], &scenario)
        .unwrap()
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        "quota-limit-fixture"
    );
}

#[test]
fn c4_materialized_skill_mutation_is_measured_after_harness_exit() {
    let runtime = common::TestRuntime::new().unwrap();
    let skill_root = runtime
        .root
        .path()
        .join("skill-mounts/job-test/fixture-skill");
    fs::create_dir_all(&skill_root).unwrap();
    let initial = b"# original fixture skill\n";
    fs::write(skill_root.join("SKILL.md"), initial).unwrap();
    let expected_digest =
        thala_domain::skill::skill_content_digest(&[thala_domain::skill::SkillFileFacts {
            path: "SKILL.md".into(),
            digest: thala_git::worktree::raw_bytes_digest(initial),
            executable: false,
        }]);
    let scenario = runtime
        .write_scenario(&serde_json::json!({"rewrite_skill_mount": "fixture-skill"}))
        .unwrap();
    let env = runtime
        .fake_harness_env("codex", &scenario)
        .unwrap()
        .into_iter()
        .collect();
    let mut launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Harness,
        vec!["exec".into(), "-m".into(), "gpt-6-luna".into()],
        env,
        None,
    );
    launch.materialized_skills = vec![("fixture-skill".into(), expected_digest)];
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("mutated-skill");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    assert_eq!(terminal.exit_code, Some(0));
    assert_ne!(terminal.skills_after, launch.materialized_skills);
    assert_ne!(terminal.skills_after[0].1, expected_digest);
}

#[cfg(unix)]
#[test]
fn c4_materialized_skill_root_symlink_does_not_reuse_launch_digest() {
    use std::os::unix::fs::symlink;

    let runtime = common::TestRuntime::new().unwrap();
    let skill_root = std::path::PathBuf::from(&runtime.paths.skill_mount_root).join("job-test");
    let outside = runtime.root.path().join("outside-skills/fixture-skill");
    fs::create_dir_all(&outside).unwrap();
    let contents = b"# external skill\n";
    fs::write(outside.join("SKILL.md"), contents).unwrap();
    let digest =
        thala_domain::skill::skill_content_digest(&[thala_domain::skill::SkillFileFacts {
            path: "SKILL.md".into(),
            digest: thala_git::worktree::raw_bytes_digest(contents),
            executable: false,
        }]);
    fs::remove_dir_all(&skill_root).unwrap();
    symlink(runtime.root.path().join("outside-skills"), &skill_root).unwrap();

    let scenario = runtime.write_scenario(&serde_json::json!({})).unwrap();
    let environment = runtime.fake_harness_env("codex", &scenario).unwrap();
    let mut launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Harness,
        vec!["exec".into(), "-m".into(), "gpt-6-luna".into()],
        environment.into_iter().collect(),
        None,
    );
    launch.materialized_skills = vec![("fixture-skill".into(), digest)];
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("skill-root-symlink");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    assert_eq!(terminal.exit_code, Some(0));
    assert_ne!(terminal.skills_after, launch.materialized_skills);
    assert_ne!(terminal.skills_after[0].1, digest);
}

#[test]
fn s11_2_reaper_failure_does_not_write_terminal_or_measurement() {
    for (case, kind, env) in [
        (
            "gate-shell",
            thala_domain::job::LaunchKind::Gate {
                gate: thala_domain::gate::GateIdentity(thala_domain::digest::Digest::of(
                    &"reaper-error-shell",
                )),
                command: if cfg!(windows) {
                    "Start-Sleep -Milliseconds 100".into()
                } else {
                    "sleep 0.1".into()
                },
                required_environment: String::new(),
                runner: None,
            },
            BTreeMap::new(),
        ),
        (
            "harness",
            thala_domain::job::LaunchKind::Harness,
            BTreeMap::new(),
        ),
    ] {
        let runtime = common::TestRuntime::new().unwrap();
        let environment = if case == "harness" {
            let scenario = runtime.write_scenario(&serde_json::json!({})).unwrap();
            runtime
                .fake_harness_env("codex", &scenario)
                .unwrap()
                .into_iter()
                .collect()
        } else {
            env
        };
        let mut launch = common::launch_record(&runtime, kind, Vec::new(), environment, None);
        if case == "harness" {
            let executable = launch.argv[0].clone();
            launch.argv = vec![executable, "exec".into(), "-m".into(), "gpt-6-luna".into()];
        }
        launch.env.insert("TEST_REAPER_FAILURE".into(), "1".into());
        let runtime_dir = PathBuf::from(&runtime.paths.runtime_root).join(case);
        let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
        let config = common::daemon_config(&runtime).unwrap();
        let error = common::run_wrapper(&launch_path, &config).unwrap_err();
        assert!(error
            .to_string()
            .contains("injected process-tree reap failure"));
        assert!(!runtime_dir.join("terminal.json").exists(), "{case}");
        assert!(!runtime_dir.join("gate-artifacts.json").exists(), "{case}");
    }
}

#[test]
fn s11_5_terminal_json_half_write_is_never_read() {
    let runtime = common::TestRuntime::new().unwrap();
    let target = runtime.root.path().join("terminal.json");
    fs::write(target.with_extension("json.tmp"), b"{ half").unwrap();
    assert!(read_json::<RuntimeEnvelope>(&target).is_err());
    fs::remove_file(target.with_extension("json.tmp")).unwrap();

    let envelope = RuntimeEnvelope {
        runtime_instance_id: "instance-1".into(),
        pid: 1,
        process_start_time: 2,
        process_group_id: 1,
        nonce: "nonce".into(),
    };
    write_json_atomic(&target, &envelope).unwrap();
    assert_eq!(read_json::<RuntimeEnvelope>(&target).unwrap(), envelope);
    assert!(!target.with_extension("json.tmp").exists());
}

#[test]
fn s11_5_runtime_json_half_write() {
    let runtime = common::TestRuntime::new().unwrap();
    let target = runtime.root.path().join("runtime.json");
    fs::write(target.with_extension("json.tmp"), b"{ half").unwrap();
    assert!(!target.exists());
    assert!(read_json::<RuntimeEnvelope>(&target).is_err());
}

#[test]
fn ci_crash_point_child_invokes_hook() {
    if let (Some(launch), Some(config), Some(point)) = (
        std::env::var_os("THALA_CRASH_POINT_LAUNCH"),
        std::env::var_os("THALA_CRASH_POINT_CONFIG"),
        std::env::var_os("THALA_CRASH_POINT"),
    ) {
        let point: thala_daemon::crash_point::CrashPoint =
            serde_json::from_str(&point.to_string_lossy()).unwrap();
        thala_daemon::crash_point::arm(Some(point));
        let config = thala_daemon::config::load_config(config).unwrap();
        let launch_path = PathBuf::from(launch);
        let launch_record: LaunchRecord = read_json(&launch_path).unwrap();
        #[cfg(unix)]
        thala_daemon::platform::unix::authorize_test_wrapper_reaper(&launch_record.nonce);
        let args = common::wrapper_args(&launch_path, &launch_record.nonce);
        let result = thala_daemon::wrapper::run_wrapper(&launch_path, &config, &args);
        panic!("armed crash point did not abort; wrapper returned {result:?}");
    }
}

#[test]
fn ci_crash_point_enabled_aborts_child_process() {
    for (name, point) in [
        (
            "runtime",
            thala_daemon::crash_point::CrashPoint::WrapperRuntimeTmpWritten,
        ),
        (
            "terminal",
            thala_daemon::crash_point::CrashPoint::WrapperTerminalTmpWritten,
        ),
    ] {
        let runtime = common::TestRuntime::new().unwrap();
        let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join(name);
        let command = if cfg!(windows) {
            "Write-Output crash-point-output"
        } else {
            "printf 'crash-point-output\\n'"
        };
        let launch = common::gate_launch(&runtime, command);
        let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
        let config = common::daemon_config(&runtime).unwrap();
        let config_path = runtime.root.path().join("daemon-config.json");
        fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
        #[cfg(windows)]
        let _job = thala_daemon::platform::windows_job::create_named_job_object(
            &thala_daemon::platform::windows::job_object_name(&launch),
        )
        .unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "ci_crash_point_child_invokes_hook"])
            .env_clear()
            .env("HOME", runtime.root.path().join("home"))
            .env("USERPROFILE", runtime.root.path().join("home"))
            .env("PATH", common::minimal_system_path())
            .env(
                "THALA_CRASH_POINT_LAUNCH",
                launch_path.to_string_lossy().as_ref(),
            )
            .env(
                "THALA_CRASH_POINT_CONFIG",
                config_path.to_string_lossy().as_ref(),
            )
            .env("THALA_CRASH_POINT", serde_json::to_string(&point).unwrap());
        common::add_git_to_command_path(&mut command);
        #[cfg(windows)]
        for key in ["SystemRoot", "TEMP", "TMP", "PATHEXT"] {
            if let Some(value) = common::inherited_environment_value(&config, key) {
                command.env(key, value);
            }
        }
        #[cfg(unix)]
        thala_daemon::platform::unix::install_session_leader(&mut command);
        let status = command.status().unwrap();
        assert!(!status.success(), "armed crash point returned successfully");
        let target = runtime_dir.join(format!("{name}.json"));
        assert!(!target.exists(), "crashed .tmp was visible as {name}.json");
        let leftovers = temporaries_of(&target);
        assert_eq!(
            leftovers.len(),
            1,
            "crashed temporary beside {name}.json: {leftovers:?}"
        );
        assert!(leftovers[0].is_file());
        assert!(read_json::<RuntimeEnvelope>(&target).is_err());
    }
}

/// Temporaries a write to `target` may leave beside it, named `<target>.<...>.tmp`.
fn temporaries_of(target: &std::path::Path) -> Vec<PathBuf> {
    let directory = target.parent().unwrap();
    let prefix = format!("{}.", target.file_name().unwrap().to_string_lossy());
    fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            name.starts_with(prefix.as_str()) && name.ends_with(".tmp")
        })
        .collect()
}

#[test]
fn ci_crash_point_uses_snake_case_wire_name() {
    let point = thala_daemon::crash_point::CrashPoint::WrapperAfterRuntimeJson;
    assert_eq!(
        serde_json::to_string(&point).unwrap(),
        "\"wrapper_after_runtime_json\""
    );
}

#[test]
fn s11_5_stale_temporary_file_does_not_block_atomic_write() {
    let runtime = common::TestRuntime::new().unwrap();
    let target = runtime.root.path().join("atomic.json");
    fs::write(target.with_extension("json.tmp"), b"stale partial data").unwrap();
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "instance-1".into(),
        pid: 1,
        process_start_time: 2,
        process_group_id: 1,
        nonce: "nonce".into(),
    };

    write_json_atomic(&target, &envelope).unwrap();

    assert_eq!(read_json::<RuntimeEnvelope>(&target).unwrap(), envelope);
    assert!(!target.with_extension("json.tmp").exists());
}

#[test]
fn s11_5_transient_replace_error_codes_are_retried_on_windows() {
    use thala_daemon::envelope_io::is_transient_replace_error;
    // ACCESS_DENIED, SHARING_VIOLATION, LOCK_VIOLATION are the codes a concurrent replacement
    // of one target reports; they must be retried.
    for code in [5, 32, 33] {
        assert!(
            is_transient_replace_error(code),
            "code {code} must be transient"
        );
    }
    // Persistent or unrelated failures fail at once: not found, path not found, invalid
    // handle, disk full, and zero.
    for code in [2, 3, 6, 112, 0] {
        assert!(
            !is_transient_replace_error(code),
            "code {code} must not be transient"
        );
    }
}

#[test]
fn s11_5_concurrent_atomic_writers_share_one_target_safely() {
    use std::sync::{Arc, Barrier};
    use std::thread;

    const WRITERS: usize = 8;
    const ROUNDS: usize = 20;
    const BODY_BYTES: usize = 32 * 1024;

    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("cancel.json");
    let barrier = Arc::new(Barrier::new(WRITERS));
    let writers: Vec<_> = (0..WRITERS)
        .map(|writer| {
            let target = target.clone();
            let barrier = Arc::clone(&barrier);
            thread::spawn(move || -> std::io::Result<()> {
                barrier.wait();
                for round in 0..ROUNDS {
                    let value = serde_json::json!({
                        "writer": writer,
                        "round": round,
                        "body": "x".repeat(BODY_BYTES),
                    });
                    write_json_atomic(&target, &value)?;
                }
                Ok(())
            })
        })
        .collect();
    for writer in writers {
        if let Err(err) = writer.join().unwrap() {
            panic!("concurrent atomic writer failed: {err:?}");
        }
    }

    // The surviving document is one complete payload from one writer, never a mix of two.
    let survivor: serde_json::Value = read_json(&target).unwrap();
    assert!(survivor["writer"].as_u64().unwrap() < WRITERS as u64);
    assert!(survivor["round"].as_u64().unwrap() < ROUNDS as u64);
    assert_eq!(survivor["body"].as_str().unwrap().len(), BODY_BYTES);
    // Every temporary was renamed onto the target or removed, so only the target remains.
    let names: Vec<String> = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["cancel.json".to_owned()]);
}

#[test]
fn s11_3_launch_build_input_mapping_and_legacy_json_compatibility() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let git = thala_git::cli::GitCli {
        repo_dir: runtime.repo_dir.clone(),
        git_bin: config
            .toolchain_executables
            .get("git")
            .map(PathBuf::from)
            .unwrap(),
    };
    let baseline = git.tracked_file_baseline(&runtime.repo_dir).unwrap();
    let launch_commit = git.head_commit(&runtime.repo_dir).unwrap().unwrap();

    for (suffix, input, expected) in [
        ("none", None, BuildInputKind::NoCandidate),
        (
            "current",
            Some(BuildInputKind::CurrentCandidate),
            BuildInputKind::CurrentCandidate,
        ),
        (
            "ship",
            Some(BuildInputKind::ShipCandidate),
            BuildInputKind::ShipCandidate,
        ),
    ] {
        let mut launch = common::gate_launch(&runtime, "true");
        launch.worktree_path = Some(runtime.repo_dir.to_string_lossy().into_owned());
        launch.launch_commit = Some(launch_commit.clone());
        launch.checkout_baseline_digest = Some(thala_domain::digest::Digest::of(&baseline));
        launch.build_input = input;
        let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join(suffix);
        let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
        thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("baseline.json"), &baseline)
            .unwrap();

        let terminal = common::run_wrapper(&launch_path, &config).unwrap();
        let build_location = terminal.build_location.unwrap();
        assert_eq!(build_location.input, expected, "{suffix}");
        assert!(
            !build_location.mutating_job,
            "gate jobs are not mutating jobs"
        );
    }

    let legacy = common::gate_launch(&runtime, "true");
    let mut legacy_json = serde_json::to_value(&legacy).unwrap();
    legacy_json.as_object_mut().unwrap().remove("build_input");
    let decoded: LaunchRecord = serde_json::from_value(legacy_json).unwrap();
    assert_eq!(decoded.build_input, None);
    assert!(!serde_json::to_value(decoded)
        .unwrap()
        .as_object()
        .unwrap()
        .contains_key("build_input"));
}

#[test]
fn s11_3_invalid_launch_version_writes_config_invalid_without_running_job() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("invalid-launch");
    let marker = runtime.root.path().join("must-not-run");
    let command = if cfg!(windows) {
        format!(
            "Set-Content -Path '{}' -Value 'must-not-run'",
            marker.display().to_string().replace('\'', "''")
        )
    } else {
        format!("touch '{}'", marker.display())
    };
    let mut launch = common::gate_launch(&runtime, &command);
    launch.format_version = 99;
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();

    let terminal = common::run_wrapper(&launch_path, &config).unwrap();

    assert_eq!(terminal.exit_code, Some(101));
    assert!(terminal
        .failure_markers
        .contains(&thala_domain::agent::FailureMarker::ConfigInvalid));
    assert!(runtime_dir.join("terminal.json").is_file());
    assert!(!runtime_dir.join("runtime.json").exists());
    assert!(!marker.exists());
}

#[test]
fn s11_3_mismatched_wrapper_nonce_writes_config_invalid_without_running_job() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("invalid-nonce");
    let marker = runtime.root.path().join("must-not-run");
    let command = if cfg!(windows) {
        format!(
            "Set-Content -Path '{}' -Value 'must-not-run'",
            marker.display().to_string().replace('\'', "''")
        )
    } else {
        format!("touch '{}'", marker.display())
    };
    let launch = common::gate_launch(&runtime, &command);
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let args = common::wrapper_args(&launch_path, "wrong-nonce");

    let terminal = thala_daemon::wrapper::run_wrapper(&launch_path, &config, &args).unwrap();

    assert_eq!(terminal.exit_code, Some(101));
    assert!(terminal
        .failure_markers
        .contains(&thala_domain::agent::FailureMarker::ConfigInvalid));
    assert!(runtime_dir.join("terminal.json").is_file());
    assert!(!runtime_dir.join("runtime.json").exists());
    assert!(!marker.exists());
}

#[cfg(windows)]
#[test]
fn windows_s11_5_atomic_json_replace_succeeds() {
    let runtime = common::TestRuntime::new().unwrap();
    let target = runtime.root.path().join("atomic.json");
    let first = RuntimeEnvelope {
        runtime_instance_id: "instance-1".into(),
        pid: 1,
        process_start_time: 2,
        process_group_id: 1,
        nonce: "first".into(),
    };
    let second = RuntimeEnvelope {
        nonce: "second".into(),
        ..first.clone()
    };

    write_json_atomic(&target, &first).unwrap();
    write_json_atomic(&target, &second).unwrap();

    assert_eq!(read_json::<RuntimeEnvelope>(&target).unwrap(), second);
}

#[test]
fn ci_launcher_child_runs_wrapper() {
    let (Some(launch), Some(config)) = (
        std::env::var_os("THALA_LAUNCHER_DEATH_LAUNCH"),
        std::env::var_os("THALA_LAUNCHER_DEATH_CONFIG"),
    ) else {
        return;
    };
    let launch = PathBuf::from(launch);
    let config = thala_daemon::config::load_config(config).unwrap();
    let _ = common::run_wrapper(&launch, &config).unwrap();
}

#[cfg(unix)]
#[test]
fn linux_s11_5_logs_survive_launcher_death() {
    logs_continue_after_launcher_kill("for i in $(seq 1 20); do printf 'tick\\n'; sleep 0.2; done");
}

#[cfg(windows)]
#[test]
fn windows_s11_5_logs_survive_launcher_death() {
    logs_continue_after_launcher_kill(
        "1..20 | ForEach-Object { 'tick'; Start-Sleep -Milliseconds 200 }",
    );
}

fn logs_continue_after_launcher_kill(command_text: &str) {
    let runtime = common::TestRuntime::new().unwrap();
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root).join("launcher-death");
    let launch = common::gate_launch(&runtime, command_text);
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let config_path = runtime.root.path().join("launcher-death-config.json");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    let log = runtime_dir.join("stdout.log");
    let mut launcher_command = Command::new(std::env::current_exe().unwrap());
    launcher_command
        .args(["--exact", "ci_launcher_child_runs_wrapper"])
        .env_clear()
        .env("THALA_LAUNCHER_DEATH_LAUNCH", &launch_path)
        .env("THALA_LAUNCHER_DEATH_CONFIG", &config_path)
        .env("HOME", &runtime.paths.credential_source_home)
        .env("USERPROFILE", &runtime.paths.credential_source_home)
        .env("PATH", "/usr/bin:/bin");
    common::add_git_to_command_path(&mut launcher_command);
    let mut launcher = launcher_command.spawn().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let initial_bytes = loop {
        if let Ok(bytes) = fs::read(&log) {
            if bytes.iter().filter(|byte| **byte == b'\n').count() >= 2 {
                break bytes.len();
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "launcher did not start writing job output"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    launcher.kill().unwrap();
    let _ = common::wait_for_child(launcher, std::time::Duration::from_secs(2)).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(450));
    let after_kill = fs::read(&log).unwrap();
    assert!(
        after_kill.len() > initial_bytes,
        "job log stopped with launcher"
    );
}

#[cfg(unix)]
#[test]
fn wrapper_preserves_adapter_retry_after_seconds() {
    let runtime = common::TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({
            "model": "gpt-6-astra",
            "payload": {"rate_limit_retry_after_secs": 37},
            "stderr": "rate limited"
        }))
        .unwrap();
    let environment = runtime.fake_harness_env("codex", &scenario).unwrap();
    let mut launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Harness,
        vec!["exec".into(), "-m".into(), "gpt-6-luna".into()],
        environment.into_iter().collect::<BTreeMap<_, _>>(),
        None,
    );
    launch.job_home = PathBuf::from(&runtime.paths.job_home_root)
        .join("job-test")
        .to_string_lossy()
        .into_owned();
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root).join("retry-job");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    assert_eq!(terminal.rate_limit_retry_after_secs, Some(37));
    assert_eq!(
        terminal.observed_agent_model,
        Some(thala_domain::authorization::AgentModel {
            harness: "codex".into(),
            model: "gpt-6-astra".into(),
        })
    );
    assert!(terminal
        .failure_markers
        .contains(&thala_domain::agent::FailureMarker::RateLimited));
}

#[cfg(unix)]
#[test]
fn s11_6_payload_symlink_not_followed_by_wrapper() {
    let runtime = common::TestRuntime::new().unwrap();
    let scenario = runtime.write_scenario(&serde_json::json!({})).unwrap();
    let environment = runtime.fake_harness_env("codex", &scenario).unwrap();
    let mut launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Harness,
        vec!["exec".into(), "-m".into(), "gpt-6-luna".into()],
        environment.into_iter().collect::<BTreeMap<_, _>>(),
        None,
    );
    launch.job_home = PathBuf::from(&runtime.paths.job_home_root)
        .join("job-test")
        .to_string_lossy()
        .into_owned();
    fs::create_dir_all(&launch.job_home).unwrap();
    let outside = runtime.root.path().join("payload-outside.json");
    fs::write(&outside, br#"{"forged":true}"#).unwrap();
    std::os::unix::fs::symlink(
        outside,
        PathBuf::from(&launch.job_home).join("payload.json"),
    )
    .unwrap();
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root).join("symlink-job");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    assert_eq!(terminal.payload, None);
    assert!(terminal
        .failure_markers
        .contains(&thala_domain::agent::FailureMarker::OutputUnparseable));
}
