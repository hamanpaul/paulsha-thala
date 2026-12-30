#![allow(dead_code)]

pub mod cli;
pub mod core_loop;
pub mod daemon;
pub mod discovery;
#[cfg(unix)]
pub mod executable;
pub mod harvest;
mod isolated;
pub mod launch;
pub mod launch_recovery;
pub mod monitor;
pub mod skills;
pub mod worktree;
pub mod worktree_cleanup;
pub mod wp10_core;
pub mod wp10_harvest;
pub mod wp13;
pub mod wp7;
pub mod writable;
use std::collections::{BTreeMap, BTreeSet};
#[cfg(windows)]
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::thread;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use thala_daemon::config::RuntimePaths;
use thala_domain::authorization::AgentModel;
use thala_domain::digest::Digest;
use thala_domain::ids::{ClaimId, JobId, StageId};
use thala_domain::job::{JobIsolation, JobRef, LaunchKind, LaunchRecord, Shell};
use thala_domain::persona::Persona;
use thala_domain::skill::SkillFileFacts;

pub(super) const TEST_JOB_UID: u32 = 23_001;
pub(super) const TEST_JOB_GID: u32 = 23_004;
pub(super) const TEST_CORE_UID: u32 = 23_003;
pub(super) const TEST_CORE_GID: u32 = 23_003;

/// 另開同一個測試執行檔，避免其他案例在 fork 時繼承剛寫入的執行檔。
/// 保留原本的探測、注入與呼叫次數，其餘測試仍可平行執行。
pub fn isolated_release_probe() -> bool {
    let thread = std::thread::current();
    let test = thread.name().expect("測試案例名稱");
    isolated::run_in_child(test, "THALA_RELEASE_PROBE_CHILD", false)
}

/// Prepare the isolated test database before a real Core, daemon, or CLI opens it through
/// `open_checked`. Production startup deliberately does not create or migrate the database.
///
/// `open_path` applies only production `MIGRATIONS` (schema 5). A release fixture may already
/// have committed schema 6; reopening that file through `open_path` reports it as newer than
/// the binary. Versions above the production maximum are accepted when this binary's registered
/// migrations already include them, using that derived range and without migrating again.
pub(super) fn initialize_test_store(config: &thala_daemon::config::DaemonConfig) -> io::Result<()> {
    let database = Path::new(&config.paths.state_db);
    if let Some(parent) = database
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    if fs::symlink_metadata(database).is_ok_and(|metadata| metadata.is_file()) {
        if let Ok(existing) = thala_store::connection::open_read_only(database) {
            let version: u32 = existing
                .pragma_query_value(None, "user_version", |row| row.get(0))
                .map_err(|error| io::Error::other(error.to_string()))?;
            drop(existing);
            let production_max = thala_store::migrate::MIGRATIONS
                .last()
                .map_or(0, |(migration_version, _)| *migration_version);
            if version > production_max {
                let range = thala_daemon::cli::current_schema_range();
                let _receipt = thala_store::connection::open_checked(database, &range, false)
                    .map_err(|error| io::Error::other(error.to_string()))?;
                return Ok(());
            }
        }
    }
    let _receipt = thala_store::connection::open_path(database)
        .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(())
}

pub struct TestRuntime {
    pub root: TempDir,
    pub paths: RuntimePaths,
    pub repo_dir: PathBuf,
    pub fake_harness_dir: PathBuf,
    pub harness_executables: BTreeMap<thala_domain::agent::HarnessKind, String>,
    pub empty_git_config: PathBuf,
    pub xdg_config_dir: PathBuf,
}

pub(super) fn find_executable(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let suffixes = if cfg!(windows) {
        let path_ext = std::env::var_os("PATHEXT").unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".into());
        let mut values = vec![String::new()];
        values.extend(
            path_ext
                .to_string_lossy()
                .split(';')
                .filter(|suffix| !suffix.is_empty())
                .map(str::to_owned),
        );
        values
    } else {
        vec![String::new()]
    };
    for directory in std::env::split_paths(&path) {
        for suffix in &suffixes {
            let candidate = directory.join(format!("{name}{suffix}"));
            let Ok(metadata) = fs::metadata(&candidate) else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if metadata.permissions().mode() & 0o111 == 0 {
                    continue;
                }
            }
            return candidate.canonicalize().ok();
        }
    }
    None
}

pub(super) fn find_python() -> Option<PathBuf> {
    find_executable("python3").or_else(|| find_executable("python"))
}

pub(super) fn required_python() -> PathBuf {
    find_python().unwrap_or_else(|| {
        panic!("Python executable not found: tried python3 then python on the test PATH")
    })
}

pub(super) fn direct_rust_toolchain() -> io::Result<(PathBuf, PathBuf)> {
    // A host-built test executable can run inside the candidate image. Its
    // runtime Cargo override names that image's toolchain, never the host HOME.
    let cargo = std::env::var_os("CARGO")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO")));
    let canonical_cargo = fs::canonicalize(&cargo).unwrap_or_else(|_| cargo.clone());
    let is_rustup_proxy = canonical_cargo
        .file_stem()
        .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case("rustup"))
        || cargo
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case("bin"))
            && cargo
                .parent()
                .and_then(Path::parent)
                .and_then(Path::file_name)
                .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case(".cargo"));
    let bin = if is_rustup_proxy {
        let proxy_bin = cargo
            .parent()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "CARGO has no parent"))?;
        let rustc_proxy = proxy_bin.join(if cfg!(windows) { "rustc.exe" } else { "rustc" });
        let output = Command::new(&rustc_proxy)
            .arg("--print")
            .arg("sysroot")
            .output()?;
        if !output.status.success() {
            return Err(io::Error::other(format!(
                "rustc --print sysroot failed with {}",
                output.status
            )));
        }
        PathBuf::from(String::from_utf8_lossy(&output.stdout).trim()).join("bin")
    } else {
        canonical_cargo
            .parent()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "CARGO has no parent"))?
            .to_path_buf()
    };
    let cargo = bin.join(if cfg!(windows) { "cargo.exe" } else { "cargo" });
    let rustc = bin.join(if cfg!(windows) { "rustc.exe" } else { "rustc" });
    if !cargo.is_file() || !rustc.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "direct Rust toolchain executables are missing in {}",
                bin.display()
            ),
        ));
    }
    Ok((fs::canonicalize(cargo)?, fs::canonicalize(rustc)?))
}

pub fn wrapper_args(launch_path: &Path, nonce: &str) -> Vec<String> {
    vec![
        "job-wrapper".into(),
        "--launch".into(),
        launch_path.to_string_lossy().into_owned(),
        "--config".into(),
        "test-daemon-config.json".into(),
        format!("--thala-nonce={nonce}"),
    ]
}

pub fn run_wrapper(
    launch_path: impl AsRef<Path>,
    config: &thala_daemon::config::DaemonConfig,
) -> io::Result<thala_domain::job::TerminalRecord> {
    let launch_path = launch_path.as_ref();
    let launch: LaunchRecord = thala_daemon::envelope_io::read_json(launch_path)?;
    let runtime_dir = launch_path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "launch path has no parent"))?;
    let config_path = runtime_dir.join("daemon-config.json");
    fs::write(&config_path, serde_json::to_vec(config)?)?;
    #[cfg(windows)]
    let _job = thala_daemon::platform::windows_job::create_named_job_object(
        &thala_daemon::platform::windows::job_object_name(&launch),
    )?;
    let mut command = wrapper_child_command(launch_path, &launch, config, &config_path)?;
    let wrapper_executable = PathBuf::from(command.get_program());
    let argv = command
        .get_args()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(" ");
    let mut child = command.spawn().map_err(|error| {
        let paths = [
            wrapper_executable.as_path(),
            launch_path,
            config_path.as_path(),
            runtime_dir,
            Path::new(&launch.job_home),
        ]
        .iter()
        .map(|path| spawn_path_diagnostic(path))
        .collect::<Vec<_>>()
        .join("; ");
        io::Error::new(
            error.kind(),
            format!(
                "failed to spawn wrapper test helper {} ({error}); paths: {paths}",
                wrapper_executable.display()
            ),
        )
    })?;
    let status = wait_for_wrapper_child(&mut child, runtime_dir, &argv)?;
    if !status.success() {
        return Err(io::Error::other(wrapper_child_report(
            &format!("wrapper child failed with {status}"),
            runtime_dir,
            &argv,
        )));
    }
    thala_daemon::envelope_io::read_json(runtime_dir.join("terminal.json"))
}

/// A wrapper child that produces no output for this long is stuck; it is killed and reported.
const WRAPPER_CHILD_STALL_TIMEOUT: Duration = Duration::from_secs(30);
/// Hard upper bound for one wrapper child, regardless of output.
const WRAPPER_CHILD_TOTAL_TIMEOUT: Duration = Duration::from_secs(120);
/// Bytes of each wrapper log kept in failure reports.
const WRAPPER_LOG_TAIL_BYTES: usize = 4096;

