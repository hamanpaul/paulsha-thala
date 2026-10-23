//! F-C8C1 prod input preparation: a real gate, never a Builder-stage substitute.
//! Only inputs are prepared. The shipping Core must collect and retry the job.
#![cfg(all(target_os = "linux", feature = "test-support"))]

mod common;

use std::{collections::BTreeMap, path::Path};
use thala_domain::{
    agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport},
    authorization::AgentModel,
    digest::Digest,
    facts::ClaimFacts,
    ids::{CommitId, JobId},
    plan::{AcceptanceProducer, StageInput, StageOutput},
    workflow::{
        ArtifactEvidenceBinding, BindingSource, ProducerInput, ProducerOutput, ProducerRole,
    },
};

fn gate_input_facts(
    repo_id: Option<&str>,
    head: CommitId,
    command: String,
    required: String,
) -> ClaimFacts {
    let mut facts = thala_testkit::builders::ClaimFactsBuilder::new("wp14b").build();
    facts.authorization.retry_limit = 2;
    facts.authorization.same_uid_opt_in = true;
    let repo_id = if let Some(repo) = repo_id {
        if repo.is_empty() {
            thala_domain::ids::RepoId::from("repo")
        } else {
            thala_domain::ids::RepoId::from(repo)
        }
    } else {
        thala_domain::ids::RepoId::from("repo")
    };
    facts.claim.repo = repo_id.clone();
    facts.merge_queue.current_tip = head.clone();
    if let Some(snapshot) = facts
        .snapshots
        .get_mut(&thala_domain::snapshot::SnapshotKind::GitTargetTip)
    {
        if let thala_domain::snapshot::SnapshotBody::GitTargetTip(tip) = &mut snapshot.body {
            tip.repo = repo_id;
            tip.commit = head.clone();
        }
    }
    let scratch = thala_store::connection::open_in_memory().unwrap();
    let mut job = common::launch::install_ready_builder_fixture(
        &scratch,
        &mut facts,
        head.clone(),
        DiscoveryRecord {
            harness: HarnessKind::Codex,
            unavailable_reason: None,
            cli_present: false,
            version: None,
            available_models: Vec::new(),
            login: LoginState::LoggedOut,
            quota_readable: false,
            skill_support: SkillSupport::MaterializedDirectory,
            signals: Default::default(),
            observed_unix: 0,
            login_failure_valid_until_unix: None,
        },
        None,
    )
    .unwrap();
    let plan = facts.plan.as_mut().unwrap();
    // Keep AC-1's existing producer. In particular, never turn the Builder's
    // build stage into a gate: its crash harvest records candidate_not_retained.
    let stage = plan
        .stages
        .iter_mut()
        .find(|s| s.id.as_ref() == "unit-gate")
        .unwrap();
    stage.inputs = vec![StageInput::Spec];
    stage.outputs = vec![StageOutput::Evidence {
        gate: "unit".into(),
    }];
    job.stage = stage.id.clone();
    job.persona = stage.persona;
    job.stage_contract_digest = stage.contract_digest();
    job.agent_model = AgentModel::local_gate();
    let identity = Digest::of(&(&job.claim, &job.stage, job.stage_contract_digest)).to_string();
    job.r#ref.job = JobId::from(format!("j-{}", &identity[..16]));
    assert_eq!(
        plan.acceptance_mapping[&"AC-1".into()],
        AcceptanceProducer::Stage(stage.id.clone())
    );
    // An isolated gate workload has no candidate-producing stage. Leaving the
    // default development Builder in this plan would legitimately make the
    // Core request a candidate before running any missing candidate evidence.
    // Prepare a valid gate-only claim, not candidate/result/evidence fixtures.
    plan.stages.retain(|stage| stage.id == job.stage);
    plan.acceptance_mapping
        .retain(|criterion, _| criterion.as_ref() == "AC-1");
    plan.gate_pins.retain(|pin| pin.gate.as_ref() == "unit");
    facts
        .spec
        .acceptance_criteria
        .retain(|criterion| criterion.id.as_ref() == "AC-1");
    facts.workflow.producers = vec![ProducerRole {
        name: "unit-gate".into(),
        persona: job.persona,
        input: ProducerInput::Spec,
        output: ProducerOutput::Review,
    }];
    facts.workflow.bindings = vec![ArtifactEvidenceBinding {
        from: BindingSource::Producer("unit-gate".into()),
        satisfies: vec!["AC-1".into()],
    }];
    facts.workflow.validate().unwrap();
    facts.claim.workflow = facts.workflow.identity();
    plan.workflow = facts.workflow.identity();
    assert!(matches!(
        thala_domain::plan::validate_plan(plan, &facts.spec, &facts.workflow),
        thala_domain::plan::PlanValidation::Valid
    ));
    facts.jobs = vec![job];
    let gate = facts
        .gates
        .iter_mut()
        .find(|gate| gate.id.as_ref() == "unit")
        .unwrap();
    gate.how_to_execute = command;
    gate.required_environment = required;
    facts
        .gate_sources
        .values_mut()
        .for_each(|source| *source = head.clone());
    facts.gates.retain(|gate| gate.id.as_ref() == "unit");
    facts
        .gate_sources
        .retain(|identity, _| facts.gates.iter().any(|gate| gate.identity() == *identity));
    facts
}

