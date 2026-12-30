use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use thala_domain::agent::{
    BuildInputKind, BuildLocationFacts, ExecutedArtifact, FailureMarker, HarnessKind,
};
use thala_domain::digest::Digest;
use thala_domain::job::{
    CancelIntent, CancelReason, LaunchKind, LaunchRecord, ProcessTreeRef, RuntimeEnvelope,
    RuntimeRecord, TerminalRecord, TrackedFileBaseline, WorkspaceCheckFacts,
};
use thala_domain::persona::Persona;

use crate::agents::CollectedFacts;
use crate::config::DaemonConfig;

type GateRunnerFacts = (Option<Vec<ExecutedArtifact>>, Option<bool>, Option<bool>);
type WorktreeMeasurement = (
    Option<BuildLocationFacts>,
    Option<WorkspaceCheckFacts>,
    BTreeSet<FailureMarker>,
    Vec<String>,
);

#[cfg(windows)]
const WINDOWS_MACHINE_ENVIRONMENT_KEYS: [&str; 12] = [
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

/// Run one wrapper attempt using only the injected configuration and launch record.
pub fn run_wrapper(
    launch_path: impl AsRef<Path>,
    config: &DaemonConfig,
    process_args: &[String],
) -> io::Result<TerminalRecord> {
    let launch_path = launch_path.as_ref();
    let launch: LaunchRecord = crate::envelope_io::read_json(launch_path)?;
    let runtime_dir = launch_path
        .parent()
        .ok_or_else(|| invalid_input("launch path has no parent"))?;
    let launch_failures = launch_validation_failures(&launch, launch_path, process_args, config);
    if !launch_failures.is_empty() {
        for failure in &launch_failures {
            report_config_invalid(failure);
        }
        report_launch_identity(&launch);
        let terminal = config_invalid_terminal(&launch);
        crate::envelope_io::write_json_atomic(runtime_dir.join("terminal.json"), &terminal)?;
        set_terminal_permissions(&runtime_dir.join("terminal.json"), &launch, config)?;
        return Ok(terminal);
    }

    #[cfg(windows)]
    let _job_handle = crate::platform::windows::attach_current_wrapper_to_job(
        &crate::platform::windows::job_object_name(&launch),
    )?;

    let pid = std::process::id();
    let process_start_time = crate::platform::process_start_time(pid)?;
    let process_tree = process_tree_ref(&launch);
    let runtime = RuntimeRecord {
        format_version: launch.format_version,
        job: launch.job.clone(),
        envelope: RuntimeEnvelope {
            runtime_instance_id: launch.runtime_instance_id.clone(),
            pid: u64::from(pid),
            process_start_time,
            process_group_id: u64::from(pid),
            nonce: launch.nonce.clone(),
        },
        resolved_agent_model: launch.agent_model.clone(),
        process_tree,
        isolation: launch.isolation,
        launched_unix: now_unix(),
    };
    write_with_crash_point(
        &runtime_dir.join("runtime.json"),
        &runtime,
        crate::crash_point::CrashPoint::WrapperRuntimeTmpWritten,
    )?;
    set_runtime_permissions(
        &runtime_dir.join("runtime.json"),
        runtime_dir,
        &launch,
        config,
    )?;
    crate::crash_point::crash_point(crate::crash_point::CrashPoint::WrapperAfterRuntimeJson);
    let stdout_path = runtime_dir.join("stdout.log");
    let stderr_path = runtime_dir.join("stderr.log");
    let mut stdout_log = crate::envelope_io::append_log(&stdout_path)?;
    let mut stderr_log = crate::envelope_io::append_log(&stderr_path)?;
    // open(0640) is filtered by the inherited umask (0077 in the container).
    // Apply the runtime contract explicitly before handing writable fds to the job.
    set_runtime_permissions(&stdout_path, runtime_dir, &launch, config)?;
    set_runtime_permissions(&stderr_path, runtime_dir, &launch, config)?;
    let (worktree_fresh_at_launch, launch_measurement_diagnostic) =
        measure_worktree_fresh_at_launch(&launch, config);
    if let Some(diagnostic) = launch_measurement_diagnostic {
        write_measurement_diagnostics(&mut stderr_log, &[diagnostic])?;
    }
    let mut build_runner = None;
    let mut collected = empty_collected_facts();

    let (exit_code, timed_out, stragglers_killed) = match &launch.kind {
        LaunchKind::Gate {
            runner: Some(_), ..
        } => {
            let (exit, timed_out, artifacts, build_succeeded, artifacts_verified, count) =
                crate::gate_runner::run_gate(
                    &launch,
                    config,
                    runtime_dir,
                    &mut stdout_log,
                    &mut stderr_log,
                )?;
            build_runner = Some((artifacts, build_succeeded, artifacts_verified));
            let scope_path = runtime_dir.join("gate-scope.json");
            if scope_path.exists() {
                let scope: serde_json::Value = crate::envelope_io::read_json(scope_path)?;
                collected.payload = Some(serde_json::json!({"gate_scope": scope}));
            }

            (exit, timed_out, count)
        }
        LaunchKind::Gate {
            command,
            runner: None,
            ..
        } => {
            let script = shell_contract(&launch, config, command)?;
            let mut child = job_shell_command(&launch, config, &script)?;
            configure_child(&mut child, &launch, config, runtime_dir)?;
            let (exit, timed_out) = run_child(
                &mut child,
                &launch,
                runtime_dir,
                &mut stdout_log,
                &mut stderr_log,
                None,
            )?;
            let count = crate::platform::reap_current_tree_stragglers(
                &launch,
                config.straggler_grace_secs,
            )?;
            (exit, timed_out, count)
        }
        LaunchKind::Harness => {
            let harness = match launch.agent_model.harness.as_str() {
                "codex" => HarnessKind::Codex,
                "claude" => HarnessKind::Claude,
                "agy" => HarnessKind::Agy,
                "pi" => HarnessKind::Pi,
                "copilot" => HarnessKind::Copilot,
                _ => return Err(invalid_input("launch agent model has unknown harness")),
            };
            let table = config
                .harness_tables
                .iter()
                .find(|table| table.harness == harness)
                .ok_or_else(|| invalid_input("harness command table is not loaded"))?;
            let fake_harness = launch.env.get("THALA_FAKE_AS").is_some_and(|value| {
                value
                    == match harness {
                        HarnessKind::Codex => "codex",
                        HarnessKind::Claude => "claude",
                        HarnessKind::Agy => "agy",
                        HarnessKind::Pi => "pi",
                        HarnessKind::Copilot => "copilot",
                    }
            });
            let Some(adapter) = crate::agents::adapter_for(harness, fake_harness, table) else {
                report_config_invalid(&format!(
                    "harness_adapter: no command adapter for {harness:?}"
                ));
                let terminal = config_invalid_terminal(&launch);
                crate::envelope_io::write_json_atomic(
                    runtime_dir.join("terminal.json"),
                    &terminal,
                )?;
                set_terminal_permissions(&runtime_dir.join("terminal.json"), &launch, config)?;
                return Ok(terminal);
            };
            let mut command = harness_shell_command(&launch, config)?;
            configure_child(&mut command, &launch, config, runtime_dir)?;
            let prompt = match open_prompt(&runtime_dir.join("prompt.md")) {
                Ok(prompt) => prompt,
                Err(error) => {
                    report_config_invalid(&format!(
                        "prompt_file: prompt.md could not be opened: {error}"
                    ));
                    let terminal = config_invalid_terminal(&launch);
                    crate::envelope_io::write_json_atomic(
                        runtime_dir.join("terminal.json"),
                        &terminal,
                    )?;
                    set_terminal_permissions(&runtime_dir.join("terminal.json"), &launch, config)?;
                    return Ok(terminal);
                }
            };
            let (exit, timed_out) = run_child(
                &mut command,
                &launch,
                runtime_dir,
                &mut stdout_log,
                &mut stderr_log,
                Some(prompt),
            )?;
            let count = crate::platform::reap_current_tree_stragglers(
                &launch,
                config.straggler_grace_secs,
            )?;
            collected = adapter.collect(
                &stdout_path.to_string_lossy(),
                &stderr_path.to_string_lossy(),
                &Path::new(&launch.job_home)
                    .join("payload.json")
                    .to_string_lossy(),
            );
            if harness == HarnessKind::Codex && exit != Some(0) {
                crate::agents::codex::record_usage_limit(
                    &mut collected,
                    &stdout_path.to_string_lossy(),
                    &Path::new(&launch.job_home)
                        .join("payload.json")
                        .to_string_lossy(),
                    &mut stderr_log,
                    crate::discovery::now_unix(),
                )?;
            }
            let mechanically_observed = table.skill_usage_reporting.then(|| {
                crate::discovery::mechanically_observed_skills_from_path(
                    harness,
                    &stdout_path,
                    Path::new(&launch.skill_mount),
                    &launch.materialized_skills,
                    Some(Path::new(
                        launch.worktree_path.as_deref().unwrap_or(&launch.job_home),
                    )),
                )
            });
            adopt_mechanically_observed_skills(
                &mut collected,
                harness,
                mechanically_observed.flatten(),
                table.skill_usage_reporting,
            );
            if payload_is_unparseable(&Path::new(&launch.job_home).join("payload.json"), &launch) {
                collected
                    .failure_markers
                    .insert(FailureMarker::OutputUnparseable);
                collected.payload = None;
                collected.observed_agent_model = None;
                collected.used_skills.clear();
                collected.skill_usage_reported = false;
            }
            (exit, timed_out, count)
        }
    };

    let (build_location, workspace_check) = if launch.worktree_path.is_some() {
        match measure_worktree(
            &launch,
            config,
            runtime_dir,
            build_runner,
            worktree_fresh_at_launch,
        ) {
            Ok((build_location, workspace_check, failures, diagnostics)) => {
                collected.failure_markers.extend(failures);
                write_measurement_diagnostics(&mut stderr_log, &diagnostics)?;
                (build_location, workspace_check)
            }
            Err(error) => {
                write_measurement_diagnostics(
                    &mut stderr_log,
                    &[format!("worktree measurement failed: {error}")],
                )?;
                collected
                    .failure_markers
                    .insert(FailureMarker::OutputUnparseable);
                (None, None)
            }
        }
    } else {
        (None, None)
    };
    let measured_skills = if launch.isolation == thala_domain::job::JobIsolation::UidSeparated {
        crate::skills::skills_after_uid_separated(
            Path::new(&launch.skill_mount),
            &launch.materialized_skills,
        )
    } else {
        crate::skills::skills_after(Path::new(&launch.skill_mount), &launch.materialized_skills)
    };
    let skills_after = measured_skills.unwrap_or_else(|_| {
        let sentinel = Digest::of(&"thala-skill-measurement-failed");
        launch
            .materialized_skills
            .iter()
            .map(|(name, _)| (name.clone(), sentinel))
            .collect()
    });
    let terminal = TerminalRecord {
        format_version: launch.format_version,
        job: launch.job.clone(),
        runtime_instance_id: launch.runtime_instance_id.clone(),
        nonce: launch.nonce.clone(),
        exit_code,
        timed_out: timed_out || cancel_is_timeout(&runtime_dir.join("cancel.json")),
        stragglers_killed,
        rate_limit_retry_after_secs: collected.rate_limit_retry_after_secs,
        quota_windows: crate::harvest::rollout_quota_windows(
            runtime_dir,
            &launch,
            runtime.launched_unix,
        )
        .into_iter()
        .chain(collected.quota_windows)
        .collect(),
        observed_agent_model: collected.observed_agent_model,
        payload: collected.payload,
        failure_markers: collected.failure_markers,
        used_skills: collected.used_skills,
        skill_usage_reported: collected.skill_usage_reported,
        skills_after,
        build_location,
        workspace_check,
    };
    #[cfg(windows)]
    let terminal = {
        let mut terminal = terminal;
        normalize_terminal_paths(&mut terminal);
        terminal
    };
    write_with_crash_point(
        &runtime_dir.join("terminal.json"),
        &terminal,
        crate::crash_point::CrashPoint::WrapperTerminalTmpWritten,
    )?;
    set_terminal_permissions(&runtime_dir.join("terminal.json"), &launch, config)?;
    Ok(terminal)
}

/// Runs each launch-validation check separately and returns one `check: detail` entry per failed
/// check. Later checks still run after an earlier failure, so the diagnostic names every failure.
fn launch_validation_failures(
    launch: &LaunchRecord,
    launch_path: &Path,
    process_args: &[String],
    config: &DaemonConfig,
) -> Vec<String> {
    let mut failures = Vec::new();
    if uses_attempt_object_context(launch, config.deployment)
        && !container_uid_allowed(launch.isolation, launch.uid_gid, config.core_uid)
    {
        failures.push("UID separation is required for every container job".into());
    }
    if let Some(detail) = wrapper_invocation_violation(
        launch.format_version,
        &launch.nonce,
        launch_path,
        process_args,
    ) {
        failures.push(format!("wrapper_invocation: {detail}"));
    }
    if let Err(error) = config.validate_for_launch(launch) {
        failures.push(format!("config.validate_for_launch: {error}"));
    }
    if let Err(error) = validate_launch_environment(launch) {
        failures.push(format!("launch_environment: {error}"));
    }
    if let Some(detail) = harness_launch_violation(launch, config) {
        failures.push(format!("harness_launch_configuration: {detail}"));
    }
    if let Err(error) = crate::gate_runner::validate_launch_record(launch) {
        failures.push(format!("gate_launch_record: {error}"));
    }
    if let Some(detail) = shell_launcher_violation(launch) {
        failures.push(format!("shell_program: {detail}"));
    }
    failures
}

fn container_uid_allowed(
    isolation: thala_domain::job::JobIsolation,
    identity: Option<(u32, u32)>,
    core: Option<(u32, u32)>,
) -> bool {
    matches!((isolation, identity, core),
        (thala_domain::job::JobIsolation::UidSeparated, Some((uid, gid)), Some((core_uid, _)))
            if uid != 0 && uid != core_uid && gid == uid)
}

/// A Bash job on Windows must not run the WSL launcher from `System32`, which has no Git for
/// Windows distribution behind it. The daemon never writes such a launch record; this is the
/// wrapper-side guard for one written by another path.
fn shell_launcher_violation(launch: &LaunchRecord) -> Option<String> {
    if cfg!(windows)
        && matches!(launch.shell, thala_domain::job::Shell::Bash)
        && crate::launch::is_windows_system_launcher_path(Path::new(&launch.shell_program))
    {
        return Some(format!(
            "Bash shell_program {} is a Windows system launcher, not a Git for Windows bash",
            launch.shell_program
        ));
    }
    None
}

/// Writes one diagnostic line for a config_invalid decision to the wrapper's stderr. The daemon
/// captures that stream in `wrapper.stderr.log`; credential-like values such as the nonce are never
/// written.
fn report_config_invalid(detail: &str) {
    let _ = writeln!(
        io::stderr().lock(),
        "thala wrapper config_invalid: {detail}"
    );
}

/// Names the launch file this wrapper actually read and the wrapper's process id, so each
/// config_invalid line can be matched to the runtime instance it belonged to. A nonce mismatch
/// means `launch.json` was replaced after this process was spawned. The nonce itself is never
/// written.
fn report_launch_identity(launch: &LaunchRecord) {
    let _ = writeln!(
        io::stderr().lock(),
        "thala wrapper launch_identity: job={}@{} runtime_instance_id={} wrapper_pid={}",
        launch.job.job,
        launch.job.attempt,
        launch.runtime_instance_id,
        std::process::id()
    );
}

fn config_invalid_terminal(launch: &LaunchRecord) -> TerminalRecord {
    TerminalRecord {
        format_version: launch.format_version,
        job: launch.job.clone(),
        runtime_instance_id: launch.runtime_instance_id.clone(),
        nonce: launch.nonce.clone(),
        exit_code: Some(101),
        timed_out: false,
        stragglers_killed: 0,
        rate_limit_retry_after_secs: None,
        quota_windows: Vec::new(),
        observed_agent_model: None,
        payload: None,
        failure_markers: BTreeSet::from([FailureMarker::ConfigInvalid]),
        used_skills: Vec::new(),
        skill_usage_reported: false,
        skills_after: Vec::new(),
        build_location: None,
        workspace_check: None,
    }
}

/// Returns why the wrapper invocation is invalid, or `None` when it is valid. Argument values are not
/// echoed: the `--thala-nonce=` argument carries a credential-like token.
fn wrapper_invocation_violation(
    format_version: u32,
    nonce: &str,
    launch_path: &Path,
    process_args: &[String],
) -> Option<String> {
    if format_version != 1 {
        return Some(format!(
            "unsupported launch format_version {format_version}"
        ));
    }
    let process_args = if process_args.first().is_some_and(|argument| {
        Path::new(argument).file_name().is_some_and(|name| {
            name.to_string_lossy().eq_ignore_ascii_case("thala-daemon")
                || name
                    .to_string_lossy()
                    .eq_ignore_ascii_case("thala-daemon.exe")
        })
    }) {
        &process_args[1..]
    } else {
        process_args
    };
    if process_args.len() != 6 {
        return Some(format!(
            "expected 6 arguments after the binary name, found {}",
            process_args.len()
        ));
    }
    if process_args[0] != "job-wrapper" {
        return Some("first argument is not job-wrapper".into());
    }
    if process_args[1] != "--launch" {
        return Some("second argument is not --launch".into());
    }
    if process_args[2] != launch_path.to_string_lossy() {
        return Some(format!(
            "--launch value does not match launch path \"{}\"",
            launch_path.to_string_lossy()
        ));
    }
    if process_args[3] != "--config" {
        return Some("fourth argument is not --config".into());
    }
    if process_args[4].trim().is_empty() {
        return Some("--config value is empty".into());
    }
    if process_args[5] != format!("--thala-nonce={nonce}") {
        return Some("last argument does not match the launch nonce".into());
    }
    if process_args
        .iter()
        .filter(|argument| argument.starts_with("--thala-nonce="))
        .count()
        != 1
    {
        return Some("--thala-nonce must appear exactly once".into());
    }
    None
}

#[cfg(test)]
fn wrapper_invocation_valid(
    format_version: u32,
    nonce: &str,
    launch_path: &Path,
    process_args: &[String],
) -> bool {
    wrapper_invocation_violation(format_version, nonce, launch_path, process_args).is_none()
}

fn validate_launch_environment(launch: &LaunchRecord) -> io::Result<()> {
    for key in launch.env.keys() {
        let normalized = key.to_ascii_lowercase();
        if normalized.starts_with("thala_") {
            #[cfg(feature = "test-support")]
            if normalized.starts_with("thala_fake_") {
                continue;
            }
            return Err(invalid_data(format!(
                "launch.env cannot provide reserved daemon environment key {key:?}"
            )));
        }
    }
    #[cfg(windows)]
    {
        for key in launch.env.keys() {
            if is_windows_reserved_environment_key(key) {
                return Err(invalid_data(format!(
                    "launch.env cannot override reserved Windows environment key {key:?}"
                )));
            }
        }
    }
    #[cfg(not(windows))]
    let _ = launch;
    Ok(())
}

/// Returns why the harness launch configuration is invalid, or `None` when argv[0] is the configured
/// harness executable.
fn harness_launch_violation(launch: &LaunchRecord, config: &DaemonConfig) -> Option<String> {
    if !matches!(&launch.kind, LaunchKind::Harness) {
        return None;
    }
    let harness = match launch.agent_model.harness.as_str() {
        "codex" => HarnessKind::Codex,
        "claude" => HarnessKind::Claude,
        "agy" => HarnessKind::Agy,
        "pi" => HarnessKind::Pi,
        "copilot" => HarnessKind::Copilot,
        other => return Some(format!("unknown harness \"{other}\"")),
    };
    let Some(configured) = config.harness_executables.get(&harness) else {
        return Some(format!("no configured executable for {harness:?}"));
    };
    let Some(argument) = launch.argv.first() else {
        return Some("launch argv is empty".into());
    };
    if !Path::new(configured).is_absolute() {
        return Some(format!(
            "configured executable \"{configured}\" is not absolute"
        ));
    }
    if !Path::new(argument).is_absolute() {
        return Some(format!("argv[0] \"{argument}\" is not absolute"));
    }
    if !crate::config::canonical_paths_match(Path::new(argument), Path::new(configured)) {
        return Some(format!(
            "argv[0] \"{argument}\" does not match configured executable \"{configured}\""
        ));
    }
    None
}

#[cfg(windows)]
pub(crate) fn is_windows_reserved_environment_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    if key.starts_with("thala_") {
        #[cfg(feature = "test-support")]
        if key.starts_with("thala_fake_") {
            return false;
        }
        return true;
    }
    matches!(
        key.as_str(),
        "path"
            | "home"
            | "userprofile"
            | "systemroot"
            | "windir"
            | "comspec"
            | "pathext"
            | "temp"
            | "tmp"
            | "appdata"
            | "localappdata"
            | "systemdrive"
            | "programfiles"
            | "programfiles(x86)"
            | "programw6432"
            | "programdata"
            | "commonprogramfiles"
            | "commonprogramfiles(x86)"
            | "commonprogramw6432"
            | "allusersprofile"
            | "processor_architecture"
            | "number_of_processors"
            | "os"
            | "cargo_target_dir"
            | "pythondontwritebytecode"
    )
}

