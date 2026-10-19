#![cfg(target_os = "linux")]

use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use thala_domain::authorization::AgentModel;
use thala_domain::ids::JobId;
use thala_domain::job::{JobIsolation, JobRef, ProcessTreeRef, RuntimeEnvelope, RuntimeRecord};

struct Fixture {
    child: Child,
    root: PathBuf,
    record: RuntimeRecord,
}

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "thala-process-probe-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&root).unwrap();
        // A blocked shell has no descendants: an incorrect nonce cannot be hidden
        // by inspect_outcome's deliberate "live tree member means Alive" rule.
        let mut command = Command::new("/bin/sh");
        command
            .args([
                "-c",
                "read marker",
                "job-wrapper",
                "--launch",
                "fixture",
                "--thala-nonce=wp8-live-wrapper",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        thala_daemon::platform::unix::install_session_leader(&mut command);
        let child = command.spawn().unwrap();
        let pid = u64::from(child.id());
        let start_time = thala_daemon::platform::process_start_time(child.id()).unwrap();
        let record = RuntimeRecord {
            format_version: 1,
            job: JobRef {
                job: JobId("wp8-c8b3-probe".into()),
                attempt: 1,
            },
            envelope: RuntimeEnvelope {
                runtime_instance_id: "wp8-current-instance".into(),
                pid,
                process_start_time: start_time,
                process_group_id: pid,
                nonce: "wp8-live-wrapper".into(),
            },
            resolved_agent_model: AgentModel::local_gate(),
            process_tree: ProcessTreeRef::ProcessGroup { pgid: pid },
            isolation: JobIsolation::UidSeparated,
            launched_unix: 0,
        };
        Self {
            child,
            root,
            record,
        }
    }

    fn probe(&self, expected: &str) -> Output {
        let path = self.root.join("runtime.json");
        thala_daemon::envelope_io::write_json_atomic(&path, &self.record).unwrap();
        Command::new(env!("CARGO_BIN_EXE_wp4a2-process-probe"))
            .arg(self.record.envelope.pid.to_string())
            .arg(self.record.envelope.process_start_time.to_string())
            .arg(expected)
            .arg(path)
            .output()
            .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn c8_b_container_proc_readable_for_inspect_uses_actual_runtime_identity() {
    let fixture = Fixture::new();
    let result = fixture.probe("alive");
    assert!(result.status.success(), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stdout).contains("product process probe: Alive"));
}

#[test]
fn c8_c_reused_pid_is_foreign_after_recreate_with_runtime_identity() {
    let mut fixture = Fixture::new();
    fixture.record.envelope.process_start_time += 1;
    let result = fixture.probe("foreign");
    assert!(result.status.success(), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stdout).contains("ForeignProcess"));
    assert!(fixture.child.try_wait().unwrap().is_none());
}

#[test]
fn c8_b_nonce_mismatch_remains_foreign_with_matching_pid_and_start_time() {
    let mut fixture = Fixture::new();
    fixture.record.envelope.nonce = "wp4a2-old-process-nonce".into();
    let result = fixture.probe("foreign");
    assert!(result.status.success(), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stdout).contains("ForeignProcess"));
    assert!(fixture.child.try_wait().unwrap().is_none());
}

#[test]
fn c8_b_alive_probe_requires_runtime_instead_of_c8c3_synthetic_identity() {
    let fixture = Fixture::new();
    let result = Command::new(env!("CARGO_BIN_EXE_wp4a2-process-probe"))
        .arg(fixture.record.envelope.pid.to_string())
        .arg(fixture.record.envelope.process_start_time.to_string())
        .arg("alive")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stderr).contains("alive requires runtime.json"));
}

#[test]
fn c8_c_reused_pid_is_foreign_after_recreate_legacy_probe() {
    let mut fixture = Fixture::new();
    let result = Command::new(env!("CARGO_BIN_EXE_wp4a2-process-probe"))
        .arg(fixture.record.envelope.pid.to_string())
        .arg((fixture.record.envelope.process_start_time + 1).to_string())
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stdout).contains("ForeignProcess"));
    assert!(fixture.child.try_wait().unwrap().is_none());
}

#[test]
fn c8_b_probe_rejects_pid_not_bound_to_runtime() {
    let fixture = Fixture::new();
    let path = fixture.root.join("runtime.json");
    thala_daemon::envelope_io::write_json_atomic(&path, &fixture.record).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_wp4a2-process-probe"))
        .arg((fixture.record.envelope.pid + 1).to_string())
        .arg(fixture.record.envelope.process_start_time.to_string())
        .arg("alive")
        .arg(path)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stderr).contains("does not match"));
}