pub fn prepare_c8c1_claim_input(
    config: &thala_daemon::config::DaemonConfig,
    command: String,
    required: String,
) -> ClaimFacts {
    let connection = thala_store::connection::open_checked(
        Path::new(&config.paths.state_db),
        &thala_daemon::cli::current_schema_range(),
        true,
    )
    .unwrap();
    let count: u32 = connection
        .query_row("SELECT count(*) FROM claims", [], |row| row.get(0))
        .unwrap();
    assert_eq!(
        count, 0,
        "input preparation requires an empty fixture store"
    );
    let git = thala_git::cli::GitCli::open(&config.repo_dir).unwrap();
    let head = git
        .head_commit(Path::new(&config.repo_dir))
        .unwrap()
        .unwrap();
    let facts = gate_input_facts(Some(&config.repo_id), head, command, required);
    let stored = thala_testkit::builders::write_claim_facts_fixture(&connection, &facts).unwrap();
    assert_eq!(stored.authorization.retry_limit, 2);
    stored
}

#[test]
fn wp14b_prepare_gate_input() {
    let Ok(command) = std::env::var("THALA_WP14B_GATE_COMMAND") else {
        return;
    };
    let required = std::env::var("THALA_WP14B_GATE_ENV").unwrap();
    let config = thala_daemon::config::load_config("/etc/thala/daemon.json").unwrap();
    let stored = prepare_c8c1_claim_input(&config, command, required);
    println!(
        "PREPARATION {}",
        serde_json::json!({
            "stage": stored.jobs[0].stage,
            "persona": stored.jobs[0].persona,
            "job": stored.jobs[0].r#ref,
            "expected_build": stored.jobs[0].input.expected_build,
            "acceptance_mapping": stored.plan.as_ref().unwrap().acceptance_mapping,
            "authorization_version": stored.authorization.version,
            "retry_limit": stored.authorization.retry_limit,
        })
    );
}