#[cfg(windows)]
fn normalize_terminal_paths(terminal: &mut TerminalRecord) {
    if let Some(workspace_check) = &mut terminal.workspace_check {
        workspace_check.worktrees_after = workspace_check
            .worktrees_after
            .iter()
            .map(|path| {
                crate::config::canonical_windows_path_for_display(Path::new(path))
                    .ok()
                    .map(|path| path.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.clone())
            })
            .collect();
        let seed_digests = std::mem::take(&mut workspace_check.seed_digests_after);
        workspace_check.seed_digests_after = seed_digests
            .into_iter()
            .map(|(path, digest)| {
                let normalized = Path::new(&path)
                    .is_absolute()
                    .then(|| {
                        crate::config::canonical_windows_path_for_display(Path::new(&path)).ok()
                    })
                    .flatten()
                    .map(|path| path.to_string_lossy().into_owned())
                    .unwrap_or(path);
                (normalized, digest)
            })
            .collect();
    }
}

#[cfg(unix)]
fn set_runtime_permissions(
    runtime_path: &Path,
    runtime_dir: &Path,
    launch: &LaunchRecord,
    config: &DaemonConfig,
) -> io::Result<()> {
    if launch.isolation != thala_domain::job::JobIsolation::UidSeparated {
        return Ok(());
    }
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let (_, core_gid) = config.core_uid.ok_or_else(|| {
        invalid_input("core_uid is required for UID-separated runtime permissions")
    })?;
    let directory_owner = fs::metadata(runtime_dir)?.uid();
    crate::platform::unix::set_owner(runtime_dir, directory_owner, core_gid)?;
    fs::set_permissions(runtime_dir, fs::Permissions::from_mode(0o2750))?;
    let file_owner = fs::metadata(runtime_path)?.uid();
    crate::platform::unix::set_owner(runtime_path, file_owner, core_gid)?;
    fs::set_permissions(runtime_path, fs::Permissions::from_mode(0o640))
}

#[cfg(not(unix))]
fn set_runtime_permissions(
    _runtime_path: &Path,
    _runtime_dir: &Path,
    _launch: &LaunchRecord,
    _config: &DaemonConfig,
) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn set_terminal_permissions(
    terminal_path: &Path,
    launch: &LaunchRecord,
    config: &DaemonConfig,
) -> io::Result<()> {
    if launch.isolation != thala_domain::job::JobIsolation::UidSeparated {
        return Ok(());
    }
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let (_, core_gid) = config.core_uid.ok_or_else(|| {
        invalid_input("core_uid is required for UID-separated terminal permissions")
    })?;
    let owner = fs::metadata(terminal_path)?.uid();
    crate::platform::unix::set_owner(terminal_path, owner, core_gid)?;
    fs::set_permissions(terminal_path, fs::Permissions::from_mode(0o640))
}

#[cfg(not(unix))]
fn set_terminal_permissions(
    _terminal_path: &Path,
    _launch: &LaunchRecord,
    _config: &DaemonConfig,
) -> io::Result<()> {
    Ok(())
}

pub fn powershell_gate_supported(version: &str) -> Result<(), String> {
    let mut parts = version.trim().split('.');
    let major = parts
        .next()
        .and_then(|part| part.parse::<u32>().ok())
        .unwrap_or(0);
    let minor = parts
        .next()
        .and_then(|part| part.parse::<u32>().ok())
        .unwrap_or(0);
    if major > 7 || (major == 7 && minor >= 4) {
        Ok(())
    } else {
        Err(format!("PowerShell >= 7.4 is required (found {version})"))
    }
}

fn process_tree_ref(launch: &LaunchRecord) -> ProcessTreeRef {
    #[cfg(unix)]
    {
        let _ = launch;
        ProcessTreeRef::ProcessGroup {
            pgid: u64::from(std::process::id()),
        }
    }
    #[cfg(windows)]
    {
        ProcessTreeRef::JobObject {
            name: crate::platform::windows::job_object_name(launch),
        }
    }
}

fn shell_contract(
    launch: &LaunchRecord,
    config: &DaemonConfig,
    command: &str,
) -> io::Result<String> {
    match launch.shell {
        thala_domain::job::Shell::Bash => Ok(format!("set -euo pipefail\n{command}")),
        thala_domain::job::Shell::PowerShell => {
            let environment = job_environment_values(launch, config, &[])?;
            ensure_powershell_supported(&launch.shell_program, &environment)?;
            Ok(format!(
                "$ErrorActionPreference='Stop'; $PSNativeCommandUseErrorActionPreference=$true; {command}; exit $LASTEXITCODE"
            ))
        }
    }
}

fn job_shell_command(
    launch: &LaunchRecord,
    config: &DaemonConfig,
    script: &str,
) -> io::Result<Command> {
    match launch.shell {
        thala_domain::job::Shell::Bash => {
            let mut command = Command::new(&launch.shell_program);
            command.args([
                "--noprofile",
                "--norc",
                "-c",
                script,
                &format!("thala-job-{}", launch.nonce),
            ]);
            Ok(command)
        }
        thala_domain::job::Shell::PowerShell => {
            let environment = job_environment_values(launch, config, &[])?;
            powershell_command(&launch.shell_program, script, &environment)
        }
    }
}

fn harness_shell_command(launch: &LaunchRecord, config: &DaemonConfig) -> io::Result<Command> {
    if !launch
        .argv
        .first()
        .is_some_and(|executable| Path::new(executable).is_absolute())
    {
        return Err(invalid_input(
            "launch argv[0] must be an absolute harness executable",
        ));
    }
    let shell_zero = format!("thala-job-{}", launch.nonce);
    match launch.shell {
        thala_domain::job::Shell::Bash => {
            #[cfg(feature = "test-support")]
            let script = "set -euo pipefail\nexport THALA_FAKE_SHELL_ZERO=\"$0\"\nexec \"$@\"";
            #[cfg(not(feature = "test-support"))]
            let script = "set -euo pipefail\nexec \"$@\"";
            let mut command = Command::new(&launch.shell_program);
            command
                .args(["--noprofile", "--norc", "-c", script, &shell_zero])
                .args(&launch.argv);
            Ok(command)
        }
        thala_domain::job::Shell::PowerShell => {
            let environment = job_environment_values(launch, config, &[])?;
            let arguments = launch
                .argv
                .iter()
                .map(|argument| powershell_string_literal(argument))
                .collect::<Vec<_>>()
                .join(", ");
            let mut script = format!(
                "$ErrorActionPreference='Stop'; $PSNativeCommandUseErrorActionPreference=$false; $jobArgv=@({arguments}); $program=$jobArgv[0]; $jobArgs=@($jobArgv | Select-Object -Skip 1); "
            );
            #[cfg(feature = "test-support")]
            script.push_str(&format!(
                "$env:THALA_FAKE_SHELL_ZERO={}; ",
                powershell_string_literal(&shell_zero)
            ));
            script.push_str(
                "& $program @jobArgs; $nativeExitCode=$LASTEXITCODE; if ($null -eq $nativeExitCode) { exit 0 }; exit $nativeExitCode",
            );
            powershell_command(&launch.shell_program, &script, &environment)
        }
    }
}

fn powershell_string_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn powershell_command(
    program: &str,
    script: &str,
    environment: &BTreeMap<String, String>,
) -> io::Result<Command> {
    ensure_powershell_supported(program, environment)?;
    let script = if cfg!(windows) {
        environment
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case("PATH"))
            .map(|(_, path)| {
                let escaped_path = path.replace('\'', "''");
                format!("$env:PATH = '{escaped_path}'; {script}")
            })
            .unwrap_or_else(|| script.to_owned())
    } else {
        script.to_owned()
    };
    let mut command = Command::new(program);
    command.args([
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        &script,
    ]);
    Ok(command)
}