/// Waits for a wrapper child whose stdout and stderr are files in `runtime_dir`. Any growth of
/// either file counts as progress and extends the stall deadline; the total deadline never extends.
fn wait_for_wrapper_child(
    child: &mut Child,
    runtime_dir: &Path,
    argv: &str,
) -> io::Result<std::process::ExitStatus> {
    let started = Instant::now();
    let mut last_progress = started;
    let mut last_lengths = wrapper_log_lengths(runtime_dir);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        let lengths = wrapper_log_lengths(runtime_dir);
        let now = Instant::now();
        if lengths != last_lengths {
            last_lengths = lengths;
            last_progress = now;
        }
        let reason = if now.duration_since(last_progress) >= WRAPPER_CHILD_STALL_TIMEOUT {
            Some(format!(
                "no output for {}s",
                WRAPPER_CHILD_STALL_TIMEOUT.as_secs()
            ))
        } else if now.duration_since(started) >= WRAPPER_CHILD_TOTAL_TIMEOUT {
            Some(format!(
                "exceeded {}s total",
                WRAPPER_CHILD_TOTAL_TIMEOUT.as_secs()
            ))
        } else {
            None
        };
        if let Some(reason) = reason {
            let _ = child.kill();
            let status = child.wait()?;
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                wrapper_child_report(
                    &format!("wrapper child timed out ({reason}); killed, exit {status}"),
                    runtime_dir,
                    argv,
                ),
            ));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn wrapper_log_lengths(runtime_dir: &Path) -> (u64, u64) {
    let length = |name: &str| {
        fs::metadata(runtime_dir.join(name))
            .map(|metadata| metadata.len())
            .unwrap_or(0)
    };
    (length("wrapper.stdout.log"), length("wrapper.stderr.log"))
}

fn log_tail(path: &Path) -> String {
    match fs::read(path) {
        Ok(bytes) => {
            let start = bytes.len().saturating_sub(WRAPPER_LOG_TAIL_BYTES);
            let prefix = if start > 0 { "...(truncated)\n" } else { "" };
            format!("{prefix}{}", String::from_utf8_lossy(&bytes[start..]))
        }
        Err(error) => format!("<unavailable: {error}>"),
    }
}

fn wrapper_child_report(headline: &str, runtime_dir: &Path, argv: &str) -> String {
    format!(
        "{headline}\nargv: {argv}\nwrapper.stdout.log tail:\n{}\nwrapper.stderr.log tail:\n{}\nwrapper.child.diag.log:\n{}",
        log_tail(&runtime_dir.join("wrapper.stdout.log")),
        log_tail(&runtime_dir.join("wrapper.stderr.log")),
        log_tail(&runtime_dir.join("wrapper.child.diag.log")),
    )
}

pub(super) fn wrapper_child_command(
    launch_path: &Path,
    launch: &LaunchRecord,
    config: &thala_daemon::config::DaemonConfig,
    config_path: &Path,
) -> io::Result<Command> {
    #[cfg(not(windows))]
    let _ = config;
    let mut command = Command::new(std::env::current_exe()?);
    let runtime_dir = launch_path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "launch path has no parent"))?;
    let wrapper_stdout = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(runtime_dir.join("wrapper.stdout.log"))?;
    let wrapper_stderr = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(runtime_dir.join("wrapper.stderr.log"))?;
    command
        .args([
            "--exact",
            "common::ci_wrapper_child_runs_wrapper",
            "--nocapture",
        ])
        .env_clear()
        .env("THALA_WRAPPER_CHILD_LAUNCH", launch_path)
        .env("THALA_WRAPPER_CHILD_CONFIG", config_path)
        .env(
            "THALA_WRAPPER_CHILD_SPAWN_NONCE_FINGERPRINT",
            nonce_fingerprint(&launch.nonce),
        )
        .env(
            "THALA_WRAPPER_CHILD_PARENT_TEST",
            std::thread::current().name().unwrap_or("<unnamed thread>"),
        )
        .env("HOME", &launch.job_home)
        .env("USERPROFILE", &launch.job_home)
        .env("PATH", minimal_system_path())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(wrapper_stdout))
        .stderr(std::process::Stdio::from(wrapper_stderr));
    add_git_to_command_path(&mut command);
    if launch
        .env
        .get("TEST_REAPER_FAILURE")
        .is_some_and(|value| value == "1")
    {
        command.env("THALA_TEST_REAPER_FAILURE", "1");
    }
    #[cfg(windows)]
    for key in ["SystemRoot", "WINDIR", "COMSPEC", "TEMP", "TMP", "PATHEXT"] {
        if let Some(value) = inherited_environment_value(config, key) {
            command.env(key, value);
        }
    }
    #[cfg(windows)]
    {
        let appdata = Path::new(&launch.job_home).join("AppData/Roaming");
        let local_appdata = Path::new(&launch.job_home).join("AppData/Local");
        fs::create_dir_all(&appdata)?;
        fs::create_dir_all(&local_appdata)?;
        command
            .env("APPDATA", appdata)
            .env("LOCALAPPDATA", local_appdata)
            .env("PATHEXT", ".COM;.EXE;.BAT;.CMD");
    }
    #[cfg(unix)]
    thala_daemon::platform::unix::install_session_leader(&mut command);
    Ok(command)
}

type GateRunOutput = (
    Option<i32>,
    bool,
    Option<Vec<thala_domain::agent::ExecutedArtifact>>,
    Option<bool>,
    Option<bool>,
    u32,
);

pub(super) fn run_gate(
    launch: &LaunchRecord,
    config: &thala_daemon::config::DaemonConfig,
    runtime_dir: &Path,
) -> io::Result<GateRunOutput> {
    fs::create_dir_all(runtime_dir)?;
    let launch_path = write_launch(runtime_dir, launch)?;
    let config_path = runtime_dir.join("daemon-config.json");
    fs::write(&config_path, serde_json::to_vec(config)?)?;
    #[cfg(windows)]
    let _job = thala_daemon::platform::windows_job::create_named_job_object(
        &thala_daemon::platform::windows::job_object_name(launch),
    )?;
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(["--exact", "common::ci_gate_runner_child_runs"])
        .env_clear()
        .env("THALA_GATE_CHILD_LAUNCH", &launch_path)
        .env("THALA_GATE_CHILD_CONFIG", &config_path)
        .env("HOME", &launch.job_home)
        .env("USERPROFILE", &launch.job_home)
        .env("PATH", minimal_system_path());
    add_git_to_command_path(&mut command);
    #[cfg(windows)]
    for key in ["SystemRoot", "WINDIR", "COMSPEC", "TEMP", "TMP", "PATHEXT"] {
        if let Some(value) = inherited_environment_value(config, key) {
            command.env(key, value);
        }
    }
    #[cfg(windows)]
    {
        let appdata = Path::new(&launch.job_home).join("AppData/Roaming");
        let local_appdata = Path::new(&launch.job_home).join("AppData/Local");
        fs::create_dir_all(&appdata)?;
        fs::create_dir_all(&local_appdata)?;
        command
            .env("APPDATA", appdata)
            .env("LOCALAPPDATA", local_appdata)
            .env("PATHEXT", ".COM;.EXE;.BAT;.CMD");
    }
    #[cfg(unix)]
    thala_daemon::platform::unix::install_session_leader(&mut command);
    let output = command.output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "gate runner child failed with {}\nstdout:\n{}\nstderr:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    let result: serde_json::Value =
        thala_daemon::envelope_io::read_json(runtime_dir.join("gate-run-result.json"))?;
    if let Some(error) = result.get("error").and_then(serde_json::Value::as_str) {
        return Err(io::Error::other(error.to_owned()));
    }
    serde_json::from_value(
        result
            .get("result")
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "gate result is missing"))?,
    )
    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

pub fn gate_diagnostics(runtime_dir: &Path) -> String {
    let mut diagnostic = format!("runtime_dir={}", runtime_dir.display());
    let launch: Option<LaunchRecord> =
        thala_daemon::envelope_io::read_json(runtime_dir.join("launch.json")).ok();
    for name in [
        "gate-build.jsonl",
        "stdout.log",
        "stderr.log",
        "gate-artifacts.json",
        "gate-run-result.json",
        "terminal.json",
    ] {
        let path = runtime_dir.join(name);
        let contents =
            fs::read_to_string(&path).unwrap_or_else(|error| format!("<unavailable: {error}>"));
        diagnostic.push_str(&format!("\n{}:\n{}", path.display(), contents));
        if name == "gate-build.jsonl" {
            for line in contents.lines() {
                let Ok(message) = serde_json::from_str::<serde_json::Value>(line) else {
                    continue;
                };
                if message.get("reason").and_then(serde_json::Value::as_str)
                    == Some("compiler-message")
                {
                    if let Some(rendered) = message
                        .get("message")
                        .and_then(|message| message.get("rendered"))
                        .and_then(serde_json::Value::as_str)
                    {
                        diagnostic.push_str("\nrendered compiler-message:\n");
                        diagnostic.push_str(rendered);
                    }
                }
            }
        }
        if name == "gate-artifacts.json" {
            if let (Some(launch), Ok(value)) = (
                launch.as_ref(),
                thala_daemon::envelope_io::read_json::<serde_json::Value>(&path),
            ) {
                let artifacts = value.as_array().or_else(|| {
                    value
                        .get("executed_artifacts")
                        .and_then(|value| value.as_array())
                });
                if let (Some(worktree), Some(artifacts)) =
                    (launch.worktree_path.as_deref(), artifacts)
                {
                    for artifact in artifacts {
                        if let Some(relative) = artifact.get("path").and_then(|path| path.as_str())
                        {
                            diagnostic.push_str(&format!(
                                "\nactual artifact path: {}",
                                Path::new(worktree).join(relative).display()
                            ));
                        }
                    }
                }
            }
        }
    }
    diagnostic
}

