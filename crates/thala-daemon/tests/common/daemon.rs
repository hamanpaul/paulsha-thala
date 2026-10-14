use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use crate::common::{self, TestRuntime};
use thala_domain::job::{LaunchKind, LaunchRecord};
use thala_domain::projection::{MonitorProtocolVersion, MonitorQuery, MonitorRequest};

/// Stderr log file of every child started by [`spawn_with_stderr_log`], keyed by process id.
static STDERR_LOGS: Mutex<BTreeMap<u32, PathBuf>> = Mutex::new(BTreeMap::new());
static STDERR_LOG_SEQUENCE: AtomicUsize = AtomicUsize::new(0);
static CONFIG_SEQUENCE: AtomicUsize = AtomicUsize::new(0);

/// Spawns `command` with its stderr written to a new file under the test runtime root.
///
/// A pipe is not used. A Windows anonymous pipe has a small default buffer (about 4 KB), and nothing
/// drains it while a test runs: once the daemon's diagnostics fill it, the daemon can block inside
/// `eprintln!`, which stops its tick and with it Core restarts and job rediscovery. Every Core and
/// wrapper the daemon starts also inherits the pipe, so it stays open after the daemon exits. A file
/// has neither problem, and [`stderr_text`] reads it at any time.
pub fn spawn_with_stderr_log(command: &mut Command, runtime: &TestRuntime) -> io::Result<Child> {
    let sequence = STDERR_LOG_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let path = runtime
        .root
        .path()
        .join(format!("daemon-stderr-{sequence}.log"));
    let file = fs::File::create(&path)?;
    let child = command.stderr(Stdio::from(file)).spawn()?;
    STDERR_LOGS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(child.id(), path);
    Ok(child)
}

/// Everything the child has written to stderr so far, read from its log file.
pub fn stderr_text(child: &Child) -> String {
    let path = STDERR_LOGS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&child.id())
        .cloned();
    match path {
        Some(path) => match fs::read(&path) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(error) => format!("<cannot read {}: {error}>", path.display()),
        },
        None => "<child stderr was not logged to a file>".to_owned(),
    }
}

/// Why a Core restart did not show up. The daemon rewrites daemon-doctor.json on every tick, so its
/// age shows whether the tick still runs, and the monitor thread answers even when the tick does not.
/// Also reported: the daemon's exit status, the Core lock's state, the last Core identity and whether
/// that process is alive, and the daemon's stderr. The lock is probed and released at once, never read.
pub fn core_restart_diagnostic(daemon: &mut Child, runtime: &TestRuntime) -> String {
    let state_dir = Path::new(&runtime.paths.state_dir);
    let status = match daemon.try_wait() {
        Ok(None) => "still running".to_owned(),
        Ok(Some(status)) => format!("exited with {status}"),
        Err(error) => format!("status unavailable: {error}"),
    };
    let tick = file_age_and_head(&state_dir.join("daemon-doctor.json"));
    let monitor = match thala_daemon::monitor::client::request(
        &runtime.paths.monitor_endpoint,
        &MonitorRequest {
            protocol: MonitorProtocolVersion(1),
            query: MonitorQuery::RuntimeStatus,
        },
    ) {
        Ok(_) => "answers".to_owned(),
        Err(error) => format!("no reply: {error}"),
    };
    let identity = match fs::read_to_string(state_dir.join("core-runtime.json")) {
        Ok(text) => {
            let alive = serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|value| value["pid"].as_u64())
                .map(|pid| thala_daemon::platform::process_start_time(pid as u32).is_ok());
            format!("{text} (process alive: {alive:?})")
        }
        Err(error) => format!("<unreadable: {error}>"),
    };
    format!(
        "daemon {status}; tick {tick}; monitor {monitor}; core.lock {}; core-runtime.json {identity}; daemon stderr:\n{}",
        core_lock_state(&state_dir.join("core.lock")),
        stderr_text(daemon)
    )
}

/// How long ago a daemon-written file was last replaced, and the start of its contents.
fn file_age_and_head(path: &Path) -> String {
    match fs::metadata(path) {
        Ok(metadata) => {
            let age = metadata
                .modified()
                .ok()
                .and_then(|modified| modified.elapsed().ok());
            let head = fs::read_to_string(path)
                .map(|text| text.chars().take(400).collect::<String>())
                .unwrap_or_else(|error| format!("<unreadable: {error}>"));
            format!("written {age:?} ago: {head}")
        }
        Err(error) => format!("<missing: {error}>"),
    }
}

