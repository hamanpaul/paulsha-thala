use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use super::{add_git_to_command_path, TestRuntime};
use thala_daemon::config::DaemonConfig;

/// Without a completed tick for this long, a stop request has failed.
const STOP_STALL_LIMIT: Duration = Duration::from_secs(10);
/// Hard cap on the whole stop wait, whatever progress Core shows.
const STOP_TOTAL_LIMIT: Duration = Duration::from_secs(60);

pub struct CoreProcess {
    child: Child,
    state_dir: PathBuf,
    stderr_path: PathBuf,
}

impl CoreProcess {
    pub fn id(&self) -> u32 {
        self.child.id()
    }

    #[allow(dead_code)]
    pub fn is_running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Waits until this generation of Core has completed at least one tick (core-tick.json exists);
    /// a Core that exits first is reported with its status.
    pub fn wait_for_first_tick(&mut self) -> io::Result<()> {
        let path = self.state_dir.join("core-tick.json");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if path.is_file() {
                return Ok(());
            }
            if let Some(status) = self.child.try_wait()? {
                return Err(io::Error::other(format!(
                    "Core exited before completing a tick: {status}"
                )));
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Core did not complete a tick",
                ));
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn wait_for_runtime_identity(&mut self) -> io::Result<serde_json::Value> {
        let path = self.state_dir.join("core-runtime.json");
        let child_pid = u64::from(self.child.id());
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            // Core never removes core-runtime.json, so a replacement Core in the same runtime root
            // finds its predecessor's identity here. Only this child's own pid counts as published.
            if let Ok(bytes) = thala_daemon::envelope_io::read_runtime_document(&path) {
                if let Ok(identity) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                    if identity["pid"].as_u64() == Some(child_pid) {
                        return Ok(identity);
                    }
                }
            }
            if let Some(status) = self.child.try_wait()? {
                return Err(io::Error::other(format!(
                    "Core exited before publishing identity: {status}\n{}",
                    self.stderr_diagnostics()
                )));
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "Core did not publish core-runtime.json\n{}",
                        self.stderr_diagnostics()
                    ),
                ));
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Core's stderr, read from the file `spawn_core` redirected it to, for failure messages.
    pub fn stderr_diagnostics(&self) -> String {
        let name = self
            .stderr_path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        match fs::read_to_string(&self.stderr_path) {
            Ok(text) => format!("Core stderr ({name}):\n{text}"),
            Err(error) => format!("Core stderr ({name}) unavailable: {error}"),
        }
    }

    pub fn request_stop(&mut self) -> io::Result<()> {
        #[cfg(windows)]
        fs::write(self.state_dir.join("core-stop"), b"stop")?;
        #[cfg(unix)]
        {
            let status = Command::new("kill")
                .args(["-TERM", &self.child.id().to_string()])
                .status()?;
            if !status.success() {
                return Err(io::Error::other(format!(
                    "failed to send SIGTERM to Core: {status}"
                )));
            }
        }
        Ok(())
    }

    pub fn kill(&mut self) -> io::Result<()> {
        self.child.kill()
    }

    /// Waits for Core to exit. The limit is progress-based: a slow tick (Windows process start-up makes
    /// each git call expensive) only fails the wait after `STOP_STALL_LIMIT` without a new tick, and
    /// never beyond `STOP_TOTAL_LIMIT`. Each completed tick rewrites core-tick.json, which counts as
    /// progress.
    pub fn wait(&mut self) -> io::Result<std::process::ExitStatus> {
        let tick_path = self.state_dir.join("core-tick.json");
        let started = Instant::now();
        let mut last_progress = Instant::now();
        let mut last_tick = fs::metadata(&tick_path)
            .and_then(|meta| meta.modified())
            .ok();
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok(status);
            }
            let tick = fs::metadata(&tick_path)
                .and_then(|meta| meta.modified())
                .ok();
            if tick != last_tick {
                last_tick = tick;
                last_progress = Instant::now();
            }
            let stalled = last_progress.elapsed() >= STOP_STALL_LIMIT;
            let overall = started.elapsed() >= STOP_TOTAL_LIMIT;
            if stalled || overall {
                let reason = if stalled {
                    format!("no tick completed for {STOP_STALL_LIMIT:?}")
                } else {
                    format!("still running after {STOP_TOTAL_LIMIT:?}")
                };
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "Core did not stop after its shutdown request ({reason})\n{}",
                        self.stderr_diagnostics()
                    ),
                ));
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for CoreProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Files one Core generation leaves in the state directory that must not leak into the next one:
/// a stale `core-stop` makes the replacement Core exit right after publishing its identity (the
/// Windows stop protocol), and stale identity／tick files let waits return before the new Core ran.
const GENERATION_MARKERS: [&str; 3] = ["core-stop", "core-runtime.json", "core-tick.json"];

