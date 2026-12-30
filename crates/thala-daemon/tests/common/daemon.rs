use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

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
    // 有些測試在測試程序內直接探測，同時其他測試在啟動 daemon。
    command.stderr(Stdio::from(file));
    let child = thala_daemon::platform::spawn_without_discovery_pipes(command)?;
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
            protocol: MonitorProtocolVersion(3),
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
/// Dropping the returned [`DaemonProcess`] stops the daemon and the real Core that it started.
pub fn spawn_daemon(
    runtime: &TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
) -> io::Result<DaemonProcess> {
    spawn_daemon_with_env(runtime, config, &[])
}

/// Like [`spawn_daemon`], with extra variables set on the daemon process only (not on jobs).
pub fn spawn_daemon_with_env(
    runtime: &TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
    daemon_env: &[(&str, &str)],
) -> io::Result<DaemonProcess> {
    spawn_with_config_path(runtime, config, daemon_env).map(|(daemon, _)| daemon)
}

/// 交回這次 daemon 與 Core 實際讀取的檔案，供線上更新登記的測試使用。
pub fn spawn_with_config_path(
    runtime: &TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
    daemon_env: &[(&str, &str)],
) -> io::Result<(DaemonProcess, PathBuf)> {
    // The database this daemon opens. It is not always the runtime's default one: a second daemon with its
    // own state_db must not open the first daemon's database.
    common::initialize_test_store(config)?;
    // One file per spawn: a second daemon on the same runtime must not overwrite the first one's config.
    let sequence = CONFIG_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let config_path = runtime
        .root
        .path()
        .join(format!("daemon-test-config-{sequence}.json"));
    fs::write(&config_path, serde_json::to_vec(config)?)?;
    let process = spawn_using_file(runtime, config, &config_path, daemon_env)?;
    Ok((process, config_path))
}

/// 保留已公布的設定與資料庫，重新啟動同一個測試部署。
pub fn spawn_using_file(
    runtime: &TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
    config_path: &Path,
    daemon_env: &[(&str, &str)],
) -> io::Result<DaemonProcess> {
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
    let child = spawn_with_stderr_log(&mut command, runtime)?;
    // The guard stops the Core of *this* daemon's state directory (a second daemon may use another one).
    Ok(DaemonProcess::new(
        child,
        Path::new(&config.paths.state_dir),
    ))
}

/// Stops a daemon child and returns what it wrote to stderr. Failing tests call this from their
/// guards while unwinding, so the daemon's own diagnostics reach the test report.
pub fn stop_daemon_and_read_stderr(child: &mut Child) -> String {
    let _ = child.kill();
    let _ = child.wait();
    stderr_text(child)
}

/// How long a stopped real Core may keep core.lock before [`stop_real_core`] gives up.
const CORE_STOP_TIMEOUT: Duration = Duration::from_secs(20);

/// How long a daemon that reported ready may wait for its Core to take core.lock. The daemon writes
/// daemon-ready.json right after spawning the Core, and the Core takes the lock a moment later.
#[cfg(unix)]
const CORE_START_GRACE: Duration = Duration::from_secs(5);

const CORE_POLL: Duration = Duration::from_millis(10);

/// A daemon child that one test started, with the state directory it serves. Dropping it kills the
/// daemon first, so nothing restarts its Core, and then stops the real Core in that state directory
/// (m3-wp10-int-rulings (c)). It derefs to [`Child`], so call sites use it as the child itself.
pub struct DaemonProcess {
    child: Child,
    state_dir: PathBuf,
}

impl DaemonProcess {
    pub fn new(child: Child, state_dir: &Path) -> Self {
        Self {
            child,
            state_dir: state_dir.to_path_buf(),
        }
    }

    pub fn child(&mut self) -> &mut Child {
        &mut self.child
    }
}

impl Deref for DaemonProcess {
    type Target = Child;

    fn deref(&self) -> &Child {
        &self.child
    }
}

impl DerefMut for DaemonProcess {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.child
    }
}

impl Drop for DaemonProcess {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!(
                "daemon stderr:\n{}",
                stop_daemon_and_read_stderr(&mut self.child)
            );
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        // Drop cannot fail the test, so a Core that outlives the cap is reported in the test output.
        if let Err(reason) = stop_real_core(&self.state_dir) {
            eprintln!("real Core was not stopped: {reason}");
        }
    }
}