pub(super) fn minimal_system_path() -> String {
    #[cfg(unix)]
    {
        "/usr/bin:/bin".into()
    }
    #[cfg(windows)]
    {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        Path::new(&root)
            .join("System32")
            .to_string_lossy()
            .into_owned()
    }
}

/// Program name of git as the launch path runs it. Windows looks for `git.exe` only.
#[cfg(windows)]
const GIT_PROGRAM: &str = "git.exe";
#[cfg(not(windows))]
const GIT_PROGRAM: &str = "git";

/// Directory of the test process's git: the first PATH entry that holds [`GIT_PROGRAM`].
///
/// Children that run the launch path resolve `git` on their own PATH, and the minimal PATHs these
/// helpers give them omit the Git directory. On Windows a missing `git.exe` panics, because a child
/// without git cannot run the launch path. Other platforms return `None` when git is absent, so their
/// child environments stay as they were.
pub(super) fn git_directory() -> Option<PathBuf> {
    let program = find_executable(GIT_PROGRAM);
    #[cfg(windows)]
    if program.is_none() {
        panic!(
            "git.exe was not found on the test process PATH: the launch path runs `git --version` in \
             child processes, so install Git for Windows and put its directory on PATH before running \
             these tests"
        );
    }
    let directory = program?.parent()?.to_path_buf();
    #[cfg(windows)]
    {
        Some(
            thala_daemon::config::canonical_windows_path_for_display(&directory).unwrap_or_else(
                |error| {
                    panic!(
                        "git directory {} cannot be canonicalized: {error}",
                        directory.display()
                    )
                },
            ),
        )
    }
    #[cfg(not(windows))]
    {
        Some(directory)
    }
}

/// Appends `directory` to a Windows PATH value with `;`, unless the value already lists it. Entries
/// are compared the way Windows compares directories: case-insensitively, ignoring trailing separators.
#[cfg(windows)]
fn path_with_directory(path: &OsStr, directory: &Path) -> OsString {
    let normalize = |text: &str| text.trim_end_matches(['\\', '/']).to_ascii_lowercase();
    let wanted = normalize(&directory.to_string_lossy());
    if std::env::split_paths(path).any(|entry| normalize(&entry.to_string_lossy()) == wanted) {
        return path.to_os_string();
    }
    let mut value = path.to_os_string();
    if !value.is_empty() {
        value.push(";");
    }
    value.push(directory);
    value
}

/// Lets git resolve in a child process that is started with an explicit environment (Windows only).
///
/// Windows looks `git` up on the PATH of the process that runs it, and the minimal PATHs these helpers
/// set on daemons, launch children and gate runners contain no Git directory. This appends
/// [`git_directory`] to the PATH the command passes on. The existing PATH key is reused whatever its
/// case, so the environment never gains a second `PATH` key; a command that sets no PATH gets only the
/// Git directory. Call it after `env_clear()` and the explicit variables. A command that keeps the
/// inherited environment already reaches git through the test process PATH, so it must not be passed here.
pub(super) fn add_git_to_command_path(command: &mut Command) {
    #[cfg(windows)]
    {
        let explicit = command
            .get_envs()
            .find(|(key, _)| key.to_string_lossy().eq_ignore_ascii_case("PATH"))
            .map(|(key, value)| (key.to_os_string(), value.map(OsStr::to_os_string)));
        let (key, base) = match explicit {
            Some((key, base)) => (key, base.unwrap_or_default()),
            None => (OsString::from("PATH"), OsString::new()),
        };
        let directory = git_directory().expect("git_directory returns a directory on Windows");
        command.env(key, path_with_directory(&base, &directory));
    }
    #[cfg(not(windows))]
    let _ = command;
}

/// Adds the Git directory to the PATH of `config.inherited_env`, which the daemon hands to its real
/// Core as the Core's whole environment. The Core runs `git` on that PATH, and [`daemon_config`]'s
/// minimal PATH has no Git directory on Windows. Use it for every config whose real Core must run
/// git. Only Windows changes anything.
pub(super) fn add_git_to_inherited_path(config: &mut thala_daemon::config::DaemonConfig) {
    #[cfg(windows)]
    {
        let key = config
            .inherited_env
            .keys()
            .find(|key| key.eq_ignore_ascii_case("PATH"))
            .cloned()
            .unwrap_or_else(|| "PATH".to_owned());
        let base = OsString::from(config.inherited_env.get(&key).cloned().unwrap_or_default());
        let directory = git_directory().expect("git_directory returns a directory on Windows");
        let path = path_with_directory(&base, &directory)
            .into_string()
            .expect("the inherited PATH is valid Unicode");
        config.inherited_env.insert(key, path);
    }
    #[cfg(not(windows))]
    let _ = config;
}

/// Short fingerprint of a launch nonce for diagnostics. It is a truncated SHA-256 of the nonce, so
/// two spawn sites can be compared without printing the nonce itself.
pub(super) fn nonce_fingerprint(nonce: &str) -> String {
    Digest::of(nonce).to_string().chars().take(16).collect()
}

/// Shell command that echoes `text` on the gate shell of this platform: `printf` on bash and
/// `Write-Output` on PowerShell (`printf` is not a PowerShell command).
pub fn echo_command(text: &str) -> String {
    if cfg!(windows) {
        format!("Write-Output {text}")
    } else {
        format!("printf {text}")
    }
}

pub fn canonical_path_for_display(path: &Path) -> io::Result<PathBuf> {
    #[cfg(windows)]
    {
        thala_daemon::config::canonical_windows_path_for_display(path)
    }
    #[cfg(not(windows))]
    {
        fs::canonicalize(path)
    }
}

/// Runs only inside a wrapper child process. Records argv, parent pid, the test that spawned this
/// child, and any panic into `wrapper.child.diag.log` beside the launch record, so a child that
/// fails after its parent test has moved on can be traced back to that test.
fn install_wrapper_child_diagnostics(launch_path: &Path) -> Option<WrapperChildExitMarker> {
    let runtime_dir = launch_path.parent()?;
    let exit_marker = WrapperChildExitMarker(wrapper_child_exit_marker_path(
        runtime_dir,
        std::process::id(),
    ));
    let diag_path = runtime_dir.join("wrapper.child.diag.log");
    let parent_test = std::env::var("THALA_WRAPPER_CHILD_PARENT_TEST").unwrap_or_default();
    let argv = std::env::args().collect::<Vec<_>>().join(" ");
    #[cfg(unix)]
    let ppid = std::os::unix::process::parent_id().to_string();
    #[cfg(not(unix))]
    let ppid = "unavailable".to_owned();
    let header = format!(
        "pid={} ppid={ppid} parent_test={parent_test} argv={argv} runtime_dir={}\n",
        std::process::id(),
        runtime_dir.display()
    );
    let _ = append_file(&diag_path, &header);
    let previous = std::panic::take_hook();
    let panic_diag_path = diag_path.clone();
    std::panic::set_hook(Box::new(move |info| {
        let _ = append_file(
            &panic_diag_path,
            &format!("panic in wrapper child: {info}\n"),
        );
        previous(info);
    }));
    Some(exit_marker)
}

/// Written when a wrapper child process finishes, including by panic, so the parent can tell that
/// the child no longer touches the runtime directory.
struct WrapperChildExitMarker(PathBuf);

impl Drop for WrapperChildExitMarker {
    fn drop(&mut self) {
        let _ = fs::write(&self.0, b"exited\n");
    }
}

fn wrapper_child_exit_marker_path(runtime_dir: &Path, child_pid: u32) -> PathBuf {
    runtime_dir.join(format!("wrapper.child.{child_pid}.exited"))
}

/// Wrapper children that `TestProcessTree` spawned and handed to the daemon. The daemon keeps
/// them only as detached `Child` handles, so a test can end while one is still running. Its
/// `TestRuntime` must then not remove the runtime directory under it.
struct SpawnedWrapperChild {
    pid: u32,
    runtime_dir: PathBuf,
    exit_marker: PathBuf,
    parent_test: String,
}

static SPAWNED_WRAPPER_CHILDREN: std::sync::Mutex<Vec<SpawnedWrapperChild>> =
    std::sync::Mutex::new(Vec::new());

/// Upper bound for how long a finished test waits for its own wrapper children to exit.
const WRAPPER_CHILD_DRAIN_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) fn register_spawned_wrapper_child(child: &Child, launch_path: &Path) {
    let Some(runtime_dir) = launch_path.parent() else {
        return;
    };
    let record = SpawnedWrapperChild {
        pid: child.id(),
        runtime_dir: runtime_dir.to_path_buf(),
        exit_marker: wrapper_child_exit_marker_path(runtime_dir, child.id()),
        parent_test: std::thread::current()
            .name()
            .unwrap_or("<unnamed thread>")
            .to_owned(),
    };
    SPAWNED_WRAPPER_CHILDREN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(record);
}

