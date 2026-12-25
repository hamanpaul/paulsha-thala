//! WP14 lifecycle precondition: a real planner harvest must adopt once, or block visibly.
#![cfg(all(unix, feature = "test-support"))]

mod common;

use std::{
    fs,
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};
use thala_domain::{
    decision::{Decision, DecisionKind},
    digest::Digest,
    ids::{DecisionId, Seq},
    job::{Job, RuntimeInstanceSource, RuntimeRecord},
    persona::Persona,
    plan::Plan,
    projection::{DerivedViewRecord, SubmitRecord},
    workflow::Workflow,
};
use thala_store::connection::StoreConnectionReceipt;

struct Planner {
    runtime: common::TestRuntime,
    config: thala_daemon::config::DaemonConfig,
    connection: StoreConnectionReceipt,
    plan: Plan,
    job: Job,
    instance: String,
}

impl Planner {
    fn new() -> Self {
        let runtime = common::TestRuntime::new().unwrap();
        let mut config = common::daemon_config(&runtime).unwrap();
        for table in &mut config.harness_tables {
            table.skill_usage_reporting = true;
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let python = |action: &str| {
            let mut command = Command::new("python3");
            command
                .arg(root.join("docker/tests/wp14_harness.py"))
                .arg(action)
                .arg(root.join("docker/tests/fixtures"))
                .env("HOME", runtime.root.path())
                .env("PYTHONDONTWRITEBYTECODE", "1");
            command
        };
        let output = python("inputs").arg("main").output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let (mut submit, plan): (SubmitRecord, Plan) =
            serde_json::from_slice(&output.stdout).unwrap();
        submit.authorization.same_uid_opt_in = true;
        let output = python("gates").output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let definitions: std::collections::BTreeMap<String, thala_domain::gate::Gate> =
            serde_json::from_slice(&output.stdout).unwrap();
        let directory = runtime.repo_dir.join(".thala/gates");
        fs::create_dir_all(&directory).unwrap();
        for (name, gate) in definitions {
            fs::write(
                directory.join(format!("{name}.json")),
                serde_json::to_vec(&gate).unwrap(),
            )
            .unwrap();
        }
        runtime.git_fixture(&["add", "."]).unwrap();
        runtime
            .git_fixture(&["commit", "-qm", "WP14 planner gates"])
            .unwrap();
        let connection = common::launch::open_test_store(&runtime).unwrap();
        let workflow: Workflow = serde_json::from_str(include_str!(
            "../../thala-domain/tests/fixtures/workflow/satisfy_until_done.json"
        ))
        .unwrap();
        thala_store::write::submit_claim(&connection, &submit, &workflow).unwrap();
        let discovered = common::discovery::run_fake_discovery(
            &runtime,
            &serde_json::json!({"paid_call": false}),
            1,
        )
        .unwrap()
        .into_iter()
        .find(|d| d.harness == thala_domain::agent::HarnessKind::Codex)
        .unwrap();
        let quota =
            thala_domain::agent::availability_inputs(&discovered, "codex", "gpt-6-luna", None);
        thala_store::write::persist_discovery_batch(
            &connection,
            &thala_domain::snapshot::SnapshotBody::AgentCapability {
                available: vec![quota.agent_model.clone()],
                discovered: vec![discovered],
            },
            Some(&quota),
            now(),
        )
        .unwrap();
        let instance = thala_store::write::record_runtime_instance(
            &connection,
            RuntimeInstanceSource::Injected,
            "wp14-planner-harvest",
            now(),
        )
        .unwrap()
        .runtime_instance_id;
        let mut core = common::core_loop::spawn_core(&runtime, &config, &instance).unwrap();
        core.wait_for_first_tick().unwrap();
        core.request_stop().unwrap();
        assert!(core.wait().unwrap().success());
        let job = thala_store::facts::load_jobs(&connection, &submit.claim)
            .unwrap()
            .into_iter()
            .find(|job| job.persona == Persona::Planner)
            .expect("Core prepares planning");
        let scenario = runtime
            .write_scenario(&serde_json::json!({"paid_call": false}))
            .unwrap();
        common::launch::add_fake_harness_environment(
            &mut config,
            runtime.fake_harness_env("codex", &scenario).unwrap(),
        );
        let fixture = runtime.root.path().join("wp14");
        fs::create_dir(&fixture).unwrap();
        fs::write(
            fixture.join("main-plan.json"),
            serde_json::to_vec(&plan).unwrap(),
        )
        .unwrap();
        // Use the same adapter as wp14.sh: stream/rollout identity stays outside
        // the Plan payload, whose parser rejects unknown fields.
        let launcher = runtime.fake_harness_dir.join("wp14-codex");
        fs::write(&launcher, format!("#!/usr/bin/python3\nimport sys\nsys.dont_write_bytecode = True\nfrom pathlib import Path\nsys.path.insert(0, {})\nfrom wp14_harness import launch\nraise SystemExit(launch('codex', 'F-C8A1', Path({}), {}, sys.argv[1:]))\n",
            serde_json::to_string(&root.join("docker/tests")).unwrap(),
            serde_json::to_string(&fixture).unwrap(),
            serde_json::to_string(env!("CARGO_BIN_EXE_thala-fake-harness")).unwrap())).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755)).unwrap();
        config.harness_executables.insert(
            thala_domain::agent::HarnessKind::Codex,
            launcher.to_string_lossy().into_owned(),
        );
        let mut wrappers =
            common::core_loop::launch_fake_ready_job(&config, &connection, &instance, &job)
                .unwrap();
        assert_eq!(wrappers.len(), 1);
        assert!(wrappers.remove(0).wait().unwrap().success());
        let directory = Path::new(&config.paths.runtime_root)
            .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
        let runtime_record: RuntimeRecord =
            thala_daemon::envelope_io::read_json(directory.join("runtime.json")).unwrap();
        thala_store::write::record_process_tree_exit(
            &connection,
            &job.r#ref,
            &instance,
            "tree_exited",
        )
        .unwrap();
        assert_eq!(runtime_record.job, job.r#ref);
        Self {
            runtime,
            config,
            connection,
            plan,
            job,
            instance,
        }
    }

