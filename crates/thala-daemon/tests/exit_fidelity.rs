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
fn f_sh1_fake_harness_runs_from_argv_zero_with_exit_fidelity() {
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
    #[cfg(unix)]
    assert_eq!(terminal.exit_code, Some(17));
    #[cfg(windows)]
    assert_ne!(terminal.exit_code, Some(0));
    assert!(!terminal.timed_out);
    let argv_log =
        std::fs::read_to_string(std::path::Path::new(&launch.job_home).join("argv.log")).unwrap();
    let event: serde_json::Value = serde_json::from_str(argv_log.lines().next().unwrap()).unwrap();
    assert_eq!(event["harness"], "codex");
    assert_eq!(
        event["executable"], launch.argv[0],
        "fake harness was not executed from the trusted argv[0]"
    );
    assert_eq!(event["argv"][0], "exec");
    assert_eq!(event["shell_zero"], format!("thala-job-{}", launch.nonce));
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
        common::canonical_path_for_display(std::path::Path::new(&launch.shell_program)).unwrap(),
        common::canonical_path_for_display(&expected).unwrap()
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
    let shell_parents = [
        launch.shell_program.as_str(),
        config.powershell_bin.as_str(),
    ]
    .iter()
    .filter_map(|shell| std::path::Path::new(shell).parent())
    .map(thala_daemon::config::canonical_windows_path_for_display)
    .map(Result::unwrap)
    .map(|path| path.to_string_lossy().to_ascii_lowercase())
    .collect::<std::collections::BTreeSet<_>>();
    for executable in config.toolchain_executables.values() {
        let parent = std::path::Path::new(executable)
            .canonicalize()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let parent = thala_daemon::config::canonical_windows_path_for_display(&parent).unwrap();
        if !shell_parents.contains(&parent.to_string_lossy().to_ascii_lowercase())
            && seen.insert(parent.to_string_lossy().to_ascii_lowercase())
        {
            expected.push(parent);
        }
    }
    let system_root = config
        .inherited_env
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("SystemRoot"))
        .map(|(_, value)| value)
        .expect("inherited Windows environment contains SystemRoot");
    let system32 = std::path::Path::new(system_root)
        .join("System32")
        .canonicalize()
        .unwrap();
    let system32 = thala_daemon::config::canonical_windows_path_for_display(&system32).unwrap();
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
fn windows_s11_6_wrapper_children_receive_complete_minimal_environment() {
    let runtime = common::TestRuntime::new().unwrap();
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("minimal-env");
    let config = common::daemon_config(&runtime).unwrap();
    let machine_keys = [
        "SYSTEMDRIVE",
        "PROGRAMFILES",
        "PROGRAMFILES(X86)",
        "PROGRAMW6432",
        "PROGRAMDATA",
        "COMMONPROGRAMFILES",
        "COMMONPROGRAMFILES(X86)",
        "COMMONPROGRAMW6432",
        "ALLUSERSPROFILE",
        "PROCESSOR_ARCHITECTURE",
        "NUMBER_OF_PROCESSORS",
        "OS",
    ];
    let machine_values = machine_keys
        .iter()
        .map(|key| format!("[Environment]::GetEnvironmentVariable('{key}')"))
        .collect::<Vec<_>>();
    let mut fields = vec![
        "$env:PATH",
        "$env:SystemRoot",
        "$env:windir",
        "$env:COMSPEC",
        "$env:PATHEXT",
        "$env:TEMP",
        "$env:TMP",
        "$env:HOME",
        "$env:USERPROFILE",
        "$env:APPDATA",
        "$env:LOCALAPPDATA",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect::<Vec<_>>();
    fields.extend(machine_values);
    let command = format!("Write-Output ({})", fields.join(" + '|' + "));
    let launch = common::gate_launch(&runtime, &command);
    common::write_launch(&runtime_dir, &launch).unwrap();
    let terminal = common::run_wrapper(runtime_dir.join("launch.json"), &config).unwrap();
    let expected_home = common::canonical_path_for_display(std::path::Path::new(&launch.job_home))
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let expected_appdata = common::canonical_path_for_display(
        &std::path::Path::new(&launch.job_home).join("AppData/Roaming"),
    )
    .unwrap()
    .to_string_lossy()
    .into_owned();
    let expected_local_appdata = common::canonical_path_for_display(
        &std::path::Path::new(&launch.job_home).join("AppData/Local"),
    )
    .unwrap()
    .to_string_lossy()
    .into_owned();
    assert_eq!(terminal.exit_code, Some(0));
    let output = std::fs::read_to_string(runtime_dir.join("stdout.log")).unwrap();
    let fields = output.trim().split('|').collect::<Vec<_>>();
    assert_eq!(
        fields.len(),
        11 + machine_keys.len(),
        "observed child environment: {output:?}"
    );
    assert!(fields[0]
        .split(';')
        .all(|entry| !entry.starts_with(r"\\?\")));
    assert!(
        !fields[0].to_ascii_lowercase().contains("powershell"),
        "shell directory leaked into PATH: {}",
        fields[0]
    );
    assert_eq!(fields[1], fields[2]);
    assert!(fields[3]
        .to_ascii_lowercase()
        .ends_with(r"system32\cmd.exe"));
    assert!(
        fields[4] == ".COM;.EXE;.BAT;.CMD" || fields[4] == ".COM;.EXE;.BAT;.CMD;.CPL",
        "PowerShell-modified PATHEXT was {pathext:?}",
        pathext = fields[4]
    );
    assert_eq!(fields[5], fields[6]);
    assert_eq!(fields[7], expected_home);
    assert_eq!(fields[8], expected_home);
    assert_eq!(fields[9], expected_appdata);
    assert_eq!(fields[10], expected_local_appdata);
    for (index, key) in machine_keys.iter().enumerate() {
        let expected = config
            .inherited_env
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(key))
            .map(|(_, value)| value.as_str())
            .unwrap_or_default();
        assert_eq!(
            fields[11 + index],
            expected,
            "machine environment key {key}"
        );
    }
}

#[cfg(windows)]
#[test]
fn windows_s11_6_case_insensitive_reserved_environment_overrides_are_config_invalid() {
    for key in ["pAtH", "hOmE", "UserProfile"] {
        let runtime = common::TestRuntime::new().unwrap();
        let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("reserved-env");
        let mut launch = common::gate_launch(&runtime, "Write-Output should-not-run");
        launch.env.insert(key.into(), "C:\\untrusted".into());
        common::write_launch(&runtime_dir, &launch).unwrap();
        let config = common::daemon_config(&runtime).unwrap();
        let terminal = common::run_wrapper(runtime_dir.join("launch.json"), &config).unwrap();
        assert!(
            terminal
                .failure_markers
                .contains(&thala_domain::agent::FailureMarker::ConfigInvalid),
            "reserved key {key} did not produce ConfigInvalid"
        );
    }

    let runtime = common::TestRuntime::new().unwrap();
    let runtime_dir =
        std::path::Path::new(&runtime.paths.runtime_root).join("required-reserved-env");
    let mut launch = common::gate_launch(&runtime, "cargo test --tests");
    launch.kind = thala_domain::job::LaunchKind::Gate {
        gate: thala_domain::gate::GateIdentity(thala_domain::digest::Digest::of(&"reserved-env")),
        command: "cargo test --tests".into(),
        required_environment: "pAtH=untrusted".into(),
        runner: Some(thala_domain::agent::GateRunnerKind::CargoTest),
    };
    common::write_launch(&runtime_dir, &launch).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let terminal = common::run_wrapper(runtime_dir.join("launch.json"), &config).unwrap();
    assert!(
        terminal
            .failure_markers
            .contains(&thala_domain::agent::FailureMarker::ConfigInvalid),
        "required_environment PATH alias did not produce ConfigInvalid"
    );
}

#[cfg(unix)]
#[test]
fn linux_s12_6_required_environment_reserved_keys_are_config_invalid() {
    for (key, value) in [
        ("PATH", "/usr/local/bin"),
        ("path", "/usr/local/bin"),
        ("HOME", "/root"),
        ("CARGO_TARGET_DIR", "/tmp/shared"),
        ("THALA_JOB", "x"),
        ("Thala_Skills_Dir", "x"),
        ("thala_anything", "x"),
    ] {
        let runtime = common::TestRuntime::new().unwrap();
        let runtime_dir =
            std::path::Path::new(&runtime.paths.runtime_root).join("required-reserved");
        let mut launch = common::gate_launch(&runtime, "cargo test --tests");
        launch.kind = thala_domain::job::LaunchKind::Gate {
            gate: thala_domain::gate::GateIdentity(thala_domain::digest::Digest::of(
                &"required-reserved-env",
            )),
            command: "cargo test --tests".into(),
            required_environment: format!("{key}={value}"),
            runner: Some(thala_domain::agent::GateRunnerKind::CargoTest),
        };
        common::write_launch(&runtime_dir, &launch).unwrap();
        let config = common::daemon_config(&runtime).unwrap();
        let terminal = common::run_wrapper(runtime_dir.join("launch.json"), &config).unwrap();
        assert!(
            terminal
                .failure_markers
                .contains(&thala_domain::agent::FailureMarker::ConfigInvalid),
            "required_environment key {key} was not rejected"
        );
    }
}

#[cfg(windows)]
#[test]
fn windows_gate_exit_fidelity_pwsh_native() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("pwsh-exit");
    let script = "cmd /c exit 17; cmd /c exit 0; exit $LASTEXITCODE";
    let launch = common::gate_launch(&runtime, script);
    common::write_launch(&runtime_dir, &launch).unwrap();
    let terminal = common::run_wrapper(runtime_dir.join("launch.json"), &config).unwrap();
    assert_ne!(terminal.exit_code, Some(0));
}

#[cfg(windows)]
#[test]
fn windows_powershell_5_refused_for_gate() {
    assert!(thala_daemon::wrapper::powershell_gate_supported("5.1.19041").is_err());
    assert!(thala_daemon::wrapper::powershell_gate_supported("7.3.12").is_err());
    assert!(thala_daemon::wrapper::powershell_gate_supported("7.4.0").is_ok());
}
