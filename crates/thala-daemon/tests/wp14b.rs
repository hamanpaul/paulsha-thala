//! WP14b input preparation and process-port probe, never result/evidence seeding.
//! Docker acceptance explicitly enables these helpers; ordinary gates run the
//! host regression suite. Shipping executables come from FROM prod unchanged.
#![cfg(all(target_os = "linux", feature = "test-support"))]

mod common;

use std::{collections::BTreeMap, path::Path, process::Command};

#[test]
fn x0_prod_image_rerun_evidence_rejects_false_green() {
    let output = Command::new("python3")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../docker/tests/wp14b_regressions.py"
        ))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn x0_prod_workload_has_only_a_local_worktree_exec_gate() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    common::initialize_test_store(&config).unwrap();
    prepare_gate_input(
        &config,
        "check.py".into(),
        "runner=worktree-exec\npackage=fixture_pkg".into(),
    );
    let connection = common::launch::open_test_store(&runtime).unwrap();
    let facts = thala_store::facts::load_claim_facts(&connection, &"wp14b".into()).unwrap();
    assert_eq!(facts.jobs.len(), 1);
    let job = &facts.jobs[0];
    assert_eq!(
        job.agent_model,
        thala_domain::authorization::AgentModel::local_gate()
    );
    assert!(matches!(job.state, thala_domain::job::JobState::Ready));
    assert!(facts
        .resources
        .subscriptions
        .iter()
        .all(|quota| !quota.credential_ok));
    thala_domain::agent::launch_recheck_for(
        job,
        &facts,
        true,
        true,
        thala_domain::agent::SkillSupport::MaterializedDirectory,
        thala_domain::job::JobIsolation::UidSeparated,
        true,
        true,
        0,
    )
    .may_launch()
    .unwrap();
    assert!(facts
        .gates
        .iter()
        .any(|gate| gate.how_to_execute == "check.py"
            && gate.required_environment == "runner=worktree-exec\npackage=fixture_pkg"));
    assert_eq!(
        connection
            .query_row("SELECT count(*) FROM job_results", [], |row| row
                .get::<_, u32>(0))
            .unwrap(),
        0,
        "preparation must never seed job results"
    );
}

#[test]
fn wp14b_prepare_gate_input() {
    let Ok(command) = std::env::var("THALA_WP14B_GATE_COMMAND") else {
        return;
    };
    let config = thala_daemon::config::load_config("/etc/thala/daemon.json").unwrap();
    let required = std::env::var("THALA_WP14B_GATE_ENV")
        .unwrap_or_else(|_| "runner=worktree-exec\npackage=fixture_pkg".into());
    prepare_gate_input(&config, command, required);
}

fn prepare_gate_input(
    config: &thala_daemon::config::DaemonConfig,
    command: String,
    required: String,
) {
    use thala_domain::{
        agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport},
        authorization::AgentModel,
        gate::Gate,
        ids::BuildId,
        plan::{GatePin, StageOutput},
    };
    let connection = thala_store::connection::open_checked(
        Path::new(&config.paths.state_db),
        &thala_daemon::cli::current_schema_range(),
        true,
    )
    .unwrap();
    assert_eq!(
        connection
            .query_row("SELECT count(*) FROM claims", [], |row| row
                .get::<_, u32>(0))
            .unwrap(),
        0,
        "input preparation requires an empty fixture store"
    );
    let git = thala_git::cli::GitCli::open(&config.repo_dir).unwrap();
    let head = git
        .head_commit(Path::new(&config.repo_dir))
        .unwrap()
        .unwrap();
    let tree = git.head_tree(Path::new(&config.repo_dir)).unwrap().unwrap();
    let mut facts = thala_testkit::builders::ClaimFactsBuilder::new("wp14b").build();
    // This discovery only satisfies the generic input builder in its scratch
    // database. The actual job below is local_gate, needs no harness or login,
    // and no logged-in fact is created.
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        cli_present: false,
        version: None,
        available_models: Vec::new(),
        login: LoginState::LoggedOut,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix: 0,
        login_failure_valid_until_unix: None,
    };
    let scratch = thala_store::connection::open_in_memory().unwrap();
    let mut job = common::launch::install_ready_builder_fixture(
        &scratch,
        &mut facts,
        head.clone(),
        discovery,
        None,
    )
    .unwrap();
    let gate: Gate = serde_json::from_value(serde_json::json!({
        "id":"wp14b", "revision":1, "how_to_execute":command,
        "required_environment":required, "evidence_surfaces":["work_diff"]
    }))
    .unwrap();
    let plan = facts.plan.as_mut().unwrap();
    let stage = plan
        .stages
        .iter_mut()
        .find(|stage| stage.id == job.stage)
        .unwrap();
    stage.outputs = vec![StageOutput::Evidence {
        gate: gate.id.clone(),
    }];
    job.stage_contract_digest = stage.contract_digest();
    job.agent_model = AgentModel::local_gate();
    job.input.expected_build = Some(if required.is_empty() {
        BuildId(thala_domain::digest::Digest::of(
            &"deliberately-wrong-candidate",
        ))
    } else {
        BuildId::of_integration_tree(&tree)
    });
    *facts
        .jobs
        .iter_mut()
        .find(|stored| stored.r#ref == job.r#ref)
        .unwrap() = job.clone();
    plan.gate_pins.push(GatePin {
        gate: gate.id.clone(),
        revision: gate.revision,
    });
    facts
        .gate_sources
        .values_mut()
        .for_each(|source| *source = head.clone());
    facts.gate_sources.insert(gate.identity(), head);
    facts.gates.push(gate);
    thala_testkit::builders::write_claim_facts_fixture(&connection, &facts).unwrap();
}

#[test]
fn wp14b_inspect_live_runtime() {
    let Ok(path) = std::env::var("THALA_WP14B_RUNTIME") else {
        return;
    };
    let runtime = thala_daemon::envelope_io::read_json(path).unwrap();
    let port = thala_daemon::platform::unix::process_tree_port(BTreeMap::new());
    assert_eq!(
        thala_daemon::rediscover::inspect_runtime(&port, &runtime),
        thala_domain::job::InspectOutcome::Alive
    );
}