fn ensure_powershell_supported(
    program: &str,
    environment: &BTreeMap<String, String>,
) -> io::Result<()> {
    let output = Command::new(program)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$PSVersionTable.PSVersion.ToString()",
        ])
        .env_clear()
        .envs(environment)
        .output()?;
    if !output.status.success() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "PowerShell version query failed for {} with {}; stdout: {}; stderr: {}",
                program,
                output.status,
                String::from_utf8_lossy(&output.stdout).trim(),
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        ));
    }
    let version = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    powershell_gate_supported(&version)
        .map_err(|message| io::Error::new(io::ErrorKind::Unsupported, message))
}

fn configure_child(
    command: &mut Command,
    launch: &LaunchRecord,
    config: &DaemonConfig,
    runtime_dir: &Path,
) -> io::Result<()> {
    let cwd = launch.worktree_path.as_deref().unwrap_or(&launch.job_home);
    command.current_dir(cwd);
    // agent job 與沒有 runner 的 shell gate 共用 CargoTest gate 的併行上限；
    // UID 隔離時另關閉 incremental 與 debug，降低 target 峰值。
    configure_job_environment(
        command,
        launch,
        config,
        &crate::gate_runner::container_cargo_pairs(uses_attempt_object_context(
            launch,
            config.deployment,
        )),
    )?;
    let _ = runtime_dir;
    Ok(())
}

pub(crate) fn configure_job_environment(
    command: &mut Command,
    launch: &LaunchRecord,
    config: &DaemonConfig,
    extra_environment: &[(String, String)],
) -> io::Result<()> {
    let vendor = match config.deployment {
        crate::config::DeploymentKind::Container => {
            Some((Path::new(CONTAINER_CARGO_VENDOR).to_path_buf(), "容器"))
        }
        crate::config::DeploymentKind::Local if config.seeds_builtin_release() => Some((
            Path::new(&config.paths.program_root).join("cargo-vendor"),
            "受管 Local",
        )),
        _ => None,
    };
    configure_cargo_vendor(
        launch,
        vendor
            .as_ref()
            .map(|(path, label)| (path.as_path(), *label)),
    )?;
    let environment = job_environment_values(launch, config, extra_environment)?;
    command.env_clear().envs(environment);
    if let Some((uid, gid)) = launch.uid_gid {
        #[cfg(unix)]
        {
            if let Some(limit) = config.job_task_limit {
                // 上限以 job 執行的 UID 計算。容器 pids 上限與直接部署的 TasksMax 不變；
                // 每 job 上限乘以並行數，加 daemon 與 Core 保留量，不得超過 runtime 上限，
                // 此數值關係由部署設定決定。
                crate::platform::unix::configure_job_task_limit(command, limit);
            }
            if uses_attempt_object_context(launch, config.deployment) {
                // 容器與持有租約的 Local job 必須清除輔助群組；M3 persona 維持原行為。
                crate::platform::unix::apply_container_job_credentials(command, uid, gid);
            } else {
                use std::os::unix::process::CommandExt;
                command.uid(uid).gid(gid);
            }
        }
        // Windows 不設定 RLIMIT_NPROC。
        #[cfg(not(unix))]
        let _ = (uid, gid, config);
    }
    Ok(())
}

#[cfg(all(feature = "test-support", unix))]
pub fn test_configure_job_environment(
    command: &mut Command,
    launch: &LaunchRecord,
    config: &DaemonConfig,
) -> io::Result<()> {
    configure_job_environment(command, launch, config, &[])
}

// 容器沿用 R34 image 契約；受管 Local 從 program_root 推導，非受管 Local 不寫設定。
const CONTAINER_CARGO_VENDOR: &str = "/opt/thala/cargo-vendor";

fn configure_cargo_vendor(launch: &LaunchRecord, vendor: Option<(&Path, &str)>) -> io::Result<()> {
    let Some((vendor, deployment)) = vendor else {
        return Ok(());
    };
    if !vendor.is_dir() || fs::read_dir(vendor).is_err() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "{deployment} Cargo vendor 目錄不存在或不可讀：{}；拒絕啟動 job；不會退回連網",
                vendor.display()
            ),
        ));
    }
    let directory = Path::new(&launch.job_home).join(".cargo");
    fs::create_dir_all(&launch.job_home)?;
    match fs::create_dir(&directory) {
        Ok(()) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
                if let Some((uid, gid)) = launch.uid_gid {
                    crate::platform::unix::set_owner(&directory, uid, gid)?;
                }
            }
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            // The wrapper may configure several commands in the same gate. Never follow a
            // job-created symlink while the wrapper still has its own privileges.
            if !fs::symlink_metadata(&directory)?.file_type().is_dir() {
                return Err(invalid_data("Cargo home 必須為目錄，不可為 symlink"));
            }
        }
        Err(error) => return Err(error),
    }
    let vendor = serde_json::to_string(&path_for_environment(vendor)?)
        .map_err(|error| invalid_data(error.to_string()))?;
    let content = format!(
        "[source.crates-io]\nreplace-with = \"thala-vendored\"\n\n[source.thala-vendored]\ndirectory = {vendor}\n\n[net]\noffline = true\n"
    );
    let path = directory.join("config.toml");
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(&path) {
        Ok(mut file) => {
            file.write_all(content.as_bytes())?;
            #[cfg(unix)]
            if let Some((uid, gid)) = launch.uid_gid {
                crate::platform::unix::set_owner(&path, uid, gid)?;
            }
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let existing = crate::envelope_io::read_limited_nofollow(&path, 16 * 1024)?;
            if existing != content.as_bytes() {
                return Err(invalid_data(
                    "Cargo config.toml 與 vendor 契約不符；拒絕連網",
                ));
            }
        }
        Err(error) => return Err(error),
    }
    Ok(())
}

fn job_environment_values(
    launch: &LaunchRecord,
    config: &DaemonConfig,
    extra_environment: &[(String, String)],
) -> io::Result<BTreeMap<String, String>> {
    let mut environment = BTreeMap::new();
    for (key, value) in &launch.env {
        insert_environment_value(&mut environment, key.clone(), value.clone());
    }
    #[cfg(windows)]
    {
        let keys = environment.keys().cloned().collect::<Vec<_>>();
        for key in keys {
            if is_windows_reserved_environment_key(&key) {
                return Err(invalid_data(format!(
                    "launch.env cannot override reserved Windows environment key {key:?}"
                )));
            }
        }
    }
    let home = path_for_environment(Path::new(&launch.job_home))?;
    insert_environment_value(&mut environment, "HOME", home.clone());
    if config.deployment != crate::config::DeploymentKind::Container {
        insert_environment_value(&mut environment, "USERPROFILE", home);
    }
    insert_environment_value(
        &mut environment,
        "CARGO_HOME",
        path_for_environment(&Path::new(&launch.job_home).join(".cargo"))?,
    );
    insert_environment_value(
        &mut environment,
        "THALA_JOB",
        format!("{}@{}", launch.job.job, launch.job.attempt),
    );
    insert_environment_value(
        &mut environment,
        "THALA_SKILLS_DIR",
        launch.skill_mount.clone(),
    );
    insert_environment_value(&mut environment, "PYTHONDONTWRITEBYTECODE", "1".into());
    #[cfg(windows)]
    {
        let system_root = config
            .inherited_env
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case("SystemRoot"))
            .map(|(_, value)| value)
            .ok_or_else(|| invalid_data("SystemRoot is missing from inherited_env"))?;
        let temporary = Path::new(&launch.job_home).join("tmp");
        let appdata = Path::new(&launch.job_home).join("AppData/Roaming");
        let local_appdata = Path::new(&launch.job_home).join("AppData/Local");
        fs::create_dir_all(&temporary)?;
        fs::create_dir_all(&appdata)?;
        fs::create_dir_all(&local_appdata)?;
        for (key, value) in [
            ("SystemRoot", path_for_environment(Path::new(system_root))?),
            ("windir", path_for_environment(Path::new(system_root))?),
            (
                "COMSPEC",
                path_for_environment(&Path::new(system_root).join("System32/cmd.exe"))?,
            ),
            ("TEMP", path_for_environment(&temporary)?),
            ("TMP", path_for_environment(&temporary)?),
            ("APPDATA", path_for_environment(&appdata)?),
            ("LOCALAPPDATA", path_for_environment(&local_appdata)?),
            ("PATHEXT", ".COM;.EXE;.BAT;.CMD".into()),
        ] {
            insert_environment_value(&mut environment, key, value);
        }
        for (key, value) in &config.inherited_env {
            if WINDOWS_MACHINE_ENVIRONMENT_KEYS
                .iter()
                .any(|machine_key| key.eq_ignore_ascii_case(machine_key))
            {
                insert_environment_value(&mut environment, key.clone(), value.clone());
            }
        }
    }
    if launch.worktree_path.is_some()
        && config.deployment != crate::config::DeploymentKind::Container
    {
        insert_environment_value(
            &mut environment,
            "CARGO_TARGET_DIR",
            path_for_environment(
                &Path::new(launch.worktree_path.as_deref().unwrap()).join("target"),
            )?,
        );
    }
    if config.deployment != crate::config::DeploymentKind::Container {
        insert_environment_value(
            &mut environment,
            "PATH",
            prepare_toolchain_bin(launch, config)?,
        );
    }
    for (key, value) in extra_environment {
        #[cfg(windows)]
        if is_windows_reserved_environment_key(key) {
            return Err(invalid_data(format!(
                "runner environment cannot override reserved Windows environment key {key:?}"
            )));
        }
        insert_environment_value(&mut environment, key, value.clone());
    }
    Ok(environment)
}

fn insert_environment_value(
    environment: &mut BTreeMap<String, String>,
    key: impl Into<String>,
    value: String,
) {
    let key = key.into();
    #[cfg(windows)]
    environment.retain(|existing, _| !existing.eq_ignore_ascii_case(&key));
    environment.insert(key, value);
}

fn path_for_environment(path: &Path) -> io::Result<String> {
    #[cfg(windows)]
    {
        crate::config::canonical_windows_path_for_display(path)
            .map(|path| path.to_string_lossy().into_owned())
    }
    #[cfg(not(windows))]
    {
        Ok(path.to_string_lossy().into_owned())
    }
}

fn prepare_toolchain_bin(launch: &LaunchRecord, config: &DaemonConfig) -> io::Result<String> {
    #[cfg(unix)]
    {
        let bin_dir = Path::new(&launch.job_home).join(".thala-bin");
        fs::create_dir_all(&bin_dir)?;
        for (name, executable) in &config.toolchain_executables {
            let destination = bin_dir.join(name);
            if destination.exists() {
                continue;
            }
            std::os::unix::fs::symlink(executable, &destination)?;
        }
        let mut entries = vec![bin_dir.to_string_lossy().into_owned()];
        entries.push("/usr/bin:/bin".into());
        Ok(entries.join(":"))
    }
    #[cfg(windows)]
    {
        let mut entries = Vec::<PathBuf>::new();
        let mut seen = BTreeSet::new();
        let shell_parents = [
            launch.shell_program.as_str(),
            config.powershell_bin.as_str(),
        ]
        .iter()
        .filter_map(|shell| Path::new(shell).parent())
        .map(crate::config::canonical_windows_path_for_display)
        .collect::<io::Result<Vec<_>>>()?
        .into_iter()
        .map(|path| path.to_string_lossy().to_ascii_lowercase())
        .collect::<BTreeSet<_>>();
        for executable in config.toolchain_executables.values() {
            let canonical =
                crate::config::canonical_windows_path_for_display(Path::new(executable))?;
            let parent = canonical
                .parent()
                .ok_or_else(|| invalid_data("toolchain executable has no parent"))?;
            if shell_parents.contains(&parent.to_string_lossy().to_ascii_lowercase()) {
                continue;
            }
            let key = parent.to_string_lossy().to_ascii_lowercase();
            if seen.insert(key) {
                entries.push(parent.to_path_buf());
            }
        }
        let system_root = config
            .inherited_env
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case("SystemRoot"))
            .map(|(_, value)| value)
            .ok_or_else(|| invalid_data("SystemRoot is missing from inherited_env"))?;
        let system32 = crate::config::canonical_windows_path_for_display(
            &Path::new(system_root).join("System32"),
        )?;
        if seen.insert(system32.to_string_lossy().to_ascii_lowercase()) {
            entries.push(system32);
        }
        std::env::join_paths(entries)
            .map(|value| value.to_string_lossy().into_owned())
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
    }
}

fn run_child(
    command: &mut Command,
    launch: &LaunchRecord,
    runtime_dir: &Path,
    stdout_log: &mut File,
    stderr_log: &mut File,
    stdin: Option<File>,
) -> io::Result<(Option<i32>, bool)> {
    command
        .stdout(Stdio::from(stdout_log.try_clone()?))
        .stderr(Stdio::from(stderr_log.try_clone()?));
    command.stdin(stdin.map_or_else(Stdio::null, Stdio::from));
    let mut child = command
        .spawn()
        .map_err(|error| crate::platform::command_spawn_error(command, runtime_dir, error))?;
    let deadline = Instant::now() + Duration::from_secs(launch.timeout_secs.max(1));
    // 回收會掃描 /proc，長時間執行的 job 不必每次等待都掃描。
    #[cfg(target_os = "linux")]
    let (mut next_reap, mut reap_error_logged) = (Instant::now(), false);
    let (status, timed_out) = crate::platform::wait_for_child(&mut child, deadline, |_pid| {
        #[cfg(target_os = "linux")]
        if matches!(launch.kind, LaunchKind::Harness) && Instant::now() >= next_reap {
            if let Err(error) =
                crate::platform::unix::reap_capture_adopted_children(&launch.nonce, _pid)
            {
                // 回收失敗仍須等待 agent，診斷只寫一次，並保留後續重試。
                if !reap_error_logged {
                    let _ = writeln!(
                        io::stderr().lock(),
                        "thala wrapper 回收孤兒程序失敗：{error}"
                    );
                    reap_error_logged = true;
                }
            }
            next_reap = Instant::now() + Duration::from_secs(1);
        }
        Ok(())
    })?;
    Ok((status.and_then(|status| status.code()), timed_out))
}

