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

#[test]
fn m5_t1_g18_real_repo_gates_bootstrap_through_core() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let connection = common::launch::open_test_store(&runtime).unwrap();
    let mut initial = thala_testkit::builders::ClaimFactsBuilder::new("g18-bootstrap").build();
    // Start with no gate records: the shared ready-launch fixture preloads unrelated
    // unit@1/integration@1 definitions, which must never be overwritten by bootstrap.
    initial.gates.clear();
    initial.gate_sources.clear();
    initial.plan = None;
    thala_testkit::builders::write_claim_facts_fixture(&connection, &initial).unwrap();
    let claim = initial.claim.id;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut expected = Vec::new();
    for name in ["unit", "integration"] {
        let bytes = fs::read(root.join(format!(".thala/gates/{name}.json"))).unwrap();
        let gate: Gate = serde_json::from_slice(&bytes).unwrap();
        thala_daemon::gate_runner::split_cargo_test_args(&gate.how_to_execute).unwrap();
        assert_eq!(gate.id.as_ref(), name);
        assert_eq!(
            gate.required_environment,
            if name == "unit" {
                "runner=cargo-test\nscope=changed-crates"
            } else {
                "runner=cargo-test"
            }
        );
        thala_daemon::gate_runner::validate_cargo_test_definition(
            &gate.how_to_execute,
            &gate.required_environment,
        )
        .unwrap();
        assert_eq!(gate.ship_required, name == "integration");
        // integration 在 revision 3 啟用 thala-daemon/test-support（issue 84），revision 4 起以 --skip 拆出 integration-slow；unit 維持 revision 2。
        assert_eq!(
            gate.revision,
            thala_domain::ids::GateRevision(if name == "integration" { 4 } else { 2 })
        );
        if name == "integration" {
            let (args, test_args) =
                thala_daemon::gate_runner::split_cargo_test_args(&gate.how_to_execute).unwrap();
            assert!(args.iter().any(|arg| arg == "--no-fail-fast"));
            assert!(args
                .windows(2)
                .any(|pair| pair[0] == "--features" && pair[1] == "thala-daemon/test-support"));
            // revision 4：測試端只允許 `--skip <名稱>` 成對出現（慢測試由 integration-slow 執行）。
            assert!(!test_args.is_empty() && test_args.len() % 2 == 0);
            assert!(test_args.chunks(2).all(|pair| pair[0] == "--skip"));
        }
        commit_gate(&runtime.repo_dir, &format!("{name}.json"), &gate);
        expected.push(gate);
    }
    let tip = git(&runtime.repo_dir, &["rev-parse", "HEAD"]);
    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-g18").unwrap();
    core.wait_for_runtime_identity().unwrap();
    core.wait_for_first_tick().unwrap();
    assert!(
        expected.iter().all(
            |gate| thala_store::facts::load_claim_facts(&connection, &claim)
                .unwrap()
                .gates
                .contains(gate)
        ),
        "{}",
        core.stderr_diagnostics()
    );
    core.request_stop().unwrap();
    assert!(core.wait().unwrap().success());
    let facts = thala_store::facts::load_claim_facts(&connection, &claim).unwrap();
    for gate in expected {
        assert_eq!(facts.gate_sources[&gate.identity()].as_ref(), tip);
    }
}

#[test]
fn m5_realrh_r39_bootstrap_rejects_unknown_or_conflicting_scope() {
    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    for (id, environment, command) in [
        (
            "r39-valid",
            "runner=cargo-test\nscope=changed-crates",
            "cargo test --lib",
        ),
        (
            "r39-unknown",
            "runner=cargo-test\nscope=typo",
            "cargo test --lib",
        ),
        (
            "r39-conflict",
            "runner=cargo-test\nscope=changed-crates",
            "cargo test --workspace --lib",
        ),
    ] {
        let mut gate = valid_gate(id);
        gate.required_environment = environment.into();
        gate.how_to_execute = command.into();
        commit_gate(&runtime.repo_dir, &format!("{id}.json"), &gate);
    }
    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-r39-bootstrap").unwrap();
    core.wait_for_runtime_identity().unwrap();
    core.wait_for_first_tick().unwrap();
    core.request_stop().unwrap();
    assert!(core.wait().unwrap().success());
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    assert!(facts
        .gates
        .iter()
        .any(|gate| gate.id.as_ref() == "r39-valid"));
    for id in ["r39-unknown", "r39-conflict"] {
        assert!(facts.gates.iter().all(|gate| gate.id.as_ref() != id));
    }
}