/// Stops the real Core that a daemon started in `state_dir`, once that daemon is dead, and waits
/// until core.lock is released (m3-wp10-int-rulings (c)).
///
/// Linux signals the Core named by core-runtime.json, and only while that pid still has the recorded
/// process start time, so a reused pid is never signalled. A Core that the daemon has just spawned
/// may not have taken the lock or published its identity yet; for that case the wait covers a short
/// grace period after the daemon reported ready. Windows writes the core-stop flag first, which also
/// stops a Core that starts later. Returns the reason when the lock is still held at the cap. It never
/// panics, so [`Drop`] can call it.
#[allow(clippy::incompatible_msrv)]
pub fn stop_real_core(state_dir: &Path) -> Result<(), String> {
    let lock_path = state_dir.join("core.lock");
    let deadline = Instant::now() + CORE_STOP_TIMEOUT;
    #[cfg(windows)]
    fs::write(state_dir.join("core-stop"), b"stop")
        .map_err(|error| format!("cannot write the core-stop flag: {error}"))?;
    #[cfg(unix)]
    let start_grace_until = state_dir
        .join("daemon-ready.json")
        .is_file()
        .then(|| Instant::now() + CORE_START_GRACE);
    #[cfg(unix)]
    let mut signalled = None;
    #[cfg(unix)]
    let mut observed = false;
    loop {
        #[cfg(unix)]
        if let Some((pid, start_time)) = core_identity(state_dir) {
            observed = true;
            let own_process = pid == std::process::id();
            if signalled != Some(pid) && !own_process && process_has_start_time(pid, start_time) {
                thala_daemon::platform::unix::send_sigterm(pid)
                    .map_err(|error| format!("cannot signal the real Core: {error}"))?;
                signalled = Some(pid);
            }
        }
        let lock_free = core_lock_free(&lock_path)?;
        #[cfg(unix)]
        if !lock_free {
            observed = true;
        }
        if lock_free {
            #[cfg(unix)]
            let may_still_start =
                !observed && start_grace_until.is_some_and(|until| Instant::now() < until);
            #[cfg(not(unix))]
            let may_still_start = false;
            if !may_still_start {
                return Ok(());
            }
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "the real Core still held core.lock {} s after its stop request",
                CORE_STOP_TIMEOUT.as_secs()
            ));
        }
        thread::sleep(CORE_POLL);
    }
}

/// The pid and process start time that the Core published in core-runtime.json, when readable.
#[cfg(unix)]
fn core_identity(state_dir: &Path) -> Option<(u32, u64)> {
    let bytes = fs::read(state_dir.join("core-runtime.json")).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let pid = u32::try_from(value["pid"].as_u64()?).ok()?;
    Some((pid, value["process_start_time"].as_u64()?))
}

#[cfg(unix)]
fn process_has_start_time(pid: u32, start_time: u64) -> bool {
    thala_daemon::platform::process_start_time(pid).is_ok_and(|actual| actual == start_time)
}

/// True when core.lock is free or absent. The probe holds the lock only for this check.
#[allow(clippy::incompatible_msrv)]
fn core_lock_free(path: &Path) -> Result<bool, String> {
    let file = match fs::OpenOptions::new().read(true).write(true).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(error) => return Err(format!("cannot open core.lock: {error}")),
    };
    match file.try_lock() {
        Ok(()) => {
            let _ = file.unlock();
            Ok(true)
        }
        Err(fs::TryLockError::WouldBlock) => Ok(false),
        Err(fs::TryLockError::Error(error)) => Err(format!("cannot probe core.lock: {error}")),
    }
}

/// Daemon-process environment that shortens the Core restart backoff for fixtures that kill or
/// replace their Core.
///
/// With the production backoff (1, 2, 4 ... s) the daemon's tick loop sleeps between restarts and
/// does not rediscover job exits for seconds. Only test-support builds read these keys.
///
/// These must not go into `config.inherited_env`: that map becomes every job's `launch.env`, and the
/// wrapper refuses `THALA_*` keys other than `THALA_FAKE_*`.
pub const FAST_CORE_RESTART_ENV: [(&str, &str); 2] = [
    ("THALA_TEST_CORE_RESTART_INITIAL_BACKOFF_MS", "50"),
    ("THALA_TEST_CORE_RESTART_MAX_BACKOFF_MS", "50"),
];

/// Barrier files beside the stop file, used by [`run_passive_core_stub`]. A test binary that serves
/// as the stub must also define a test named `c8_core_lock_stub_process_child`, which the daemon runs
/// with `--exact`.
pub const CORE_LOCK_ACQUIRED_FILE: &str = "core-lock-acquired";
pub const CORE_LOCK_BARRIER_FILE: &str = "core-lock-barrier";
/// Marker beside the stop file that switches the stub to the restart schedule of
/// `c8_a_core_restart_fast_death_count_resets_after_a_long_lived_core` (m3-wp7-r12-rulings (f)(1)).
pub const CORE_RESTART_SCHEDULE_FILE: &str = "core-restart-schedule";
/// Release file beside the stop file of the long-lived Core with the given spawn number.
pub const CORE_RESTART_RELEASE_PREFIX: &str = "core-restart-release-";

