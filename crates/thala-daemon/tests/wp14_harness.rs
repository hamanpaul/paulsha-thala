//! WP14 input contracts checked with the actual domain parser and fake harness.

use std::path::{Path, PathBuf};
use std::process::Command;

use thala_domain::plan::{validate_plan, Plan, PlanValidation};
use thala_domain::projection::{validate_submit, SubmitRecord};
use thala_domain::workflow::Workflow;

#[cfg(all(unix, feature = "test-support"))]
mod common;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn python() -> &'static str {
    if cfg!(windows) {
        "python"
    } else {
        "python3"
    }
}

fn inputs(short: &str) -> (SubmitRecord, Plan) {
    let home = tempfile::tempdir().unwrap();
    let output = Command::new(python())
        .arg(root().join("docker/tests/wp14_harness.py"))
        .arg("inputs")
        .arg(root().join("docker/tests/fixtures"))
        .arg(short)
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).expect("WP14 submit and Plan contracts")
}

#[test]
fn wp14_planner_inputs_preserve_valid_plan_and_closing_operations() {
    let workflow: Workflow = serde_json::from_str(include_str!(
        "../../thala-domain/tests/fixtures/workflow/satisfy_until_done.json"
    ))
    .unwrap();
    for short in ["main", "cancel", "b", "c"] {
        let (submit, plan) = inputs(short);
        validate_submit(&submit).unwrap();
        assert_eq!(plan.claim, submit.claim);
        assert_eq!(plan.workflow, workflow.identity());
        let validation = validate_plan(&plan, &submit.spec, &workflow);
        assert!(
            matches!(validation, PlanValidation::Valid),
            "{short}: {validation:?}"
        );
        for operation in &plan.required_closing_operations {
            assert!(submit
                .authorization
                .allowed_git_operations
                .contains(operation));
        }
        assert_eq!(plan.required_closing_operations.len(), 2);
    }
}

/// Validate WP14 inputs through live gate bootstrap and Core derivation, beyond
/// Plan deserialization. Missing ship-gate implementation paths must fail.
#[cfg(all(unix, feature = "test-support"))]
#[test]
fn wp14_live_core_with_planner_plan_dispatches_builder() {
    use std::{
        fs, thread,
        time::{Duration, Instant},
    };
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let fixture = runtime.root.path().join("wp14");
    fs::create_dir_all(fixture.join("control")).unwrap();
    fs::write(fixture.join("control/release"), "release").unwrap();
    // Planning is never the long-running fault-injection job.
    let workflow: Workflow = serde_json::from_str(include_str!(
        "../../thala-domain/tests/fixtures/workflow/satisfy_until_done.json"
    ))
    .unwrap();
    let gates = runtime.repo_dir.join(".thala/gates");
    fs::create_dir_all(&gates).unwrap();
    let output = Command::new(python())
        .arg(root().join("docker/tests/wp14_harness.py"))
        .arg("gates")
        .arg(root().join("docker/tests/fixtures"))
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    assert!(output.status.success());
    let definitions: std::collections::BTreeMap<String, thala_domain::gate::Gate> =
        serde_json::from_slice(&output.stdout).unwrap();
    for (name, gate) in definitions {
        gate.validate()
            .expect("WP14 gates pass live bootstrap validation");
        fs::write(
            gates.join(format!("{name}.json")),
            serde_json::to_vec(&gate).unwrap(),
        )
        .unwrap();
    }
    runtime.git_fixture(&["add", "."]).unwrap();
    runtime
        .git_fixture(&["commit", "-qm", "WP14 gates"])
        .unwrap();
    let (mut submit, plan) = inputs("main");
    submit.authorization.same_uid_opt_in = true;
    common::initialize_test_store(&config).unwrap();
    let connection = thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
    thala_store::write::submit_claim(&connection, &submit, &workflow).unwrap();
    let discoveries =
        common::discovery::run_fake_discovery(&runtime, &serde_json::json!({"paid_call":false}), 1)
            .unwrap();
    let discovered = discoveries
        .into_iter()
        .find(|d| d.harness == thala_domain::agent::HarnessKind::Codex)
        .unwrap();
    let quota = thala_domain::agent::availability_inputs(&discovered, "codex", "gpt-6-luna", None);
    thala_store::write::persist_discovery_batch(
        &connection,
        &thala_domain::snapshot::SnapshotBody::AgentCapability {
            available: vec![quota.agent_model.clone()],
            discovered: vec![discovered],
        },
        Some(&quota),
        discovered_now(),
    )
    .unwrap();
    let instance = thala_store::write::record_runtime_instance(
        &connection,
        thala_domain::job::RuntimeInstanceSource::Injected,
        "wp14-adoption",
        discovered_now(),
    )
    .unwrap();
    let instance = instance.runtime_instance_id;
    thala_store::write::insert_plan(&connection, &plan).unwrap();
    let mut core = common::core_loop::spawn_core(&runtime, &config, &instance).unwrap();
    core.wait_for_first_tick().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let facts = thala_store::facts::load_claim_facts(&connection, &submit.claim).unwrap();
        if facts.jobs.iter().any(|job| job.stage.as_ref() == "build") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "valid planner plan did not dispatch build: {facts:#?}\n{}",
            core.stderr_diagnostics()
        );
        thread::sleep(Duration::from_millis(20));
    }
    core.request_stop().unwrap();
    assert!(core.wait().unwrap().success());
}

