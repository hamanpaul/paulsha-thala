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
        false,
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
    // No candidate input, so no expected build: the result can be applied (r5 finding 1).
    assert_eq!(
        thala_daemon::launch::build_input_kind(&job.input),
        thala_domain::agent::BuildInputKind::NoCandidate
    );
    assert_eq!(job.input.expected_build, None, "{job:?}");
    assert_eq!(
        job.r#ref.job,
        core_job_id(&job.claim, &job.stage, job.stage_contract_digest)
    );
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

/// F-X0a r6: exercise the real launch preparation and wrapper -> run_gate path.
/// Removing expected_build must not suppress the checkout baseline required by
/// WorktreeExec. Both the ordinary workload and F-C8C1 use the Core's job id.
#[test]
fn x0_prod_core_job_gate_launch_prepares_baseline_and_runs() {
    use std::{fs, time::Duration};
    use thala_domain::agent::BuildInputKind;
    use thala_domain::job::{JobIsolation, LaunchRecord, TerminalRecord};

    for retry_stage in [false, true] {
        let runtime = common::TestRuntime::new().unwrap();
        let mut config = common::daemon_config(&runtime).unwrap();
        config.gate_timeout_secs = 10;
        fs::create_dir(runtime.repo_dir.join("fixture_pkg")).unwrap();
        fs::write(
            runtime.repo_dir.join("fixture_pkg/__init__.py"),
            "VALUE = 17\n",
        )
        .unwrap();
        fs::write(
            runtime.repo_dir.join("check.py"),
            "import fixture_pkg,sys\nassert fixture_pkg.VALUE == 17\nprint('WP14 stdout complete',flush=True)\nprint('WP14 stderr complete',file=sys.stderr,flush=True)\n",
        )
        .unwrap();
        runtime.git_fixture(&["add", "."]).unwrap();
        runtime
            .git_fixture(&["commit", "-qm", "WP14b gate inputs"])
            .unwrap();
        common::initialize_test_store(&config).unwrap();
        let connection = common::launch::open_test_store(&runtime).unwrap();
        let mut facts = gate_input_facts(
            common::worktree::checkout(&runtime),
            "check.py".into(),
            "runner=worktree-exec\npackage=fixture_pkg".into(),
            retry_stage,
        );
        // Host regression only: no root/UID accounts are required. Container
        // acceptance keeps UID separation and the same gate input preparation.
        facts.authorization.same_uid_opt_in = true;
        let job = facts.jobs[0].clone();
        assert!(job.r#ref.job.as_ref().starts_with("j-"));
        assert_eq!(job.input.expected_build, None);
        thala_testkit::builders::write_claim_facts_fixture(&connection, &facts).unwrap();

        let process_tree = common::launch::TestProcessTree::new();
        let mut doctor = Vec::new();
        let mut wrappers = Vec::new();
        thala_daemon::launch::launch_ready_jobs(
            &config,
            &connection,
            "wp14b-host-instance",
            Some(JobIsolation::SameUidOptIn),
            &BTreeMap::new(),
            &mut doctor,
            &mut wrappers,
            &process_tree,
        )
        .unwrap();
        assert_eq!(process_tree.spawn_count(), 1, "{doctor:?}");
        assert_eq!(wrappers.len(), 1);
        let status =
            common::wait_for_child(wrappers.pop().unwrap(), Duration::from_secs(20)).unwrap();
        let directory = Path::new(&config.paths.runtime_root)
            .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
        let stderr = fs::read_to_string(directory.join("stderr.log")).unwrap();
        assert!(
            directory.join("baseline.json").is_file(),
            "launch omitted {}: {stderr}",
            directory.join("baseline.json").display()
        );
        assert!(status.success(), "{status:?}: {stderr}");
        let terminal: TerminalRecord =
            thala_daemon::envelope_io::read_json(directory.join("terminal.json")).unwrap();
        assert_eq!(terminal.exit_code, Some(0), "{terminal:?}: {stderr}");
        assert!(stderr.contains("WP14 stderr complete"), "{stderr}");
        assert!(fs::read_to_string(directory.join("stdout.log"))
            .unwrap()
            .contains("WP14 stdout complete"));

        let launch: LaunchRecord =
            thala_daemon::envelope_io::read_json(directory.join("launch.json")).unwrap();
        assert_eq!(launch.job, job.r#ref);
        assert_eq!(launch.build_input, Some(BuildInputKind::NoCandidate));
        let worktree = Path::new(&config.paths.worktree_root)
            .join("wp14b")
            .join(job.r#ref.job.as_ref())
            .join("1");
        assert_eq!(launch.worktree_path.as_deref(), worktree.to_str());
        assert!(worktree.join("check.py").is_file());
        let baseline: Vec<thala_domain::job::TrackedFileBaseline> =
            thala_daemon::envelope_io::read_json(directory.join("baseline.json")).unwrap();
        assert_eq!(
            launch.checkout_baseline_digest,
            Some(thala_domain::digest::Digest::of(&baseline))
        );
        let artifacts: serde_json::Value =
            thala_daemon::envelope_io::read_json(directory.join("gate-artifacts.json")).unwrap();
        assert_eq!(artifacts["artifacts_verified"], true, "{artifacts}");
        assert_eq!(artifacts["executed_artifacts"][0]["path"], "check.py");
        assert_eq!(
            artifacts["observation"]["packages"]["fixture_pkg"],
            worktree.join("fixture_pkg/__init__.py").to_str().unwrap()
        );
    }
}

/// r5 finding 2 (F-C8C1): the attempt whose tree was confirmed absent gets a ProcessCrash result
/// with no actual build (`job_result_from_terminal` without terminal). It must be applied and
/// re-derived by the Core as attempt 2 of the same job, as a local gate (§5.5 row 1).
/// Counterexamples reproduce r4: an unmapped stage is never retried (the Core moves on to
/// other stages), and a pinned expected build turns the result into history-only BuildId.
#[test]
fn x0_prod_c8c1_confirmed_absent_gate_is_retried_as_same_job() {
    use thala_domain::job::{
        accept_job_result, BindingMismatch, FailureClass, JobOutcome, JobResult, JobResultBinding,
        JobState, ResultAcceptance, RuntimeEnvelope,
    };
    use thala_domain::next_step::{derive_next_step, Derivation, NextAction, ReadyJob};
    let crashed = |retry_stage: bool, pin_expected_build: bool| {
        let head = thala_testkit::builders::ClaimFactsBuilder::new("wp14b")
            .build()
            .merge_queue
            .current_tip;
        // Round-trip through the store writer the preparation uses, then reload.
        let mut facts = gate_input_facts(
            head,
            "check.py".into(),
            "runner=worktree-exec\npackage=fixture_pkg".into(),
            retry_stage,
        );
        if retry_stage {
            // This pure Core fixture represents F-C8C1. Ordinary prepared gates
            // retain retry_limit=1; the container driver uses wp14b_c8c1.rs.
            facts.authorization.retry_limit = 2;
        }
        let mut facts = thala_testkit::builders::persist_claim_facts_for_test(&facts).unwrap();
        let job = facts.jobs.iter_mut().next().unwrap();
        if pin_expected_build {
            job.input.expected_build = Some(thala_domain::ids::BuildId(
                thala_domain::digest::Digest::of(&"r4-pinned-tree"),
            ));
        }
        let envelope = RuntimeEnvelope {
            runtime_instance_id: "wp14b-removed-container".into(),
            pid: 4100,
            process_start_time: 1,
            process_group_id: 4100,
            nonce: "wp14b-nonce".into(),
        };
        job.state = JobState::Terminal { collected: true };
        job.last_runtime_envelope = Some(envelope.clone());
        let job = job.clone();
        let result = JobResult {
            binding: JobResultBinding {
                job: job.r#ref.clone(),
                stage_contract_digest: job.stage_contract_digest,
                input_manifest_digest: job.input.digest(),
                runtime_instance_id: envelope.runtime_instance_id,
                resolved_agent_model: job.agent_model.clone(),
                actual_build: None,
            },
            outcome: JobOutcome::Failed(FailureClass::ProcessCrash),
            used_skills: Vec::new(),
            result_seq: thala_domain::ids::Seq(facts.observed_seq.0 + 10),
            terminal_exit: None,
        };
        facts.observed_seq = thala_domain::ids::Seq(facts.observed_seq.0 + 10);
        facts.exited_process_trees.insert(job.r#ref.clone());
        facts.current_runtime_instance_id = "wp14b-recreated-container".into();
        facts.pending_results.push(result.clone());
        (facts, job, result)
    };
    let derived_build = |facts: &thala_domain::facts::ClaimFacts| -> Option<ReadyJob> {
        let git = thala_testkit::builders::facts_git_for_test(facts);
        let judgment = thala_testkit::judgment_stub::JudgmentStub::unavailable();
        let Derivation::Continue(next) = derive_next_step(facts, &git, &judgment) else {
            panic!("crashed gate claim unexpectedly closed")
        };
        next.actions().iter().find_map(|action| match action {
            NextAction::ReadyJob(ready) if ready.stage.as_ref() == "build" => Some(ready.clone()),
            _ => None,
        })
    };

    // Before the crash: the Core keeps the prepared Ready row as the job for its stage (no
    // second Ready row, no supersede), and adds no attempt while it runs.
    let head = thala_testkit::builders::ClaimFactsBuilder::new("wp14b")
        .build()
        .merge_queue
        .current_tip;
    let prepared = thala_testkit::builders::persist_claim_facts_for_test(&gate_input_facts(
        head,
        "check.py".into(),
        "runner=worktree-exec\npackage=fixture_pkg".into(),
        true,
    ))
    .unwrap();
    let git = thala_testkit::builders::facts_git_for_test(&prepared);
    let judgment = thala_testkit::judgment_stub::JudgmentStub::unavailable();
    let Derivation::Continue(next) = derive_next_step(&prepared, &git, &judgment) else {
        panic!("prepared gate claim unexpectedly closed")
    };
    let neutral = thala_domain::job::capacity_neutral_facts(&prepared);
    let Derivation::Continue(binding) = derive_next_step(&neutral, &git, &judgment) else {
        panic!("prepared gate claim unexpectedly closed")
    };
    let pending =
        thala_domain::job::reconcile_pending_ready(&prepared, next.actions(), binding.actions());
    assert_eq!(pending.keep_pending, vec![prepared.jobs[0].r#ref.clone()]);
    assert!(pending.supersede.is_empty(), "{pending:?}");
    let mut running = prepared.clone();
    let envelope = RuntimeEnvelope {
        runtime_instance_id: running.current_runtime_instance_id.clone(),
        pid: 4100,
        process_start_time: 1,
        process_group_id: 4100,
        nonce: "wp14b-running".into(),
    };
    running.jobs[0].state = JobState::Launched(envelope.clone());
    running.jobs[0].last_runtime_envelope = Some(envelope);
    assert_eq!(
        derived_build(&running),
        None,
        "no attempt while the gate runs"
    );

    let (facts, job, result) = crashed(true, false);
    assert_eq!(accept_job_result(&job, &result), ResultAcceptance::Applied);
    let ready = derived_build(&facts).expect("Core must retry the crashed gate stage");
    assert_eq!(ready.attempt, job.r#ref.attempt + 1, "{ready:?}");
    assert_eq!(
        ready.agent_model,
        thala_domain::authorization::AgentModel::local_gate()
    );
    assert_eq!(ready.input.candidate_input, None, "{ready:?}");
    assert_eq!(ready.input.expected_build, None, "{ready:?}");
    assert_eq!(ready.stage_contract_digest, job.stage_contract_digest);
    assert_eq!(
        core_job_id(&job.claim, &ready.stage, ready.stage_contract_digest),
        job.r#ref.job,
        "the Core's retry must be attempt 2 of the same job, not a new job"
    );

    let (facts, job, result) = crashed(false, false);
    assert_eq!(accept_job_result(&job, &result), ResultAcceptance::Applied);
    assert_eq!(
        derived_build(&facts),
        None,
        "r4 shape: an unmapped stage is never re-derived"
    );

    let (_, job, result) = crashed(true, true);
    assert_eq!(
        accept_job_result(&job, &result),
        ResultAcceptance::HistoryOnly(vec![BindingMismatch::BuildId])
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
    let retry_stage = ["THALA_WP14B_RETRY_STAGE", "THALA_WP14B_KEEP_STAGE"]
        .iter()
        .any(|name| std::env::var(name).is_ok_and(|value| value == "1"));
    prepare_gate_input(&config, command, required, retry_stage);
}

fn prepare_gate_input(
    config: &thala_daemon::config::DaemonConfig,
    command: String,
    required: String,
    retry_stage: bool,
) {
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
    let facts = gate_input_facts(head, command, required, retry_stage);
    let stored = thala_testkit::builders::write_claim_facts_fixture(&connection, &facts).unwrap();
    println!(
        "PREPARATION {}",
        serde_json::json!({
            "stage": stored.jobs[0].stage,
            "job": stored.jobs[0].r#ref,
            "expected_build": stored.jobs[0].input.expected_build,
            "acceptance_mapping": stored.plan.as_ref().unwrap().acceptance_mapping,
            "retry_limit": stored.authorization.retry_limit,
            "keep_stage": std::env::var("THALA_WP14B_KEEP_STAGE").ok(),
            "retry_stage": std::env::var("THALA_WP14B_RETRY_STAGE").ok(),
        })
    );
}

/// The Core's own job identity for a stage dispatch (`core_loop::dispatch_ready_with_trace`).
/// A retry after confirmed absence is dispatched by the Core under this id, so the prepared
/// first attempt carries the same id: attempt N+1 then belongs to the same job (§5.5 row 1).
fn core_job_id(
    claim: &thala_domain::ids::ClaimId,
    stage: &thala_domain::ids::StageId,
    contract: thala_domain::digest::Digest,
) -> thala_domain::ids::JobId {
    let identity = thala_domain::digest::Digest::of(&(claim, stage, contract)).to_string();
    thala_domain::ids::JobId::from(format!("j-{}", &identity[..16]))
}

/// Gate job inputs only (never results or evidence). The stage input is `Spec`, so the job has
/// no candidate input (`build_input=no_candidate`) and, like a Core-derived manifest for this
/// stage, no expected build: a worktree-exec gate without a candidate reports no actual build.
/// F-CT7 alone pins a deliberately wrong expected build, so it must be history-only.
///
/// `retry_stage` maps the gate to AC-1, as the workflow already permits for `build`.
/// r7 maps every ordinary workload so its Ready row survives a Core tick before launch.
/// The driver drains before releasing non-retry workloads; F-C8C1 drains only after attempt 2.
/// false remains the r4/r5 unmapped counterexample. F-CT7 is also mapped, but its
/// deliberately wrong manifest requires the driver's explicit launch-before-Core barrier.
fn gate_input_facts(
    head: thala_domain::ids::CommitId,
    command: String,
    required: String,
    retry_stage: bool,
) -> thala_domain::facts::ClaimFacts {
    use thala_domain::{
        agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport},
        authorization::AgentModel,
        gate::Gate,
        ids::BuildId,
        plan::{GatePin, StageInput, StageOutput},
    };
    let mut facts = thala_testkit::builders::ClaimFactsBuilder::new("wp14b").build();
    facts.authorization.retry_limit = 1;
    // This discovery only satisfies the generic input builder in its scratch
    // database. The actual job below is local_gate, needs no harness or login,
    // and no logged-in fact is created.
    let discovery = DiscoveryRecord {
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
    let prepared_ref = job.r#ref.clone();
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
    assert_eq!(stage.inputs, vec![StageInput::Spec], "{stage:?}");
    stage.outputs = vec![StageOutput::Evidence {
        gate: gate.id.clone(),
    }];
    job.stage_contract_digest = stage.contract_digest();
    let stage_id = stage.id.clone();
    job.agent_model = AgentModel::local_gate();
    job.r#ref.job = core_job_id(&job.claim, &job.stage, job.stage_contract_digest);
    job.input.expected_build = required.is_empty().then(|| {
        BuildId(thala_domain::digest::Digest::of(
            &"deliberately-wrong-candidate",
        ))
    });
    // A no-candidate gate reports no actual build (`actual_build_from_location`), so an
    // expected build would make every result history-only; only F-CT7 asks for that.
    assert!(
        job.input.candidate_input.is_none() && job.input.ship_candidate_input.is_none(),
        "{job:?}"
    );
    assert_eq!(
        job.input.expected_build.is_some(),
        required.is_empty(),
        "{job:?}"
    );
    *facts
        .jobs
        .iter_mut()
        .find(|stored| stored.r#ref == prepared_ref)
        .unwrap() = job;
    if retry_stage {
        let criterion = thala_domain::ids::AcceptanceCriterionId::from("AC-1");
        assert!(plan.acceptance_mapping.contains_key(&criterion), "{plan:?}");
        plan.acceptance_mapping.insert(
            criterion,
            thala_domain::plan::AcceptanceProducer::Stage(stage_id.clone()),
        );
    }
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
    facts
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

/// F-C8B1/F-C8C1 r7: use the real Core, not FactsGit, after the input preparation.
/// The first tick preserves the live gate; confirmed crashes are collected under the
/// ordinary retry limit. C8C1's retry limit is exercised by its dedicated fixture.
#[test]
fn x0_prod_r7_real_core_keeps_gate_current_and_collects_confirmed_crash() {
    use std::{
        fs, thread,
        time::{Duration, Instant},
    };
    use thala_domain::job::JobIsolation;
    for retry_stage in [false, true] {
        let runtime = common::TestRuntime::new().unwrap();
        let mut config = common::daemon_config(&runtime).unwrap();
        config.straggler_grace_secs = 0;
        config.worktree_capacity = 8;
        config.gate_timeout_secs = 20;
        fs::create_dir(runtime.repo_dir.join("fixture_pkg")).unwrap();
        fs::write(
            runtime.repo_dir.join("fixture_pkg/__init__.py"),
            "VALUE=17\n",
        )
        .unwrap();
        let release = runtime.root.path().join("release-gate");
        fs::write(runtime.repo_dir.join("check.py"), format!(
            "import fixture_pkg,time\nfrom pathlib import Path\nprint('ready',flush=True)\nwhile not Path({:?}).exists(): time.sleep(.02)\n", release.to_str().unwrap())).unwrap();
        runtime.git_fixture(&["add", "."]).unwrap();
        runtime.git_fixture(&["commit", "-qm", "r7 input"]).unwrap();
        common::initialize_test_store(&config).unwrap();
        let connection = common::launch::open_test_store(&runtime).unwrap();
        let mut facts = gate_input_facts(
            common::worktree::checkout(&runtime),
            "check.py".into(),
            "runner=worktree-exec\npackage=fixture_pkg".into(),
            retry_stage,
        );
        facts.authorization.same_uid_opt_in = true;
        let job = facts.jobs[0].clone();
        thala_testkit::builders::write_claim_facts_fixture(&connection, &facts).unwrap();
        let process_tree = common::launch::TestProcessTree::new();
        let mut wrappers = Vec::new();
        thala_daemon::launch::launch_ready_jobs(
            &config,
            &connection,
            "r7-old-instance",
            Some(JobIsolation::SameUidOptIn),
            &BTreeMap::new(),
            &mut Vec::new(),
            &mut wrappers,
            &process_tree,
        )
        .unwrap();
        assert_eq!(wrappers.len(), 1);
        let wrapper = wrappers.pop().unwrap();
        let mut core = common::core_loop::spawn_core(&runtime, &config, "r7-old-instance").unwrap();
        core.wait_for_first_tick().unwrap();
        thread::sleep(Duration::from_millis(300));
        let current: bool = connection
            .query_row(
                "SELECT is_current FROM jobs WHERE job_id=?1 AND attempt=1",
                [job.r#ref.job.as_ref()],
                |row| row.get(0),
            )
            .unwrap();
        // Stop collection while injecting an absent terminal, matching a container
        // loss after the leased process is gone but before terminal publication.
        core.request_stop().unwrap();
        core.wait().unwrap();
        // Release before any assertion so even the counterexample leaves no live gate.
        fs::write(&release, b"release").unwrap();
        let status = common::wait_for_child(wrapper, Duration::from_secs(10)).unwrap();
        assert!(status.success(), "{status:?}");
        assert!(
            current,
            "Core superseded prepared gate; retry_stage={retry_stage}: {}",
            core.stderr_diagnostics()
        );
        let directory =
            Path::new(&config.paths.runtime_root).join(format!("job-{}@1", job.r#ref.job));
        if retry_stage {
            fs::remove_file(directory.join("terminal.json")).unwrap();
        }
        thala_store::write::record_process_tree_exit(
            &connection,
            &job.r#ref,
            "r7-old-instance",
            if retry_stage {
                "runtime_instance_changed"
            } else {
                "tree_exited"
            },
        )
        .unwrap();
        let mut core = common::core_loop::spawn_core(
            &runtime,
            &config,
            if retry_stage {
                "r7-new-instance"
            } else {
                "r7-old-instance"
            },
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let collected: bool = connection
                .query_row(
                    "SELECT terminal_collected FROM jobs WHERE job_id=?1 AND attempt=1",
                    [job.r#ref.job.as_ref()],
                    |row| row.get(0),
                )
                .unwrap();
            if collected {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Core did not collect: {}",
                core.stderr_diagnostics()
            );
            thread::sleep(Duration::from_millis(20));
        }
        let result: (String, Option<String>, String, Option<i32>) = connection.query_row(
            "SELECT outcome,failure_class,acceptance,terminal_exit FROM job_results WHERE job_id=?1 AND attempt=1",
            [job.r#ref.job.as_ref()], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))).unwrap();
        let expected = if retry_stage {
            (
                "failed".into(),
                Some("process_crash".into()),
                "applied".into(),
                None,
            )
        } else {
            ("completed".into(), None, "applied".into(), Some(0))
        };
        assert_eq!(result, expected, "{}", core.stderr_diagnostics());
        let attempts: u32 = connection
            .query_row(
                "SELECT count(*) FROM jobs WHERE job_id=?1",
                [job.r#ref.job.as_ref()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(attempts, 1, "ordinary WP14b gates use retry_limit=1");
        core.request_stop().unwrap();
        core.wait().unwrap();
    }
}

/// F-C8B1 r7: start Core before launch, as container startup is free to do.
/// An unmapped Ready row is superseded on its first tick. The driver's actual
/// preparation options must retain it, rather than relying on daemon/Core timing.
#[test]
fn x0_prod_r7_core_before_launch_does_not_supersede_workload() {
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config.worktree_capacity = 8;
    common::initialize_test_store(&config).unwrap();
    let output = Command::new("python3")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .arg("-c")
        .arg("import sys,json;sys.path.insert(0,sys.argv[1]);from wp14b_cases import gate_input_env;print(json.dumps(gate_input_env('F-C8B1','check.py','runner=worktree-exec\\npackage=fixture_pkg')))")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docker/tests"))
        .output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let env: Vec<String> = serde_json::from_slice(&output.stdout).unwrap();
    // Use the actual options passed by the host across Docker's /usr/bin/env
    // boundary, not the assumed retry=true of the old FactsGit regression.
    let mapped = env.iter().any(|option| {
        option == "THALA_WP14B_RETRY_STAGE=1" || option == "THALA_WP14B_KEEP_STAGE=1"
    });
    let mut facts = gate_input_facts(
        common::worktree::checkout(&runtime),
        "check.py".into(),
        "runner=worktree-exec\npackage=fixture_pkg".into(),
        mapped,
    );
    facts.authorization.same_uid_opt_in = true;
    let connection = common::launch::open_test_store(&runtime).unwrap();
    let job = facts.jobs[0].clone();
    thala_testkit::builders::write_claim_facts_fixture(&connection, &facts).unwrap();
    let mut core = common::core_loop::spawn_core(&runtime, &config, "r7-instance").unwrap();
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
    assert!(
        current,
        "first Core tick superseded the prepared workload: {}",
        core.stderr_diagnostics()
    );
}

/// F-CT7: use the driver's actual inputs and pause helper, then the real launcher,
/// wrapper and Core. A wrong Spec-only manifest must reach harvest, not be replaced
/// by an unpinned job during Ready reconciliation. No daemon/socket/root is needed.
#[test]
fn c4_1302_container_build_id_mismatch_is_test_target_mismatch() {
    use std::{
        fs, thread,
        time::{Duration, Instant},
    };
    use thala_domain::{
        job::JobIsolation,
        next_step::{Derivation, NextAction},
    };
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config.repo_id = "repo".into(); // Match prod r9+, so the Core really processes this claim.
    config.worktree_capacity = 8;
    let installed = runtime.root.path().join("installed");
    fs::create_dir(&installed).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_thala"), installed.join("thala")).unwrap();
    fs::create_dir(runtime.repo_dir.join("bin")).unwrap();
    fs::copy(
        env!("CARGO_BIN_EXE_thala"),
        runtime.repo_dir.join("bin/thala"),
    )
    .unwrap();
    runtime.git_fixture(&["add", "."]).unwrap();
    runtime
        .git_fixture(&["commit", "-qm", "F-CT7 candidate CLI input"])
        .unwrap();
    config.inherited_env.insert(
        "PATH".into(),
        format!(
            "{}:bin:{}",
            installed.display(),
            config.inherited_env["PATH"]
        ),
    );
    common::initialize_test_store(&config).unwrap();
    let connection = common::launch::open_test_store(&runtime).unwrap();
    let mut core = common::core_loop::spawn_core(&runtime, &config, "r11-instance").unwrap();
    core.wait_for_first_tick().unwrap();
    let tests = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docker/tests");
    let output = Command::new("python3")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .args(["-c", "import sys,json;sys.path.insert(0,sys.argv[1]);from wp14b_cases import pause_core,gate_input_env;print(json.dumps(dict(pid=pause_core(sys.argv[2]),env=gate_input_env('F-CT7','command -v thala; thala --help',''))))", tests])
        .arg(runtime.root.path().join("core-loop-test-config.json"))
        .output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let barrier: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(barrier["pid"], core.id());
    let mapped = barrier["env"]
        .as_array()
        .unwrap()
        .iter()
        .any(|option| option == "THALA_WP14B_KEEP_STAGE=1");
    // Local wrappers replace PATH with their private toolchain directory. Adapt
    // the two temporary paths explicitly; prod uses its configured /opt PATH.
    let command = format!(
        "PATH='{}':\"$PWD/bin:$PATH\"; command -v thala; thala --help",
        installed.display()
    );
    let mut facts = gate_input_facts(
        common::worktree::checkout(&runtime),
        command,
        String::new(),
        mapped,
    );
    facts.authorization.same_uid_opt_in = true; // Host only; prod retains UID separation.
    let job = facts.jobs[0].clone();
    let candidate_bin = Path::new(&config.paths.worktree_root)
        .join("wp14b")
        .join(job.r#ref.job.as_ref())
        .join("1/bin");
    let stored = thala_testkit::builders::write_claim_facts_fixture(&connection, &facts).unwrap();
    let neutral = thala_domain::job::capacity_neutral_facts(&stored);
    let git = thala_testkit::builders::facts_git_for_test(&neutral);
    let Derivation::Continue(next) = thala_domain::next_step::derive_next_step(
        &neutral,
        &git,
        &thala_domain::ports::DeterministicFallback,
    ) else {
        panic!("F-CT7 unexpectedly closed before launch")
    };
    let ready = next
        .actions()
        .iter()
        .find_map(|action| match action {
            NextAction::ReadyJob(ready) => Some(ready),
            _ => None,
        })
        .expect("F-CT7 has no first gate dispatch");
    assert_eq!(
        ready.stage, job.stage,
        "Core would dispatch a different stage"
    );
    assert_eq!(ready.agent_model, job.agent_model);
    assert_eq!(ready.stage_contract_digest, job.stage_contract_digest);
    assert_eq!(
        job.r#ref.job,
        core_job_id(&job.claim, &ready.stage, ready.stage_contract_digest),
        "F-CT7 must pin the same job identity the Core would dispatch first"
    );
    assert!(job.input.expected_build.is_some());
    // The deliberate fault differs from the Core's normal Spec-only manifest.
    // KEEP_STAGE alone cannot preserve this Ready row; launch must precede resume.
    assert!(!thala_domain::job::ready_binding_eq(&job, ready));
    let mut wrappers = Vec::new();
    let mut doctor = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "r11-instance",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::new(),
        &mut doctor,
        &mut wrappers,
        &common::launch::TestProcessTree::new(),
    )
    .unwrap();
    assert_eq!(wrappers.len(), 1, "{doctor:?}");
    common::wait_for_child(wrappers.pop().unwrap(), Duration::from_secs(20)).unwrap();
    let directory = Path::new(&config.paths.runtime_root).join(format!("job-{}@1", job.r#ref.job));
    assert!(
        candidate_bin.join("thala").is_file(),
        "candidate must also exist on PATH"
    );
    let launch: thala_domain::job::LaunchRecord =
        thala_daemon::envelope_io::read_json(directory.join("launch.json")).unwrap();
    assert_eq!(launch.job, job.r#ref);
    assert!(
        fs::read_to_string(directory.join("stdout.log"))
            .unwrap()
            .contains(installed.join("thala").to_str().unwrap()),
        "{}",
        fs::read_to_string(directory.join("wrapper.stdout.log")).unwrap()
    );
    thala_store::write::set_dispatch_gate(
        &connection,
        thala_domain::release::DispatchGateReason::Drain,
        "operator",
        "F-CT7 one-shot gate",
        true,
    )
    .unwrap();
    assert!(Command::new("/bin/kill")
        .args(["-CONT", &core.id().to_string()])
        .status()
        .unwrap()
        .success());
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let collected: bool = connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id=?1 AND attempt=1",
                [job.r#ref.job.as_ref()],
                |row| row.get(0),
            )
            .unwrap();
        if collected {
            break;
        }
        assert!(Instant::now() < deadline, "{}", core.stderr_diagnostics());
        thread::sleep(Duration::from_millis(20));
    }
    core.request_stop().unwrap();
    core.wait().unwrap();
    let (acceptance, mismatch): (String, String) = connection
        .query_row(
            "SELECT acceptance,mismatch_json FROM job_results WHERE job_id=?1 AND attempt=1",
            [job.r#ref.job.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(acceptance, "history_only");
    assert!(mismatch.contains("build_id"), "{mismatch}");
    assert_eq!(
        connection
            .query_row("SELECT count(*) FROM jobs", [], |row| row.get::<_, u32>(0))
            .unwrap(),
        1,
        "Core must collect the pinned job, never dispatch an unpinned substitute"
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM evidence WHERE accepted=1",
                [],
                |row| row.get::<_, u32>(0)
            )
            .unwrap(),
        0
    );
}