fn clear_generation_markers(state_dir: &Path) -> io::Result<()> {
    for name in GENERATION_MARKERS {
        match fs::remove_file(state_dir.join(name)) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

pub fn spawn_core(
    runtime: &TestRuntime,
    config: &DaemonConfig,
    instance: &str,
) -> io::Result<CoreProcess> {
    // Callers stop or kill the previous generation (and reap it) before spawning the next one.
    clear_generation_markers(Path::new(&config.paths.state_dir))?;
    spawn_core_keeping_markers(runtime, config, instance)
}

/// Spawns a Core while a live owner still holds the state directory (a lock-conflict probe). The
/// owner's identity and tick files are left in place, so the probe can check that they survive.
pub fn spawn_core_beside_live_owner(
    runtime: &TestRuntime,
    config: &DaemonConfig,
    instance: &str,
) -> io::Result<CoreProcess> {
    spawn_core_keeping_markers(runtime, config, instance)
}

fn spawn_core_keeping_markers(
    runtime: &TestRuntime,
    config: &DaemonConfig,
    instance: &str,
) -> io::Result<CoreProcess> {
    super::initialize_test_store(config)?;
    static NEXT_STDERR_LOG: AtomicU64 = AtomicU64::new(0);
    let config_path = runtime.root.path().join("core-loop-test-config.json");
    fs::write(&config_path, serde_json::to_vec(config)?)?;
    // One stderr file per spawn: a test may start several Cores on the same runtime root.
    let stderr_path = runtime.root.path().join(format!(
        "core-stderr-{}.log",
        NEXT_STDERR_LOG.fetch_add(1, Ordering::Relaxed)
    ));
    let mut command = Command::new(env!("CARGO_BIN_EXE_thala-core"));
    command
        .args([
            "--config",
            &config_path.to_string_lossy(),
            "--isolation",
            "same_uid_opt_in",
            "--runtime-instance",
            instance,
        ])
        .env_clear()
        .envs(&config.inherited_env)
        .env("THALA_CONFIG", &config_path)
        .current_dir(runtime.root.path())
        .stderr(Stdio::from(fs::File::create(&stderr_path)?));
    // Core runs `git --version` while it opens the repository, and the explicit PATH above has no
    // git directory on Windows, so the child must be given one.
    add_git_to_command_path(&mut command);
    let child = command.spawn()?;
    Ok(CoreProcess {
        child,
        state_dir: Path::new(&config.paths.state_dir).to_path_buf(),
        stderr_path,
    })
}

pub fn launch_fake_ready_job(
    config: &DaemonConfig,
    connection: &thala_store::connection::Connection,
    runtime_instance_id: &str,
    job: &thala_domain::job::Job,
) -> io::Result<Vec<Child>> {
    use std::collections::BTreeMap;
    use thala_domain::agent::HarnessKind;
    use thala_domain::snapshot::{SnapshotBody, SnapshotKind};

    let facts = thala_store::facts::load_claim_facts(connection, &job.claim)
        .map_err(|error| io::Error::other(error.to_string()))?;
    let harness = match job.agent_model.harness.as_str() {
        "codex" => HarnessKind::Codex,
        "claude" => HarnessKind::Claude,
        "agy" => HarnessKind::Agy,
        other => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("unsupported fake harness {other}"),
            ));
        }
    };
    let discovery = facts
        .snapshots
        .get(&SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness == harness)
                .cloned(),
            _ => None,
        })
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "harness discovery missing"))?;
    let mut wrappers = Vec::new();
    let mut doctor_entries = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        config,
        connection,
        runtime_instance_id,
        Some(thala_domain::job::JobIsolation::SameUidOptIn),
        &BTreeMap::from([(harness, discovery)]),
        &mut doctor_entries,
        &mut wrappers,
        &super::launch::TestProcessTree::new(),
    )?;
    Ok(wrappers)
}
