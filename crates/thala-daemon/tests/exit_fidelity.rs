#![cfg(feature = "test-support")]

mod common;

#[cfg(unix)]
#[test]
fn s12_6_gate_exit_fidelity_bash_sequence_and_pipeline() {
    let cases = [
        ("false; echo done", Some(1)),
        ("false | cat", Some(1)),
        ("exit 3", Some(3)),
    ];
    for (index, (script, exit_code)) in cases.into_iter().enumerate() {
        let runtime = common::TestRuntime::new().unwrap();
        let runtime_dir =
            std::path::Path::new(&runtime.paths.runtime_root).join(format!("shell-exit-{index}"));
        let launch = common::gate_launch(&runtime, script);
        common::write_launch(&runtime_dir, &launch).unwrap();
        let config = common::daemon_config(&runtime).unwrap();
        let terminal = common::run_wrapper(runtime_dir.join("launch.json"), &config).unwrap();
        assert_eq!(terminal.exit_code, exit_code, "script {script:?}");
    }
}

#[test]
fn f_sh1_fake_harness_runs_through_platform_shell_with_nonce_and_exit_fidelity() {
    let runtime = common::TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"exit_code": 17, "sleep_ms": 250}))
        .unwrap();
    let environment = runtime.fake_harness_env("codex", &scenario).unwrap();
    let launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Harness,
        vec!["exec".into(), "-m".into(), "gpt-6-luna".into()],
        environment.into_iter().collect(),
        None,
    );
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("fake-harness-shell");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    assert_eq!(terminal.exit_code, Some(17));
    assert!(!terminal.timed_out);
    let wrapper_argv = common::wrapper_args(&launch_path, &launch.nonce);
    assert!(wrapper_argv
        .iter()
        .any(|argument| argument == &format!("--thala-nonce={}", launch.nonce)));
    let argv_log =
        std::fs::read_to_string(std::path::Path::new(&launch.job_home).join("argv.log")).unwrap();
    let event: serde_json::Value = serde_json::from_str(argv_log.lines().next().unwrap()).unwrap();
    assert_eq!(event["harness"], "codex");
    assert_eq!(event["argv"][0], "exec");
    #[cfg(unix)]
    assert_eq!(launch.shell, thala_domain::job::Shell::Bash);
    #[cfg(windows)]
    assert_eq!(launch.shell, thala_domain::job::Shell::PowerShell);
}

#[cfg(unix)]
#[test]
fn linux_s12_6_job_runs_in_platform_shell() {
    let runtime = common::TestRuntime::new().unwrap();
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("shell-job");
    let launch = common::gate_launch(&runtime, "printf '%s' \"$0\"");
    common::write_launch(&runtime_dir, &launch).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let terminal = common::run_wrapper(runtime_dir.join("launch.json"), &config).unwrap();
    assert_eq!(terminal.exit_code, Some(0));
    assert_eq!(
        std::fs::read_to_string(runtime_dir.join("stdout.log")).unwrap(),
        format!("thala-job-{}", launch.nonce)
    );
}

#[cfg(unix)]
#[test]
fn linux_s11_6_job_path_is_exactly_toolchain_and_system_directories() {
    let runtime = common::TestRuntime::new().unwrap();
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("job-path");
    let launch = common::gate_launch(&runtime, "printf '%s' \"$PATH\"");
    common::write_launch(&runtime_dir, &launch).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let terminal = common::run_wrapper(runtime_dir.join("launch.json"), &config).unwrap();
    assert_eq!(terminal.exit_code, Some(0));
    let path = std::fs::read_to_string(runtime_dir.join("stdout.log")).unwrap();
    let expected = format!(
        "{}:/usr/bin:/bin",
        std::path::Path::new(&launch.job_home)
            .join(".thala-bin")
            .display()
    );
    assert_eq!(path, expected);
    assert!(!path.contains("/usr/local/bin"));
    assert!(!path.contains("/.cargo/bin"));
}

#[cfg(windows)]
#[test]
fn windows_s12_6_job_runs_in_platform_shell() {
    let runtime = common::TestRuntime::new().unwrap();
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("shell-job");
    let launch = common::gate_launch(&runtime, "Write-Output platform-shell");
    let config = common::daemon_config(&runtime).unwrap();
    common::write_launch(&runtime_dir, &launch).unwrap();
    assert_eq!(launch.shell, thala_domain::job::Shell::PowerShell);
    let expected = common::find_executable("pwsh").expect("PowerShell 7.4 was not found");
    assert_eq!(
        std::path::Path::new(&launch.shell_program)
            .canonicalize()
            .unwrap(),
        expected
    );
    let terminal = common::run_wrapper(runtime_dir.join("launch.json"), &config).unwrap();
    assert_eq!(terminal.exit_code, Some(0));
    assert!(std::fs::read_to_string(runtime_dir.join("stdout.log"))
        .unwrap()
        .contains("platform-shell"));
}

#[cfg(windows)]
#[test]
fn windows_s11_6_job_path_contains_only_toolchain_parents_and_system32() {
    let runtime = common::TestRuntime::new().unwrap();
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("job-path");
    let launch = common::gate_launch(&runtime, "Write-Output $env:PATH");
    let config = common::daemon_config(&runtime).unwrap();
    common::write_launch(&runtime_dir, &launch).unwrap();
    let mut expected = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for executable in config.toolchain_executables.values() {
        let parent = std::path::Path::new(executable).canonicalize().unwrap();
        let parent = parent.parent().unwrap().to_path_buf();
        if seen.insert(parent.to_string_lossy().to_ascii_lowercase()) {
            expected.push(parent);
        }
    }
    let system32 = std::path::Path::new(config.inherited_env.get("SystemRoot").unwrap())
        .join("System32")
        .canonicalize()
        .unwrap();
    if seen.insert(system32.to_string_lossy().to_ascii_lowercase()) {
        expected.push(system32);
    }
    let terminal = common::run_wrapper(runtime_dir.join("launch.json"), &config).unwrap();
    assert_eq!(terminal.exit_code, Some(0));
    let actual = std::fs::read_to_string(runtime_dir.join("stdout.log")).unwrap();
    let actual = std::env::split_paths(actual.trim()).collect::<Vec<_>>();
    assert_eq!(actual, expected);
    assert!(actual
        .iter()
        .all(|path| !path.starts_with(&launch.job_home)));
    assert!(actual.iter().all(|path| {
        !path
            .to_string_lossy()
            .to_ascii_lowercase()
            .contains(r"\.cargo\bin")
    }));
}

#[cfg(windows)]
#[test]
fn windows_gate_exit_fidelity_pwsh_native() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("pwsh-exit");
    let script = "cmd /c exit 1; Write-Output done; exit $LASTEXITCODE";
    let launch = common::gate_launch(&runtime, script);
    common::write_launch(&runtime_dir, &launch).unwrap();
    let terminal = common::run_wrapper(runtime_dir.join("launch.json"), &config).unwrap();
    assert_eq!(terminal.exit_code, Some(1));
}

#[cfg(windows)]
#[test]
fn windows_powershell_5_refused_for_gate() {
    assert!(thala_daemon::wrapper::powershell_gate_supported("5.1.19041").is_err());
    assert!(thala_daemon::wrapper::powershell_gate_supported("7.3.12").is_err());
    assert!(thala_daemon::wrapper::powershell_gate_supported("7.4.0").is_ok());
}
