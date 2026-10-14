use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::thread;
use std::time::{Duration, Instant};

use super::TestRuntime;
use thala_daemon::config::DaemonConfig;

pub struct CoreProcess {
    child: Child,
    state_dir: PathBuf,
}

impl CoreProcess {
    pub fn id(&self) -> u32 {
        self.child.id()
    }

    /// Waits for the identity published by *this* Core process. A `core-runtime.json` left by an
    /// earlier generation is ignored because its pid does not match the spawned child.
    pub fn wait_for_runtime_identity(&mut self) -> io::Result<serde_json::Value> {
        let path = self.state_dir.join("core-runtime.json");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(bytes) = fs::read(&path) {
                let identity: serde_json::Value = serde_json::from_slice(&bytes)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                if identity["pid"].as_u64() == Some(u64::from(self.child.id())) {
                    return Ok(identity);
                }
            }
            if let Some(status) = self.child.try_wait()? {
                return Err(io::Error::other(format!(
                    "Core exited before publishing identity: {status}"
                )));
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Core did not publish core-runtime.json",
                ));
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Waits until this Core process has completed at least one tick. `core-tick.json` is cleared
    /// before spawn, so its existence proves this generation wrote it.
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

    pub fn wait(&mut self) -> io::Result<std::process::ExitStatus> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok(status);
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Core did not stop after its shutdown request",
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

/// Per-generation markers that a previous Core left in the state directory. A stale `core-stop`
/// would make the next Core exit right after publishing its identity (Windows stop path).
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
    let config_path = runtime.root.path().join("core-loop-test-config.json");
    fs::write(&config_path, serde_json::to_vec(config)?)?;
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
        .current_dir(runtime.root.path());
    let child = command.spawn()?;
    Ok(CoreProcess {
        child,
        state_dir: Path::new(&config.paths.state_dir).to_path_buf(),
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
