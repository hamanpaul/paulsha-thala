pub mod unix;
pub mod windows;
pub mod windows_job;
pub mod windows_pipe;

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

use thala_domain::job::{LaunchRecord, ProcessFacts, RuntimeRecord};

/// Error returned by the platform process-tree implementation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LaunchError {
    #[error("wrapper spawn failed: {0}")]
    Spawn(String),
    #[error("runtime record did not appear before the deadline")]
    RuntimeRecordTimeout,
    #[error("shell is unsupported: {0}")]
    ShellUnsupported(String),
    #[error("platform process-tree operation failed: {0}")]
    Platform(String),
}

/// Platform process-tree operations used by launch, inspect, and cancel.
pub trait ProcessTreePort {
    fn spawn_wrapper(
        &self,
        launch_path: &str,
        config_path: &str,
        launch: &LaunchRecord,
    ) -> Result<Child, LaunchError>;
    fn probe(&self, runtime: &RuntimeRecord) -> ProcessFacts;
    fn nonce_process_exists(&self, nonce: &str, launch: &LaunchRecord) -> Option<bool>;
    fn kill_tree(&self, runtime: &RuntimeRecord, grace_secs: u64) -> Result<(), LaunchError>;
    fn kill_by_nonce(&self, launch: &LaunchRecord, grace_secs: u64) -> Result<(), LaunchError>;
}

pub(crate) fn command_spawn_error(
    command: &Command,
    runtime_dir: &Path,
    error: io::Error,
) -> io::Error {
    let program = PathBuf::from(command.get_program());
    let cwd = command.get_current_dir().map(Path::to_path_buf);
    let mut paths = vec![program.clone(), runtime_dir.to_path_buf()];
    if let Some(cwd) = &cwd {
        paths.push(cwd.clone());
    }
    if let Some(home) = command
        .get_envs()
        .find(|(key, _)| key.to_string_lossy().eq_ignore_ascii_case("HOME"))
        .and_then(|(_, value)| value)
    {
        paths.push(PathBuf::from(home));
    }
    paths.extend([
        runtime_dir.join("launch.json"),
        runtime_dir.join("daemon-config.json"),
    ]);
    let context = paths
        .iter()
        .map(|path| path_access_context(path))
        .collect::<Vec<_>>()
        .join("; ");
    io::Error::new(
        error.kind(),
        format!(
            "failed to spawn {} with cwd {} ({error}); path access: {context}",
            program.display(),
            cwd.as_deref()
                .map_or_else(|| "<inherited>".into(), |path| path.display().to_string())
        ),
    )
}

fn path_access_context(path: &Path) -> String {
    path.ancestors()
        .map(|ancestor| match std::fs::metadata(ancestor) {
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
            Ok(metadata) => {
                format!(
                    "{} [readonly={}]",
                    ancestor.display(),
                    metadata.permissions().readonly()
                )
            }
            Err(error) => format!("{} [metadata error: {error}]", ancestor.display()),
        })
        .collect::<Vec<_>>()
        .join(" <- ")
}

#[cfg(unix)]
pub fn create_evidence_pipe() -> io::Result<(File, File, String)> {
    unix::create_evidence_pipe()
}

#[cfg(windows)]
pub fn create_evidence_pipe() -> io::Result<(File, File, String)> {
    windows::create_evidence_pipe()
}

#[cfg(unix)]
pub fn reap_current_tree_stragglers(launch: &LaunchRecord, grace_secs: u64) -> io::Result<u32> {
    unix::reap_current_session_stragglers(launch, grace_secs)
}

#[cfg(windows)]
pub fn reap_current_tree_stragglers(
    launch: &thala_domain::job::LaunchRecord,
    grace_secs: u64,
) -> io::Result<u32> {
    windows::reap_job_stragglers(&windows::job_object_name(launch), grace_secs)
}

#[cfg(unix)]
pub fn process_start_time(pid: u32) -> io::Result<u64> {
    unix::process_start_time(pid)
}

#[cfg(windows)]
pub fn process_start_time(pid: u32) -> io::Result<u64> {
    windows_job::process_start_time(pid)
}