    fn decision(&self) -> Decision {
        Decision {
            id: DecisionId::from(format!(
                "core-plan-{}",
                &Digest::of(&(&self.plan.claim, &self.plan.id, self.plan.revision)).to_string()
                    [..16]
            )),
            claim: Some(self.plan.claim.clone()),
            kind: DecisionKind::PlanAdopted {
                plan: self.plan.id.clone(),
                revision: self.plan.revision,
                plan_review: None,
            },
            seq: Seq(0),
        }
    }

    fn core_until(&self, ready: impl Fn(&DerivedViewRecord) -> bool) {
        let mut core =
            common::core_loop::spawn_core(&self.runtime, &self.config, &self.instance).unwrap();
        core.wait_for_first_tick().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if thala_store::facts::load_derived_view(&self.connection, &self.plan.claim)
                .unwrap()
                .is_some_and(|view| ready(&view))
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "planner did not reach expected state:\n{}\n{:#?}\n{:#?}",
                core.stderr_diagnostics(),
                thala_store::facts::load_claim_facts(&self.connection, &self.plan.claim).unwrap(),
                thala_store::facts::load_derived_view(&self.connection, &self.plan.claim).unwrap()
            );
            thread::sleep(Duration::from_millis(10));
        }
        core.request_stop().unwrap();
        assert!(core.wait().unwrap().success());
    }

    fn adopted(&self) -> bool {
        self.connection
            .query_row(
                "SELECT count(*) FROM plans WHERE plan_id=?1 AND adopted_decision_id=?2",
                rusqlite::params![self.plan.id.as_ref(), self.decision().id.as_ref()],
                |r| r.get::<_, u64>(0),
            )
            .unwrap()
            == 1
    }

    fn assert_collected_once(&self) {
        let (collected, acceptance, outcome): (bool, String, String) = self.connection.query_row(
            "SELECT j.terminal_collected, r.acceptance, r.outcome FROM jobs j JOIN job_results r USING(job_id,attempt) WHERE j.job_id=?1 AND j.attempt=?2",
            rusqlite::params![self.job.r#ref.job.as_ref(), self.job.r#ref.attempt], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
        assert!(collected);
        assert_eq!(
            (acceptance.as_str(), outcome.as_str()),
            ("applied", "completed")
        );
        let count: u64 = self
            .connection
            .query_row(
                "SELECT count(*) FROM jobs WHERE claim_id=?1 AND persona='planner'",
                [self.plan.claim.as_ref()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 1, "adoption failure must not launch planning again");
    }

    fn assert_adopted(&self) {
        self.core_until(|view| {
            self.adopted()
                && !serde_json::to_string(&view.rendered)
                    .unwrap()
                    .contains("planning")
        });
        self.assert_collected_once();
        let count: u64 = self
            .connection
            .query_row(
                "SELECT count(*) FROM decisions WHERE decision_id=?1",
                [self.decision().id.as_ref()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }

    fn assert_blocked(&self, detail: &str) {
        self.core_until(|view| {
            let rendered = serde_json::to_string(&view.rendered).unwrap();
            rendered.contains("目前受阻")
                && rendered.contains("planner plan 採納失敗")
                && rendered.contains(detail)
        });
        assert!(!self.adopted());
        self.assert_collected_once();
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

#[test]
fn c8_a_container_planner_projection_precedes_harvest_without_retry() {
    let mut fixture = Planner::new();
    fixture
        .connection
        .execute(
            "DELETE FROM derived_views WHERE claim_id=?1",
            [fixture.plan.claim.as_ref()],
        )
        .unwrap();
    let pause = fixture.runtime.root.path().join("pause-before-harvest");
    fs::write(&pause, b"hold collection after claim projection").unwrap();
    fixture.config.inherited_env.insert(
        "THALA_TEST_CORE_PAUSE_BEFORE_HARVEST".into(),
        pause.to_string_lossy().into_owned(),
    );
    let mut core =
        common::core_loop::spawn_core(&fixture.runtime, &fixture.config, &fixture.instance)
            .unwrap();
    core.wait_for_runtime_identity().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let view = loop {
        if let Some(view) =
            thala_store::facts::load_derived_view(&fixture.connection, &fixture.plan.claim).unwrap()
        {
            break view;
        }
        assert!(
            Instant::now() < deadline,
            "claim projection must progress before harvest: {}",
            core.stderr_diagnostics()
        );
        thread::sleep(Duration::from_millis(10));
    };
    assert!(!fixture.adopted(), "collection remains paused");
    let jobs = thala_store::facts::load_jobs(&fixture.connection, &fixture.plan.claim).unwrap();
    assert_eq!(
        jobs.len(),
        1,
        "an exited planner must be collected before retry"
    );
    assert!(matches!(
        jobs[0].state,
        thala_domain::job::JobState::Launched(_)
    ));
    assert_eq!(view.rendered.actions, vec!["等待執行中的 job"]);
    core.request_stop().unwrap();
    assert!(core.wait().unwrap().success());
    fs::remove_file(pause).unwrap();
    fixture.assert_adopted();
}

#[test]
fn c8_a_container_planner_harvest_adopts_once_before_fault_injection() {
    Planner::new().assert_adopted();
}

#[test]
fn c8_b_container_planner_harvest_reuses_same_decision_idempotently() {
    let fixture = Planner::new();
    thala_store::write::insert_decision(&fixture.connection, &fixture.decision()).unwrap();
    fixture.assert_adopted();
    fixture.assert_adopted();
}

#[test]
fn c8_c_container_planner_harvest_conflicting_decision_blocks() {
    let fixture = Planner::new();
    let mut decision = fixture.decision();
    decision.kind = DecisionKind::PlanAdopted {
        plan: fixture.plan.id.clone(),
        revision: fixture.plan.revision + 1,
        plan_review: None,
    };
    thala_store::write::insert_decision(&fixture.connection, &decision).unwrap();
    fixture.assert_blocked("內容不一致");
    fixture.assert_blocked("內容不一致");
}

#[test]
fn c8_c_container_planner_harvest_wrong_claim_decision_blocks() {
    let fixture = Planner::new();
    let mut decision = fixture.decision();
    decision.claim = None;
    thala_store::write::insert_decision(&fixture.connection, &decision).unwrap();
    fixture.assert_blocked("內容不一致");
    fixture.assert_blocked("內容不一致");
}

#[test]
fn c8_a_container_planner_harvest_interrupted_adoption_blocks_then_resumes() {
    let fixture = Planner::new();
    fixture.connection.execute_batch("CREATE TRIGGER wp14_interrupt_adoption BEFORE UPDATE OF adopted_decision_id ON plans BEGIN SELECT RAISE(FAIL, 'wp14 adoption interrupted'); END;").unwrap();
    fixture.assert_blocked("wp14 adoption interrupted");
    let count: u64 = fixture
        .connection
        .query_row(
            "SELECT count(*) FROM decisions WHERE decision_id=?1",
            [fixture.decision().id.as_ref()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        count, 1,
        "decision is committed before the adoption transaction"
    );
    fixture
        .connection
        .execute_batch("DROP TRIGGER wp14_interrupt_adoption;")
        .unwrap();
    fixture.assert_adopted();
    fixture.assert_adopted();
}

#[test]
fn c8_c_container_planner_already_adopted_plan_content_conflict_stays_blocked() {
    already_adopted_plan_conflict(false);
}

#[test]
fn c8_c_container_planner_already_adopted_plan_cross_claim_conflict_stays_blocked() {
    already_adopted_plan_conflict(true);
}

#[test]
fn c8_c_container_planner_already_adopted_plan_other_decision_stays_blocked() {
    let fixture = Planner::new();
    thala_store::write::insert_plan(&fixture.connection, &fixture.plan).unwrap();
    let mut decision = fixture.decision();
    decision.id = DecisionId::from("another-adoption");
    thala_store::write::insert_decision(&fixture.connection, &decision).unwrap();
    thala_store::write::adopt_plan(
        &fixture.connection,
        &fixture.plan.id,
        fixture.plan.revision,
        &decision.id,
        &|_| true,
    )
    .unwrap();
    fixture.assert_blocked("另一個 decision");
    fixture.assert_blocked("另一個 decision");
}

fn already_adopted_plan_conflict(cross_claim: bool) {
    let fixture = Planner::new();
    let mut old = fixture.plan.clone();
    if cross_claim {
        let input = common::cli::write_submit(&fixture.runtime, "wp14-other", true).unwrap();
        let submit: SubmitRecord = serde_json::from_slice(&fs::read(input).unwrap()).unwrap();
        let workflow =
            thala_store::facts::load_claim_facts(&fixture.connection, &fixture.plan.claim)
                .unwrap()
                .workflow;
        thala_store::write::submit_claim(&fixture.connection, &submit, &workflow).unwrap();
        old.claim = submit.claim;
    } else {
        old.stages.swap(1, 2);
    }
    thala_store::write::insert_plan(&fixture.connection, &old).unwrap();
    let mut decision = fixture.decision();
    decision.claim = Some(old.claim.clone());
    thala_store::write::insert_decision(&fixture.connection, &decision).unwrap();
    thala_store::write::adopt_plan(
        &fixture.connection,
        &old.id,
        old.revision,
        &decision.id,
        &|_| true,
    )
    .unwrap();
    for _ in 0..2 {
        fixture.core_until(|view| {
            let rendered = serde_json::to_string(&view.rendered).unwrap();
            rendered.contains("目前受阻")
                && rendered.contains("planner plan 採納失敗")
                && rendered.contains("內容不一致")
        });
        fixture.assert_collected_once();
    }
}

#[test]
fn planner_launch_skeleton_completes_persisted_output_and_survives_ticks() {
    for field in [
        "skill_list_digest",
        "id",
        "claim",
        "revision",
        "spec_version",
        "workflow",
        "gate_pins",
    ] {
        let fixture = Planner::new();
        let directory = Path::new(&fixture.config.paths.runtime_root).join(format!(
            "job-{}@{}",
            fixture.job.r#ref.job, fixture.job.r#ref.attempt
        ));
        let path = directory.join("terminal.json");
        let mut terminal: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        terminal["payload"].as_object_mut().unwrap().remove(field);
        fs::write(&path, serde_json::to_vec(&terminal).unwrap()).unwrap();
        // 舊版 launch 僅保存 prompt；必須仍能收取。
        fs::remove_file(directory.join("planner-skeleton.json")).unwrap();
        fixture.assert_adopted();
        fixture.assert_adopted();
        let facts =
            thala_store::facts::load_claim_facts(&fixture.connection, &fixture.plan.claim).unwrap();
        let (plan, _) = thala_domain::next_step::plan_review::latest_output(&facts).unwrap();
        assert_eq!(plan, fixture.plan, "{field}");
    }
}

#[test]
fn planner_owned_field_conflicts_are_invalid() {
    for field in [
        "skill_list_digest",
        "id",
        "claim",
        "revision",
        "spec_version",
        "workflow",
        "gate_pins",
    ] {
        let fixture = Planner::new();
        let directory = Path::new(&fixture.config.paths.runtime_root).join(format!(
            "job-{}@{}",
            fixture.job.r#ref.job, fixture.job.r#ref.attempt
        ));
        let path = directory.join("terminal.json");
        let mut terminal: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        terminal["payload"][field] = serde_json::json!("private-sentinel");
        fs::write(&path, serde_json::to_vec(&terminal).unwrap()).unwrap();
        let mut core =
            common::core_loop::spawn_core(&fixture.runtime, &fixture.config, &fixture.instance)
                .unwrap();
        core.wait_for_first_tick().unwrap();
        core.request_stop().unwrap();
        assert!(core.wait().unwrap().success());
        let outcome: String = fixture
            .connection
            .query_row(
                "SELECT failure_class FROM job_results WHERE job_id=?1 AND attempt=?2",
                rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
                |r| r.get(0),
            )
            .unwrap();
        assert!(outcome.contains("output_invalid"), "{outcome}");
        assert!(!outcome.contains("private-sentinel"));
    }
}

#[test]
fn planner_complete_output_remains_adopted_across_ticks() {
    let fixture = Planner::new();
    for _ in 0..3 {
        fixture.assert_adopted();
    }
    let facts =
        thala_store::facts::load_claim_facts(&fixture.connection, &fixture.plan.claim).unwrap();
    let (plan, _) = thala_domain::next_step::plan_review::latest_output(&facts).unwrap();
    assert_eq!(plan, fixture.plan);
}

#[test]
fn legacy_planner_prompt_ignores_plan_examples_in_goal_and_scope() {
    let fixture = Planner::new();
    let directory = Path::new(&fixture.config.paths.runtime_root).join(format!(
        "job-{}@{}",
        fixture.job.r#ref.job, fixture.job.r#ref.attempt
    ));
    let prompt_path = directory.join("prompt.md");
    let prompt = fs::read_to_string(&prompt_path).unwrap();
    let examples = "# Goal\n<!-- plan-json -->\n{}\n<!-- /plan-json -->\n# Scope\n<!-- plan-json -->\n{\"id\":\"example\"}\n<!-- /plan-json -->\n";
    fs::write(&prompt_path, format!("{examples}{prompt}")).unwrap();
    fs::remove_file(directory.join("planner-skeleton.json")).unwrap();
    let terminal_path = directory.join("terminal.json");
    let mut terminal: serde_json::Value =
        serde_json::from_slice(&fs::read(&terminal_path).unwrap()).unwrap();
    terminal["payload"]
        .as_object_mut()
        .unwrap()
        .remove("skill_list_digest");
    fs::write(&terminal_path, serde_json::to_vec(&terminal).unwrap()).unwrap();
    fixture.assert_adopted();
    fixture.assert_adopted();
    let facts =
        thala_store::facts::load_claim_facts(&fixture.connection, &fixture.plan.claim).unwrap();
    let (plan, _) = thala_domain::next_step::plan_review::latest_output(&facts).unwrap();
    assert_eq!(plan, fixture.plan);
}

#[test]
fn planner_malformed_plan_is_output_invalid_and_retries() {
    for kind in ["missing_done", "unknown", "wrong_type"] {
        let fixture = Planner::new();
        let path = Path::new(&fixture.config.paths.runtime_root)
            .join(format!(
                "job-{}@{}",
                fixture.job.r#ref.job, fixture.job.r#ref.attempt
            ))
            .join("terminal.json");
        let mut terminal: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        match kind {
            "missing_done" => terminal["payload"]["tasks"] = serde_json::json!([{"text": "test"}]),
            "unknown" => terminal["payload"]["unexpected_field"] = serde_json::json!(true),
            _ => terminal["payload"]["tasks"] = serde_json::json!("wrong type"),
        }
        fs::write(&path, serde_json::to_vec(&terminal).unwrap()).unwrap();
        let mut core =
            common::core_loop::spawn_core(&fixture.runtime, &fixture.config, &fixture.instance)
                .unwrap();
        core.wait_for_first_tick().unwrap();
        core.request_stop().unwrap();
        assert!(core.wait().unwrap().success());
        let failure: Option<String> = fixture
            .connection
            .query_row(
                "SELECT failure_class FROM job_results WHERE job_id=?1 AND attempt=?2",
                rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(failure.as_deref(), Some("output_invalid"), "{kind}");
        fixture.core_until(|_| {
            thala_store::facts::load_jobs(&fixture.connection, &fixture.plan.claim)
                .unwrap()
                .iter()
                .any(|job| job.persona == Persona::Planner && job.r#ref != fixture.job.r#ref)
        });
    }
}

#[test]
fn planner_invalid_output_exhausts_retry_with_reason() {
    let fixture = Planner::new();
    let corrupt = |job: &Job| {
        let path = Path::new(&fixture.config.paths.runtime_root)
            .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt))
            .join("terminal.json");
        let mut terminal: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        terminal["payload"]["tasks"] = serde_json::json!([{"text": "test"}]);
        fs::write(path, serde_json::to_vec(&terminal).unwrap()).unwrap();
    };
    corrupt(&fixture.job);
    fixture.core_until(|_| {
        thala_store::facts::load_jobs(&fixture.connection, &fixture.plan.claim)
            .unwrap()
            .iter()
            .any(|job| job.persona == Persona::Planner && job.r#ref != fixture.job.r#ref)
    });
    let retry = thala_store::facts::load_jobs(&fixture.connection, &fixture.plan.claim)
        .unwrap()
        .into_iter()
        .find(|job| job.persona == Persona::Planner && job.r#ref != fixture.job.r#ref)
        .unwrap();
    let mut wrappers = common::core_loop::launch_fake_ready_job(
        &fixture.config,
        &fixture.connection,
        &fixture.instance,
        &retry,
    )
    .unwrap();
    assert!(wrappers.remove(0).wait().unwrap().success());
    thala_store::write::record_process_tree_exit(
        &fixture.connection,
        &retry.r#ref,
        &fixture.instance,
        "tree_exited",
    )
    .unwrap();
    corrupt(&retry);
    fixture.core_until(|view| {
        view.rendered
            .actions
            .iter()
            .any(|action| action.contains("重試上限"))
    });
    let view = thala_store::facts::load_derived_view(&fixture.connection, &fixture.plan.claim)
        .unwrap()
        .unwrap();
    let rendered = view.rendered.actions.join(" ");
    assert!(rendered.contains("planner 輸出無效"), "{rendered}");
    assert!(rendered.contains("重試上限"), "{rendered}");
    let jobs = thala_store::facts::load_jobs(&fixture.connection, &fixture.plan.claim).unwrap();
    assert_eq!(
        jobs.iter()
            .filter(|job| job.persona == Persona::Planner)
            .count(),
        2
    );
    for job in [fixture.job, retry] {
        let failure: Option<String> = fixture
            .connection
            .query_row(
                "SELECT failure_class FROM job_results WHERE job_id=?1 AND attempt=?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(failure.as_deref(), Some("output_invalid"));
    }
}

#[test]
fn planner_output_diagnostics_locate_invalid_fields() {
    for (tasks, expected) in [
        (
            serde_json::json!([{ "text": "a", "done": false }, { "text": "b", "done": false }, { "text": "c", "done": false }, { "text": "secret-value" }]),
            "/tasks/3/done",
        ),
        (
            serde_json::json!([{ "text": "a", "done": false }, { "text": 123, "done": false }]),
            "/tasks/1/text",
        ),
        (
            serde_json::json!([{ "text": "secret-value", "done": false, "bad secret-name": "secret-value" }]),
            "/tasks/0",
        ),
    ] {
        let fixture = Planner::new();
        let path = Path::new(&fixture.config.paths.runtime_root)
            .join(format!(
                "job-{}@{}",
                fixture.job.r#ref.job, fixture.job.r#ref.attempt
            ))
            .join("terminal.json");
        let mut terminal: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        terminal["payload"]["tasks"] = tasks;
        fs::write(&path, serde_json::to_vec(&terminal).unwrap()).unwrap();
        let mut core =
            common::core_loop::spawn_core(&fixture.runtime, &fixture.config, &fixture.instance)
                .unwrap();
        core.wait_for_first_tick().unwrap();
        core.request_stop().unwrap();
        assert!(core.wait().unwrap().success());
        let stderr = core.stderr_diagnostics();
        assert!(!stderr.contains("secret-value"));
        assert!(!stderr.contains("bad secret-name"));
        assert!(stderr.contains(expected));
        assert_eq!(
            thala_store::facts::planner_output_diagnostic(&fixture.connection, &fixture.job.r#ref)
                .unwrap()
                .as_deref(),
            Some(expected)
        );
        assert_eq!(
            thala_store::facts::latest_planner_output_diagnostic(
                &fixture.connection,
                &fixture.plan.claim,
                &fixture.job.stage
            )
            .unwrap()
            .as_deref(),
            Some(expected)
        );
        let result = thala_store::facts::load_job_results(&fixture.connection, &fixture.plan.claim)
            .unwrap()
            .into_iter()
            .find(|r| r.binding.job == fixture.job.r#ref)
            .unwrap();
        let record = thala_store::write::HarvestRecord {
            job: fixture.job.r#ref.clone(),
            result,
            isolation: thala_domain::job::JobIsolation::SameUidOptIn,
            candidate: None,
            evidence: None,
            settle: None,
            release: None,
            quota: None,
            quality: None,
        };
        assert_eq!(
            thala_store::write::harvest_job_result_with_diagnostic(
                &fixture.connection,
                &record,
                None,
                None,
                (None, Some("/different")),
                0,
                || {},
            )
            .unwrap(),
            thala_store::write::HarvestOutcome::AlreadyCollected
        );
        assert_eq!(
            thala_store::facts::planner_output_diagnostic(&fixture.connection, &fixture.job.r#ref)
                .unwrap()
                .as_deref(),
            Some(expected)
        );
    }
}

#[test]
fn planner_diagnostic_write_failure_rolls_back_result() {
    let fixture = Planner::new();
    let path = Path::new(&fixture.config.paths.runtime_root)
        .join(format!(
            "job-{}@{}",
            fixture.job.r#ref.job, fixture.job.r#ref.attempt
        ))
        .join("terminal.json");
    let mut terminal: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    terminal["payload"]["tasks"] = serde_json::json!([{ "text": "task" }]);
    fs::write(path, serde_json::to_vec(&terminal).unwrap()).unwrap();
    fixture.connection.execute_batch("CREATE TRIGGER reject_planner_diagnostic BEFORE INSERT ON planner_output_diagnostics BEGIN SELECT RAISE(ABORT, 'injected'); END;").unwrap();
    let mut core =
        common::core_loop::spawn_core(&fixture.runtime, &fixture.config, &fixture.instance)
            .unwrap();
    core.wait_for_first_tick().unwrap();
    core.request_stop().unwrap();
    assert!(core.wait().unwrap().success());
    let counts: (i64, i64) = fixture.connection.query_row(
        "SELECT (SELECT count(*) FROM job_results WHERE job_id=?1 AND attempt=?2), (SELECT count(*) FROM planner_output_diagnostics WHERE job_id=?1 AND attempt=?2)",
        rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt], |row| Ok((row.get(0)?, row.get(1)?)),
    ).unwrap();
    assert_eq!(counts, (0, 0));
}

#[test]
fn planner_unsafe_field_names_are_never_reported() {
    for name in [
        "marker\"name".to_owned(),
        "marker\nname".to_owned(),
        "marker`name".to_owned(),
        format!("marker{}", "x".repeat(300)),
    ] {
        let fixture = Planner::new();
        let path = Path::new(&fixture.config.paths.runtime_root)
            .join(format!(
                "job-{}@{}",
                fixture.job.r#ref.job, fixture.job.r#ref.attempt
            ))
            .join("terminal.json");
        let mut terminal: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let mut task = serde_json::json!({"text":"payload-secret", "done":false});
        task.as_object_mut()
            .unwrap()
            .insert(name.clone(), serde_json::json!("payload-secret"));
        terminal["payload"]["tasks"] = serde_json::json!([task]);
        fs::write(path, serde_json::to_vec(&terminal).unwrap()).unwrap();
        let mut core =
            common::core_loop::spawn_core(&fixture.runtime, &fixture.config, &fixture.instance)
                .unwrap();
        core.wait_for_first_tick().unwrap();
        core.request_stop().unwrap();
        assert!(core.wait().unwrap().success());
        let stderr = core.stderr_diagnostics();
        assert!(stderr.contains("/tasks/0"));
        assert!(!stderr.contains("marker"));
        assert!(!stderr.contains("payload-secret"));
        assert_eq!(
            thala_store::facts::planner_output_diagnostic(&fixture.connection, &fixture.job.r#ref)
                .unwrap()
                .as_deref(),
            Some("/tasks/0")
        );
    }
}