/// Waits, up to a bounded timeout, for wrapper children whose runtime directory lies under `root`
/// to write their exit marker. Called from `TestRuntime::drop` before the root is removed.
fn wait_for_spawned_wrapper_children(root: &Path) {
    let mut pending = {
        let mut registry = SPAWNED_WRAPPER_CHILDREN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (ours, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut *registry)
            .into_iter()
            .partition(|record| record.runtime_dir.starts_with(root));
        *registry = rest;
        ours
    };
    let deadline = Instant::now() + WRAPPER_CHILD_DRAIN_TIMEOUT;
    loop {
        pending.retain(|record| !record.exit_marker.exists());
        if pending.is_empty() || Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    for record in &pending {
        eprintln!(
            "wrapper child still running after {}s when test runtime {} was dropped (parent test {}; runtime dir {})",
            WRAPPER_CHILD_DRAIN_TIMEOUT.as_secs(),
            root.display(),
            record.parent_test,
            record.runtime_dir.display()
        );
    }
}

impl Drop for TestRuntime {
    fn drop(&mut self) {
        wait_for_spawned_wrapper_children(self.root.path());
        // 測試可改寫設定內的路徑。只處理自己暫存目錄下的固定子目錄。
        #[cfg(unix)]
        if self
            .root
            .path()
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_dir())
        {
            for name in ["skill-cache", "skill-mounts", "releases"] {
                let _ = writable::make_tree_writable(&self.root.path().join(name));
            }
        }
    }
}

fn append_file(path: &Path, text: &str) -> io::Result<()> {
    use std::io::Write;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(text.as_bytes())
}

#[test]
fn ci_wrapper_child_runs_wrapper() {
    #[cfg(target_os = "linux")]
    if std::env::var_os("THALA_WRAPPER_CHILD_DISABLE_SUBREAPER").is_some() {
        use std::os::unix::process::CommandExt;
        // Fault injection stays in the external helper: Rust unsafe code remains
        // confined to the platform module, and production wrapper setup is unchanged.
        let error = Command::new(required_python())
            .args(["-c", "import ctypes,os,sys; assert ctypes.CDLL(None,use_errno=True).prctl(36,0,0,0,0)==0; os.environ.pop('THALA_WRAPPER_CHILD_DISABLE_SUBREAPER'); os.execv(sys.argv[1],sys.argv[1:])"])
            .arg(std::env::current_exe().unwrap())
            .args(std::env::args_os().skip(1))
            .exec();
        panic!("subreaper fault helper exec failed: {error}");
    }

    let (Some(launch_path), Some(config_path)) = (
        std::env::var_os("THALA_WRAPPER_CHILD_LAUNCH"),
        std::env::var_os("THALA_WRAPPER_CHILD_CONFIG"),
    ) else {
        return;
    };
    let launch_path = PathBuf::from(launch_path);
    let _exit_marker = install_wrapper_child_diagnostics(&launch_path);
    let launch: LaunchRecord =
        thala_daemon::envelope_io::read_json(&launch_path).unwrap_or_else(|error| {
            panic!(
                "read launch {}: {error}",
                spawn_path_diagnostic(&launch_path)
            )
        });
    // The spawner fixed this child's nonce before it started. If launch.json now carries another
    // nonce, the file was replaced after spawn; run_wrapper would then write config_invalid for a
    // launch this child was never spawned for, so stop here and name the launch instead.
    if let Some(spawn_fingerprint) = std::env::var_os("THALA_WRAPPER_CHILD_SPAWN_NONCE_FINGERPRINT")
    {
        let spawn_fingerprint = spawn_fingerprint.to_string_lossy().into_owned();
        let file_fingerprint = nonce_fingerprint(&launch.nonce);
        if spawn_fingerprint != file_fingerprint {
            panic!(
                "launch.json was replaced after the wrapper child was spawned (spawn nonce fingerprint {spawn_fingerprint}, launch.json nonce fingerprint {file_fingerprint}; job {}@{}, runtime_instance_id {}, {})",
                launch.job.job,
                launch.job.attempt,
                launch.runtime_instance_id,
                spawn_path_diagnostic(&launch_path)
            );
        }
    }
    #[cfg(unix)]
    thala_daemon::platform::unix::authorize_test_wrapper_reaper(&launch.nonce);
    #[cfg(unix)]
    if std::env::var_os("THALA_TEST_REAPER_FAILURE").is_some() {
        thala_daemon::platform::unix::fail_next_reaper_for_test();
    }
    #[cfg(windows)]
    if std::env::var_os("THALA_TEST_REAPER_FAILURE").is_some() {
        thala_daemon::platform::windows::fail_next_reaper_for_test();
    }
    let config_path = PathBuf::from(config_path);
    let config = thala_daemon::config::load_config(&config_path).unwrap_or_else(|error| {
        panic!(
            "load daemon config {}: {error}",
            spawn_path_diagnostic(&config_path)
        )
    });
    // run_wrapper reads launch.json again. A replacement between the two reads would give this
    // child an argument nonce that differs from the file it validates, so check for it here.
    let reread: LaunchRecord =
        thala_daemon::envelope_io::read_json(&launch_path).unwrap_or_else(|error| {
            panic!(
                "re-read launch {}: {error}",
                spawn_path_diagnostic(&launch_path)
            )
        });
    assert!(
        reread.nonce == launch.nonce,
        "launch.json changed while the wrapper child was starting (job {}@{}, runtime_instance_id {} -> {}, nonce fingerprint {} -> {}, {})",
        launch.job.job,
        launch.job.attempt,
        launch.runtime_instance_id,
        reread.runtime_instance_id,
        nonce_fingerprint(&launch.nonce),
        nonce_fingerprint(&reread.nonce),
        spawn_path_diagnostic(&launch_path)
    );
    let args = wrapper_args(&launch_path, &launch.nonce);
    thala_daemon::wrapper::run_wrapper(&launch_path, &config, &args).unwrap_or_else(|error| {
        panic!(
            "run wrapper with launch {} and config {}: {error}",
            spawn_path_diagnostic(&launch_path),
            spawn_path_diagnostic(&config_path)
        )
    });
}

#[test]
fn ci_gate_runner_child_runs() {
    let (Some(launch_path), Some(config_path)) = (
        std::env::var_os("THALA_GATE_CHILD_LAUNCH"),
        std::env::var_os("THALA_GATE_CHILD_CONFIG"),
    ) else {
        return;
    };
    let launch_path = PathBuf::from(launch_path);
    let launch: LaunchRecord = thala_daemon::envelope_io::read_json(&launch_path).unwrap();
    let config = thala_daemon::config::load_config(config_path).unwrap();
    #[cfg(unix)]
    {
        thala_daemon::platform::unix::authorize_test_wrapper_reaper(&launch.nonce);
        if launch
            .env
            .get("TEST_REAPER_FAILURE")
            .is_some_and(|value| value == "1")
        {
            thala_daemon::platform::unix::fail_next_reaper_for_test();
        }
    }
    #[cfg(windows)]
    if launch
        .env
        .get("TEST_REAPER_FAILURE")
        .is_some_and(|value| value == "1")
    {
        thala_daemon::platform::windows::fail_next_reaper_for_test();
    }
    #[cfg(windows)]
    let _job = thala_daemon::platform::windows::attach_current_wrapper_to_job(
        &thala_daemon::platform::windows::job_object_name(&launch),
    )
    .unwrap();
    let runtime_dir = launch_path.parent().unwrap();
    let mut stdout = thala_daemon::envelope_io::append_log(runtime_dir.join("stdout.log")).unwrap();
    let mut stderr = thala_daemon::envelope_io::append_log(runtime_dir.join("stderr.log")).unwrap();
    let result = thala_daemon::gate_runner::run_gate(
        &launch,
        &config,
        runtime_dir,
        &mut stdout,
        &mut stderr,
    );
    let value = match result {
        Ok(result) => serde_json::json!({"result": result}),
        Err(error) => serde_json::json!({"error": error.to_string()}),
    };
    thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("gate-run-result.json"), &value)
        .unwrap();
}

/// Parent directory for a test root. On Windows it is the canonical long form: `temp_dir()` can
/// return an 8.3 short name such as `RUNNER~1`, while git prints worktree paths in long form, so a
/// root given in short form would never match git's own paths.
fn long_temp_parent() -> io::Result<PathBuf> {
    let temp = std::env::temp_dir();
    #[cfg(windows)]
    {
        thala_daemon::config::canonical_windows_path_for_display(&temp)
    }
    #[cfg(not(windows))]
    {
        Ok(temp)
    }
}

impl TestRuntime {
    pub fn new() -> io::Result<Self> {
        Self::build(false)
    }

    #[cfg(unix)]
    pub fn new_root_mode() -> io::Result<Self> {
        Self::build(true)
    }