#[cfg(feature = "test-support")]
#[test]
fn wp14_fake_planner_and_review_payloads_have_observed_identity_and_skill_report() {
    use std::fs;
    use std::io::Write;
    use std::process::Stdio;
    use thala_daemon::agents::{adapter_for, load_harness_command_table};

    let directory = tempfile::tempdir().unwrap();
    let (_, plan) = inputs("main");
    fs::write(
        directory.path().join("main-plan.json"),
        serde_json::to_vec(&plan).unwrap(),
    )
    .unwrap();
    fs::create_dir(directory.path().join("control")).unwrap();
    fs::write(directory.path().join("control/release"), "release").unwrap();
    for (harness, persona, short, case, model, args) in [
        (
            "codex",
            "planner",
            "main",
            "F-C8A1",
            "gpt-6-luna",
            vec!["exec", "--json"],
        ),
        (
            "claude",
            "reviewer",
            "main",
            "F-C8A1",
            "claude-haiku-5-5",
            vec!["-p", "--output-format", "stream-json"],
        ),
        (
            "claude",
            "reviewer",
            "c",
            "F-C6S3",
            "claude-haiku-5-5",
            vec!["-p", "--output-format", "stream-json"],
        ),
    ] {
        let home = directory.path().join(format!("{harness}-{short}"));
        fs::create_dir(&home).unwrap();
        fs::write(
            home.join("launch.json"),
            serde_json::json!({"env": {"CODEX_HOME": home.join(".codex")}}).to_string(),
        )
        .unwrap();
        let output = home.join("stdout.log");
        let error = home.join("stderr.log");
        let mut child = Command::new(python())
            .arg(root().join("docker/tests/wp14_harness.py"))
            .args(["launch", harness, case])
            .arg(directory.path())
            .arg(env!("CARGO_BIN_EXE_thala-fake-harness"))
            .args(args)
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("CODEX_HOME", home.join(".codex"))
            .env("THALA_FAKE_EXEC_COUNT", home.join("exec-count"))
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .stdin(Stdio::piped())
            .stdout(fs::File::create(&output).unwrap())
            .stderr(fs::File::create(&error).unwrap())
            .spawn()
            .unwrap();
        writeln!(
            child.stdin.take().unwrap(),
            "# Goal\nWP14_{} execution\n# Stage\npersona: {persona}\nstage: fixture\n",
            short.to_ascii_uppercase()
        )
        .unwrap();
        if short == "c" {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !home.join("exec-count").exists() {
                assert!(child.try_wait().unwrap().is_none());
                assert!(
                    std::time::Instant::now() < deadline,
                    "fake review never launched"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(
                child.try_wait().unwrap().is_none(),
                "C6 review finished before release"
            );
            fs::write(directory.path().join("control/c6-release"), "release").unwrap();
        }
        assert!(
            child.wait().unwrap().success(),
            "{}",
            fs::read_to_string(&error).unwrap()
        );
        let table = load_harness_command_table(
            root().join(format!("crates/thala-daemon/harness/{harness}.json")),
        )
        .unwrap();
        let adapter = adapter_for(table.harness, false, &table).unwrap();
        let facts = adapter.collect(
            output.to_str().unwrap(),
            error.to_str().unwrap(),
            home.join("payload.json").to_str().unwrap(),
        );
        assert!(facts.failure_markers.is_empty(), "{facts:?}");
        assert!(facts.skill_usage_reported, "{facts:?}");
        assert!(facts.used_skills.is_empty());
        assert_eq!(
            facts.observed_agent_model.as_ref().unwrap().harness,
            harness
        );
        assert_eq!(facts.observed_agent_model.as_ref().unwrap().model, model);
        if persona == "planner" {
            let observed: Plan = serde_json::from_value(facts.payload.unwrap()).unwrap();
            assert_eq!(observed, plan);
        } else {
            assert_eq!(facts.payload.unwrap(), serde_json::json!({"findings": []}));
        }
    }
}

#[cfg(all(unix, feature = "test-support"))]
fn discovered_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}