fn open_prompt(path: &Path) -> io::Result<File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        let file = options.open(path)?;
        if file.metadata()?.file_attributes() & 0x400 != 0 {
            return Err(invalid_data("prompt file is a reparse point"));
        }
        Ok(file)
    }
    #[cfg(not(windows))]
    options.open(path)
}

fn measure_worktree(
    launch: &LaunchRecord,
    config: &DaemonConfig,
    runtime_dir: &Path,
    gate_result: Option<GateRunnerFacts>,
    worktree_fresh_at_launch: Option<bool>,
) -> io::Result<WorktreeMeasurement> {
    run_measurement_as_core(launch, config, || {
        measure_worktree_as_current_uid(
            launch,
            config,
            runtime_dir,
            gate_result,
            worktree_fresh_at_launch,
        )
    })
}

/// 判斷是否使用 Container 或持有租約的 Local job object context。
pub(crate) fn uses_attempt_object_context(
    launch: &LaunchRecord,
    deployment: crate::config::DeploymentKind,
) -> bool {
    deployment == crate::config::DeploymentKind::Container
        || (launch.isolation == thala_domain::job::JobIsolation::UidSeparated
            && launch
                .env
                .get("GIT_OBJECT_DIRECTORY")
                .is_some_and(|value| !value.is_empty()))
}

/// 使用經驗證的逐 attempt object context 量測 builder 的 HEAD tree。
fn measured_head_tree(
    launch: &LaunchRecord,
    deployment: crate::config::DeploymentKind,
    git: &thala_git::cli::GitCli,
    worktree: &Path,
    timeout_secs: u64,
) -> io::Result<Option<thala_domain::ids::TreeId>> {
    if launch.persona != Persona::Builder || !uses_attempt_object_context(launch, deployment) {
        return git
            .head_tree(worktree)
            .map_err(|e| invalid_data(e.to_string()));
    }
    let context = crate::objects_import::object_context(launch)?;
    if let Some(directory) = context.get("GIT_OBJECT_DIRECTORY") {
        crate::objects_import::validate_attempt_object_dir(Path::new(directory))?;
    }
    let env = crate::objects_import::context_env(&context);
    // This existing rev-parse adapter returns an opaque object ID. The literal peel
    // below requires a tree; convert its ID only after Git has verified that type.
    git.resolve_commit_with_context(
        Some(worktree),
        "HEAD^{tree}",
        &env,
        Duration::from_secs(timeout_secs.max(1)),
    )
    .map(|id| id.map(|id| thala_domain::ids::TreeId::from(id.to_string())))
    .map_err(|e| invalid_data(e.to_string()))
}

fn measure_worktree_as_current_uid(
    launch: &LaunchRecord,
    config: &DaemonConfig,
    runtime_dir: &Path,
    gate_result: Option<GateRunnerFacts>,
    worktree_fresh_at_launch: Option<bool>,
) -> io::Result<WorktreeMeasurement> {
    let mut diagnostics = Vec::new();
    let worktree = PathBuf::from(launch.worktree_path.as_deref().unwrap_or_default());
    let repo = PathBuf::from(&config.repo_dir);
    let git_bin = config
        .toolchain_executables
        .get("git")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("git"));
    let git = thala_git::cli::GitCli {
        repo_dir: repo,
        git_bin,
    };
    let baseline: Option<Vec<TrackedFileBaseline>> = if launch.checkout_baseline_digest.is_some() {
        match crate::envelope_io::read_json(runtime_dir.join("baseline.json")) {
            Ok(baseline) => Some(baseline),
            Err(error) => {
                diagnostics.push(format!(
                    "baseline.json read failed at {}: {error}",
                    runtime_dir.join("baseline.json").display()
                ));
                None
            }
        }
    } else {
        None
    };
    let baseline_matches_launch = baseline.as_ref().is_some_and(|baseline| {
        launch
            .checkout_baseline_digest
            .is_some_and(|digest| Digest::of_slice(baseline) == digest)
    });
    if launch.checkout_baseline_digest.is_some() && !baseline_matches_launch {
        diagnostics.push("baseline.json digest does not match checkout_baseline_digest".into());
    }
    let current = match git.tracked_file_baseline(&worktree) {
        Ok(current) => Some(current),
        Err(error) => {
            diagnostics.push(format!(
                "tracked file baseline measurement failed for {}: {error}",
                worktree.display()
            ));
            None
        }
    };
    let head_tree = match measured_head_tree(
        launch,
        config.deployment,
        &git,
        &worktree,
        config.object_import_timeout_secs,
    ) {
        Ok(Some(tree)) => Some(tree),
        Ok(None) => {
            if launch.checkout_baseline_digest.is_some() {
                diagnostics.push(format!(
                    "HEAD tree measurement returned no tree for {}",
                    worktree.display()
                ));
            }
            None
        }
        Err(error) => {
            diagnostics.push(format!(
                "HEAD tree measurement failed for {}: {error}",
                worktree.display()
            ));
            None
        }
    };
    let launch_tree = match launch.launch_commit.as_ref() {
        Some(commit) => match git.candidate_identity_of(&launch.claim, commit, commit) {
            Ok(thala_domain::candidate::CandidateIdentity::Git { tree, .. }) => Some(tree),
            Ok(thala_domain::candidate::CandidateIdentity::Blob { .. }) => None,
            Err(error) => {
                diagnostics.push(format!(
                    "launch tree measurement failed for commit {commit}: {error}"
                ));
                None
            }
        },
        None if launch.checkout_baseline_digest.is_some() => {
            diagnostics.push("launch_commit is missing for a measured build".into());
            None
        }
        None => None,
    };
    let tracked_matches_baseline = match (baseline, current) {
        (Some(mut before), Some(mut after)) => {
            let mismatches = baseline_mismatch_paths(&mut before, &mut after);
            if !mismatches.is_empty() {
                diagnostics.push(format!(
                    "tracked file baseline differs at paths: {:?}{}",
                    &mismatches[..mismatches.len().min(16)],
                    if mismatches.len() > 16 {
                        " (additional paths omitted)"
                    } else {
                        ""
                    }
                ));
            }
            let trees_match = head_tree.is_some() && head_tree == launch_tree;
            if !trees_match && launch.checkout_baseline_digest.is_some() {
                diagnostics.push("current HEAD tree does not match launch tree".into());
            }
            mismatches.is_empty() && trees_match
        }
        _ => false,
    };
    let gate_job = matches!(launch.kind, LaunchKind::Gate { .. });
    let runner = match &launch.kind {
        LaunchKind::Gate { runner, .. } => *runner,
        LaunchKind::Harness => None,
    };
    let (executed_artifacts, gate_build_succeeded, artifacts_verified) =
        gate_result.unwrap_or((None, None, None));
    let cwd_in_worktree = match worktree.canonicalize() {
        Ok(_) => true,
        Err(error) => {
            diagnostics.push(format!(
                "worktree path canonicalization failed for {}: {error}",
                worktree.display()
            ));
            false
        }
    };
    let worktree_fresh_at_launch =
        worktree_fresh_at_launch.is_some_and(|fresh| fresh && baseline_matches_launch);
    if launch.checkout_baseline_digest.is_some() && !worktree_fresh_at_launch {
        diagnostics.push("worktree freshness or launch baseline could not be confirmed".into());
    }
    let build_location = if launch.checkout_baseline_digest.is_some() {
        Some(BuildLocationFacts {
            input: launch.build_input.unwrap_or(BuildInputKind::NoCandidate),
            gate_job,
            mutating_job: !gate_job && launch.persona == Persona::Builder,
            measured_with_isolated_git: head_tree.is_some() && launch_tree.is_some(),
            cwd_in_worktree,
            worktree_fresh_at_launch,
            tracked_matches_baseline,
            runner,
            executed_artifacts,
            gate_build_succeeded,
            artifacts_verified,
            launch_tree,
            head_tree,
        })
    } else {
        None
    };
    let mut failures = BTreeSet::new();
    let workspace_check =
        match measure_workspace_check(launch, config, &git, &worktree, runtime_dir) {
            Ok(check) => Some(check),
            Err(error) => {
                diagnostics.push(format!("workspace check measurement failed: {error}"));
                failures.insert(FailureMarker::OutputUnparseable);
                None
            }
        };
    Ok((build_location, workspace_check, failures, diagnostics))
}

fn measure_worktree_fresh_at_launch(
    launch: &LaunchRecord,
    config: &DaemonConfig,
) -> (Option<bool>, Option<String>) {
    if launch.worktree_path.is_none() {
        return (None, None);
    }
    let result = run_measurement_as_core(launch, config, || {
        let worktree = PathBuf::from(
            launch
                .worktree_path
                .as_deref()
                .ok_or_else(|| invalid_input("worktree_path is missing"))?,
        );
        let git = thala_git::cli::GitCli {
            repo_dir: PathBuf::from(&config.repo_dir),
            git_bin: config
                .toolchain_executables
                .get("git")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("git")),
        };
        git.worktree_untracked_or_ignored(&worktree)
            .map_err(|error| invalid_data(error.to_string()))
    });
    match result {
        Ok(paths) if paths.is_empty() => (Some(true), None),
        Ok(paths) => (
            Some(false),
            Some(format!(
                "launch worktree contains untracked or ignored paths: {:?}",
                paths.iter().take(16).collect::<Vec<_>>()
            )),
        ),
        Err(error) => (
            None,
            Some(format!(
                "launch worktree cleanliness measurement failed: {error}"
            )),
        ),
    }
}

fn write_measurement_diagnostics(stderr_log: &mut File, diagnostics: &[String]) -> io::Result<()> {
    for diagnostic in diagnostics {
        writeln!(stderr_log, "[thala measurement] {diagnostic}")?;
    }
    stderr_log.flush()
}

fn run_measurement_as_core<T>(
    launch: &LaunchRecord,
    config: &DaemonConfig,
    operation: impl FnOnce() -> io::Result<T>,
) -> io::Result<T>
where
    T: serde::Serialize + serde::de::DeserializeOwned,
{
    #[cfg(unix)]
    if launch.isolation == thala_domain::job::JobIsolation::UidSeparated {
        let (uid, gid) = config
            .core_uid
            .ok_or_else(|| invalid_input("core_uid is required for UID-separated measurement"))?;
        return crate::platform::unix::run_as_uid(uid, gid, operation);
    }
    #[cfg(not(unix))]
    let _ = (launch, config);
    operation()
}

fn builder_head_for_measurement(
    launch: &LaunchRecord,
    config: &DaemonConfig,
    git: &thala_git::cli::GitCli,
    worktree: &Path,
) -> io::Result<(Option<String>, Option<thala_domain::ids::CommitId>, bool)> {
    let context = if uses_attempt_object_context(launch, config.deployment) {
        crate::objects_import::object_context(launch)?
    } else {
        BTreeMap::new()
    };
    let env = crate::objects_import::context_env(&context);
    if env.is_empty() {
        let head_branch = git
            .head_branch(worktree)
            .map_err(|error| invalid_data(error.to_string()))?;
        let head_commit = git
            .head_commit(worktree)
            .map_err(|error| invalid_data(error.to_string()))?;
        let descends = launch
            .launch_commit
            .as_ref()
            .zip(head_commit.as_ref())
            .is_some_and(|(ancestor, head)| git.commit_is_ancestor(ancestor, head));
        return Ok((head_branch, head_commit, descends));
    }
    let timeout = Duration::from_secs(config.object_import_timeout_secs.max(1));
    if let Some(directory) = context.get("GIT_OBJECT_DIRECTORY") {
        if let Err(error) = crate::objects_import::validate_attempt_object_dir(Path::new(directory))
        {
            crate::objects_import::record_import_rejected(
                &config.paths,
                launch,
                &error.to_string(),
            );
            return Ok((None, None, false));
        }
    }
    let head_commit = match git.head_commit_with_context(worktree, &env, timeout) {
        Ok(commit) => commit,
        Err(_) => return Ok((None, None, false)),
    };
    let descends = match (launch.launch_commit.as_ref(), head_commit.as_ref()) {
        (Some(ancestor), Some(head)) => {
            match git.commit_is_ancestor_with_context(ancestor, head, &env, timeout) {
                Ok(descends) => descends,
                Err(_) => return Ok((None, None, false)),
            }
        }
        _ => false,
    };
    let head_branch = git.head_branch(worktree).ok().flatten();
    Ok((head_branch, head_commit, descends))
}

pub(crate) fn measure_workspace_check(
    launch: &LaunchRecord,
    config: &DaemonConfig,
    git: &thala_git::cli::GitCli,
    worktree: &Path,
    runtime_dir: &Path,
) -> io::Result<WorkspaceCheckFacts> {
    let worktrees_after = git
        .worktree_list()
        .map_err(|error| invalid_data(error.to_string()))?
        .into_iter()
        .map(|record| record.path)
        .collect::<BTreeSet<_>>();
    let mut worktrees_after = worktrees_after;
    if let Ok(paths) = crate::envelope_io::read_json::<BTreeSet<String>>(
        runtime_dir.join("unregistered-worktrees.json"),
    ) {
        worktrees_after.extend(paths);
    }
    let seed_digests_after = measure_seed_digests(launch)?;
    if launch.persona == Persona::Builder {
        let (head_branch, head_commit, head_descends_from_launch) =
            builder_head_for_measurement(launch, config, git, worktree)?;
        Ok(WorkspaceCheckFacts {
            head_branch,
            head_commit,
            head_descends_from_launch,
            registered_branch: None,
            worktrees_after,
            seed_digests_after,
        })
    } else {
        Ok(WorkspaceCheckFacts {
            head_branch: None,
            head_commit: None,
            head_descends_from_launch: true,
            registered_branch: None,
            worktrees_after,
            seed_digests_after,
        })
    }
}

fn measure_seed_digests(launch: &LaunchRecord) -> io::Result<BTreeMap<String, Digest>> {
    let mut measured = BTreeMap::new();
    let Some(worktree) = launch.worktree_path.as_deref() else {
        return Ok(measured);
    };
    for key in launch.seed_digests.keys() {
        let path = PathBuf::from(key);
        let absolute = if path.is_absolute() {
            path
        } else {
            Path::new(worktree).join(path)
        };
        if let Ok(digest) = digest_path(&absolute) {
            measured.insert(key.clone(), digest);
        }
    }
    Ok(measured)
}

