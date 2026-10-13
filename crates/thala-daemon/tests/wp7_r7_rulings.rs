#![cfg(feature = "test-support")]

mod common;

use thala_domain::ids::{JobId, ReservationId};
use thala_domain::job::{JobRef, JobState, Shell};

// m3-wp7-r7-rulings (a): a PowerShell job must pass the jobs.shell CHECK and read back equal.
#[test]
fn powershell_job_round_trips_through_jobs_table() {
    let (_runtime, _config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let mut powershell = job.clone();
    powershell.r#ref = JobRef {
        job: JobId::from("job-powershell-shell"),
        attempt: 1,
    };
    powershell.reservation = ReservationId::from("reservation-powershell-shell");
    powershell.shell = Shell::PowerShell;
    powershell.state = JobState::Ready;
    powershell.last_runtime_envelope = None;
    powershell.current = false;
    thala_store::write::insert_job(&connection, &powershell)
        .expect("jobs.shell CHECK accepts the powershell tag");

    let stored: String = connection
        .query_row(
            "SELECT shell FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![powershell.r#ref.job.as_ref(), powershell.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("read stored shell tag");
    assert_eq!(stored, "powershell");

    let loaded = thala_store::facts::load_jobs(&connection, &job.claim)
        .expect("load jobs for the claim")
        .into_iter()
        .find(|candidate| candidate.r#ref == powershell.r#ref)
        .expect("inserted PowerShell job is loaded");
    assert_eq!(loaded, powershell);
}

// m3-wp7-r7-rulings (b): the wrapper's own stderr is appended to <runtime_dir>/wrapper.stderr.log.
#[cfg(unix)]
#[test]
fn wrapper_stderr_is_appended_to_runtime_diagnostic_log() {
    use std::path::Path;

    let runtime = common::TestRuntime::new().expect("test runtime");
    let launch = common::gate_launch(&runtime, "true");
    let runtime_dir = runtime.root.path().join("job-wrapper-stderr");
    let launch_path = common::write_launch(&runtime_dir, &launch).expect("write launch.json");
    // A missing config makes the real job-wrapper fail on stderr before it reads launch.json.
    let missing_config = runtime.root.path().join("missing-daemon-config.json");
    for _ in 0..2 {
        let mut child = thala_daemon::platform::unix::spawn_wrapper_with_executable(
            Path::new(env!("CARGO_BIN_EXE_thala-daemon")),
            &launch_path.to_string_lossy(),
            &missing_config.to_string_lossy(),
            &launch,
            &std::collections::BTreeMap::new(),
        )
        .expect("spawn wrapper");
        assert!(!child.wait().expect("wait for wrapper").success());
    }

    let log = std::fs::read_to_string(runtime_dir.join(thala_daemon::launch::WRAPPER_STDERR_LOG))
        .expect("wrapper.stderr.log is created in the runtime directory");
    assert_eq!(log.matches("daemon error:").count(), 2, "log: {log}");
}