    #[cfg(not(unix))]
    pub fn new_root_mode() -> io::Result<Self> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "root mode is available only on Unix",
        ))
    }

    fn build(root_mode: bool) -> io::Result<Self> {
        let temp_parent = long_temp_parent()?;
        let root = tempfile::Builder::new()
            .tempdir_in(&temp_parent)
            .map_err(|error| {
                Self::test_runtime_io_error("create temporary root", error, &[&temp_parent])
            })?;
        let root_path = root.path();
        let home = root_path.join("home");
        let state = root_path.join("state");
        let runtime = root_path.join("runtime");
        let worktrees = root_path.join("worktrees");
        let isolation = root_path.join("isolation");
        let job_homes = root_path.join("job-homes");
        let skill_mounts = root_path.join("skill-mounts");
        let skills = root_path.join("skills");
        let skill_cache = root_path.join("skill-cache");
        let credential_source = root_path.join("credential-source");
        let credential_cache = root_path.join("credential-cache");
        let job_tmp = root_path.join("job-tmp");
        let repo_dir = root_path.join("repo");
        let fake_harness_dir = root_path.join("fake-bin");
        let empty_git_config = root_path.join("empty.gitconfig");
        let xdg_config_dir = root_path.join("xdg-config");
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = fs::DirBuilder::new();
            builder.mode(0o700);
            builder.create(&state).map_err(|error| {
                Self::test_runtime_io_error("create state directory", error, &[&state])
            })?;
        }
        #[cfg(not(unix))]
        fs::create_dir_all(&state).map_err(|error| {
            Self::test_runtime_io_error("create state directory", error, &[&state])
        })?;
        for directory in [
            &home,
            &runtime,
            &worktrees,
            &isolation,
            &job_homes,
            &skill_mounts,
            &skills,
            &skill_cache,
            &credential_source,
            &credential_cache,
            &job_tmp,
            &repo_dir,
            &fake_harness_dir,
            &xdg_config_dir,
        ] {
            fs::create_dir_all(directory).map_err(|error| {
                Self::test_runtime_io_error("create runtime directory", error, &[directory])
            })?;
        }
        let fake_harness_binary = PathBuf::from(env!("CARGO_BIN_EXE_thala-fake-harness"));
        let fake_harness_suffix = if cfg!(windows) { ".exe" } else { "" };
        for harness in ["codex", "claude", "agy", "pi", "copilot"] {
            let destination = fake_harness_dir.join(format!("{harness}{fake_harness_suffix}"));
            fs::copy(&fake_harness_binary, &destination).map_err(|error| {
                Self::test_runtime_io_error(
                    "copy fake harness executable",
                    error,
                    &[&fake_harness_binary, &destination],
                )
            })?;
        }
        let harness_executables =
            resolve_fake_harness_executables(&fake_harness_dir).map_err(|error| {
                Self::test_runtime_io_error(
                    "resolve fake harness executables",
                    error,
                    &[&fake_harness_dir],
                )
            })?;
        for directory in [
            job_homes.join("job-test"),
            worktrees.join("job-test"),
            skill_mounts.join("job-test"),
        ] {
            fs::create_dir_all(&directory).map_err(|error| {
                Self::test_runtime_io_error("create job fixture directory", error, &[&directory])
            })?;
        }
        fs::write(&empty_git_config, b"").map_err(|error| {
            Self::test_runtime_io_error("write isolated Git config", error, &[&empty_git_config])
        })?;
        let repo_fixture =
            RepoFixture::initialize(&repo_dir, &home, &empty_git_config, &xdg_config_dir).map_err(
                |error| {
                    Self::test_runtime_io_error(
                        "initialize repository fixture",
                        error,
                        &[&repo_dir, &home, &empty_git_config, &xdg_config_dir],
                    )
                },
            )?;
        if root_mode {
            // 交給 Core 後，root 仍須能用一般 Git 操作此暫存 repo 作為對照組。
            // 只在這個 TestRuntime 的 GIT_CONFIG_GLOBAL 信任它，不影響其他路徑。
            repo_fixture.git(
                &home,
                &empty_git_config,
                &xdg_config_dir,
                &[
                    "config",
                    "--global",
                    "safe.directory",
                    &repo_dir.to_string_lossy(),
                ],
            )?;
        }

        let monitor_endpoint = if cfg!(windows) {
            let state_dir = state.to_string_lossy().into_owned();
            let digest = Digest::of(&state_dir).to_string();
            format!(r"\\.\pipe\thala-monitor-{}", &digest[..8])
        } else {
            state.join("monitor.sock").to_string_lossy().into_owned()
        };

        let paths = RuntimePaths {
            state_dir: state.to_string_lossy().into_owned(),
            state_db: state.join("state.sqlite").to_string_lossy().into_owned(),
            runtime_root: runtime.to_string_lossy().into_owned(),
            worktree_root: worktrees.to_string_lossy().into_owned(),
            isolation_root: isolation.to_string_lossy().into_owned(),
            job_home_root: job_homes.to_string_lossy().into_owned(),
            skill_mount_root: skill_mounts.to_string_lossy().into_owned(),
            skills_root: skills.to_string_lossy().into_owned(),
            skill_cache_root: skill_cache.to_string_lossy().into_owned(),
            credential_source_home: home.to_string_lossy().into_owned(),
            monitor_endpoint,
            release_root: "/releases".into(),
            credential_source_dir: credential_source.to_string_lossy().into_owned(),
            credential_cache_dir: credential_cache.to_string_lossy().into_owned(),
            candidate_test_root: "/claim/candidate-test".into(),
            job_tmp_root: job_tmp.to_string_lossy().into_owned(),
            attempt_objects_root: "/claim/attempt-objects".into(),
            release_probe_root: "/claim/release-probe".into(),
            import_quarantine_root: "/git/.thala-import".into(),
            program_root: "/opt/thala".into(),
        };

        if root_mode {
            #[cfg(unix)]
            configure_root_mode(RootModeLayout {
                root: root_path,
                home: &home,
                state: &state,
                runtime: &runtime,
                worktrees: &worktrees,
                isolation: &isolation,
                job_homes: &job_homes,
                skill_mounts: &skill_mounts,
                skills: &skills,
                skill_cache: &skill_cache,
                repo: &repo_dir,
                fake_bin: &fake_harness_dir,
            })
            .map_err(|error| {
                Self::test_runtime_io_error(
                    "configure root-mode ownership and permissions",
                    error,
                    &[
                        root_path,
                        &home,
                        &state,
                        &runtime,
                        &worktrees,
                        &isolation,
                        &job_homes,
                        &skill_mounts,
                        &skills,
                        &skill_cache,
                        &repo_dir,
                        &fake_harness_dir,
                    ],
                )
            })?;
        }

        Ok(Self {
            root,
            paths,
            repo_dir,
            fake_harness_dir,
            harness_executables,
            empty_git_config,
            xdg_config_dir,
        })
    }

    fn test_runtime_io_error(operation: &str, error: io::Error, paths: &[&Path]) -> io::Error {
        let path_diagnostics = paths
            .iter()
            .map(|path| spawn_path_diagnostic(path))
            .collect::<Vec<_>>()
            .join("; ");
        io::Error::new(
            error.kind(),
            format!(
                "{operation} failed: {error:?}; path owner/permission chains: {path_diagnostics}"
            ),
        )
    }

    pub fn write_scenario(&self, value: &serde_json::Value) -> io::Result<PathBuf> {
        let path = self.root.path().join("scenario.json");
        fs::write(&path, serde_json::to_vec_pretty(value)?)?;
        Ok(path)
    }

    pub fn fake_harness_env(
        &self,
        harness: &str,
        scenario: &Path,
    ) -> io::Result<Vec<(String, String)>> {
        let mut path_entries = vec![self.fake_harness_dir.clone()];
        path_entries.extend(git_directory());
        for name in ["python3", "python"] {
            if let Some(path) = find_executable(name) {
                if let Some(parent) = path.parent() {
                    path_entries.push(parent.to_path_buf());
                }
            }
        }
        path_entries.extend(std::env::split_paths(&minimal_system_path()));
        path_entries.dedup();
        let isolated_path = std::env::join_paths(path_entries)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?
            .to_string_lossy()
            .into_owned();
        #[allow(unused_mut)]
        let mut env = vec![
            ("THALA_FAKE_AS".into(), harness.into()),
            (
                "THALA_FAKE_SCENARIO".into(),
                scenario.to_string_lossy().into_owned(),
            ),
            (
                "THALA_FAKE_ARGV_LOG".into(),
                self.root
                    .path()
                    .join("job-homes/job-test/argv.log")
                    .to_string_lossy()
                    .into_owned(),
            ),
            (
                "THALA_FAKE_PAID_COUNT".into(),
                self.root
                    .path()
                    .join("job-homes/job-test/paid.count")
                    .to_string_lossy()
                    .into_owned(),
            ),
            (
                "THALA_FAKE_EXEC_COUNT".into(),
                self.root
                    .path()
                    .join("job-homes/job-test/exec.count")
                    .to_string_lossy()
                    .into_owned(),
            ),
            (
                "HOME".into(),
                self.root.path().join("home").to_string_lossy().into_owned(),
            ),
            (
                "USERPROFILE".into(),
                self.root.path().join("home").to_string_lossy().into_owned(),
            ),
            ("PATH".into(), isolated_path),
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
            (
                "GIT_CONFIG_GLOBAL".into(),
                self.empty_git_config.to_string_lossy().into_owned(),
            ),
            ("GIT_ATTR_NOSYSTEM".into(), "1".into()),
            (
                "XDG_CONFIG_HOME".into(),
                self.xdg_config_dir.to_string_lossy().into_owned(),
            ),
        ];
        #[cfg(windows)]
        for key in ["SystemRoot", "WINDIR", "TEMP", "TMP", "COMSPEC"] {
            if let Some(value) = std::env::var_os(key) {
                env.push((key.into(), value.to_string_lossy().into_owned()));
            }
        }
        Ok(env)
    }

    pub fn install_fake_harness(&self, harness: &str, scenario: &Path) -> io::Result<PathBuf> {
        self.fake_harness_env(harness, scenario)?;
        let suffix = if cfg!(windows) { ".exe" } else { "" };
        match harness {
            "codex" | "claude" | "agy" => {
                Ok(self.fake_harness_dir.join(format!("{harness}{suffix}")))
            }
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unknown fake harness",
            )),
        }
    }

    pub fn git_fixture(&self, args: &[&str]) -> io::Result<()> {
        RepoFixture {
            root: self.repo_dir.clone(),
        }
        .git(
            &self.root.path().join("home"),
            &self.empty_git_config,
            &self.xdg_config_dir,
            args,
        )
    }

    pub fn git_at(&self, repo: &Path, args: &[&str]) -> io::Result<()> {
        RepoFixture {
            root: repo.to_path_buf(),
        }
        .git(
            &self.root.path().join("home"),
            &self.empty_git_config,
            &self.xdg_config_dir,
            args,
        )
    }
}