/// Takes the Core lock without blocking, then releases it at once. The file is not read.
#[allow(clippy::incompatible_msrv)]
fn core_lock_state(path: &Path) -> String {
    let file = match fs::OpenOptions::new().read(true).write(true).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return "absent".to_owned(),
        Err(error) => return format!("cannot open: {error}"),
    };
    match file.try_lock() {
        Ok(()) => {
            let _ = file.unlock();
            "free".to_owned()
        }
        Err(fs::TryLockError::WouldBlock) => "held".to_owned(),
        Err(fs::TryLockError::Error(error)) => format!("probe failed: {error}"),
    }
}

/// Start the real daemon with an isolated config and only explicitly selected environment values.
/// The caller owns and must stop the returned child process.
pub fn spawn_daemon(
    runtime: &TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
) -> io::Result<Child> {
    spawn_daemon_with_env(runtime, config, &[])
}

/// Like [`spawn_daemon`], with extra variables set on the daemon process only (not on jobs).
pub fn spawn_daemon_with_env(
    runtime: &TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
    daemon_env: &[(&str, &str)],
) -> io::Result<Child> {
    // The database this daemon opens. It is not always the runtime's default one: a second daemon with its
    // own state_db must not open the first daemon's database.
    let _connection = thala_store::connection::open_path(Path::new(&config.paths.state_db))
        .map_err(|error| io::Error::other(error.to_string()))?;
    // One file per spawn: a second daemon on the same runtime must not overwrite the first one's config.
    let sequence = CONFIG_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let config_path = runtime
        .root
        .path()
        .join(format!("daemon-test-config-{sequence}.json"));
    fs::write(&config_path, serde_json::to_vec(config)?)?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_thala-daemon"));
    command
        .args(["--config", &config_path.to_string_lossy()])
        .env_clear()
        .envs(&config.inherited_env)
        .envs(daemon_env.iter().copied())
        .env("THALA_RUNTIME_INSTANCE_ID", "ri-wp7-test")
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    common::add_git_to_command_path(&mut command);
    for table in &config.harness_tables {
        let kind = table.harness;
        let executable = config
            .harness_executables
            .get(&kind)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "fake harness is unresolved"))?;
        command.env(&table.executable_env, executable);
    }
    spawn_with_stderr_log(&mut command, runtime)
}

/// Stops a daemon child and returns what it wrote to stderr. Failing tests call this from their
/// guards while unwinding, so the daemon's own diagnostics reach the test report.
pub fn stop_daemon_and_read_stderr(child: &mut Child) -> String {
    let _ = child.kill();
    let _ = child.wait();
    stderr_text(child)
}

/// Owns a daemon that a test started. Dropping it kills and reaps the daemon. While the test is
/// unwinding, the drop also prints the daemon's stderr to the test report first.
pub struct DaemonProcess(Child);

impl DaemonProcess {
    pub fn new(child: Child) -> Self {
        Self(child)
    }

    pub fn child(&mut self) -> &mut Child {
        &mut self.0
    }
}

impl Drop for DaemonProcess {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!(
                "daemon stderr:\n{}",
                stop_daemon_and_read_stderr(&mut self.0)
            );
            return;
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Daemon-process environment that shortens the Core restart backoff for fixtures whose Core is a stub.
///
/// `thala-core` is still an empty binary (WP10), so each spawned Core exits at once. With the
/// production backoff (1, 2, 4 ... s) the daemon's tick loop sleeps between restarts and does not
/// rediscover job exits for seconds. Only test-support builds read these keys.
///
/// These must not go into `config.inherited_env`: that map becomes every job's `launch.env`, and the
/// wrapper refuses `THALA_*` keys other than `THALA_FAKE_*`.
pub const FAST_CORE_RESTART_ENV: [(&str, &str); 2] = [
    ("THALA_TEST_CORE_RESTART_INITIAL_BACKOFF_MS", "50"),
    ("THALA_TEST_CORE_RESTART_MAX_BACKOFF_MS", "50"),
];

pub fn prompt_launch(runtime: &TestRuntime, scenario: &Path) -> io::Result<LaunchRecord> {
    let environment = runtime
        .fake_harness_env("codex", scenario)?
        .into_iter()
        .collect::<BTreeMap<_, _>>();
    Ok(common::launch_record(
        runtime,
        LaunchKind::Harness,
        [
            "exec",
            "--json",
            "-m",
            "gpt-6-luna",
            "--skip-git-repo-check",
            "-",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
        environment,
        None,
    ))
}

pub fn write_prompt(runtime_dir: &Path, prompt: &str) -> io::Result<()> {
    fs::create_dir_all(runtime_dir)?;
    fs::write(runtime_dir.join("prompt.md"), prompt)
}
