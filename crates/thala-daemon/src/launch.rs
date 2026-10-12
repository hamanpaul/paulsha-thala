use std::io;
use std::path::Path;
use std::process::Child;
use std::thread;
use std::time::{Duration, Instant};

use thala_domain::agent::BuildInputKind;
use thala_domain::job::InputManifest;
use thala_domain::job::{LaunchRecord, RuntimeRecord};

/// Record which candidate input the daemon is launching so the wrapper can report the
/// corresponding build-location fact without inferring it from the harness payload.
pub fn build_input_kind(input: &InputManifest) -> BuildInputKind {
    if input.ship_candidate_input.is_some() {
        BuildInputKind::ShipCandidate
    } else if input.candidate_input.is_some() {
        BuildInputKind::CurrentCandidate
    } else {
        BuildInputKind::NoCandidate
    }
}

/// Wait for the wrapper's atomic runtime record. A timeout is an observation only: callers must
/// keep the directory and process intact so rediscovery can adopt a delayed wrapper.
pub fn wait_for_runtime_record(path: &Path, timeout: Duration) -> io::Result<RuntimeRecord> {
    let deadline = Instant::now() + timeout;
    loop {
        match crate::envelope_io::read_json::<RuntimeRecord>(path) {
            Ok(record) => return Ok(record),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "runtime record did not appear before the deadline",
                    ));
                }
                thread::sleep(
                    Duration::from_millis(10)
                        .min(deadline.saturating_duration_since(Instant::now())),
                );
            }
            Err(error) => return Err(error),
        }
    }
}

/// Wait after spawning a wrapper while leaving the caller's child handle and process untouched
/// on timeout. The caller keeps the handle for reaping and delegates liveness to rediscovery.
pub fn wait_for_spawned_wrapper_runtime(
    _wrapper: &mut Child,
    path: &Path,
    timeout: Duration,
) -> io::Result<RuntimeRecord> {
    wait_for_runtime_record(path, timeout)
}

/// Reject a runtime record from a different launch before it can be adopted into SQLite.
pub fn validate_runtime_identity(launch: &LaunchRecord, runtime: &RuntimeRecord) -> io::Result<()> {
    if runtime.format_version != 1
        || runtime.job != launch.job
        || runtime.envelope.nonce != launch.nonce
        || runtime.envelope.runtime_instance_id != launch.runtime_instance_id
        || runtime.isolation != launch.isolation
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "runtime record identity does not match launch.json",
        ));
    }
    Ok(())
}