fn resolve_fake_harness_executables(
    fake_harness_dir: &Path,
) -> io::Result<BTreeMap<thala_domain::agent::HarnessKind, String>> {
    let tables = thala_daemon::agents::load_harness_command_tables(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/harness"
    ))?;
    let mut environment = BTreeMap::from([(
        "PATH".into(),
        fake_harness_dir.to_string_lossy().into_owned(),
    )]);
    for table in &tables {
        let name = match table.harness {
            thala_domain::agent::HarnessKind::Pi => "pi",
            thala_domain::agent::HarnessKind::Codex => "codex",
            thala_domain::agent::HarnessKind::Claude => "claude",
            thala_domain::agent::HarnessKind::Agy => "agy",
            thala_domain::agent::HarnessKind::Copilot => "copilot",
        };
        environment.insert(
            table.executable_env.clone(),
            fake_harness_dir
                .join(format!("{name}{}", if cfg!(windows) { ".exe" } else { "" }))
                .to_string_lossy()
                .into_owned(),
        );
    }
    thala_daemon::config::resolve_harness_executables(&tables, &environment)
}

pub(super) fn daemon_config(
    runtime: &TestRuntime,
) -> io::Result<thala_daemon::config::DaemonConfig> {
    let mut harness_tables = thala_daemon::agents::load_harness_command_tables(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/harness"
    ))?;
    // Fixtures keep the pre-E4 declarations (no skill delivery, no usage reporting). Enabling the
    // shipped `materialized_directory`／`true` would require every fake harness payload to report
    // skill usage, which unrelated fixtures do not model. The shipped values are asserted in
    // tests/discovery.rs; tests that need reporting set it explicitly.
    for table in &mut harness_tables {
        table.skill_support = thala_domain::agent::SkillSupport::Unknown;
        table.skill_usage_reporting = false;
    }
    Ok(thala_daemon::config::DaemonConfig {
        repos: Vec::new(),
        run_dir: None,
        repo_reload: None,
        paths: runtime.paths.clone(),
        repo_dir: runtime.repo_dir.to_string_lossy().into_owned(),
        harness_tables,
        harness_executables: runtime.harness_executables.clone(),
        persona_uids: BTreeMap::from([
            (Persona::Planner, (TEST_JOB_UID, TEST_JOB_GID)),
            (Persona::Builder, (TEST_JOB_UID, TEST_JOB_GID)),
            (Persona::Reviewer, (TEST_JOB_UID, TEST_JOB_GID)),
        ]),
        core_uid: Some((TEST_CORE_UID, TEST_CORE_GID)),
        monitor_consumer: None,
        same_uid_execution_enabled: true,
        discovery_concurrency: 1,
        launch_quota_max_age_secs: 3600,
        job_timeout_secs: BTreeMap::from([
            (Persona::Planner, 900),
            (Persona::Builder, 3600),
            (Persona::Reviewer, 1800),
        ]),
        gate_timeout_secs: 3600,
        job_task_limit: None,
        straggler_grace_secs: 1,
        kill_grace_secs: 1,
        retention_secs: 3600,
        tick_interval_ms: 100,
        worktree_capacity: 2,
        job_git_identity: ("Test Agent".into(), "agent@example.invalid".into()),
        powershell_bin: find_executable("pwsh")
            .unwrap_or_else(|| PathBuf::from("pwsh"))
            .to_string_lossy()
            .into_owned(),
        inherited_env: inherited_environment(),
        toolchain_executables: {
            let (cargo, rustc) = direct_rust_toolchain()?;
            let git = find_executable("git")
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "git not found"))?;
            let mut tools = BTreeMap::from([
                ("cargo".into(), cargo.to_string_lossy().into_owned()),
                ("rustc".into(), rustc.to_string_lossy().into_owned()),
                ("git".into(), git.to_string_lossy().into_owned()),
            ]);
            if let Some(python) = find_python() {
                tools.insert("python3".into(), python.to_string_lossy().into_owned());
            }
            #[cfg(windows)]
            if let Some(linker) = find_executable("link") {
                tools.insert("link.exe".into(), linker.to_string_lossy().into_owned());
            }
            tools
        },
        deployment: thala_daemon::config::DeploymentKind::Local,
        managed_release: false,
        repo_id: String::new(),
        discovery_interval_secs: 600,
        skill_scan_interval_secs: 60,
        credential_poll_secs: 30,
        discovery_uid: None,
        forge_uid: None,
        judgment_uid: None,
        judgment_proxy_uid: None,
        api_budget_limits: BTreeMap::new(),
        docker_api_reachable_ack: false,
        docker_probe_secs: 300,
        release_probe_uid: Some((23012, 23012)),
        release_probe_timeout_secs: 10,
        storage_probe_secs: 30,
        quota_reservation_pct: BTreeMap::from([
            (Persona::Planner, 2),
            (Persona::Builder, 5),
            (Persona::Reviewer, 3),
        ]),
        weekly_quota_ttl_secs: 21_600,
        forge: None,
        disk: thala_daemon::config::DiskWatermarkRecord {
            critical_bytes: 1024 * 1024,
            ..Default::default()
        },
        release_health_secs: 120,
        backup_keep: 3,
        log_file_max_bytes: 50 * 1024 * 1024,
        object_import_timeout_secs: 120,
        uid_pools: BTreeMap::new(),
        api_profiles: Vec::new(),
        egress_allowlist: BTreeMap::new(),
        egress_sampling: false,
        concurrency_limits: None,
        quality_prompt_revision: "test".to_owned(),
        capability_tiers: None,
        scheduling_policy: None,
        reviewer_tier_rule: Default::default(),
        shadow_recording: false,
        judgment_providers: Vec::new(),
        shadow_routes: BTreeMap::new(),
        shadow_poll_secs: 30,
        shadow_result_deadline_secs: 21_600,
        judgment_proxy_port: 39_443,
        shadow_queue_capacity: 1024,
        price_table_path: None,
        owner_git_identities: Vec::new(),
        child_allowance_cap: None,
    })
}

pub(super) fn runtime_shell_environment(runtime: &TestRuntime) -> BTreeMap<String, String> {
    let environment = BTreeMap::from([
        ("HOME".into(), runtime.paths.credential_source_home.clone()),
        (
            "USERPROFILE".into(),
            runtime.paths.credential_source_home.clone(),
        ),
        ("PATH".into(), minimal_system_path()),
    ]);
    add_windows_system_environment(environment)
}

fn inherited_environment() -> BTreeMap<String, String> {
    let environment = BTreeMap::from([("PATH".into(), minimal_system_path())]);
    add_windows_system_environment(environment)
}

#[cfg(windows)]
pub(super) fn inherited_environment_value<'a>(
    config: &'a thala_daemon::config::DaemonConfig,
    key: &str,
) -> Option<&'a String> {
    config
        .inherited_env
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(key))
        .map(|(_, value)| value)
}