fn digest_path(path: &Path) -> io::Result<Digest> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        return Err(invalid_data("tracked input is a symlink"));
    }
    if metadata.is_file() {
        return crate::envelope_io::digest_limited_nofollow(path, 64 * 1024 * 1024);
    }
    if metadata.is_dir() {
        let mut entries = Vec::new();
        collect_tree_facts(path, path, &mut entries)?;
        return Ok(Digest::of_slice(&entries));
    }
    Err(invalid_data("unsupported seed file type"))
}

fn collect_tree_facts(
    root: &Path,
    directory: &Path,
    facts: &mut Vec<(String, u32, Digest)>,
) -> io::Result<()> {
    for name in crate::platform::sorted_children(directory)? {
        let path = directory.join(name);
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.file_type().is_symlink() {
            return Err(invalid_data("seed tree contains a symlink"));
        }
        if metadata.is_dir() {
            collect_tree_facts(root, &path, facts)?;
        } else if metadata.is_file() {
            let relative = path
                .strip_prefix(root)
                .map_err(|error| invalid_data(error.to_string()))?
                .to_string_lossy()
                .replace('\\', "/");
            #[cfg(unix)]
            let mode = {
                use std::os::unix::fs::PermissionsExt;
                metadata.permissions().mode() & 0o777
            };
            #[cfg(windows)]
            let mode = u32::from(
                path.extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("exe")),
            );
            let digest = crate::envelope_io::digest_limited_nofollow(&path, 64 * 1024 * 1024)?;
            facts.push((relative, mode, digest));
        }
    }
    Ok(())
}

fn baseline_mismatch_paths<'a>(
    left: &'a mut [TrackedFileBaseline],
    right: &'a mut [TrackedFileBaseline],
) -> Vec<&'a str> {
    if left == right {
        return Vec::new();
    }

    // 正常輸入已依路徑排序。異序輸入穩定排序，相同路徑沿用最後一筆。
    fn ordered(items: &mut [TrackedFileBaseline]) -> impl Iterator<Item = &TrackedFileBaseline> {
        if items.windows(2).any(|pair| pair[0].path > pair[1].path) {
            items.sort_by(|a, b| a.path.cmp(&b.path));
        }
        items
            .chunk_by(|a, b| a.path == b.path)
            .filter_map(|chunk| chunk.last())
    }

    let mut left = ordered(left).peekable();
    let mut right = ordered(right).peekable();
    // 多取一筆即可判斷診斷是否省略後續路徑。
    let mut paths = Vec::new();
    while paths.len() < 17 {
        let path = match (left.peek().copied(), right.peek().copied()) {
            (Some(a), Some(b)) => a.path.as_str().min(b.path.as_str()),
            (Some(item), None) | (None, Some(item)) => item.path.as_str(),
            (None, None) => break,
        };
        if left.next_if(|item| item.path == path) != right.next_if(|item| item.path == path) {
            paths.push(path);
        }
    }
    paths
}

fn payload_is_unparseable(path: &Path, launch: &LaunchRecord) -> bool {
    #[cfg(not(unix))]
    let _ = launch;
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return false,
        Err(_) => return true,
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() || metadata.len() > 4 * 1024 * 1024
    {
        return true;
    }
    #[cfg(unix)]
    if launch.isolation == thala_domain::job::JobIsolation::UidSeparated {
        use std::os::unix::fs::MetadataExt;
        let Some(expected_uid) = launch.uid_gid.map(|(uid, _)| uid) else {
            return true;
        };
        if metadata.nlink() != 1 || (metadata.uid() != expected_uid && metadata.uid() != 0) {
            return true;
        }
    }
    crate::envelope_io::read_limited_nofollow(path, 4 * 1024 * 1024)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .is_none()
}

fn write_with_crash_point<T: serde::Serialize>(
    path: &Path,
    value: &T,
    point: crate::crash_point::CrashPoint,
) -> io::Result<()> {
    let temporary = crate::envelope_io::write_json_temporary(path, value)?;
    crate::crash_point::crash_point(point);
    crate::envelope_io::rename_json_temporary(&temporary, path)
}

fn read_cancel_intent(path: &Path) -> Option<CancelIntent> {
    crate::envelope_io::read_json(path).ok()
}

fn cancel_is_timeout(path: &Path) -> bool {
    read_cancel_intent(path).is_some_and(|intent| intent.reason == CancelReason::Timeout)
}

fn empty_collected_facts() -> CollectedFacts {
    CollectedFacts {
        observed_agent_model: None,
        payload: None,
        failure_markers: BTreeSet::new(),
        used_skills: Vec::new(),
        skill_usage_reported: false,
        rate_limit_retry_after_secs: None,
        quota_windows: Vec::new(),
    }
}

