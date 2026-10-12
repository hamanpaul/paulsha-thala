#![cfg(all(feature = "test-support", target_os = "linux"))]

mod common;

use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

struct RunningDaemon(std::process::Child);

impl Drop for RunningDaemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_for_ready(daemon: &mut std::process::Child, runtime: &common::TestRuntime) {
    let path = Path::new(&runtime.paths.state_dir).join("daemon-ready.json");
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if path.is_file() {
            return;
        }
        if let Some(status) = daemon.try_wait().expect("daemon wait failed") {
            let mut stderr = String::new();
            daemon
                .stderr
                .take()
                .expect("daemon stderr is piped")
                .read_to_string(&mut stderr)
                .expect("read daemon stderr");
            panic!("daemon exited before ready ({status}): {stderr}");
        }
        assert!(
            Instant::now() < deadline,
            "root daemon did not become ready"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
#[ignore = "requires root and CI core persona UID 23003"]
fn s11_6_root_daemon_db_sidecars_owned_by_core_uid() {
    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let database = Path::new(&runtime.paths.state_db).to_path_buf();
    let core_uid = common::TEST_CORE_UID;
    let core_gid = common::TEST_CORE_GID;
    thala_daemon::platform::unix::run_as_uid(core_uid, core_gid, move || {
        thala_store::connection::open_path(&database)
            .map(|_| ())
            .map_err(|error| io::Error::other(error.to_string()))
    })
    .expect("Core UID must initialize its state database");

    let mut daemon = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
    wait_for_ready(&mut daemon.0, &runtime);
    let mut sidecars = Vec::new();
    for suffix in ["-wal", "-shm"] {
        let path = Path::new(&format!("{}{suffix}", runtime.paths.state_db)).to_path_buf();
        let metadata = fs::symlink_metadata(&path)
            .unwrap_or_else(|error| panic!("daemon did not create {suffix} sidecar: {error}"));
        assert!(
            metadata.is_file(),
            "sidecar must be a regular file: {path:?}"
        );
        assert_eq!(
            metadata.uid(),
            common::TEST_CORE_UID,
            "sidecar owner: {path:?}"
        );
        sidecars.push(path);
    }

    let query_path = Path::new(&runtime.paths.state_db).to_path_buf();
    let runtime_rows = thala_daemon::platform::unix::run_as_uid(core_uid, core_gid, move || {
        let connection = thala_store::connection::open_path(&query_path)
            .map_err(|error| io::Error::other(error.to_string()))?;
        connection
            .query_row("SELECT count(*) FROM runtime_instances", [], |row| {
                row.get::<_, i64>(0)
            })
            .map_err(io::Error::other)
    })
    .expect("Core UID must reopen the database after daemon sidecar repair");
    assert_eq!(runtime_rows, 1);
}

#[test]
#[ignore = "requires root and CI core persona UID 23003"]
fn s11_6_daemon_refuses_root_mode_when_db_owner_mismatch() {
    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let connection =
        thala_store::connection::open_path(Path::new(&runtime.paths.state_db)).unwrap();
    drop(connection);
    assert_eq!(
        fs::symlink_metadata(&runtime.paths.state_db).unwrap().uid(),
        0,
        "fixture database must be root-owned to exercise the mismatch"
    );

    let mut daemon = common::daemon::spawn_daemon(&runtime, &config).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = daemon.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "mismatched database owner was accepted"
        );
        thread::sleep(Duration::from_millis(20));
    };
    let mut stderr = String::new();
    daemon
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert!(!status.success());
    assert!(
        stderr.contains("state database owner does not match Core UID"),
        "stderr: {stderr}"
    );
    assert!(!Path::new(&runtime.paths.state_dir)
        .join("daemon-ready.json")
        .exists());
}