#[cfg(windows)]
fn add_windows_system_environment(
    mut environment: BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    const ALLOWED_KEYS: [&str; 17] = [
        "SYSTEMROOT",
        "WINDIR",
        "TEMP",
        "TMP",
        "COMSPEC",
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
    for (name, value) in std::env::vars_os() {
        let name = name.to_string_lossy();
        if ALLOWED_KEYS
            .iter()
            .any(|key| name.eq_ignore_ascii_case(key))
        {
            environment.insert(name.into_owned(), value.to_string_lossy().into_owned());
        }
    }
    environment
}

#[cfg(not(windows))]
fn add_windows_system_environment(
    environment: BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    environment
}

/// Job shell for fixtures that launch the real wrapper on the current platform.
pub fn platform_shell() -> Shell {
    if cfg!(windows) {
        Shell::PowerShell
    } else {
        Shell::Bash
    }
}

pub(super) fn launch_record(
    runtime: &TestRuntime,
    kind: LaunchKind,
    argv: Vec<String>,
    env: BTreeMap<String, String>,
    uid_gid: Option<(u32, u32)>,
) -> LaunchRecord {
    #[cfg(windows)]
    let env = {
        let mut env = env;
        env.retain(|key, _| {
            !matches!(
                key.to_ascii_lowercase().as_str(),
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
                    | "cargo_target_dir"
                    | "pythondontwritebytecode"
                    | "thala_job"
                    | "thala_skills_dir"
            ) && !key.to_ascii_lowercase().starts_with("thala_gate_")
        });
        env
    };
    let is_gate = matches!(&kind, LaunchKind::Gate { .. });
    let is_harness = matches!(&kind, LaunchKind::Harness);
    let agent_model = if is_gate {
        AgentModel::local_gate()
    } else {
        AgentModel {
            harness: "codex".into(),
            model: "gpt-6-luna".into(),
        }
    };
    let argv = if is_harness {
        let executable = runtime
            .harness_executables
            .get(&thala_domain::agent::HarnessKind::Codex)
            .expect("TestRuntime has a resolved Codex executable")
            .clone();
        let mut launch_argv = vec![executable];
        launch_argv.extend(argv);
        launch_argv
    } else {
        argv
    };
    LaunchRecord {
        format_version: 1,
        job: JobRef {
            job: JobId::from(format!(
                "job-{}",
                runtime
                    .root
                    .path()
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
            )),
            attempt: 1,
        },
        claim: ClaimId::from("claim-test"),
        stage: StageId::from("stage-test"),
        persona: Persona::Builder,
        kind,
        agent_model,
        shell: platform_shell(),
        shell_program: if cfg!(windows) {
            find_executable("pwsh")
                .unwrap_or_else(|| PathBuf::from("pwsh"))
                .to_string_lossy()
                .into_owned()
        } else {
            "bash".into()
        },
        stage_contract_digest: Digest::of(&"stage-contract"),
        input_manifest_digest: Digest::of(&"input-manifest"),
        skill_list_digest: Digest::of(&Vec::<SkillFileFacts>::new()),
        materialized_skills: Vec::new(),
        skill_mount: runtime
            .root
            .path()
            .join("skill-mounts/job-test")
            .to_string_lossy()
            .into_owned(),
        runtime_instance_id: format!(
            "instance-{}",
            runtime
                .root
                .path()
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
        ),
        nonce: format!(
            "nonce-{}",
            runtime
                .root
                .path()
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
        ),
        isolation: if uid_gid.is_some() {
            JobIsolation::UidSeparated
        } else {
            JobIsolation::SameUidOptIn
        },
        worktree_path: None,
        job_home: runtime
            .root
            .path()
            .join("job-homes/job-test")
            .to_string_lossy()
            .into_owned(),
        argv,
        env,
        uid_gid,
        timeout_secs: 10,
        launch_commit: None,
        worktrees_before: BTreeSet::new(),
        seed_digests: BTreeMap::new(),
        checkout_baseline_digest: None,
        build_input: None,
    }
}

pub(super) fn gate_launch(runtime: &TestRuntime, command: &str) -> LaunchRecord {
    launch_record(
        runtime,
        LaunchKind::Gate {
            gate: thala_domain::gate::GateIdentity(Digest::of(&"test-gate")),
            command: command.to_owned(),
            required_environment: String::new(),
            runner: None,
        },
        Vec::new(),
        BTreeMap::new(),
        None,
    )
}

pub(super) fn write_launch(runtime_dir: &Path, launch: &LaunchRecord) -> io::Result<PathBuf> {
    fs::create_dir_all(runtime_dir)?;
    if matches!(&launch.kind, LaunchKind::Harness) {
        let prompt = runtime_dir.join("prompt.md");
        if !prompt.exists() {
            fs::write(prompt, "Fake harness test prompt")?;
        }
    }
    let path = runtime_dir.join("launch.json");
    thala_daemon::envelope_io::write_json_atomic(&path, launch)?;
    Ok(path)
}

#[cfg(unix)]
struct RootModeLayout<'a> {
    root: &'a Path,
    home: &'a Path,
    state: &'a Path,
    runtime: &'a Path,
    worktrees: &'a Path,
    isolation: &'a Path,
    job_homes: &'a Path,
    skill_mounts: &'a Path,
    skills: &'a Path,
    skill_cache: &'a Path,
    repo: &'a Path,
    fake_bin: &'a Path,
}

#[cfg(unix)]
fn configure_root_mode(layout: RootModeLayout<'_>) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let RootModeLayout {
        root,
        home,
        state,
        runtime,
        worktrees,
        isolation,
        job_homes,
        skill_mounts,
        skills,
        skill_cache,
        repo,
        fake_bin,
    } = layout;

    if !thala_daemon::platform::unix::is_root() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "root-mode TestRuntime requires root",
        ));
    }
    let owners_and_modes = [
        (root, 0, 0, 0o711),
        (home, 0, 0, 0o755),
        (state, TEST_CORE_UID, TEST_CORE_GID, 0o700),
        (runtime, 0, TEST_CORE_GID, 0o750),
        (worktrees, 0, 0, 0o711),
        (isolation, 0, TEST_CORE_GID, 0o750),
        (job_homes, 0, 0, 0o711),
        (skill_mounts, 0, 0, 0o711),
        (skills, TEST_CORE_UID, TEST_CORE_GID, 0o750),
        (skill_cache, TEST_CORE_UID, TEST_CORE_GID, 0o700),
        (repo, TEST_CORE_UID, TEST_CORE_GID, 0o755),
        (fake_bin, TEST_CORE_UID, TEST_JOB_GID, 0o750),
    ];
    for (path, uid, gid, mode) in owners_and_modes {
        thala_daemon::platform::unix::set_owner(path, uid, gid)
            .map_err(|error| root_mode_operation_error("chown", path, error))?;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .map_err(|error| root_mode_operation_error("chmod", path, error))?;
    }

    let git_dir = repo.join(".git");
    // 新的 repo 尚無 worktrees；daemon 的 UID 隔離要求此目錄存在。
    fs::create_dir_all(git_dir.join("worktrees"))?;
    let placeholder = git_dir.join("worktrees/.keep");
    fs::create_dir_all(&placeholder)?;
    fs::write(placeholder.join("locked"), b"keep\n")?;
    set_tree_owner_mode(&git_dir, TEST_CORE_UID, TEST_CORE_GID, 0o750, 0o640)?;
    fs::set_permissions(&git_dir, fs::Permissions::from_mode(0o711))
        .map_err(|error| root_mode_operation_error("chmod", &git_dir, error))?;
    let objects = git_dir.join("objects");
    match fs::symlink_metadata(&objects) {
        Ok(_) => set_tree_owner_mode(&objects, TEST_CORE_UID, TEST_JOB_GID, 0o2770, 0o660)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(root_mode_operation_error("inspect", &objects, error)),
    }
    for protected in ["config", "packed-refs"] {
        let path = git_dir.join(protected);
        match fs::symlink_metadata(&path) {
            Ok(_) => {
                thala_daemon::platform::unix::set_owner(&path, TEST_CORE_UID, TEST_CORE_GID)
                    .map_err(|error| root_mode_operation_error("chown", &path, error))?;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o640))
                    .map_err(|error| root_mode_operation_error("chmod", &path, error))?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(root_mode_operation_error("inspect", &path, error)),
        }
    }
    for protected in ["hooks", "info", "refs", "logs", "worktrees"] {
        let path = git_dir.join(protected);
        match fs::symlink_metadata(&path) {
            Ok(_) => set_tree_owner_mode(&path, TEST_CORE_UID, TEST_CORE_GID, 0o750, 0o640)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(root_mode_operation_error("inspect", &path, error)),
        }
    }

    fs::set_permissions(git_dir.join("worktrees"), fs::Permissions::from_mode(0o755))?;
    fs::set_permissions(&placeholder, fs::Permissions::from_mode(0o755))?;
    fs::set_permissions(
        placeholder.join("locked"),
        fs::Permissions::from_mode(0o644),
    )?;

    for path in [job_homes.join("job-test"), skill_mounts.join("job-test")] {
        fs::create_dir_all(&path)
            .map_err(|error| root_mode_operation_error("create_dir_all", &path, error))?;
        thala_daemon::platform::unix::set_owner(&path, TEST_JOB_UID, TEST_JOB_GID)
            .map_err(|error| root_mode_operation_error("chown", &path, error))?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
            .map_err(|error| root_mode_operation_error("chmod", &path, error))?;
    }
    let worktree = worktrees.join("job-test");
    fs::create_dir_all(&worktree)
        .map_err(|error| root_mode_operation_error("create_dir_all", &worktree, error))?;
    thala_daemon::platform::unix::set_owner(&worktree, TEST_JOB_UID, TEST_CORE_GID)
        .map_err(|error| root_mode_operation_error("chown", &worktree, error))?;
    fs::set_permissions(&worktree, fs::Permissions::from_mode(0o2750))
        .map_err(|error| root_mode_operation_error("chmod", &worktree, error))?;
    Ok(())
}