fn adopt_mechanically_observed_skills(
    collected: &mut CollectedFacts,
    harness: HarnessKind,
    mechanically_observed: Option<(Vec<(String, Digest)>, bool)>,
    skill_usage_reporting: bool,
) {
    if !skill_usage_reporting {
        return;
    }
    let Some((mechanically_observed, complete)) = mechanically_observed else {
        return;
    };
    if collected.used_skills != mechanically_observed {
        eprintln!(
            "skill usage self-report differs from mechanically observed {} event",
            match harness {
                HarnessKind::Codex => "codex",
                HarnessKind::Claude => "claude",
                // "unreachable" only labels a self-report compared with mechanical skill
                // observation. Copilot has no mechanical observation, so this arm stays.
                HarnessKind::Agy | HarnessKind::Pi | HarnessKind::Copilot => "unreachable",
            }
        );
    }
    if complete {
        collected.used_skills = mechanically_observed;
    } else {
        // Unknown commands cannot disprove other names' auxiliary self-reports. For names with
        // proved reads, the mechanically observed digest is authoritative even on a partial pass.
        collected.used_skills.retain(|(name, _)| {
            !mechanically_observed
                .iter()
                .any(|(observed_name, _)| observed_name == name)
        });
        collected.used_skills.extend(mechanically_observed);
        collected.used_skills.sort_unstable();
        collected.used_skills.dedup();
    }
    collected.skill_usage_reported = true;
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

fn invalid_input(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

fn invalid_data(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

#[cfg(test)]
mod launch_validation_tests {
    #[test]
    fn baseline_paths_keep_last_value_and_first_sixteen_plus_omission() {
        use super::{baseline_mismatch_paths, Digest, TrackedFileBaseline};
        let file = |path: &str, mode, byte| TrackedFileBaseline {
            path: path.to_owned(),
            mode,
            digest: Digest([byte; 32]),
        };
        let mut left = vec![
            file("z", 2, 3),
            file("d", 2, 4),
            file("a", 2, 1),
            file("b", 2, 1),
            file("c", 2, 1),
            file("d", 2, 1),
        ];
        let mut right = vec![
            file("a", 2, 3),
            file("e", 2, 5),
            file("c", 1, 1),
            file("d", 2, 1),
            file("a", 2, 1),
            file("b", 2, 4),
        ];
        fn reported(items: impl IntoIterator<Item = impl AsRef<str>>) -> Vec<String> {
            items
                .into_iter()
                .take(17)
                .map(|p| p.as_ref().to_owned())
                .collect()
        }
        assert_eq!(
            reported(baseline_mismatch_paths(&mut left, &mut right)),
            ["b", "c", "e", "z"]
        );
        let mut paths = (0..24)
            .rev()
            .map(|i| file(&format!("file-{i:02}"), 1, 2))
            .collect::<Vec<_>>();
        let mut equal = paths.clone();
        assert!(reported(baseline_mismatch_paths(&mut paths, &mut equal)).is_empty());
        let first = (0..17).map(|i| format!("file-{i:02}")).collect::<Vec<_>>();
        assert_eq!(
            reported(baseline_mismatch_paths(&mut paths, &mut [])),
            first
        );
        assert_eq!(
            reported(baseline_mismatch_paths(&mut [], &mut equal)),
            first
        );
    }

    #[test]
    fn s11_6_container_wrapper_refuses_same_uid_or_privileged_identity() {
        use thala_domain::job::JobIsolation::{SameUidOptIn, UidSeparated};
        let core = Some((23003, 23003));
        assert!(!super::container_uid_allowed(
            SameUidOptIn,
            Some((24100, 24100)),
            core
        ));
        assert!(!super::container_uid_allowed(
            UidSeparated,
            Some((0, 0)),
            core
        ));
        assert!(!super::container_uid_allowed(
            UidSeparated,
            Some((23003, 23003)),
            core
        ));
        assert!(!super::container_uid_allowed(
            UidSeparated,
            Some((24100, 23003)),
            core
        ));
        assert!(super::container_uid_allowed(
            UidSeparated,
            Some((24100, 24100)),
            core
        ));
    }
    use super::{
        adopt_mechanically_observed_skills, empty_collected_facts, wrapper_invocation_valid,
    };
    use std::path::Path;
    use thala_domain::agent::HarnessKind;
    use thala_domain::digest::Digest;

    fn g20_launch(home: &Path) -> thala_domain::job::LaunchRecord {
        let digest = Digest::of(&"g20");
        serde_json::from_value(serde_json::json!({
            "format_version":1,"job":{"job":"g20","attempt":1},"claim":"g20","stage":"builder",
            "persona":"builder","kind":"harness","agent_model":{"harness":"codex","model":"fixture"},
            "shell":"bash","shell_program":"bash","stage_contract_digest":digest,
            "input_manifest_digest":digest,"skill_list_digest":digest,"materialized_skills":[],
            "skill_mount":"/skills","runtime_instance_id":"g20","nonce":"g20",
            "isolation":"same_uid_opt_in","worktree_path":null,"job_home":home,
            "argv":[],"env":{},"uid_gid":null,"timeout_secs":1,"launch_commit":null,
            "worktrees_before":[],"seed_digests":{},"checkout_baseline_digest":null
        })).unwrap()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn job_reap_errors_are_logged_once_and_keep_child_status() {
        use std::process::Command;

        // 由獨立測試程序擷取 wrapper 自己的 stderr，不混入 agent 的輸出。
        if std::env::var_os("THALA_TEST_REAP_ERROR").is_none() {
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    std::thread::current().name().unwrap(),
                    "--nocapture",
                ])
                .env("THALA_TEST_REAP_ERROR", "1")
                .output()
                .unwrap();
            let log = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{log}");
            assert_eq!(log.matches("回收孤兒程序失敗").count(), 1, "{log}");
            return;
        }

        // 沒有授權的程序每次回收都會失敗，讓 agent 跨過兩次掃描。
        let root = tempfile::tempdir().unwrap();
        let mut launch = g20_launch(root.path());
        launch.timeout_secs = 10;
        let mut stderr = tempfile::tempfile().unwrap();
        let result = super::run_child(
            Command::new("sh").args(["-c", "sleep 1.2; exit 17"]),
            &launch,
            root.path(),
            &mut tempfile::tempfile().unwrap(),
            &mut stderr,
            None,
        )
        .unwrap();
        assert_eq!(result, (Some(17), false));
        assert_eq!(stderr.metadata().unwrap().len(), 0);
    }

    #[cfg(all(target_os = "linux", feature = "test-support"))]
    #[test]
    fn job_reaps_exited_orphans_and_preserves_live_children() {
        use crate::platform::unix;
        use std::{fs::File, process::Command};

        // 在獨立的 subreaper 內測試，避免收養其他測試的程序。
        if std::env::var_os("THALA_TEST_JOB_ORPHANS").is_none() {
            let mut wrapper = Command::new(std::env::current_exe().unwrap());
            wrapper
                .args([
                    "--exact",
                    std::thread::current().name().unwrap(),
                    "--nocapture",
                ])
                .env("THALA_TEST_JOB_ORPHANS", "1");
            unix::install_session_leader(&mut wrapper);
            assert!(wrapper.status().unwrap().success());
            return;
        }

        let root = tempfile::tempdir().unwrap();
        let mut launch = g20_launch(root.path());
        launch.timeout_secs = 10;
        unix::authorize_test_wrapper_reaper(&launch.nonce);
        let mut agent = Command::new("python3");
        agent.current_dir(root.path()).args([
            "-I",
            "-c",
            r#"
import os, time
from pathlib import Path

def wait_for(condition, timeout=3):
    deadline = time.monotonic() + timeout
    while not condition():
        assert time.monotonic() < deadline, '等待程序逾時'
        time.sleep(.01)

parent = os.fork()
if parent == 0:
    live = os.fork()
    if live == 0:
        wait_for(Path('release').exists, timeout=5)
        Path('done').touch()
        os._exit(0)
    exited = os.fork()
    if exited == 0:
        os._exit(0)
    Path('pids').write_text(f'{exited} {live}')
    os._exit(0)

os.waitpid(parent, 0)
exited, live = [Path('/proc') / pid for pid in Path('pids').read_text().split()]
try:
    wait_for(lambda: not exited.exists())
finally:
    Path('release').touch()
wait_for(lambda: not live.exists())
assert Path('done').exists(), '存活的程序遭到終止'
os._exit(17)
"#,
        ]);
        let mut log = tempfile::tempfile().unwrap();
        let stderr = root.path().join("stderr");
        let result = super::run_child(
            &mut agent,
            &launch,
            root.path(),
            &mut log,
            &mut File::create(&stderr).unwrap(),
            Some(tempfile::tempfile().unwrap()),
        )
        .unwrap();
        while !unix::reap_one_child_is_idle() {}
        assert_eq!(
            result,
            (Some(17), false),
            "{}",
            std::fs::read_to_string(stderr).unwrap()
        );
    }

    #[test]
    fn attempt_object_context_matches_deployment_and_isolation() {
        use crate::config::DeploymentKind::{Container, Local};
        use thala_domain::job::JobIsolation::{SameUidOptIn, UidSeparated};

        let mut launch = g20_launch(Path::new("/fixture"));
        assert!(super::uses_attempt_object_context(&launch, Container));
        launch.isolation = UidSeparated;
        launch
            .env
            .insert("GIT_OBJECT_DIRECTORY".into(), "objects".into());
        assert!(super::uses_attempt_object_context(&launch, Local));
        launch
            .env
            .insert("GIT_OBJECT_DIRECTORY".into(), String::new());
        assert!(!super::uses_attempt_object_context(&launch, Local));
        launch.env.remove("GIT_OBJECT_DIRECTORY");
        assert!(!super::uses_attempt_object_context(&launch, Local));
        launch.isolation = SameUidOptIn;
        launch
            .env
            .insert("GIT_OBJECT_DIRECTORY".into(), "objects".into());
        assert!(!super::uses_attempt_object_context(&launch, Local));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn m5_fixpkg_repair_private_head_uses_validated_object_context() {
        use crate::config::DeploymentKind;
        use std::process::Command;
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let run = |args: &[&str], private: bool| {
            let mut cmd = Command::new("git");
            cmd.args(args)
                .current_dir(&repo)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", root.path())
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null");
            if private {
                cmd.env("GIT_OBJECT_DIRECTORY", root.path().join("attempt"))
                    .env(
                        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                        repo.join(".git/objects"),
                    );
            }
            let out = cmd.output().unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        run(&["init", "-q"], false);
        run(&["config", "user.name", "fixture"], false);
        run(&["config", "user.email", "fixture@example.invalid"], false);
        std::fs::write(repo.join("seed"), "base").unwrap();
        run(&["add", "seed"], false);
        run(&["commit", "-qm", "base"], false);
        let base_tree = run(&["rev-parse", "HEAD^{tree}"], false);
        std::fs::create_dir(root.path().join("attempt")).unwrap();
        std::fs::write(repo.join("seed"), "repair").unwrap();
        run(&["add", "seed"], true);
        run(&["commit", "-qm", "repair"], true);
        let expected = run(&["rev-parse", "HEAD^{tree}"], true);
        assert_ne!(base_tree, expected);
        let mut launch = g20_launch(root.path());
        launch.env.insert(
            "GIT_OBJECT_DIRECTORY".into(),
            root.path().join("attempt").display().to_string(),
        );
        launch.env.insert(
            "GIT_ALTERNATE_OBJECT_DIRECTORIES".into(),
            repo.join(".git/objects").display().to_string(),
        );
        let git = thala_git::cli::GitCli {
            repo_dir: repo.clone(),
            git_bin: "git".into(),
        };
        let measured =
            super::measured_head_tree(&launch, DeploymentKind::Container, &git, &repo, 5).unwrap();
        assert_eq!(
            measured.map(|t| t.to_string()),
            Some(expected),
            "repair commit exists only in private attempt objects"
        );
        launch.persona = thala_domain::persona::Persona::Reviewer;
        assert!(
            super::measured_head_tree(&launch, DeploymentKind::Container, &git, &repo, 5)
                .ok()
                .flatten()
                .is_none()
        );
        launch.persona = thala_domain::persona::Persona::Builder;
        assert!(
            super::measured_head_tree(&launch, DeploymentKind::Local, &git, &repo, 5)
                .ok()
                .flatten()
                .is_none()
        );
        std::os::unix::fs::symlink(repo.join("seed"), root.path().join("attempt/unsafe")).unwrap();
        assert!(
            super::measured_head_tree(&launch, DeploymentKind::Container, &git, &repo, 5).is_err(),
            "unsafe attempt object trees must fail closed"
        );
    }

    #[cfg(unix)]
    fn lease_test_config(root: &Path) -> crate::config::DaemonConfig {
        serde_json::from_value(serde_json::json!({
            "paths": crate::config::runtime_paths_from(root, root), "repo_dir": root,
            "harness_tables": [], "persona_uids": {}, "core_uid": [23003, 23003],
            "same_uid_execution_enabled": false, "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 60, "job_timeout_secs": {}, "gate_timeout_secs": 60,
            "straggler_grace_secs": 0, "kill_grace_secs": 1, "retention_secs": 60,
            "tick_interval_ms": 10, "worktree_capacity": 2,
            "job_git_identity": ["thala", "thala@example.invalid"], "powershell_bin": "pwsh",
            "inherited_env": {}, "toolchain_executables": {}, "deployment": "local"
        }))
        .unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn local_attempt_identity_validation() {
        use thala_domain::job::JobIsolation::UidSeparated;
        let root = tempfile::tempdir().unwrap();
        let config = lease_test_config(root.path());
        let mut launch = g20_launch(root.path());
        launch.isolation = UidSeparated;
        launch.env.insert(
            "GIT_OBJECT_DIRECTORY".into(),
            root.path().display().to_string(),
        );
        let rejected = |launch: &_| {
            super::launch_validation_failures(launch, root.path(), &[], &config)
                .iter()
                .any(|failure| {
                    failure.contains("UID separation is required for every container job")
                })
        };
        for identity in [(0, 0), (23003, 23003), (24100, 23004)] {
            launch.uid_gid = Some(identity);
            assert!(rejected(&launch), "{identity:?}");
        }
        launch.uid_gid = Some((24100, 24100));
        assert!(!rejected(&launch));
        launch.uid_gid = Some((24100, 23004));
        launch.env.clear();
        assert!(!rejected(&launch));
    }

    #[cfg(target_os = "linux")]
    fn check_local_lease_credentials() {
        use thala_domain::job::JobIsolation::UidSeparated;
        let root = tempfile::tempdir().unwrap();
        let config = lease_test_config(root.path());
        let mut launch = g20_launch(root.path());
        launch.isolation = UidSeparated;
        let root_user = crate::platform::unix::is_root();
        let identity = if root_user {
            (24100, 24100)
        } else {
            crate::platform::unix::current_uid_gid()
        };
        launch.uid_gid = Some(identity);
        launch.env.insert(
            "GIT_OBJECT_DIRECTORY".into(),
            root.path().display().to_string(),
        );
        let mut command =
            std::process::Command::new(if root_user { "/bin/cat" } else { "/bin/true" });
        if root_user {
            command.arg("/proc/self/status");
        }
        super::configure_job_environment(&mut command, &launch, &config, &[]).unwrap();
        if root_user {
            let output = command.output().unwrap();
            assert!(output.status.success());
            let status = String::from_utf8(output.stdout).unwrap();
            let groups = status
                .lines()
                .find(|line| line.starts_with("Groups:"))
                .unwrap();
            assert_eq!(groups.trim(), "Groups:");
            let gid = status
                .lines()
                .find(|line| line.starts_with("Gid:"))
                .unwrap();
            assert!(gid.split_whitespace().skip(1).all(|value| value == "24100"));
        } else {
            assert!(command.status().is_err());
            launch.env.clear();
            let mut command = std::process::Command::new("/bin/true");
            super::configure_job_environment(&mut command, &launch, &config, &[]).unwrap();
            assert!(command.status().unwrap().success());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn local_lease_credentials_fail_closed() {
        check_local_lease_credentials();
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "需要 Linux root 與 CI 池帳號；只在主機第 14 步與 CI root-mode 步驟執行"]
    fn local_lease_credentials_root() {
        assert!(crate::platform::unix::is_root());
        check_local_lease_credentials();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn local_uid_builder_measures_private_attempt_objects() {
        use crate::config::DeploymentKind;
        use std::process::Command;
        use thala_domain::job::JobIsolation;
        use thala_domain::persona::Persona;
        use thala_domain::projection::{DoctorEntry, DoctorKind};

        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        let worktree = root.path().join("worktree");
        let attempt = root.path().join("attempt");
        std::fs::create_dir(&repo).unwrap();
        std::fs::create_dir(&attempt).unwrap();
        let run = |dir: &Path, args: &[&str], private: bool| {
            let mut cmd = Command::new("git");
            cmd.args(args)
                .current_dir(dir)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", root.path())
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null");
            if private {
                cmd.env("GIT_OBJECT_DIRECTORY", &attempt).env(
                    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                    repo.join(".git/objects"),
                );
            }
            let output = cmd.output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        run(&repo, &["init", "-q"], false);
        run(&repo, &["config", "user.name", "fixture"], false);
        run(
            &repo,
            &["config", "user.email", "fixture@example.invalid"],
            false,
        );
        std::fs::write(repo.join("seed"), "base").unwrap();
        run(&repo, &["add", "seed"], false);
        run(&repo, &["commit", "-qm", "base"], false);
        let base = run(&repo, &["rev-parse", "HEAD"], false);
        run(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "attempt",
                worktree.to_str().unwrap(),
            ],
            false,
        );
        std::fs::write(worktree.join("seed"), "private").unwrap();
        run(&worktree, &["add", "seed"], true);
        run(&worktree, &["commit", "-qm", "private"], true);
        let commit = run(&worktree, &["rev-parse", "HEAD"], true);
        let tree = run(&worktree, &["rev-parse", "HEAD^{tree}"], true);
        let mut launch = g20_launch(root.path());
        launch.isolation = JobIsolation::UidSeparated;
        launch.uid_gid = Some((24001, 24001));
        launch.launch_commit = Some(base.into());
        launch
            .env
            .insert("GIT_OBJECT_DIRECTORY".into(), attempt.display().to_string());
        launch.env.insert(
            "GIT_ALTERNATE_OBJECT_DIRECTORIES".into(),
            repo.join(".git/objects").display().to_string(),
        );
        let paths = crate::config::runtime_paths_from(root.path(), root.path());
        let config: crate::config::DaemonConfig = serde_json::from_value(serde_json::json!({
            "paths": paths, "repo_dir": repo, "harness_tables": [], "persona_uids": {},
            "core_uid": null, "same_uid_execution_enabled": false, "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 60, "job_timeout_secs": {}, "gate_timeout_secs": 60,
            "straggler_grace_secs": 0, "kill_grace_secs": 1, "retention_secs": 60,
            "tick_interval_ms": 10, "worktree_capacity": 2,
            "job_git_identity": ["thala", "thala@example.invalid"], "powershell_bin": "pwsh",
            "inherited_env": {}, "toolchain_executables": {}, "deployment": "local"
        }))
        .unwrap();
        let git = thala_git::cli::GitCli {
            repo_dir: repo.clone(),
            git_bin: "git".into(),
        };
        assert_eq!(
            super::measured_head_tree(&launch, DeploymentKind::Local, &git, &worktree, 5)
                .unwrap()
                .map(|id| id.to_string()),
            Some(tree.clone())
        );
        let facts =
            super::measure_workspace_check(&launch, &config, &git, &worktree, root.path()).unwrap();
        assert_eq!(facts.head_commit.map(|id| id.to_string()), Some(commit));
        assert!(facts.head_descends_from_launch);
        let mut ordinary = launch.clone();
        ordinary.env.remove("GIT_OBJECT_DIRECTORY");
        assert_ne!(
            super::measured_head_tree(&ordinary, DeploymentKind::Local, &git, &worktree, 5)
                .ok()
                .flatten()
                .map(|id| id.to_string()),
            Some(tree.clone())
        );
        ordinary = launch.clone();
        ordinary.persona = Persona::Reviewer;
        assert_ne!(
            super::measured_head_tree(&ordinary, DeploymentKind::Local, &git, &worktree, 5)
                .ok()
                .flatten()
                .map(|id| id.to_string()),
            Some(tree)
        );
        std::os::unix::fs::symlink(worktree.join("seed"), attempt.join("unsafe")).unwrap();
        assert!(
            super::measured_head_tree(&launch, DeploymentKind::Local, &git, &worktree, 5).is_err()
        );
        let facts =
            super::measure_workspace_check(&launch, &config, &git, &worktree, root.path()).unwrap();
        assert!(facts.head_commit.is_none());
        assert!(!facts.head_descends_from_launch);
        let entries: Vec<DoctorEntry> = serde_json::from_slice(
            &std::fs::read(Path::new(&config.paths.state_dir).join("daemon-doctor.json")).unwrap(),
        )
        .unwrap();
        assert!(entries
            .iter()
            .any(|entry| entry.kind == DoctorKind::ObjectImportRejected));
    }

    #[cfg(unix)]
    #[test]
    fn managed_local_cargo_vendor_config_and_environment() {
        let root = tempfile::tempdir().unwrap();
        let vendor = root.path().join("cargo-vendor");
        std::fs::create_dir(&vendor).unwrap();
        let mut config = lease_test_config(root.path());
        config.managed_release = true;
        config.paths.program_root = root.path().to_string_lossy().into_owned();
        let launch = g20_launch(&root.path().join("job"));
        let mut command = std::process::Command::new("cargo");
        super::configure_job_environment(&mut command, &launch, &config, &[]).unwrap();
        let cargo_home = Path::new(&launch.job_home).join(".cargo");
        assert_eq!(
            command
                .get_envs()
                .find(|(key, _)| *key == "CARGO_HOME")
                .unwrap()
                .1
                .unwrap(),
            cargo_home.as_os_str()
        );
        let path = cargo_home.join("config.toml");
        let expected = format!("[source.crates-io]\nreplace-with = \"thala-vendored\"\n\n[source.thala-vendored]\ndirectory = {}\n\n[net]\noffline = true\n", serde_json::to_string(&super::path_for_environment(&vendor).unwrap()).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
        super::configure_job_environment(&mut command, &launch, &config, &[]).unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), expected);
    }

    #[cfg(unix)]
    #[test]
    fn managed_local_missing_cargo_vendor_fails_before_creating_home() {
        let root = tempfile::tempdir().unwrap();
        let mut config = lease_test_config(root.path());
        config.managed_release = true;
        config.paths.program_root = root.path().to_string_lossy().into_owned();
        let launch = g20_launch(&root.path().join("job"));
        let error = super::configure_job_environment(
            &mut std::process::Command::new("cargo"),
            &launch,
            &config,
            &[],
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("受管 Local"));
        assert!(error.contains(&root.path().join("cargo-vendor").display().to_string()));
        assert!(error.contains("拒絕啟動 job"));
        assert!(error.contains("不會退回連網"));
        assert!(!Path::new(&launch.job_home).exists());
    }

    #[test]
    fn m5_t1_g20_container_cargo_config_is_offline_for_builder_and_gate() {
        let root = tempfile::tempdir().unwrap();
        let vendor = root.path().join("vendor");
        std::fs::create_dir(&vendor).unwrap();
        for gate in [false, true] {
            let mut launch = g20_launch(&root.path().join(if gate { "gate" } else { "builder" }));
            if gate {
                launch.kind = thala_domain::job::LaunchKind::Gate {
                    gate: thala_domain::gate::GateIdentity(Digest::of(&"unit")),
                    command: "cargo test --workspace --locked --lib --bins --tests".into(),
                    required_environment: "runner=cargo-test".into(),
                    runner: Some(thala_domain::agent::GateRunnerKind::CargoTest),
                };
            }
            super::configure_cargo_vendor(&launch, Some((&vendor, "容器"))).unwrap();
            let path = Path::new(&launch.job_home).join(".cargo/config.toml");
            let config = std::fs::read_to_string(&path).unwrap();
            assert_eq!(config, format!("[source.crates-io]\nreplace-with = \"thala-vendored\"\n\n[source.thala-vendored]\ndirectory = {}\n\n[net]\noffline = true\n", serde_json::to_string(&super::path_for_environment(&vendor).unwrap()).unwrap()));
            // Repeated runner command setup keeps the same config.
            super::configure_cargo_vendor(&launch, Some((&vendor, "容器"))).unwrap();
            assert_eq!(std::fs::read_to_string(path).unwrap(), config);
        }
    }

    #[test]
    fn m5_t1_g20_host_does_not_write_cargo_config() {
        let root = tempfile::tempdir().unwrap();
        let launch = g20_launch(&root.path().join("job"));
        super::configure_cargo_vendor(&launch, None).unwrap();
        assert!(!Path::new(&launch.job_home).exists());
    }

    #[test]
    fn m5_t1_g20_missing_vendor_fails_closed_before_writing() {
        let root = tempfile::tempdir().unwrap();
        let launch = g20_launch(&root.path().join("job"));
        let vendor = root.path().join("missing-vendor");
        let error = super::configure_cargo_vendor(&launch, Some((&vendor, "容器"))).unwrap_err();
        assert!(error.to_string().contains("vendor"));
        assert!(error.to_string().contains(vendor.to_str().unwrap()));
        assert!(!Path::new(&launch.job_home).exists());
    }

    #[test]
    fn s9_6_mechanical_skill_usage_multifile_shell_reads_satisfy_required_skills() {
        use std::collections::BTreeSet;
        use thala_domain::job::{JobOutcome, LaunchRecord, RuntimeRecord};
        let skills = vec![
            ("a".to_owned(), Digest::of(&"a")),
            ("b".to_owned(), Digest::of(&"b")),
        ];
        let digest = Digest::of(&"fixture");
        let launch: LaunchRecord = serde_json::from_value(serde_json::json!({
            "format_version":1,"job":{"job":"job","attempt":1},"claim":"claim","stage":"stage","persona":"builder",
            "kind":"harness","agent_model":{"harness":"codex","model":"fixture"},"shell":"bash","shell_program":"bash",
            "stage_contract_digest":digest,"input_manifest_digest":digest,"skill_list_digest":digest,"materialized_skills":skills,
            "skill_mount":"/skills","runtime_instance_id":"instance","nonce":"nonce","isolation":"same_uid_opt_in",
            "worktree_path":null,"job_home":"/fixture/home","argv":[],"env":{},"uid_gid":null,"timeout_secs":1,
            "launch_commit":null,"worktrees_before":[],"seed_digests":{},"checkout_baseline_digest":null
        })).unwrap();
        let runtime: RuntimeRecord = serde_json::from_value(serde_json::json!({
            "format_version":1,"job":launch.job,"envelope":{"runtime_instance_id":"instance","pid":1,"process_start_time":1,"process_group_id":1,"nonce":"nonce"},
            "resolved_agent_model":launch.agent_model,"process_tree":{"process_group":{"pgid":1}},"isolation":"same_uid_opt_in","launched_unix":1
        })).unwrap();
        for command in [
            "cat /skills/a/SKILL.md /skills/b/SKILL.md",
            "/bin/bash -lc 'cat /skills/a/SKILL.md /skills/b/SKILL.md'",
            "/bin/sh -c \"cat -- '/skills/a/SKILL.md' '/skills/b/SKILL.md'\"",
        ] {
            let event = serde_json::to_vec(&serde_json::json!({"type":"item.completed","item":{"type":"command_execution","command":command,"exit_code":0,"status":"completed"}})).unwrap();
            let mut collected = empty_collected_facts();
            collected.skill_usage_reported = true;
            // Deliberately different from the actual reads, to exercise the wrapper override.
            collected.used_skills = vec![skills[0].clone()];
            adopt_mechanically_observed_skills(
                &mut collected,
                HarnessKind::Codex,
                crate::discovery::mechanically_observed_skills(
                    HarnessKind::Codex,
                    &event,
                    Path::new("/skills"),
                    &skills,
                ),
                true,
            );
            assert_eq!(collected.used_skills, skills, "{command}");
            let mut terminal = super::config_invalid_terminal(&launch);
            terminal.exit_code = Some(0);
            terminal.failure_markers.clear();
            terminal.observed_agent_model = Some(launch.agent_model.clone());
            terminal.used_skills = collected.used_skills;
            terminal.skill_usage_reported = collected.skill_usage_reported;
            terminal.skills_after = skills.clone();
            let result = thala_domain::agent::job_result_from_terminal(
                &launch,
                &runtime,
                Some(&terminal),
                None,
                &skills.iter().map(|(_, digest)| *digest).collect(),
                true,
                &[],
                &BTreeSet::new(),
                thala_domain::ids::Seq(1),
            );
            assert!(
                matches!(result.outcome, JobOutcome::Completed { .. }),
                "{command}: {:?}",
                result.outcome
            );
        }

        // F-SK6: unknown commands before or after a proven read cannot erase it and make
        // an otherwise successful result violate the required-skill contract.
        for (commands, self_reported) in [
            (
                ["cat /skills/a/SKILL.md /skills/b/SKILL.md", "git status"],
                vec![],
            ),
            (
                ["git status", "cat /skills/a/SKILL.md /skills/b/SKILL.md"],
                vec![],
            ),
            // An unparsed reader supplies no negative proof about b. Retain that auxiliary
            // self-report while adding the proven read of a.
            (
                ["cat /skills/a/SKILL.md", "python3 read_skills.py"],
                vec![skills[1].clone()],
            ),
            // Incomplete observation still proves a's digest. A conflicting self-report for
            // that same name must not make the completed job OutputInvalid.
            (
                ["cat /skills/a/SKILL.md", "git status"],
                vec![
                    ("a".to_owned(), Digest::of(&"wrong self-reported digest")),
                    skills[1].clone(),
                ],
            ),
        ] {
            let events = commands
                .map(|command| {
                    serde_json::json!({
                        "type":"item.completed", "item":{
                            "type":"command_execution", "command":command,
                            "exit_code":0, "status":"completed"
                        }
                    })
                    .to_string()
                })
                .join("\n");
            let mut collected = empty_collected_facts();
            collected.skill_usage_reported = true;
            collected.used_skills = self_reported;
            adopt_mechanically_observed_skills(
                &mut collected,
                HarnessKind::Codex,
                crate::discovery::mechanically_observed_skills(
                    HarnessKind::Codex,
                    events.as_bytes(),
                    Path::new("/skills"),
                    &skills,
                ),
                true,
            );
            assert_eq!(collected.used_skills, skills);
            let mut terminal = super::config_invalid_terminal(&launch);
            terminal.exit_code = Some(0);
            terminal.failure_markers.clear();
            terminal.observed_agent_model = Some(launch.agent_model.clone());
            terminal.used_skills = collected.used_skills;
            terminal.skill_usage_reported = collected.skill_usage_reported;
            terminal.skills_after = skills.clone();
            let result = thala_domain::agent::job_result_from_terminal(
                &launch,
                &runtime,
                Some(&terminal),
                None,
                &skills.iter().map(|(_, digest)| *digest).collect(),
                true,
                &[],
                &BTreeSet::new(),
                thala_domain::ids::Seq(1),
            );
            assert!(
                matches!(result.outcome, JobOutcome::Completed { .. }),
                "{:?}",
                result.outcome
            );
        }
    }

    #[test]
    fn s9_6_mechanical_skill_usage_unparsed_command_keeps_self_report() {
        let skills = vec![("required".to_owned(), Digest::of(&"required"))];
        let mut collected = empty_collected_facts();
        collected.used_skills = skills.clone();
        collected.skill_usage_reported = true;
        let event = br#"{"type":"item.completed","item":{"type":"command_execution","command":"python3 read_skills.py /skills/required/SKILL.md","exit_code":0}}"#;
        adopt_mechanically_observed_skills(
            &mut collected,
            HarnessKind::Codex,
            crate::discovery::mechanically_observed_skills(
                HarnessKind::Codex,
                event,
                Path::new("/skills"),
                &skills,
            ),
            true,
        );
        assert_eq!(collected.used_skills, skills);
    }

    #[test]
    fn s9_6_successful_empty_mechanical_observation_overrides_self_report() {
        let mut collected = empty_collected_facts();
        collected.used_skills = vec![("required".to_owned(), Digest::of(&"required"))];
        collected.skill_usage_reported = true;

        adopt_mechanically_observed_skills(
            &mut collected,
            HarnessKind::Codex,
            Some((Vec::new(), true)),
            true,
        );

        assert!(collected.used_skills.is_empty());
        assert!(collected.skill_usage_reported);
    }

    #[test]
    fn s9_6_mechanical_observation_does_not_enable_undeclared_skill_reporting() {
        let mut collected = empty_collected_facts();

        adopt_mechanically_observed_skills(
            &mut collected,
            HarnessKind::Claude,
            Some((Vec::new(), true)),
            false,
        );

        assert!(collected.used_skills.is_empty());
        assert!(
            !collected.skill_usage_reported,
            "a stream event cannot make a harness report a capability its table does not declare"
        );
    }

    #[test]
    fn wrapper_invocation_requires_known_version_and_matching_unique_nonce() {
        let valid = vec![
            "job-wrapper".to_owned(),
            "--launch".to_owned(),
            "C:\\runtime\\launch.json".to_owned(),
            "--config".to_owned(),
            "daemon.json".to_owned(),
            "--thala-nonce=nonce-1".to_owned(),
        ];
        let launch = Path::new("C:\\runtime\\launch.json");
        assert!(wrapper_invocation_valid(1, "nonce-1", launch, &valid));
        assert!(!wrapper_invocation_valid(2, "nonce-1", launch, &valid));
        let mut mismatch = valid.clone();
        *mismatch.last_mut().unwrap() = "--thala-nonce=nonce-2".to_owned();
        assert!(!wrapper_invocation_valid(1, "nonce-1", launch, &mismatch));
        let mut duplicate = valid.clone();
        duplicate.push("--thala-nonce=nonce-1".to_owned());
        assert!(!wrapper_invocation_valid(1, "nonce-1", launch, &duplicate));
        assert!(!wrapper_invocation_valid(1, "nonce-1", launch, &[]));
        let full = [
            "thala-daemon.exe".to_owned(),
            "job-wrapper".to_owned(),
            "--launch".to_owned(),
            "C:\\runtime\\launch.json".to_owned(),
            "--config".to_owned(),
            "C:\\runtime\\daemon-config.json".to_owned(),
            "--thala-nonce=nonce-1".to_owned(),
        ];
        assert!(wrapper_invocation_valid(1, "nonce-1", launch, &full));
    }

    // The whitelist under test is the UID-separated container job environment (HOME, USER=uid,
    // /opt/rust/rustup...; docs/m4-spec.md §3.6 / §8.1, container deployment is Linux only). On
    // Windows `validate_launch_environment` rightly rejects HOME as a reserved key, which is
    // asserted by exit_fidelity.rs windows_s11_6_case_insensitive_reserved_environment_overrides_are_config_invalid.
    #[cfg(target_os = "linux")]
    #[test]
    fn s11_6_job_env_is_whitelist_only() {
        use std::collections::BTreeSet;
        use thala_domain::ids::{JobId, StageId};
        use thala_domain::job::{JobIsolation, JobRef, LaunchKind, LaunchRecord, Shell};
        use thala_domain::persona::Persona;

        let root = tempfile::tempdir().unwrap();
        let mut paths = crate::config::runtime_paths_from(root.path(), root.path());
        paths.job_tmp_root = root.path().join("tmp").display().to_string();
        paths.attempt_objects_root = root.path().join("attempt-objects").display().to_string();
        let mut config = serde_json::from_value::<crate::config::DaemonConfig>(serde_json::json!({
            "paths": paths,
            "repo_dir": root.path().join("repo"),
            "harness_tables": [],
            "persona_uids": {},
            "core_uid": null,
            "same_uid_execution_enabled": false,
            "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 60,
            "job_timeout_secs": {},
            "gate_timeout_secs": 60,
            "straggler_grace_secs": 0,
            "kill_grace_secs": 1,
            "retention_secs": 60,
            "tick_interval_ms": 10,
            "worktree_capacity": 2,
            "job_git_identity": ["thala", "thala@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {
                "PATH": "/usr/bin:/bin",
                "SECRET_X": "nope",
                "THALA_CONFIG": "/etc/thala/daemon.json",
                "LANG": "C",
                "LC_ALL": "C",
                "TZ": "UTC"
            },
            "toolchain_executables": {},
            "deployment": "container"
        }))
        .unwrap();
        config.paths = paths;
        let job = JobRef {
            job: JobId::from("job-1"),
            attempt: 1,
        };
        let digest = Digest::of(&"env");
        let launch = LaunchRecord {
            format_version: 1,
            job: job.clone(),
            claim: thala_domain::ids::ClaimId::from("claim-1"),
            stage: StageId::from("stage-1"),
            persona: Persona::Builder,
            kind: LaunchKind::Harness,
            agent_model: thala_domain::authorization::AgentModel {
                harness: "codex".into(),
                model: "model-x".into(),
            },
            shell: Shell::Bash,
            shell_program: "/bin/sh".into(),
            stage_contract_digest: digest,
            input_manifest_digest: digest,
            skill_list_digest: digest,
            materialized_skills: Vec::new(),
            skill_mount: "/skills".into(),
            runtime_instance_id: "runtime".into(),
            nonce: "nonce".into(),
            isolation: JobIsolation::UidSeparated,
            worktree_path: Some(root.path().join("work").display().to_string()),
            job_home: root.path().join("home").display().to_string(),
            argv: Vec::new(),
            env: crate::launch::container_job_environment(
                &config,
                &job,
                &root.path().join("home").display().to_string(),
                24000,
            ),
            uid_gid: Some((24000, 24000)),
            timeout_secs: 30,
            launch_commit: None,
            worktrees_before: BTreeSet::new(),
            seed_digests: std::collections::BTreeMap::new(),
            checkout_baseline_digest: None,
            build_input: None,
        };
        let environment = super::job_environment_values(&launch, &config, &[]).unwrap();
        assert!(!environment.contains_key("SECRET_X"));
        assert!(!environment.contains_key("THALA_CONFIG"));
        assert!(!environment.contains_key("USERPROFILE"));
        assert!(!environment.contains_key("CARGO_TARGET_DIR"));
        let expected = BTreeSet::from([
            "PATH",
            "LANG",
            "LC_ALL",
            "TZ",
            "TERM",
            "HOME",
            "USER",
            "LOGNAME",
            "TMPDIR",
            "XDG_CONFIG_HOME",
            "XDG_CACHE_HOME",
            "XDG_DATA_HOME",
            "XDG_STATE_HOME",
            "CARGO_HOME",
            "RUSTUP_HOME",
            "GIT_CONFIG_NOSYSTEM",
            "GIT_CONFIG_GLOBAL",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "THALA_JOB",
            "THALA_SKILLS_DIR",
            "PYTHONDONTWRITEBYTECODE",
        ]);
        let actual = environment
            .keys()
            .map(String::as_str)
            .collect::<BTreeSet<_>>();
        assert_eq!(actual, expected);
        assert_eq!(environment.get("USER").map(String::as_str), Some("24000"));
        assert_eq!(
            environment.get("RUSTUP_HOME").map(String::as_str),
            Some("/opt/rust/rustup")
        );
        let mut table: crate::agents::HarnessCommandTable =
            serde_json::from_str(include_str!("../harness/codex.json")).unwrap();
        // Exercise the table's actual decoding contract as well as the whitelist.
        let mut value = serde_json::to_value(&table).unwrap();
        value["env_passthrough"] = serde_json::json!([
            "NO_COLOR",
            "THALA_CONFIG",
            "HOME",
            "RUSTUP_HOME",
            "SECRET_X",
            "LD_PRELOAD"
        ]);
        table = serde_json::from_value(value).unwrap();
        config.harness_tables.push(table);
        config.inherited_env.insert("NO_COLOR".into(), "1".into());
        config
            .inherited_env
            .insert("LD_PRELOAD".into(), "malicious.so".into());
        let passthrough =
            crate::launch::container_job_environment(&config, &job, &launch.job_home, 24000);
        assert_eq!(passthrough.get("NO_COLOR").map(String::as_str), Some("1"));
        for blocked in ["SECRET_X", "THALA_CONFIG", "LD_PRELOAD"] {
            assert!(!passthrough.contains_key(blocked));
        }
        assert_eq!(passthrough["HOME"], launch.job_home);
        assert_eq!(passthrough["RUSTUP_HOME"], "/opt/rust/rustup");
        assert_eq!(
            environment.get("THALA_JOB").map(String::as_str),
            Some("job-1@1")
        );
        assert!(environment
            .get("GIT_OBJECT_DIRECTORY")
            .is_some_and(|value| value.ends_with("job-1@1")));
    }

    #[test]
    fn wp11_copilot_harness_string_configured_executable_matches() {
        use thala_domain::authorization::AgentModel;
        use thala_domain::ids::{ClaimId, JobId, StageId};
        use thala_domain::job::{JobIsolation, JobRef, LaunchKind, LaunchRecord, Shell};
        use thala_domain::persona::Persona;

        let root = tempfile::tempdir().unwrap();
        let executable = root.path().join("copilot");
        std::fs::write(&executable, b"copilot\n").unwrap();
        let executable_text = executable.to_string_lossy().into_owned();
        let mut paths = crate::config::runtime_paths_from(root.path(), root.path());
        paths.job_tmp_root = root.path().join("tmp").display().to_string();
        paths.attempt_objects_root = root.path().join("attempt-objects").display().to_string();
        let mut config = serde_json::from_value::<crate::config::DaemonConfig>(serde_json::json!({
            "paths": paths,
            "repo_dir": root.path().join("repo"),
            "harness_tables": [],
            "persona_uids": {},
            "core_uid": null,
            "same_uid_execution_enabled": false,
            "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 60,
            "job_timeout_secs": {},
            "gate_timeout_secs": 60,
            "straggler_grace_secs": 0,
            "kill_grace_secs": 1,
            "retention_secs": 60,
            "tick_interval_ms": 10,
            "worktree_capacity": 2,
            "job_git_identity": ["thala", "thala@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {},
            "toolchain_executables": {}
        }))
        .unwrap();
        config
            .harness_executables
            .insert(HarnessKind::Copilot, executable_text.clone());
        let digest = Digest::of(&"copilot-launch");
        let launch = LaunchRecord {
            format_version: 1,
            job: JobRef {
                job: JobId::from("job-copilot"),
                attempt: 1,
            },
            claim: ClaimId::from("claim-copilot"),
            stage: StageId::from("stage-copilot"),
            persona: Persona::Builder,
            kind: LaunchKind::Harness,
            agent_model: AgentModel {
                harness: "copilot".into(),
                model: "mai-code-1.1-flash".into(),
            },
            shell: Shell::Bash,
            shell_program: "/bin/sh".into(),
            stage_contract_digest: digest,
            input_manifest_digest: digest,
            skill_list_digest: digest,
            materialized_skills: Vec::new(),
            skill_mount: root.path().join("skills").display().to_string(),
            runtime_instance_id: "runtime".into(),
            nonce: "nonce".into(),
            isolation: JobIsolation::SameUidOptIn,
            worktree_path: None,
            job_home: root.path().join("home").display().to_string(),
            argv: vec![executable_text],
            env: std::collections::BTreeMap::new(),
            uid_gid: None,
            timeout_secs: 30,
            launch_commit: None,
            worktrees_before: std::collections::BTreeSet::new(),
            seed_digests: std::collections::BTreeMap::new(),
            checkout_baseline_digest: None,
            build_input: None,
        };

        assert_eq!(super::harness_launch_violation(&launch, &config), None);
    }
}

/// M5 出關整合修正包 P12（R96、issue #32 第一項）：agent job 套用 CargoTest gate 的 cargo 環境。
/// `configure_child` 在 Container 設定下會先要求 image 的 cargo vendor 目錄，host 單元測試無法
/// 直接呼叫；這裡以它傳給 `job_environment_values` 的同一組鍵值來源斷言完整環境。
/// Windows 沒有 Container 部署，且 `job_environment_values` 另需 SystemRoot，本模組只在 unix 編譯。
#[cfg(all(test, unix))]
mod m5_exit_p12_tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::Path;

    use thala_domain::digest::Digest;
    use thala_domain::ids::{JobId, StageId};
    use thala_domain::job::{JobIsolation, JobRef, LaunchKind, LaunchRecord, Shell};
    use thala_domain::persona::Persona;

    use crate::config::DaemonConfig;
    use crate::gate_runner::container_cargo_pairs;

    const CARGO_KEYS: [&str; 3] = [
        "CARGO_INCREMENTAL",
        "CARGO_PROFILE_DEV_DEBUG",
        "CARGO_PROFILE_TEST_DEBUG",
    ];
    const PARALLEL_KEYS: [&str; 2] = ["CARGO_BUILD_JOBS", "RUST_TEST_THREADS"];

    fn p12_config(root: &Path, deployment: &str) -> DaemonConfig {
        let mut paths = crate::config::runtime_paths_from(root, root);
        paths.job_tmp_root = root.join("tmp").display().to_string();
        paths.attempt_objects_root = root.join("attempt-objects").display().to_string();
        let mut config = serde_json::from_value::<DaemonConfig>(serde_json::json!({
            "paths": paths,
            "repo_dir": root.join("repo"),
            "harness_tables": [],
            "persona_uids": {},
            "core_uid": null,
            "same_uid_execution_enabled": false,
            "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 60,
            "job_timeout_secs": {},
            "gate_timeout_secs": 60,
            "straggler_grace_secs": 0,
            "kill_grace_secs": 1,
            "retention_secs": 60,
            "tick_interval_ms": 10,
            "worktree_capacity": 2,
            "job_git_identity": ["thala", "thala@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {
                "PATH": "/usr/bin:/bin",
                "SECRET_X": "nope",
                "THALA_CONFIG": "/etc/thala/daemon.json",
                "LANG": "C",
                "LC_ALL": "C",
                "TZ": "UTC"
            },
            "toolchain_executables": {},
            "deployment": deployment
        }))
        .unwrap();
        config.paths = paths;
        config
    }

    fn p12_harness_launch(
        root: &Path,
        env: BTreeMap<String, String>,
        uid_gid: Option<(u32, u32)>,
    ) -> LaunchRecord {
        let digest = Digest::of(&"m5-exit-p12");
        LaunchRecord {
            format_version: 1,
            job: JobRef {
                job: JobId::from("job-1"),
                attempt: 1,
            },
            claim: thala_domain::ids::ClaimId::from("claim-1"),
            stage: StageId::from("stage-1"),
            persona: Persona::Builder,
            kind: LaunchKind::Harness,
            agent_model: thala_domain::authorization::AgentModel {
                harness: "codex".into(),
                model: "model-x".into(),
            },
            shell: Shell::Bash,
            shell_program: "/bin/sh".into(),
            stage_contract_digest: digest,
            input_manifest_digest: digest,
            skill_list_digest: digest,
            materialized_skills: Vec::new(),
            skill_mount: "/skills".into(),
            runtime_instance_id: "runtime".into(),
            nonce: "nonce".into(),
            isolation: if uid_gid.is_some() {
                JobIsolation::UidSeparated
            } else {
                JobIsolation::SameUidOptIn
            },
            worktree_path: Some(root.join("work").display().to_string()),
            job_home: root.join("home").display().to_string(),
            argv: Vec::new(),
            env,
            uid_gid,
            timeout_secs: 30,
            launch_commit: None,
            worktrees_before: BTreeSet::new(),
            seed_digests: BTreeMap::new(),
            checkout_baseline_digest: None,
            build_input: None,
        }
    }

    // 白名單本體與 `s11_6_job_env_is_whitelist_only` 相同（m4 §8.3，Container 部署只在 Linux）；
    // P12 只在其上加三個 cargo 鍵。
    #[cfg(target_os = "linux")]
    #[test]
    fn m5_exit_p12_container_agent_environment_is_whitelist_plus_cargo_settings() {
        let root = tempfile::tempdir().unwrap();
        let config = p12_config(root.path(), "container");
        let job = JobRef {
            job: JobId::from("job-1"),
            attempt: 1,
        };
        let home = root.path().join("home").display().to_string();
        let mut launch = p12_harness_launch(
            root.path(),
            crate::launch::container_job_environment(&config, &job, &home, 24000),
            Some((24000, 24000)),
        );
        let pairs = container_cargo_pairs(super::uses_attempt_object_context(
            &launch,
            config.deployment,
        ));
        let mut expected_pairs = CARGO_KEYS.map(|key| (key, "0")).to_vec();
        expected_pairs.extend(PARALLEL_KEYS.map(|key| (key, "8")));
        assert_eq!(
            pairs
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_str()))
                .collect::<Vec<_>>(),
            expected_pairs
        );

        let environment = super::job_environment_values(&launch, &config, &pairs).unwrap();
        let mut expected = BTreeSet::from([
            "PATH",
            "LANG",
            "LC_ALL",
            "TZ",
            "TERM",
            "HOME",
            "USER",
            "LOGNAME",
            "TMPDIR",
            "XDG_CONFIG_HOME",
            "XDG_CACHE_HOME",
            "XDG_DATA_HOME",
            "XDG_STATE_HOME",
            "CARGO_HOME",
            "RUSTUP_HOME",
            "GIT_CONFIG_NOSYSTEM",
            "GIT_CONFIG_GLOBAL",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "THALA_JOB",
            "THALA_SKILLS_DIR",
            "PYTHONDONTWRITEBYTECODE",
        ]);
        expected.extend(CARGO_KEYS);
        expected.extend(PARALLEL_KEYS);
        let actual = environment
            .keys()
            .map(String::as_str)
            .collect::<BTreeSet<_>>();
        assert_eq!(
            actual, expected,
            "§8.3 白名單加三個 cargo 鍵與兩個併行鍵，不多不少"
        );
        for key in CARGO_KEYS {
            assert_eq!(environment.get(key).map(String::as_str), Some("0"), "{key}");
        }
        for key in PARALLEL_KEYS {
            assert_eq!(environment.get(key).map(String::as_str), Some("8"), "{key}");
        }
        assert!(!environment.contains_key("CARGO_TARGET_DIR"));
        assert!(environment
            .get("GIT_OBJECT_DIRECTORY")
            .is_some_and(|value| value.ends_with("job-1@1")));
        assert!(environment.contains_key("GIT_ALTERNATE_OBJECT_DIRECTORIES"));

        // 三個鍵晚於 launch.env 套用，launch.env 蓋不掉。
        for key in CARGO_KEYS.into_iter().chain(PARALLEL_KEYS) {
            launch.env.insert(key.to_owned(), "1".to_owned());
        }
        let environment = super::job_environment_values(&launch, &config, &pairs).unwrap();
        for key in CARGO_KEYS {
            assert_eq!(environment.get(key).map(String::as_str), Some("0"), "{key}");
        }
        for key in PARALLEL_KEYS {
            assert_eq!(environment.get(key).map(String::as_str), Some("8"), "{key}");
        }
    }

    #[test]
    fn m5_exit_p12_local_agent_environment_by_isolation() {
        let root = tempfile::tempdir().unwrap();
        let config = p12_config(root.path(), "local");
        for (uid, leased) in [
            (None, false),
            (Some((24000, 24000)), true),
            (Some((24000, 24000)), false),
        ] {
            let mut launch = p12_harness_launch(root.path(), BTreeMap::new(), uid);
            launch.env.insert("CARGO_INCREMENTAL".into(), "1".into());
            for key in PARALLEL_KEYS {
                launch.env.insert(key.into(), "16".into());
            }
            if leased {
                launch
                    .env
                    .insert("GIT_OBJECT_DIRECTORY".into(), "objects".into());
            }
            let pairs = container_cargo_pairs(super::uses_attempt_object_context(
                &launch,
                config.deployment,
            ));
            let mut expected = if leased {
                CARGO_KEYS.map(|key| (key, "0")).to_vec()
            } else {
                Vec::new()
            };
            expected.extend(PARALLEL_KEYS.map(|key| (key, "8")));
            assert_eq!(
                pairs
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_str()))
                    .collect::<Vec<_>>(),
                expected
            );
            let env = super::job_environment_values(&launch, &config, &pairs).unwrap();
            assert_eq!(
                env.get("CARGO_INCREMENTAL").map(String::as_str),
                Some(if leased { "0" } else { "1" })
            );
            for key in &CARGO_KEYS[1..] {
                assert_eq!(
                    env.get(*key).map(String::as_str),
                    if leased { Some("0") } else { None }
                );
            }
            for key in PARALLEL_KEYS {
                assert_eq!(env.get(key).map(String::as_str), Some("8"));
            }
            assert_eq!(
                env.get("CARGO_TARGET_DIR"),
                Some(&root.path().join("work/target").display().to_string())
            );
        }
    }
}
