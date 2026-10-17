//! WP4b host CLI fixtures. Container launch halves stay with the orchestrator.
#![cfg(feature = "test-support")]
mod common;

use std::fs::{self, File};
#[cfg(unix)]
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Output};
use std::time::{Duration, SystemTime};

#[cfg(unix)]
use thala_domain::release::DispatchGateReason;
use thala_domain::release::InitStateKind;

fn snapshot(root: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(root: &Path, path: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        let Ok(entries) = fs::read_dir(path) else {
            return;
        };
        let mut entries: Vec<_> = entries.filter_map(Result::ok).collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let file_type = entry.file_type().unwrap();
            if file_type.is_dir() {
                walk(root, &entry.path(), out);
            } else if file_type.is_file() {
                out.push((
                    entry
                        .path()
                        .strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .into(),
                    fs::read(entry.path()).unwrap(),
                ));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out
}

fn run_thala(config: &thala_daemon::config::DaemonConfig, run_dir: &Path, args: &[&str]) -> Output {
    let runtime_marker = tempfile::tempdir().unwrap();
    let config_path = runtime_marker.path().join("daemon.json");
    fs::write(&config_path, serde_json::to_vec(config).unwrap()).unwrap();
    Command::new(env!("CARGO_BIN_EXE_thala"))
        .arg("--config")
        .arg(&config_path)
        .args(args)
        .env_clear()
        .env("HOME", &config.paths.credential_source_home)
        .env("USERPROFILE", &config.paths.credential_source_home)
        .env("THALA_RUN_DIR", run_dir)
        .output()
        .unwrap()
}

fn write_init(run_dir: &Path, state: InitStateKind) {
    let record = serde_json::json!({
        "format_version": 1,
        "runtime_instance_id": "runtime-wp4b",
        "state": state,
        "daemon_starts": 1,
        "window_restarts": 0,
        "last_exit": null,
        "updated_unix": 1
    });
    fs::write(
        run_dir.join("init-health.json"),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();
}

fn touch_old(path: &Path, age: Duration) {
    let file = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .unwrap();
    file.set_modified(SystemTime::now() - age).unwrap();
}

// F-INIT6：exhausted 與逾時未 ready 退出 1；開著的 Drain 退出 2；health 不寫狀態。
#[test]
fn s17c_1_health_reports_unhealthy_on_exhausted_or_no_ready() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::cli::config(&runtime).unwrap();
    let run_dir = tempfile::tempdir().unwrap();
    write_init(run_dir.path(), InitStateKind::RestartsExhausted);
    let before = snapshot(run_dir.path());
    let exhausted = run_thala(&config, run_dir.path(), &["health"]);
    assert_eq!(
        exhausted.status.code(),
        Some(1),
        "exhausted stderr={}",
        String::from_utf8_lossy(&exhausted.stderr)
    );
    assert_eq!(snapshot(run_dir.path()), before, "health 寫了 run dir");

    let delayed = tempfile::tempdir().unwrap();
    write_init(delayed.path(), InitStateKind::Running);
    touch_old(
        &delayed.path().join("instance-id"),
        Duration::from_secs(121),
    );
    let not_ready = run_thala(&config, delayed.path(), &["health"]);
    assert_eq!(
        not_ready.status.code(),
        Some(1),
        "no ready stderr={}",
        String::from_utf8_lossy(&not_ready.stderr)
    );

    #[cfg(unix)]
    {
        let mut config = config;
        let connection = common::launch::open_test_store(&runtime).unwrap();
        thala_store::write::set_dispatch_gate(
            &connection,
            DispatchGateReason::Drain,
            "down",
            "reason=down",
            true,
        )
        .unwrap();
        drop(connection);
        let endpoint = runtime.root.path().join("health-monitor.sock");
        config.paths.monitor_endpoint = endpoint.to_string_lossy().into();
        let ready = tempfile::tempdir().unwrap();
        write_init(ready.path(), InitStateKind::Running);
        fs::write(ready.path().join("instance-id"), b"runtime-wp4b").unwrap();
        fs::write(
            Path::new(&config.paths.state_dir).join("daemon-ready.json"),
            b"{}\n",
        )
        .unwrap();
        let listener = std::os::unix::net::UnixListener::bind(&endpoint).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut byte = [0_u8; 1];
            loop {
                if stream.read(&mut byte).ok().filter(|n| *n == 1).is_none() {
                    break;
                }
                if byte[0] == b'\n' {
                    break;
                }
            }
            let reply = concat!(
                r#"{"status":{"claims":[],"runtime":{"runtime_instance_id":null,"isolation":null,"agents":[],"skills":null,"tick":null},"degraded":false}}"#,
                "\n"
            );
            stream.write_all(reply.as_bytes()).unwrap();
        });
        let state_before = snapshot(Path::new(&config.paths.state_dir));
        let degraded = run_thala(&config, ready.path(), &["health"]);
        server.join().unwrap();
        assert_eq!(
            degraded.status.code(),
            Some(2),
            "drain stderr={}",
            String::from_utf8_lossy(&degraded.stderr)
        );
        // 唯讀 WAL 在沒有其他連線時會留下 -wal／-shm，而且唯讀連線關不掉它們。
        // 規格要求的是不寫狀態：state.sqlite 與其他檔必須原樣。
        let durable = |rows: Vec<(String, Vec<u8>)>| {
            rows.into_iter()
                .filter(|(name, _)| {
                    !name.ends_with("state.sqlite-wal") && !name.ends_with("state.sqlite-shm")
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            durable(snapshot(Path::new(&config.paths.state_dir))),
            durable(state_before),
            "health 寫了狀態"
        );
    }
}

/// 內建 smoke 以 `--claim-id` 冪等寫入，`admin claims` 列出 closure null。
#[test]
fn c9_submit_smoke_claim_id_uses_builtin_record_and_admin_claims() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::cli::config(&runtime).unwrap();
    let connection = common::launch::open_test_store(&runtime).unwrap();
    thala_store::write::set_dispatch_gate(
        &connection,
        thala_domain::release::DispatchGateReason::IntakeClosed,
        "installer",
        "C9",
        true,
    )
    .unwrap();
    let first = common::cli::run(
        &runtime,
        &config,
        &["submit", "--smoke", "--claim-id", "smoke-fixed"],
    )
    .unwrap();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let (authorization, spec, workflow): (String, String, String) = connection.query_row(
        "SELECT a.content_json, s.content_json, w.definition_json FROM claims c JOIN authorization a ON a.claim_id=c.claim_id JOIN specs s ON s.spec_id=c.spec_id JOIN workflows w ON w.workflow_identity=c.workflow_identity WHERE c.claim_id='smoke-fixed'", [], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?))).unwrap();
    let authorization: thala_domain::authorization::Authorization =
        serde_json::from_str(&authorization).unwrap();
    let spec: thala_domain::spec::Spec = serde_json::from_str(&spec).unwrap();
    let workflow: thala_domain::workflow::Workflow = serde_json::from_str(&workflow).unwrap();
    assert!(
        !authorization.allowed_agent_models.is_empty(),
        "smoke must have executable models"
    );
    assert!(authorization
        .allowed_git_operations
        .contains(&thala_domain::git_operation::GitOperationKind::Merge));
    for binding in &workflow.bindings {
        for id in &binding.satisfies {
            assert!(
                spec.acceptance_criteria
                    .iter()
                    .any(|criterion| &criterion.id == id),
                "unbound smoke criterion {id}"
            );
        }
    }
    let again = common::cli::run(
        &runtime,
        &config,
        &["submit", "--smoke", "--claim-id", "smoke-fixed"],
    )
    .unwrap();
    assert!(
        again.status.success(),
        "{}",
        String::from_utf8_lossy(&again.stderr)
    );
    let count: i64 = connection
        .query_row("SELECT count(*) FROM claims", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 1);
    let closure: Option<String> = connection
        .query_row(
            "SELECT closure_kind FROM claims WHERE claim_id = 'smoke-fixed'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(closure, None);
    let listed = common::cli::run(&runtime, &config, &["admin", "claims"]).unwrap();
    assert!(
        listed.status.success(),
        "{}",
        String::from_utf8_lossy(&listed.stderr)
    );
    let text = String::from_utf8(listed.stdout).unwrap();
    assert!(text.contains("\"id\":\"smoke-fixed\""), "{text}");
    assert!(text.contains("\"closure\":null"), "{text}");
    let other = common::cli::run(
        &runtime,
        &config,
        &["submit", "--smoke", "--claim-id", "smoke-other"],
    )
    .unwrap();
    assert_eq!(
        other.status.code(),
        Some(3),
        "{}",
        String::from_utf8_lossy(&other.stderr)
    );
}

/// `doctor --strict` 以既有 `error:` 明細拒絕，且不可與 confirm-absent 並用。
#[test]
fn s17f_5_doctor_strict_rejects_error_prefixed_detail() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::cli::config(&runtime).unwrap();
    fs::create_dir_all(&config.paths.state_dir).unwrap();
    fs::write(
        Path::new(&config.paths.state_dir).join("daemon-doctor.json"),
        br#"[{"kind":"disk_warn","claim":null,"job":null,"detail":"error: host disk"}]"#,
    )
    .unwrap();
    let rejected = common::cli::run(&runtime, &config, &["doctor", "--strict"]).unwrap();
    assert_eq!(
        rejected.status.code(),
        Some(3),
        "{}",
        String::from_utf8_lossy(&rejected.stderr)
    );
    let conflict = common::cli::run(
        &runtime,
        &config,
        &[
            "doctor",
            "--strict",
            "--confirm-absent",
            "job@1",
            "--reason",
            "look",
        ],
    )
    .unwrap();
    assert_eq!(conflict.status.code(), Some(2));
}
