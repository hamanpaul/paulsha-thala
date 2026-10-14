#![cfg(feature = "test-support")]

mod common;

use std::fs;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use thala_domain::gate::Gate;

#[test]
fn s8_2_gate_bootstrap_reads_target_base_not_worktree() {
    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let gate = valid_gate("wp10-unit");
    let target_commit = commit_gate(&runtime.repo_dir, "wp10-unit.json", &gate);

    // The uncommitted checkout copy is deliberately malformed and cannot lower the target gate.
    let worktree_gate = runtime.repo_dir.join(".thala/gates/wp10-unit.json");
    fs::write(&worktree_gate, br#"{"id":"bad","how_to_execute":""}"#)
        .expect("replace working tree gate fixture");

    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-gate-bootstrap-base")
        .expect("spawn real Core");
    core.wait_for_runtime_identity()
        .expect("Core publishes runtime identity");
    wait_until("Core did not bootstrap the gate", || {
        thala_store::facts::load_claim_facts(&connection, &job.claim).is_ok_and(|facts| {
            facts
                .gates
                .iter()
                .any(|record| record.id.as_ref() == "wp10-unit")
        })
    });
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());

    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let record = facts
        .gates
        .iter()
        .find(|record| record.id.as_ref() == "wp10-unit")
        .expect("valid target gate was inserted");
    assert_eq!(record.how_to_execute, gate.how_to_execute);
    assert_eq!(
        facts
            .gate_sources
            .get(&record.identity())
            .map(|commit| commit.as_ref()),
        Some(target_commit.as_str())
    );
}

#[test]
fn s8_2_gate_file_id_mismatch_is_rejected_by_real_core() {
    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let gate = valid_gate("different");
    commit_gate(&runtime.repo_dir, "expected.json", &gate);

    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-gate-bootstrap-id")
        .expect("spawn real Core");
    core.wait_for_runtime_identity()
        .expect("Core publishes runtime identity");
    wait_until("Core did not write its first tick", || {
        Path::new(&config.paths.state_dir)
            .join("core-tick.json")
            .is_file()
    });
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());

    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    assert!(facts
        .gates
        .iter()
        .all(|record| record.id.as_ref() != "different"));
}

#[test]
fn f_1302_22_gate_bootstrap_rejects_unfaithful_cargo_test_command() {
    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let unsupported = [
        ("no-target", "cargo test -p fixture"),
        ("doc-tests", "cargo test --doc"),
        ("list-tests", "cargo test --tests -- --list"),
        ("custom-target-dir", "cargo test --tests --target-dir x"),
        ("shell-meta", "cargo test --tests; echo done"),
        ("environment-prefix", "RUST_LOG=1 cargo test --tests"),
    ];
    for (suffix, command) in unsupported {
        let id = format!("wp10-unfaithful-cargo-{suffix}");
        let gate: Gate = serde_json::from_value(serde_json::json!({
            "id": id,
            "revision": 1,
            "how_to_execute": command,
            "required_environment": "runner=cargo-test",
            "evidence_surfaces": ["work_diff"],
            "ship_required": false,
            "implementation_paths": []
        }))
        .expect("well-formed Gate with an unsupported runner command");
        commit_gate(&runtime.repo_dir, &format!("{id}.json"), &gate);
    }

    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-gate-bootstrap-cargo")
        .expect("spawn real Core");
    core.wait_for_runtime_identity()
        .expect("Core publishes runtime identity");
    wait_until("Core did not write its first tick", || {
        Path::new(&config.paths.state_dir)
            .join("core-tick.json")
            .is_file()
    });
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());

    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    for (suffix, _) in unsupported {
        let id = format!("wp10-unfaithful-cargo-{suffix}");
        assert!(
            facts.gates.iter().all(|record| record.id.as_ref() != id),
            "unfaithful CargoTest command {id} must not be persisted"
        );
    }
}

fn valid_gate(id: &str) -> Gate {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "revision": 1,
        "how_to_execute": "echo gate",
        "required_environment": "",
        "evidence_surfaces": ["work_diff"],
        "ship_required": false,
        "implementation_paths": []
    }))
    .expect("valid gate fixture")
}

fn commit_gate(repository: &Path, filename: &str, gate: &Gate) -> String {
    let directory = repository.join(".thala/gates");
    fs::create_dir_all(&directory).expect("create target gate directory");
    fs::write(
        directory.join(filename),
        serde_json::to_vec(gate).expect("serialize gate"),
    )
    .expect("write gate fixture");
    git(repository, &["add", ".thala/gates"]);
    git(repository, &["commit", "--quiet", "-m", "add gate fixture"]);
    git(repository, &["rev-parse", "HEAD"])
}

fn git(repository: &Path, arguments: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(repository)
        .args(arguments)
        .output()
        .expect("git is available");
    assert!(
        output.status.success(),
        "git {arguments:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("git output is UTF-8")
        .trim()
        .to_owned()
}

fn wait_until(message: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(Instant::now() < deadline, "{message}");
        thread::sleep(Duration::from_millis(10));
    }
}