#[cfg(all(test, unix))]
#[test]
#[ignore = "需要 root 與隔離的測試身分"]
fn root_mode_worktrees_matches_layout_permissions() {
    use std::os::unix::fs::MetadataExt;

    let runtime = TestRuntime::new_root_mode().unwrap();
    let git_dir = runtime.repo_dir.join(".git");
    for (name, mode) in [
        ("worktrees", 0o755),
        ("worktrees/.keep", 0o755),
        ("worktrees/.keep/locked", 0o644),
    ] {
        let metadata = fs::symlink_metadata(git_dir.join(name)).unwrap();
        assert_eq!(
            (metadata.uid(), metadata.gid()),
            (TEST_CORE_UID, TEST_CORE_GID),
            "{name}"
        );
        assert_eq!(metadata.mode() & 0o7777, mode, "{name}");
    }
}

#[cfg(unix)]
fn root_mode_operation_error(operation: &str, path: &Path, error: io::Error) -> io::Error {
    io::Error::new(
        error.kind(),
        format!("{operation} {}: {error}", path.display()),
    )
}

#[cfg(unix)]
fn set_tree_owner_mode(
    path: &Path,
    uid: u32,
    gid: u32,
    directory_mode: u32,
    file_mode: u32,
) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| root_mode_operation_error("inspect", path, error))?;
    if metadata.file_type().is_symlink() {
        return Ok(());
    }
    thala_daemon::platform::unix::set_owner(path, uid, gid)
        .map_err(|error| root_mode_operation_error("chown", path, error))?;
    fs::set_permissions(
        path,
        fs::Permissions::from_mode(if metadata.is_dir() {
            directory_mode
        } else {
            file_mode
        }),
    )
    .map_err(|error| root_mode_operation_error("chmod", path, error))?;
    if metadata.is_dir() {
        for entry in fs::read_dir(path)
            .map_err(|error| root_mode_operation_error("read_dir", path, error))?
        {
            let entry =
                entry.map_err(|error| root_mode_operation_error("read_dir entry", path, error))?;
            // readdir 列出之後才消失的子項目（例如 git 背景維護的 lock 檔）已無需設定，略過；
            // 其他錯誤照常回報。呼叫端指定的 path 本身仍須存在（見函式開頭的 inspect）。
            match set_tree_owner_mode(&entry.path(), uid, gid, directory_mode, file_mode) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}

pub(super) struct RepoFixture {
    pub root: PathBuf,
}

impl RepoFixture {
    pub(super) fn initialize(
        root: &Path,
        home: &Path,
        global_config: &Path,
        xdg_config: &Path,
    ) -> io::Result<Self> {
        let fixture = Self {
            root: root.to_path_buf(),
        };
        let new_repo = cfg!(target_os = "linux")
            && matches!(fs::symlink_metadata(root.join(".git")), Err(e) if e.kind() == io::ErrorKind::NotFound);
        fixture.git(
            home,
            global_config,
            xdg_config,
            &["init", "--quiet", "--initial-branch=main"],
        )?;
        // 在 commit 前關閉背景 gc 和 maintenance，避免與 root 模式的遞迴 chown 爭用 maintenance.lock。
        let settings = [
            ("gc", "auto", "0"),
            ("maintenance", "auto", "false"),
            ("user", "name", "Test Fixture"),
            ("user", "email", "fixture@example.invalid"),
        ];
        let config = root.join(".git/config");
        if new_repo
            && fs::symlink_metadata(&config).is_ok_and(|m| m.is_file())
            && fs::read(&config).is_ok_and(|raw| {
                raw.starts_with(b"[core]\n") && raw.ends_with(b"\n") && !raw[1..].contains(&b'[')
            })
        {
            // 測試自己的新 repo 只有 Git 寫入的 core 設定，依 Git 格式合併追加四個固定值。
            use std::io::Write;
            let mut extra = Vec::new();
            let mut previous = "";
            for (section, key, value) in settings {
                if section != previous {
                    writeln!(extra, "[{section}]")?;
                    previous = section;
                }
                writeln!(extra, "\t{key} = {value}")?;
            }
            fs::OpenOptions::new()
                .append(true)
                .open(&config)?
                .write_all(&extra)?;
        } else {
            // 已有設定或非預設模板仍由 Git 處理同名鍵。
            for (section, key, value) in settings {
                fixture.git(
                    home,
                    global_config,
                    xdg_config,
                    &["config", &format!("{section}.{key}"), value],
                )?;
            }
        }
        fs::write(root.join("README.md"), "temporary repository fixture\n")?;
        fixture.git(home, global_config, xdg_config, &["add", "README.md"])?;
        fixture.git(
            home,
            global_config,
            xdg_config,
            &["commit", "--quiet", "-m", "fixture"],
        )?;
        Ok(fixture)
    }

    pub(super) fn git(
        &self,
        home: &Path,
        global_config: &Path,
        xdg_config: &Path,
        args: &[&str],
    ) -> io::Result<()> {
        let git = find_executable("git")
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "git not found"))?;
        let output = Command::new(git)
            .arg("-c")
            .arg(format!("safe.directory={}", self.root.display()))
            .args(args)
            .current_dir(&self.root)
            .env_clear()
            .env("HOME", home)
            .env("USERPROFILE", home)
            .env(
                "PATH",
                if cfg!(windows) {
                    std::env::var("PATH").unwrap_or_else(|_| r"C:\Windows\System32".into())
                } else {
                    "/usr/bin:/bin".into()
                },
            )
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", global_config)
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("XDG_CONFIG_HOME", xdg_config)
            .output()?;
        if output.status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "git {args:?} failed in {} with {}\nstdout:\n{}\nstderr:\n{}",
                self.root.display(),
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )))
        }
    }
}

pub(super) struct Supervisor {
    child: Option<Child>,
}

impl Supervisor {
    pub fn spawn(command: &mut Command) -> io::Result<Self> {
        Ok(Self {
            child: Some(command.spawn()?),
        })
    }

    pub fn restart(&mut self, command: &mut Command) -> io::Result<()> {
        self.stop()?;
        self.child = Some(command.spawn()?);
        Ok(())
    }

    pub fn stop(&mut self) -> io::Result<()> {
        if let Some(mut child) = self.child.take() {
            match child.try_wait()? {
                Some(_) => {}
                None => {
                    let _ = child.kill();
                    wait_for_child(child, Duration::from_secs(5))?;
                }
            }
        }
        Ok(())
    }

    pub fn wait_for_ready(&self, path: &Path, timeout: Duration) -> bool {
        poll_until(timeout, || path.exists())
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

#[cfg(unix)]
pub fn access_as_uid(path: &Path, access: &str, uid: u32, gid: u32) -> bool {
    use std::os::unix::process::CommandExt;
    Command::new("/usr/bin/test")
        .arg(access)
        .arg(path)
        .uid(uid)
        .gid(gid)
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(unix)]
pub fn assert_access_as_uid(path: &Path, access: &str, uid: u32, gid: u32) {
    assert!(
        access_as_uid(path, access, uid, gid),
        "uid={uid} gid={gid} lacks {access} access to {} ({})",
        path.display(),
        path_owner_and_mode_for_test(path)
    );
}

#[cfg(unix)]
pub(super) fn path_owner_and_mode_for_test(path: &Path) -> String {
    spawn_path_diagnostic(path)
}

fn spawn_path_diagnostic(path: &Path) -> String {
    let mut details = Vec::new();
    for ancestor in path.ancestors() {
        let detail = match fs::metadata(ancestor) {
            #[cfg(unix)]
            Ok(metadata) => {
                use std::os::unix::fs::{MetadataExt, PermissionsExt};
                format!(
                    "{} [uid={} gid={} mode={:04o}]",
                    ancestor.display(),
                    metadata.uid(),
                    metadata.gid(),
                    metadata.permissions().mode() & 0o7777
                )
            }
            #[cfg(not(unix))]
            Ok(metadata) => format!(
                "{} [readonly={}]",
                ancestor.display(),
                metadata.permissions().readonly()
            ),
            Err(error) => format!("{} [metadata error: {error}]", ancestor.display()),
        };
        details.push(detail);
    }
    details.join(" <- ")
}

pub fn poll_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    while started.elapsed() < timeout {
        if condition() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    condition()
}

pub fn wait_for_child(mut child: Child, timeout: Duration) -> io::Result<std::process::ExitStatus> {
    let child_pid = child.id();
    let forget_reaped = || {
        SPAWNED_WRAPPER_CHILDREN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|record| record.pid != child_pid);
    };
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            forget_reaped();
            return Ok(status);
        }
        if started.elapsed() >= timeout {
            let _ = child.kill();
            let cleanup_deadline = Instant::now() + Duration::from_secs(2);
            loop {
                if let Some(status) = child.try_wait()? {
                    forget_reaped();
                    return Ok(status);
                }
                if Instant::now() >= cleanup_deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "child did not exit after kill within the cleanup deadline",
                    ));
                }
                thread::sleep(Duration::from_millis(20));
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
}

pub fn spawn_fake_harness(
    runtime: &TestRuntime,
    args: &[&str],
    scenario: &Path,
) -> io::Result<Command> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_thala-fake-harness"));
    command.args(args);
    command.env_clear();
    command.envs(runtime.fake_harness_env("codex", scenario)?);
    Ok(command)
}
