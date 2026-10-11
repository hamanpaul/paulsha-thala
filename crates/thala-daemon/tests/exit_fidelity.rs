#![cfg(feature = "test-support")]

mod common;

#[cfg(unix)]
#[test]
fn s12_6_gate_exit_fidelity_bash_sequence_and_pipeline() {
    let cases = [
        ("false; echo done", false),
        ("false | cat", false),
        ("exit 3", false),
    ];
    for (script, success) in cases {
        let status = thala_daemon::wrapper::run_shell_script("bash", script, None).unwrap();
        assert_eq!(status.success(), success, "script {script:?}");
    }
    assert_eq!(
        thala_daemon::wrapper::run_shell_script("bash", "exit 3", None)
            .unwrap()
            .code(),
        Some(3)
    );
}

#[cfg(unix)]
#[test]
fn linux_s12_6_job_runs_in_platform_shell() {
    let runtime = common::TestRuntime::new().unwrap();
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("shell-job");
    let launch = common::gate_launch(&runtime, "printf '%s' \"$0\"");
    common::write_launch(&runtime_dir, &launch).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let terminal =
        thala_daemon::wrapper::run_wrapper(runtime_dir.join("launch.json"), &config).unwrap();
    assert_eq!(terminal.exit_code, Some(0));
    assert_eq!(
        std::fs::read_to_string(runtime_dir.join("stdout.log")).unwrap(),
        format!("thala-job-{}", launch.nonce)
    );
}

#[cfg(windows)]
#[test]
fn windows_s12_6_job_runs_in_platform_shell() {
    let runtime = common::TestRuntime::new().unwrap();
    let launch = common::gate_launch(&runtime, "Write-Output platform-shell");
    assert_eq!(launch.shell, thala_domain::job::Shell::PowerShell);
    assert_eq!(launch.shell_program, "pwsh");
    assert!(thala_daemon::wrapper::run_shell_script(
        &launch.shell_program,
        "Write-Output platform-shell",
        None
    )
    .unwrap()
    .success());
}

#[cfg(windows)]
#[test]
fn windows_gate_exit_fidelity_pwsh_native() {
    let script = "$ErrorActionPreference='Stop'; $PSNativeCommandUseErrorActionPreference=$true; cmd /c exit 1; Write-Output done; exit $LASTEXITCODE";
    let status = thala_daemon::wrapper::run_shell_script("pwsh", script, None).unwrap();
    assert!(!status.success());
}

#[cfg(windows)]
#[test]
fn windows_powershell_5_refused_for_gate() {
    assert!(thala_daemon::wrapper::powershell_gate_supported("5.1.19041").is_err());
    assert!(thala_daemon::wrapper::powershell_gate_supported("7.3.12").is_err());
    assert!(thala_daemon::wrapper::powershell_gate_supported("7.4.0").is_ok());
}