#[test]
fn c8_c_container_recreate_new_instance_attempt_after_confirmed_absent() {
    use std::{
        fs, thread,
        time::{Duration, Instant},
    };
    use thala_domain::job::{JobIsolation, LaunchKind, LaunchRecord};

    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config.worktree_capacity = 8;
    config.straggler_grace_secs = 0;
    config.gate_timeout_secs = 20;
    let release = runtime.root.path().join("release-gate");
    fs::create_dir(runtime.repo_dir.join("fixture_pkg")).unwrap();
    fs::write(
        runtime.repo_dir.join("fixture_pkg/__init__.py"),
        "VALUE=17\n",
    )
    .unwrap();
    fs::write(runtime.repo_dir.join("check.py"), format!(
        "import fixture_pkg,time\nfrom pathlib import Path\nassert fixture_pkg.VALUE==17\nwhile not Path({:?}).exists(): time.sleep(.02)\n", release.to_str().unwrap())).unwrap();
    runtime.git_fixture(&["add", "."]).unwrap();
    runtime
        .git_fixture(&["commit", "-qm", "F-C8C1 gate inputs"])
        .unwrap();
    common::initialize_test_store(&config).unwrap();
    let stored = prepare_c8c1_claim_input(
        &config,
        "check.py".into(),
        "runner=worktree-exec\npackage=fixture_pkg".into(),
    );
    let job = stored.jobs[0].clone();
    assert_eq!(stored.authorization.retry_limit, 2);
    assert_eq!(
        job.stage.as_ref(),
        "unit-gate",
        "a Builder-stage gate is not F-C8C1"
    );
    assert_eq!(job.persona, thala_domain::persona::Persona::Reviewer);
    assert_eq!(job.agent_model, AgentModel::local_gate());
    assert!(job.input.candidate_input.is_none() && job.input.expected_build.is_none());
    let connection = common::launch::open_test_store(&runtime).unwrap();
    // Launch real WorktreeExec so harvest sees its real worktree/launch commit.
    // The old FactsGit-only regression omitted the Builder candidate-harvest path.
    let process_tree = common::launch::TestProcessTree::new();
    let mut wrappers = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "r8-old-instance",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::new(),
        &mut Vec::new(),
        &mut wrappers,
        &process_tree,
    )
    .unwrap();
    assert_eq!(wrappers.len(), 1);
    let mut core = common::core_loop::spawn_core(&runtime, &config, "r8-old-instance").unwrap();
    core.wait_for_first_tick().unwrap();
    core.request_stop().unwrap();
    core.wait().unwrap();
    let current: bool = connection
        .query_row(
            "SELECT is_current FROM jobs WHERE job_id=?1 AND attempt=1",
            [job.r#ref.job.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    fs::write(&release, b"release").unwrap();
    let status = common::wait_for_child(wrappers.pop().unwrap(), Duration::from_secs(10)).unwrap();
    assert!(status.success());
    assert!(
        current,
        "first Core tick superseded the real gate: {}",
        core.stderr_diagnostics()
    );
    let directory = Path::new(&config.paths.runtime_root).join(format!("job-{}@1", job.r#ref.job));
    let launch: LaunchRecord =
        thala_daemon::envelope_io::read_json(directory.join("launch.json")).unwrap();
    assert!(matches!(launch.kind, LaunchKind::Gate { .. }));
    assert!(launch.worktree_path.is_some() && launch.launch_commit.is_some());
    fs::remove_file(directory.join("terminal.json")).unwrap();
    thala_store::write::record_process_tree_exit(
        &connection,
        &job.r#ref,
        "r8-old-instance",
        "runtime_instance_changed",
    )
    .unwrap();
    // Inputs above; results and attempt 2 below come only from the actual Core.
    let mut core = common::core_loop::spawn_core(&runtime, &config, "r8-new-instance").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let retried = loop {
        let count: u32 = connection
            .query_row(
                "SELECT count(*) FROM jobs WHERE job_id=?1 AND attempt=2",
                [job.r#ref.job.as_ref()],
                |row| row.get(0),
            )
            .unwrap();
        if count == 1 {
            break true;
        }
        if Instant::now() >= deadline {
            break false;
        }
        thread::sleep(Duration::from_millis(20));
    };
    core.request_stop().unwrap();
    core.wait().unwrap();
    assert!(
        retried,
        "confirmed-absent gate did not retry: {}\nFACTS {:#?}",
        core.stderr_diagnostics(),
        thala_store::facts::load_claim_facts_with_runtime(
            &connection,
            &job.claim,
            "r8-new-instance",
            0
        )
        .unwrap()
    );
    let result: (String, String, String, Option<i32>) = connection.query_row(
        "SELECT outcome,failure_class,acceptance,terminal_exit FROM job_results WHERE job_id=?1 AND attempt=1",
        [job.r#ref.job.as_ref()], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?))).unwrap();
    assert_eq!(
        result,
        (
            "failed".into(),
            "process_crash".into(),
            "applied".into(),
            None
        )
    );
    let retry: (String, String, u32, u32) = connection
        .query_row(
            "SELECT stage_id,persona,attempt,generation FROM jobs WHERE job_id=?1 AND attempt=2",
            [job.r#ref.job.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(
        retry,
        ("unit-gate".into(), "reviewer".into(), 2, job.generation + 1)
    );
    let not_retained: u32 = connection
        .query_row(
            "SELECT count(*) FROM decisions WHERE kind='candidate_not_retained'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        not_retained, 0,
        "gate harvest must not enter Builder candidate retention"
    );
}
