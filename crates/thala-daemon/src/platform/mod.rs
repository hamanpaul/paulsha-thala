pub mod unix;
pub mod windows;
pub mod windows_job;
pub mod windows_pipe;

use std::fs::File;
use std::io;
use std::process::Child;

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