/// Body of the passive Core stub. It takes core.lock, publishes a Core identity with a fresh nonce,
/// and then only waits for the stop file. It never derives, dispatches or harvests, so a test that
/// drives those steps itself is not raced by a real Core. Liveness is the OS lock alone; the lock
/// content is never written (m3-wp7-r6-rulings).
#[allow(clippy::incompatible_msrv)]
pub fn run_passive_core_stub() {
    let Some(lock_path) = std::env::var_os("THALA_TEST_CORE_LOCK_PATH") else {
        return;
    };
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)
        .unwrap();
    lock.try_lock().unwrap();

    let stop = PathBuf::from(std::env::var_os("THALA_TEST_CORE_STUB_STOP_PATH").unwrap());
    let mut spawn_index = None;
    if let Some(spawn_path) = std::env::var_os("THALA_TEST_CORE_STUB_SPAWN_COUNT_PATH") {
        use std::io::Write;
        let mut spawns = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&spawn_path)
            .unwrap();
        spawns.write_all(b"spawn\n").unwrap();
        spawn_index = Some(fs::read_to_string(&spawn_path).unwrap().lines().count());
    }

    let barrier = stop.with_file_name(CORE_LOCK_BARRIER_FILE);
    if barrier.exists() {
        fs::write(stop.with_file_name(CORE_LOCK_ACQUIRED_FILE), b"locked").unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
        while barrier.exists() && !stop.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    let mut nonce = [0_u8; 16];
    getrandom::fill(&mut nonce).unwrap();
    let identity = serde_json::json!({
        "pid": std::process::id(),
        "process_start_time": thala_daemon::platform::process_start_time(std::process::id()).unwrap(),
        "nonce": nonce.iter().map(|byte| format!("{byte:02x}")).collect::<String>(),
        "runtime_instance_id": std::env::var("THALA_TEST_CORE_RUNTIME_INSTANCE").unwrap(),
    });
    let runtime_path = PathBuf::from(std::env::var_os("THALA_TEST_CORE_RUNTIME_PATH").unwrap());
    thala_daemon::envelope_io::write_json_atomic(&runtime_path, &identity).unwrap();
    // m3-wp7-r12-rulings (f)(1): with the schedule marker beside the stop file, the spawn number decides
    // how long this Core lives. Cores 10 and 20 live until the test writes their release file; every
    // other Core dies at once.
    if let Some(index) =
        spawn_index.filter(|_| stop.with_file_name(CORE_RESTART_SCHEDULE_FILE).exists())
    {
        if matches!(index, 10 | 20) {
            let release = stop.with_file_name(format!("{CORE_RESTART_RELEASE_PREFIX}{index}"));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
            while !release.exists() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        return;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
    while !stop.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// The passive stub as this test's Core. [`PassiveCore::env`] selects it for the daemon. Dropping
/// the guard writes the stop file, so every stub this test started exits when the test ends.
pub struct PassiveCore {
    executable: String,
    stop: PathBuf,
    stop_text: String,
}

impl PassiveCore {
    pub fn new(runtime: &TestRuntime) -> Self {
        let stop = runtime.root.path().join("passive-core-stop");
        let executable = std::env::current_exe()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let stop_text = stop.to_string_lossy().into_owned();
        Self {
            executable,
            stop,
            stop_text,
        }
    }

    /// Creates the stop file before the daemon starts, so each stub exits right after it publishes
    /// its identity. Used where the test needs the Core to die and be restarted.
    pub fn exit_on_spawn(&self) {
        fs::write(&self.stop, b"stop").unwrap();
    }

    /// Daemon-process variables that make the daemon start this stub instead of `thala-core`.
    pub fn env(&self) -> [(&str, &str); 2] {
        [
            ("THALA_TEST_CORE_STUB_EXECUTABLE", self.executable.as_str()),
            ("THALA_TEST_CORE_STUB_STOP_PATH", self.stop_text.as_str()),
        ]
    }
}

impl Drop for PassiveCore {
    fn drop(&mut self) {
        let _ = fs::write(&self.stop, b"stop");
    }
}

/// Daemon environment for a test whose Core is the passive stub, plus the test's own variables.
pub fn passive_core_env<'a>(
    passive: &'a PassiveCore,
    extra: &[(&'a str, &'a str)],
) -> Vec<(&'a str, &'a str)> {
    passive
        .env()
        .into_iter()
        .chain(extra.iter().copied())
        .collect()
}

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
