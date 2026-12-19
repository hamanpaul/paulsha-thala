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
}
fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

#[test]
fn retry_prompt_reports_invalid_planner_path() {
    let fixture = Planner::new();
    let directory = Path::new(&fixture.config.paths.runtime_root).join(format!(
        "job-{}@{}",
        fixture.job.r#ref.job, fixture.job.r#ref.attempt
    ));
    let path = directory.join("terminal.json");
    let mut terminal: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    terminal["payload"]["tasks"] = serde_json::json!([{"text": "test"}]);
    fs::write(path, serde_json::to_vec(&terminal).unwrap()).unwrap();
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
    let prompt = fs::read_to_string(
        Path::new(&fixture.config.paths.runtime_root)
            .join(format!("job-{}@{}", retry.r#ref.job, retry.r#ref.attempt))
            .join("prompt.md"),
    )
    .unwrap();
    assert!(prompt.contains("# PlannerOutputInvalid"), "{prompt}");
    assert!(prompt.contains("/tasks/0/done"), "{prompt}");
}

#[test]
fn doctor_redacts_unlocatable_planner_output_and_closed_claim() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use thala_domain::projection::{MonitorQuery, MonitorReply};
    let fixture = Planner::new();
    let directory = Path::new(&fixture.config.paths.runtime_root).join(format!(
        "job-{}@{}",
        fixture.job.r#ref.job, fixture.job.r#ref.attempt
    ));
    let path = directory.join("terminal.json");
    let mut terminal: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    terminal["payload"]["private marker!"] = serde_json::json!("sensitive-marker-value");
    fs::write(path, serde_json::to_vec(&terminal).unwrap()).unwrap();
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
    let prompt = fs::read_to_string(
        Path::new(&fixture.config.paths.runtime_root)
            .join(format!("job-{}@{}", retry.r#ref.job, retry.r#ref.attempt))
            .join("prompt.md"),
    )
    .unwrap();
    assert!(prompt.contains("# PlannerOutputInvalid"));
    assert!(prompt.contains("無法定位"));
    assert!(!prompt.contains("private marker!"));
    assert!(!prompt.contains("sensitive-marker-value"));
    let paths = fixture.runtime.paths.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_server = Arc::clone(&stop);
    let server_paths = paths.clone();
    let server = thread::spawn(move || {
        thala_daemon::monitor::server::serve(
            &server_paths.monitor_endpoint,
            &server_paths.state_db,
            &server_paths.state_dir,
            &server_paths.runtime_root,
            None,
            stop_server,
        )
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    while !Path::new(&paths.monitor_endpoint).exists() {
        assert!(Instant::now() < deadline && !server.is_finished());
        thread::sleep(Duration::from_millis(10));
    }
    let reply = common::monitor::request(&paths.monitor_endpoint, MonitorQuery::Doctor);
    let MonitorReply::Doctor(view) = reply else {
        panic!("doctor 查詢失敗")
    };
    let diagnostic = view
        .entries
        .iter()
        .find(|entry| {
            entry.job.as_ref() == Some(&fixture.job.r#ref)
                && entry.detail.contains("planner 輸出無效")
        })
        .unwrap();
    assert!(diagnostic.detail.contains("無法定位"));
    let rendered = serde_json::to_string(&view).unwrap();
    assert!(!rendered.contains("private marker!"));
    assert!(!rendered.contains("sensitive-marker-value"));
    fixture.connection.execute("UPDATE claims SET closure_kind='reject', closure_json='{\"reason\":\"test\",\"decided_by\":\"test\"}', closure_seq=999999 WHERE claim_id=?1", [fixture.plan.claim.as_ref()]).unwrap();
    let MonitorReply::Doctor(view) =
        common::monitor::request(&paths.monitor_endpoint, MonitorQuery::Doctor)
    else {
        panic!("doctor 查詢失敗")
    };
    assert!(!view
        .entries
        .iter()
        .any(|entry| entry.job.as_ref() == Some(&fixture.job.r#ref)
            && entry.detail.contains("planner 輸出無效")));
    stop.store(true, Ordering::SeqCst);
    server.join().unwrap().unwrap();
}

#[test]
fn retry_prompt_uses_only_latest_collected_attempt_in_its_stage() {
    for scenario in ["completed", "failed_without_diagnostic", "other_stage"] {
        let fixture = Planner::new();
        let terminal_path = Path::new(&fixture.config.paths.runtime_root)
            .join(format!(
                "job-{}@{}",
                fixture.job.r#ref.job, fixture.job.r#ref.attempt
            ))
            .join("terminal.json");
        let mut terminal: serde_json::Value =
            serde_json::from_slice(&fs::read(&terminal_path).unwrap()).unwrap();
        terminal["payload"]["tasks"] = serde_json::json!([{"text": "test"}]);
        fs::write(terminal_path, serde_json::to_vec(&terminal).unwrap()).unwrap();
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
        let db = &fixture.connection;
        let original = fixture.job.r#ref.job.as_ref();
        let stage = if scenario == "other_stage" {
            "synthetic-other-stage"
        } else {
            fixture.job.stage.as_ref()
        };
        db.execute("INSERT INTO jobs(job_id,attempt,claim_id,stage_id,persona,agent_harness,agent_model,shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,reservation_id,generation,state,is_current,terminal_collected,created_seq) SELECT 'synthetic-newer',1,claim_id,?1,persona,agent_harness,agent_model,shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,reservation_id,generation,'terminal',0,1,created_seq+100000 FROM jobs WHERE job_id=?2 AND attempt=?3", rusqlite::params![stage, original, fixture.job.r#ref.attempt]).unwrap();
        let (outcome, failure) = if scenario == "completed" {
            ("completed", None)
        } else {
            ("failed", Some("output_invalid"))
        };
        db.execute("INSERT INTO job_results(job_id,attempt,result_seq,binding_json,outcome,payload_json,failure_class,used_skills_json,acceptance) SELECT 'synthetic-newer',1,result_seq+100000,json_set(binding_json,'$.job.job','synthetic-newer','$.job.attempt',1),?1,CASE WHEN ?1='completed' THEN '{}' ELSE NULL END,?2,used_skills_json,acceptance FROM job_results WHERE job_id=?3 AND attempt=?4", rusqlite::params![outcome, failure, original, fixture.job.r#ref.attempt]).unwrap();
        if scenario == "other_stage" {
            db.execute(
                "DELETE FROM planner_output_diagnostics WHERE job_id=?1 AND attempt=?2",
                rusqlite::params![original, fixture.job.r#ref.attempt],
            )
            .unwrap();
            db.execute("INSERT INTO planner_output_diagnostics(job_id,attempt,path,recorded_seq) VALUES('synthetic-newer',1,'/other_stage',100000)", []).unwrap();
        }
        let mut wrappers = common::core_loop::launch_fake_ready_job(
            &fixture.config,
            db,
            &fixture.instance,
            &retry,
        )
        .unwrap();
        assert!(wrappers.remove(0).wait().unwrap().success());
        let prompt = fs::read_to_string(
            Path::new(&fixture.config.paths.runtime_root)
                .join(format!("job-{}@{}", retry.r#ref.job, retry.r#ref.attempt))
                .join("prompt.md"),
        )
        .unwrap();
        assert!(
            !prompt.contains("# PlannerOutputInvalid"),
            "{scenario}: {prompt}"
        );
        assert!(!prompt.contains("/other_stage"), "{scenario}: {prompt}");
    }
}
