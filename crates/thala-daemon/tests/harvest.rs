#![cfg(feature = "test-support")]

mod common;

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use thala_domain::job::{InspectOutcome, RuntimeInstanceSource, RuntimeRecord};
use thala_store::facts::load_review_quality;

fn pin_baseline(
    fixture: &common::harvest::CoreHarvestFixture,
    baseline: &[thala_domain::job::TrackedFileBaseline],
) -> std::path::PathBuf {
    use thala_daemon::envelope_io::{read_json, write_json_atomic};
    let dir = Path::new(&fixture.config.paths.runtime_root).join(format!(
        "job-{}@{}",
        fixture.job.r#ref.job, fixture.job.r#ref.attempt
    ));
    let path = dir.join("launch.json");
    let mut launch: thala_domain::job::LaunchRecord = read_json(&path).unwrap();
    launch.checkout_baseline_digest = Some(thala_domain::digest::Digest::of_slice(baseline));
    write_json_atomic(path, &launch).unwrap();
    dir.join("baseline.json")
}

#[test]
fn m7_baseline_rejected_by_core_never_charges_review_or_gate_even_without_terminal() {
    use thala_domain::job::{FailureClass, JobOutcome};
    use thala_domain::next_step::{derive_next_step, Derivation, NextAction};
    for gate in [false, true] {
        let fixture = if gate {
            common::harvest::CoreHarvestFixture::measured_gate(
                "m7-unreadable-gate",
                thala_domain::agent::GateRunnerKind::WorktreeExec,
            )
        } else {
            common::harvest::CoreHarvestFixture::reviewer_for_core_confirm4("m7-tampered-review")
        };
        let path = pin_baseline(&fixture, &[]);
        if gate {
            // gate runner 在讀檔時失敗，尚未寫出 terminal。
            fixture.remove_terminal();
        } else {
            // 即使 wrapper 報告成功，Core 仍須獨立檢查 digest。
            fs::write(
                path,
                serde_json::to_vec(&[thala_domain::job::TrackedFileBaseline {
                    path: "unexpected".into(),
                    mode: 0o100644,
                    digest: thala_domain::digest::Digest::of("other"),
                }])
                .unwrap(),
            )
            .unwrap();
        }
        common::wp10_harvest::confirm_synthetic_exit(&fixture);
        fixture.collect_with_real_core();
        let result = fixture.result();
        let stored = thala_store::facts::load_job_result_acceptances(
            &fixture.connection,
            &fixture.job.claim,
        )
        .unwrap();
        assert!(
            stored
                .iter()
                .any(|(job, _, applied, mismatch)| job == &fixture.job.r#ref
                    && !*applied
                    && mismatch.as_deref() == Some(r#"["build_id"]"#)),
            "{stored:?}"
        );
        assert_eq!(
            result.outcome,
            JobOutcome::Failed(FailureClass::ExecutorConfig)
        );
        assert!(fixture.evidence().is_none());
        let facts =
            thala_store::facts::load_claim_facts(&fixture.connection, &fixture.job.claim).unwrap();
        let Derivation::Continue(step) = derive_next_step(
            &facts,
            &thala_git::cli::GitCli::open(&fixture.runtime.repo_dir).unwrap(),
            &thala_domain::ports::DeterministicFallback,
        ) else {
            panic!("量測失敗不能讓 claim 結案");
        };
        assert!(!step
            .trace
            .reconciled
            .retry_counts
            .contains_key(&fixture.job.stage));
        // reviewer 的驗收標準未滿足。停止 Core 時可能已預留，也可能等下一輪派工。
        if !gate {
            assert!(
                facts.jobs.iter().any(|job| job.stage == fixture.job.stage && job.r#ref.attempt == 2)
                    || step.actions().iter().any(|action| matches!(
                        action, NextAction::ReadyJob(ready) if ready.stage == fixture.job.stage && ready.attempt == 2
                    )),
                "{:?}", step.actions()
            );
        }
    }
}

#[test]
fn m7_baseline_checked_but_wrapper_could_not_measure_the_tree() {
    use thala_domain::job::{FailureClass, JobOutcome};
    let fixture = common::harvest::CoreHarvestFixture::reviewer("m7-tree-unmeasured");
    fs::write(pin_baseline(&fixture, &[]), b"[]").unwrap();
    fixture.update_terminal(|terminal| {
        let location = terminal.build_location.as_mut().unwrap();
        location.measured_with_isolated_git = false;
        location.head_tree = None;
    });
    common::wp10_harvest::confirm_synthetic_exit(&fixture);
    fixture.collect_with_real_core();
    let result = fixture.result();
    assert_eq!(result.binding.actual_build, None);
    assert_eq!(
        result.outcome,
        JobOutcome::Failed(FailureClass::ExecutorConfig)
    );
    assert!(fixture.evidence().is_none());
}

#[test]
fn m7_large_baseline_reviewer_evidence_is_applied() {
    use thala_daemon::envelope_io::{read_json, write_json_atomic, MAX_ENVELOPE_BYTES};
    use thala_domain::job::TrackedFileBaseline;
    let fixture = common::harvest::CoreHarvestFixture::reviewer("m7-large-review");
    let digest = thala_domain::digest::Digest::of("tracked");
    let baseline: Vec<_> = (0..131_239)
        .map(|i| TrackedFileBaseline {
            path: format!("src/module/{i:06}.rs"),
            mode: 0o100644,
            digest,
        })
        .collect();
    let path = pin_baseline(&fixture, &baseline);
    write_json_atomic(&path, &baseline).unwrap();
    assert!(fs::metadata(&path).unwrap().len() > MAX_ENVELOPE_BYTES as u64);
    assert_eq!(
        read_json::<Vec<TrackedFileBaseline>>(&path)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::InvalidData
    );
    common::wp10_harvest::confirm_synthetic_exit(&fixture);
    fixture.collect_with_real_core();
    let result = fixture.result();
    assert_eq!(
        result.binding.actual_build,
        fixture.job.input.expected_build
    );
    assert!(fixture.evidence().unwrap().accepted);
    assert!(thala_store::facts::load_job_result_acceptances(
        &fixture.connection,
        &fixture.job.claim
    )
    .unwrap()
    .iter()
    .any(|(job, _, applied, _)| job == &fixture.job.r#ref && *applied));
}

fn harvest_after_terminal_damage(damage: &str) -> (Option<String>, Option<String>) {
    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let runtime_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-harvest-terminal-test",
        1_800_000_000,
    )
    .expect("record runtime instance");
    let mut wrappers = common::core_loop::launch_fake_ready_job(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        &job,
    )
    .expect("launch fake harness job");
    assert_eq!(wrappers.len(), 1);
    assert!(wrappers.remove(0).wait().unwrap().success());

    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let runtime_record: RuntimeRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("runtime.json")).unwrap();
    let terminal_path = runtime_dir.join("terminal.json");
    match damage {
        "half_write" => {
            fs::remove_file(&terminal_path).unwrap();
            fs::write(
                runtime_dir.join("terminal.json.tmp"),
                b"{\"format_version\":1",
            )
            .unwrap();
        }
        "corrupt" => fs::write(&terminal_path, b"not-json").unwrap(),
        _ => panic!("unknown terminal damage fixture"),
    }
    assert!(thala_daemon::rediscover::record_confirmed_exit(
        &connection,
        &job.r#ref,
        &runtime_record,
        InspectOutcome::Exited,
        "tree_exited",
    )
    .unwrap());

    let mut core =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn real Core");
    core.wait_for_runtime_identity()
        .expect("Core publishes runtime identity");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let collected: bool = connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .unwrap();
        if collected {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not collect damaged terminal"
        );
        thread::sleep(Duration::from_millis(10));
    }
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());

    connection
        .query_row(
            "SELECT failure_class, acceptance FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read Core result")
}

#[test]
fn s11_5_terminal_json_half_write_is_never_read() {
    let (failure, acceptance) = harvest_after_terminal_damage("half_write");
    assert_eq!(failure.as_deref(), Some("process_crash"));
    assert_eq!(acceptance.as_deref(), Some("applied"));
}

#[test]
fn s11_5_corrupt_terminal_json_is_output_invalid() {
    let (failure, acceptance) = harvest_after_terminal_damage("corrupt");
    assert_eq!(failure.as_deref(), Some("output_invalid"));
    assert_eq!(acceptance.as_deref(), Some("applied"));
}

#[test]
fn m3_wp12b_r7_invalid_unregistered_worktree_observation_is_branch_mutation() {
    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let runtime_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp12b-r7-invalid-worktree-observation",
        1_800_000_000,
    )
    .expect("record runtime instance");
    let mut wrappers = common::core_loop::launch_fake_ready_job(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        &job,
    )
    .expect("launch fake harness job");
    assert_eq!(wrappers.len(), 1);
    assert!(wrappers.remove(0).wait().unwrap().success());

    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    fs::write(runtime_dir.join("unregistered-worktrees.json"), b"not-json")
        .expect("inject an unreadable observation payload");
    let mut core =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn real Core");
    core.wait_for_runtime_identity()
        .expect("Core publishes runtime identity");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let collected: bool = connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .expect("read collection status");
        if collected {
            break;
        }
        assert!(Instant::now() < deadline, "Core did not collect the job");
        thread::sleep(Duration::from_millis(10));
    }
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());

    let result = thala_store::facts::load_claim_facts(&connection, &job.claim)
        .unwrap()
        .pending_results
        .into_iter()
        .find(|result| result.binding.job == job.r#ref)
        .expect("Core persists one result");
    assert_eq!(
        result.outcome,
        thala_domain::job::JobOutcome::Failed(thala_domain::job::FailureClass::BranchMutation)
    );
}

#[test]
fn s11_4_llm_payload_without_hashes_is_applied() {
    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let runtime_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-no-payload-hashes",
        1_800_000_000,
    )
    .expect("record runtime instance");
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture scenario exists");
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    scenario["model"] = serde_json::json!(job.agent_model.model);
    scenario["payload"] = serde_json::json!({"findings": []});
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();

    let mut wrappers = common::core_loop::launch_fake_ready_job(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        &job,
    )
    .expect("launch fake harness job");
    assert_eq!(wrappers.len(), 1);
    assert!(wrappers.remove(0).wait().unwrap().success());
    let mut core =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn real Core");
    core.wait_for_runtime_identity()
        .expect("Core publishes runtime identity");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let collected: bool = connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .unwrap();
        if collected {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not collect planner payload"
        );
        thread::sleep(Duration::from_millis(10));
    }
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());

    let (acceptance, binding_json, payload_json): (String, String, String) = connection
        .query_row(
            "SELECT acceptance, binding_json, payload_json FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("read result assembled from terminal and launch facts");
    assert_eq!(acceptance, "applied");
    let binding: serde_json::Value = serde_json::from_str(&binding_json).unwrap();
    assert_eq!(binding["job"]["job"], job.r#ref.job.as_ref());
    assert_eq!(binding["job"]["attempt"], job.r#ref.attempt);
    let payload: serde_json::Value = serde_json::from_str(&payload_json).unwrap();
    assert_eq!(payload["findings"], serde_json::json!([]));
    assert!(payload.get("binding").is_none());
    assert!(payload.get("input_manifest_digest").is_none());
}

#[cfg(target_os = "linux")]
#[test]
fn s11_3_harvest_waits_for_live_wrapper_after_terminal_is_published() {
    use std::collections::BTreeSet;
    use thala_domain::job::{LaunchRecord, TerminalRecord};

    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let runtime_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-harvest-live-terminal",
        1_800_000_000,
    )
    .expect("record isolated runtime instance");
    let release_path = runtime.root.path().join("release-live-terminal-wrapper");
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fake harness scenario exists");
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    scenario["wait_for_release_file"] = serde_json::json!(release_path);
    scenario["wait_timeout_ms"] = serde_json::json!(30_000);
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();

    let mut wrappers = common::core_loop::launch_fake_ready_job(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        &job,
    )
    .expect("launch a fake harness which waits at a release-file barrier");
    assert_eq!(wrappers.len(), 1);
    let exec_count_path = Path::new(
        config
            .inherited_env
            .get("THALA_FAKE_EXEC_COUNT")
            .expect("fake harness execution counter exists"),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while !fs::read_to_string(exec_count_path)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .is_some_and(|count| count >= 1)
    {
        assert!(
            Instant::now() < deadline,
            "fake harness did not reach the release-file barrier"
        );
        thread::sleep(Duration::from_millis(10));
    }

    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let launch: LaunchRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("launch.json")).unwrap();
    let runtime_record: RuntimeRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("runtime.json")).unwrap();
    let terminal = TerminalRecord {
        format_version: 1,
        job: job.r#ref.clone(),
        runtime_instance_id: runtime_instance.runtime_instance_id.clone(),
        nonce: launch.nonce.clone(),
        exit_code: Some(0),
        timed_out: false,
        stragglers_killed: 0,
        rate_limit_retry_after_secs: None,
        quota_windows: Vec::new(),
        observed_agent_model: Some(job.agent_model.clone()),
        payload: Some(serde_json::json!({"findings": []})),
        failure_markers: BTreeSet::new(),
        used_skills: launch.materialized_skills.clone(),
        skill_usage_reported: true,
        skills_after: launch.materialized_skills.clone(),
        build_location: None,
        workspace_check: None,
    };
    thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("terminal.json"), &terminal)
        .expect("publish a valid terminal record while the wrapper is still alive");
    assert!(wrappers[0].try_wait().unwrap().is_none());
    assert_eq!(runtime_record.job, job.r#ref);
    let process_tree =
        thala_daemon::platform::unix::process_tree_port(config.inherited_env.clone());
    assert_eq!(
        thala_daemon::rediscover::inspect_runtime(&process_tree, &runtime_record),
        InspectOutcome::Alive,
        "the fixture must prove the wrapper tree is alive before Core starts"
    );

    let tick_path = Path::new(&config.paths.state_dir).join("core-tick.json");
    assert!(
        !tick_path.exists(),
        "fresh fixture has no completed Core tick"
    );
    let mut core =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn real Core while wrapper remains alive");
    core.wait_for_runtime_identity()
        .expect("Core publishes runtime identity");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !tick_path.is_file() {
        assert!(
            Instant::now() < deadline,
            "Core did not complete its first tick"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let (collected, result_count, settle_count): (bool, i64, i64) = connection
        .query_row(
            "SELECT j.terminal_collected,
                    (SELECT count(*) FROM job_results r WHERE r.job_id = j.job_id AND r.attempt = j.attempt),
                    (SELECT count(*) FROM budget_ledger l WHERE l.job_id = j.job_id AND l.attempt = j.attempt AND l.kind = 'settle')
             FROM jobs j WHERE j.job_id = ?1 AND j.attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert!(!collected, "terminal alone must not mark the job collected");
    assert_eq!(result_count, 0, "live wrapper result remains unapplied");
    assert_eq!(settle_count, 0, "live wrapper is not charged or settled");
    assert!(wrappers[0].try_wait().unwrap().is_none());

    fs::write(&release_path, b"continue").expect("release fake harness after assertions");
    assert!(wrappers.remove(0).wait().unwrap().success());
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let collected: bool = connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .unwrap();
        if collected {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not collect after wrapper exit"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let (result_count, settle_count): (i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM job_results WHERE job_id = ?1 AND attempt = ?2),
                    (SELECT count(*) FROM budget_ledger WHERE job_id = ?1 AND attempt = ?2 AND kind = 'settle')",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(result_count, 1, "the wrapper result is collected once");
    assert_eq!(settle_count, 1, "the reservation is settled once");
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());
}

#[test]
fn c4_379_harvest_payload_verdict_is_ignored() {
    let fixture = common::harvest::CoreHarvestFixture::gate("c4-379-gate-fail");
    fixture.update_terminal(|terminal| {
        terminal.exit_code = Some(1);
        terminal.payload = Some(serde_json::json!({"verdict": "pass"}));
    });

    common::wp10_harvest::confirm_synthetic_exit(&fixture);

    fixture.collect_with_real_core();

    let result = fixture.result();
    assert!(matches!(
        result.outcome,
        thala_domain::job::JobOutcome::Completed { .. }
    ));
    assert_eq!(result.terminal_exit, Some(1));
    let evidence = fixture.evidence().expect("gate evidence is persisted");
    assert!(matches!(
        evidence.verdict,
        thala_domain::evidence::EvidenceVerdict::Fail { ref findings } if findings.is_empty()
    ));
    assert!(evidence.accepted);
}

#[test]
fn c4_379_harvest_exit_zero_with_fail_payload_is_pass() {
    let fixture = common::harvest::CoreHarvestFixture::gate("c4-379-gate-pass");
    fixture.update_terminal(|terminal| {
        terminal.exit_code = Some(0);
        terminal.payload = Some(serde_json::json!({
            "verdict": "fail",
            "findings": [{"id": "payload-must-be-ignored"}]
        }));
    });

    common::wp10_harvest::confirm_synthetic_exit(&fixture);

    fixture.collect_with_real_core();

    let evidence = fixture.evidence().expect("gate evidence is persisted");
    assert_eq!(
        evidence.verdict,
        thala_domain::evidence::EvidenceVerdict::Pass
    );
    assert!(evidence.accepted);
}

#[test]
fn s8_2_gate_job_runs_command_without_harness() {
    let fixture = common::harvest::CoreHarvestFixture::gate("wp10-gate-command-no-harness");
    let runtime_dir = Path::new(&fixture.config.paths.runtime_root).join(format!(
        "job-{}@{}",
        fixture.job.r#ref.job, fixture.job.r#ref.attempt
    ));
    let launch_path = runtime_dir.join("launch.json");
    let launch: thala_domain::job::LaunchRecord =
        thala_daemon::envelope_io::read_json(&launch_path).expect("read gate launch");
    assert!(matches!(
        launch.kind,
        thala_domain::job::LaunchKind::Gate { runner: None, .. }
    ));
    fixture.remove_terminal();

    let terminal = common::run_wrapper(&launch_path, &fixture.config)
        .expect("run gate command through wrapper without a harness");
    assert_eq!(terminal.exit_code, Some(0));
    assert!(terminal.observed_agent_model.is_none());
    assert!(terminal.payload.is_none());
    let stdout = fs::read_to_string(runtime_dir.join("stdout.log")).expect("read gate output");
    assert!(stdout.contains("gate"), "gate command output: {stdout:?}");

    common::wp10_harvest::confirm_synthetic_exit(&fixture);

    fixture.collect_with_real_core();
    let result = fixture.result();
    assert_eq!(result.terminal_exit, Some(0));
}

#[test]
fn s8_2_gate_worktree_exec_result_is_harvested_by_core_without_harness() {
    let fixture = common::harvest::CoreHarvestFixture::measured_gate(
        "wp10-g3-worktree-exec-core",
        thala_domain::agent::GateRunnerKind::WorktreeExec,
    );
    fixture.update_terminal(|terminal| terminal.exit_code = Some(17));

    common::wp10_harvest::confirm_synthetic_exit(&fixture);

    fixture.collect_with_real_core();

    let result = fixture.result();
    assert_eq!(result.terminal_exit, Some(17));
    assert_eq!(
        result.binding.resolved_agent_model,
        thala_domain::authorization::AgentModel::local_gate()
    );
    let evidence = fixture.evidence().expect("gate evidence is persisted");
    assert!(matches!(
        evidence.verdict,
        thala_domain::evidence::EvidenceVerdict::Fail { .. }
    ));
    assert_eq!(
        evidence.provenance.agent_model,
        thala_domain::authorization::AgentModel::local_gate()
    );
    assert_eq!(
        common::discovery::paid_call_count(&fixture.runtime).expect("read fake harness counter"),
        0
    );
}

#[cfg(target_os = "linux")]
#[test]
fn s12_6_gate_exit_fidelity_bash_sequence_and_pipeline() {
    for (suffix, command) in [
        ("sequence", "false; echo done"),
        ("pipeline", "false | cat"),
        ("explicit-exit", "exit 3"),
    ] {
        let fixture = common::harvest::CoreHarvestFixture::gate(&format!("x1-{suffix}"));
        let runtime_dir = Path::new(&fixture.config.paths.runtime_root).join(format!(
            "job-{}@{}",
            fixture.job.r#ref.job, fixture.job.r#ref.attempt
        ));
        let launch_path = runtime_dir.join("launch.json");
        let mut launch: thala_domain::job::LaunchRecord =
            thala_daemon::envelope_io::read_json(&launch_path).expect("read gate launch");
        let thala_domain::job::LaunchKind::Gate {
            command: launch_command,
            runner: None,
            ..
        } = &mut launch.kind
        else {
            panic!("fixture must be a shell-run gate without a runner");
        };
        *launch_command = command.to_owned();
        thala_daemon::envelope_io::write_json_atomic(&launch_path, &launch)
            .expect("update isolated gate command");
        fixture.remove_terminal();

        let terminal = common::run_wrapper(&launch_path, &fixture.config)
            .expect("execute Bash gate command through wrapper");
        assert_ne!(terminal.exit_code, Some(0), "command: {command}");
        common::wp10_harvest::confirm_synthetic_exit(&fixture);
        fixture.collect_with_real_core();

        let result = fixture.result();
        assert!(matches!(
            result.outcome,
            thala_domain::job::JobOutcome::Completed { .. }
        ));
        assert_ne!(result.terminal_exit, Some(0), "command: {command}");
        let evidence = fixture.evidence().expect("Core persists gate evidence");
        assert!(matches!(
            evidence.verdict,
            thala_domain::evidence::EvidenceVerdict::Fail { .. }
        ));
    }
}

#[cfg(windows)]
#[test]
fn windows_s12_6_gate_exit_fidelity_pwsh_native_core_half() {
    let fixture = common::harvest::CoreHarvestFixture::gate("x2-pwsh-native-exit");
    let runtime_dir = Path::new(&fixture.config.paths.runtime_root).join(format!(
        "job-{}@{}",
        fixture.job.r#ref.job, fixture.job.r#ref.attempt
    ));
    let launch_path = runtime_dir.join("launch.json");
    let mut launch: thala_domain::job::LaunchRecord =
        thala_daemon::envelope_io::read_json(&launch_path).expect("read gate launch");
    let thala_domain::job::LaunchKind::Gate {
        command,
        runner: None,
        ..
    } = &mut launch.kind
    else {
        panic!("fixture must be a shell-run gate without a runner");
    };
    *command = "cmd /c exit 17; cmd /c exit 0; exit $LASTEXITCODE".to_owned();
    thala_daemon::envelope_io::write_json_atomic(&launch_path, &launch)
        .expect("update isolated PowerShell gate command");
    fixture.remove_terminal();

    let terminal = common::run_wrapper(&launch_path, &fixture.config)
        .expect("execute PowerShell native-command gate through wrapper");
    assert_ne!(terminal.exit_code, Some(0));
    common::wp10_harvest::confirm_synthetic_exit(&fixture);
    fixture.collect_with_real_core();

    assert!(matches!(
        fixture.result().outcome,
        thala_domain::job::JobOutcome::Completed { .. }
    ));
    assert_ne!(fixture.result().terminal_exit, Some(0));
    assert!(matches!(
        fixture
            .evidence()
            .expect("Core persists gate evidence")
            .verdict,
        thala_domain::evidence::EvidenceVerdict::Fail { .. }
    ));
}

#[test]
fn c4_379_review_verdict_from_findings_not_payload_field() {
    let fixture = common::harvest::CoreHarvestFixture::reviewer("c4-379-review-findings");
    fixture.update_terminal(|terminal| {
        terminal.payload = Some(serde_json::json!({
            "verdict": "pass",
            "findings": [{"id": "review-finding", "disposition": "repair"}]
        }));
    });

    common::wp10_harvest::confirm_synthetic_exit(&fixture);

    fixture.collect_with_real_core();

    let evidence = fixture
        .evidence()
        .unwrap_or_else(|| panic!("review evidence missing for {:?}", fixture.result()));
    assert!(matches!(
        evidence.verdict,
        thala_domain::evidence::EvidenceVerdict::Fail { ref findings }
            if findings.len() == 1 && findings[0].id == "review-finding"
    ));
    assert!(evidence.accepted);
}

#[test]
fn v4_harvest_evidence_subject_and_provenance_from_job() {
    let fixture = common::harvest::CoreHarvestFixture::reviewer("v4-evidence-origin-binding");
    fixture.update_terminal(|terminal| {
        terminal.payload = Some(serde_json::json!({
            "verdict": "pass",
            "findings": [],
            "subject": {"candidate": "candidate-from-payload"},
            "agent_model": {"harness": "codex", "model": "payload-model"},
            "persona": "builder"
        }));
    });

    common::wp10_harvest::confirm_synthetic_exit(&fixture);

    fixture.collect_with_real_core();

    let evidence = fixture.evidence().expect("review evidence is persisted");
    assert_eq!(
        evidence.subject,
        thala_domain::evidence::EvidenceSubject::Candidate(
            fixture
                .job
                .input
                .candidate_input
                .clone()
                .expect("candidate input")
        )
    );
    assert_eq!(evidence.origin, fixture.job.r#ref);
    assert_eq!(evidence.provenance.agent_model, fixture.job.agent_model);
    assert_eq!(evidence.provenance.persona, fixture.job.persona);
}

#[test]
fn v4_stale_terminal_from_previous_attempt_refused() {
    let fixture = common::harvest::CoreHarvestFixture::reviewer("v4-stale-terminal");
    fixture.update_terminal(|terminal| {
        terminal.job.attempt = fixture.job.r#ref.attempt + 1;
        terminal.payload = Some(serde_json::json!({"findings": []}));
    });

    common::wp10_harvest::confirm_synthetic_exit(&fixture);

    fixture.collect_with_real_core();

    let result = fixture.result();
    assert_eq!(
        result.outcome,
        thala_domain::job::JobOutcome::Failed(thala_domain::job::FailureClass::OutputInvalid)
    );
    assert!(fixture.evidence().is_none());
}

#[test]
fn s9_4_skill_mutated_during_job_is_input_mutation() {
    let fixture = common::harvest::CoreHarvestFixture::reviewer("s9-skill-mutation");
    assert!(!fixture.job.input.required_skill_digests.is_empty());
    fixture.update_terminal(|terminal| {
        terminal.skills_after.clear();
    });

    common::wp10_harvest::confirm_synthetic_exit(&fixture);

    fixture.collect_with_real_core();

    let result = fixture.result();
    assert_eq!(
        result.outcome,
        thala_domain::job::JobOutcome::Failed(thala_domain::job::FailureClass::InputMutation)
    );
    assert!(fixture.evidence().is_none());
}

#[test]
fn s9_6_required_skill_omitted_is_contract_violation() {
    let fixture = common::harvest::CoreHarvestFixture::reviewer("s9-required-skill-omitted");
    assert!(!fixture.job.input.required_skill_digests.is_empty());
    fixture.update_terminal(|terminal| {
        terminal.skill_usage_reported = true;
        terminal.used_skills.clear();
    });

    common::wp10_harvest::confirm_synthetic_exit(&fixture);

    fixture.collect_with_real_core();

    let result = fixture.result();
    assert_eq!(
        result.outcome,
        thala_domain::job::JobOutcome::Failed(thala_domain::job::FailureClass::ContractViolation)
    );
    assert!(fixture.evidence().is_none());
}

#[test]
fn s9_6_required_skill_runtime_unreported_is_contract_violation() {
    let fixture = common::harvest::CoreHarvestFixture::reviewer("s9-required-skill-unreported");
    assert!(!fixture.job.input.required_skill_digests.is_empty());
    fixture.update_terminal(|terminal| {
        terminal.skill_usage_reported = false;
        terminal.used_skills.clear();
    });

    common::wp10_harvest::confirm_synthetic_exit(&fixture);

    fixture.collect_with_real_core();

    let result = fixture.result();
    assert_eq!(
        result.outcome,
        thala_domain::job::JobOutcome::Failed(thala_domain::job::FailureClass::ContractViolation)
    );
    assert!(fixture.evidence().is_none());
}

#[test]
fn s9_6_1_every_job_records_list_digest_and_used_skills() {
    let reported = common::harvest::CoreHarvestFixture::reviewer("wp10-s6-reported");
    let runtime_dir = Path::new(&reported.config.paths.runtime_root).join(format!(
        "job-{}@{}",
        reported.job.r#ref.job, reported.job.r#ref.attempt
    ));
    let launch_path = runtime_dir.join("launch.json");
    let mut launch: thala_domain::job::LaunchRecord =
        thala_daemon::envelope_io::read_json(&launch_path).expect("read launch envelope");
    launch.materialized_skills.push((
        "second-materialized-skill".to_owned(),
        thala_domain::digest::Digest::of("second-skill"),
    ));
    thala_daemon::envelope_io::write_json_atomic(&launch_path, &launch)
        .expect("persist two materialized skills");
    reported.update_terminal(|terminal| {
        terminal.used_skills = launch.materialized_skills.clone();
        terminal.skills_after = launch.materialized_skills.clone();
        terminal.skill_usage_reported = true;
    });
    common::wp10_harvest::confirm_synthetic_exit(&reported);
    reported.collect_with_real_core();

    let used_skills_json: String = reported
        .connection
        .query_row(
            "SELECT used_skills_json FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![reported.job.r#ref.job.as_ref(), reported.job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("read two used skills persisted by Core");
    let used_skills: Vec<(String, thala_domain::digest::Digest)> =
        serde_json::from_str(&used_skills_json).expect("decode persisted used skills");
    assert_eq!(used_skills, launch.materialized_skills);
    let persisted_skill_list_digest: String = reported
        .connection
        .query_row(
            "SELECT skill_list_digest FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![reported.job.r#ref.job.as_ref(), reported.job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("read durable job skill-list digest");
    assert_eq!(
        persisted_skill_list_digest,
        reported.job.input.skill_list_digest.to_string()
    );
    assert!(thala_store::facts::load_skill_list_by_digest(
        &reported.connection,
        &reported.job.input.skill_list_digest
    )
    .expect("load pinned skill list")
    .is_some());

    let mut unreported = common::harvest::CoreHarvestFixture::reviewer("wp10-s6-unreported");
    unreported
        .config
        .harness_tables
        .iter_mut()
        .find(|table| table.harness == thala_domain::agent::HarnessKind::Claude)
        .expect("Claude harness table")
        .skill_usage_reporting = false;
    unreported.update_terminal(|terminal| {
        terminal.used_skills.clear();
        terminal.skill_usage_reported = false;
    });
    common::wp10_harvest::confirm_synthetic_exit(&unreported);
    unreported.collect_with_real_core();
    assert_eq!(
        unreported.result().outcome,
        thala_domain::job::JobOutcome::Failed(thala_domain::job::FailureClass::ContractViolation)
    );
    let unreported_skills_json: String = unreported
        .connection
        .query_row(
            "SELECT used_skills_json FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![
                unreported.job.r#ref.job.as_ref(),
                unreported.job.r#ref.attempt
            ],
            |row| row.get(0),
        )
        .expect("read persisted empty used-skills report");
    assert_eq!(unreported_skills_json, "[]");
    let runtime_dir = Path::new(&unreported.config.paths.runtime_root).join(format!(
        "job-{}@{}",
        unreported.job.r#ref.job, unreported.job.r#ref.attempt
    ));
    let terminal: thala_domain::job::TerminalRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("terminal.json"))
            .expect("read terminal proving usage could not be reported");
    assert!(!terminal.skill_usage_reported);
}

#[test]
fn e7_unregistered_worktree_isolated_before_harvest_still_branch_mutation() {
    let fixture = common::harvest::CoreHarvestFixture::reviewer("e7-unregistered-worktree");
    fixture.update_terminal(|terminal| {
        terminal.workspace_check = Some(thala_domain::job::WorkspaceCheckFacts {
            head_branch: None,
            head_commit: None,
            head_descends_from_launch: false,
            registered_branch: None,
            worktrees_after: Default::default(),
            seed_digests_after: Default::default(),
        });
    });
    let runtime_dir = Path::new(&fixture.config.paths.runtime_root).join(format!(
        "job-{}@{}",
        fixture.job.r#ref.job, fixture.job.r#ref.attempt
    ));
    fs::write(
        runtime_dir.join("unregistered-worktrees.json"),
        br#"{"paths":["../x"]}"#,
    )
    .expect("persist worktree observation from daemon reconciliation");

    common::wp10_harvest::confirm_synthetic_exit(&fixture);

    fixture.collect_with_real_core();

    let result = fixture.result();
    assert_eq!(
        result.outcome,
        thala_domain::job::JobOutcome::Failed(thala_domain::job::FailureClass::BranchMutation)
    );
    assert!(fixture.evidence().is_none());
}

#[test]
fn s11_6_same_uid_ship_required_gate_evidence_not_accepted() {
    let ordinary = common::harvest::CoreHarvestFixture::measured_gate(
        "u10-ordinary-gate",
        thala_domain::agent::GateRunnerKind::CargoTest,
    );
    common::wp10_harvest::confirm_synthetic_exit(&ordinary);
    ordinary.collect_with_real_core();
    let ordinary_evidence = ordinary.evidence().expect("ordinary gate evidence");
    assert!(ordinary_evidence.accepted);

    let ship_required = common::harvest::CoreHarvestFixture::ship_required_gate("u10-ship-gate");
    common::wp10_harvest::confirm_synthetic_exit(&ship_required);
    let diagnostics = common::wp10_core::collect_with_real_core_capturing_stderr(&ship_required);
    let result = ship_required.result();
    assert!(matches!(
        result.outcome,
        thala_domain::job::JobOutcome::Completed { .. }
    ));
    assert_eq!(
        result.binding.actual_build,
        ship_required.job.input.expected_build
    );
    let evidence = ship_required
        .evidence()
        .expect("ship-required gate evidence is preserved as history");
    assert!(!evidence.accepted);
    assert!(diagnostics.contains("NonApplicableEvidence"));
    assert!(diagnostics.contains(evidence.id.as_ref()));
    assert!(diagnostics.contains("NotAccepted"));
    let isolation: String = ship_required
        .connection
        .query_row(
            "SELECT isolation FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![
                ship_required.job.r#ref.job.as_ref(),
                ship_required.job.r#ref.attempt
            ],
            |row| row.get(0),
        )
        .expect("same-UID isolation is persisted");
    assert_eq!(isolation, "same_uid_opt_in");
}

// owner 2026-12-23 Q53：受管的同 UID 直接部署採信 ship_required gate 的證據，與容器部署相同。
// 其他同 UID 模式由上面的 s11_6_same_uid_ship_required_gate_evidence_not_accepted 把關。
#[test]
fn managed_same_uid_accepts_ship_required_gate_evidence() {
    for (name, exit_code) in [("q53-ship-gate-pass", 0), ("q53-ship-gate-fail", 1)] {
        let mut fixture = common::harvest::CoreHarvestFixture::ship_required_gate(name);
        fixture.config.managed_release = true;
        fixture.update_terminal(|terminal| terminal.exit_code = Some(exit_code));
        common::wp10_harvest::confirm_synthetic_exit(&fixture);
        let diagnostics = common::wp10_core::collect_with_real_core_capturing_stderr(&fixture);
        let evidence = fixture.evidence().expect("ship-required gate evidence");
        assert_eq!(
            matches!(
                evidence.verdict,
                thala_domain::evidence::EvidenceVerdict::Pass
            ),
            exit_code == 0
        );
        assert!(evidence.accepted, "{name}: {diagnostics}");
        assert!(
            !diagnostics.contains("NotAccepted"),
            "{name}: {diagnostics}"
        );
        let isolation: String = fixture
            .connection
            .query_row(
                "SELECT isolation FROM job_results WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
                |row| row.get(0),
            )
            .expect("isolation is persisted");
        assert_eq!(isolation, "same_uid_opt_in", "{name}：隔離等級照實記錄");
    }
}

#[test]
fn c8_unreadable_job_has_no_manual_release_and_exits_only_mechanically_core_half() {
    let fixture = common::harvest::CoreHarvestFixture::reviewer("c8-unconfirmed-core");
    fixture.remove_terminal();
    let runtime_instance_id = "ri-harvest-c8-unconfirmed-core";
    let mut core =
        common::core_loop::spawn_core(&fixture.runtime, &fixture.config, runtime_instance_id)
            .expect("spawn Core without daemon");
    core.wait_for_runtime_identity()
        .expect("Core publishes its runtime identity");
    let tick_path = Path::new(&fixture.config.paths.state_dir).join("core-tick.json");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !tick_path.is_file() {
        assert!(
            Instant::now() < deadline,
            "Core did not finish its first tick"
        );
        thread::sleep(Duration::from_millis(10));
    }

    let collected: bool = fixture
        .connection
        .query_row(
            "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("read Core collection state");
    assert!(
        !collected,
        "Core must not synthesize exit without mechanical evidence"
    );
    assert_eq!(
        thala_store::facts::load_slot_usage(&fixture.connection)
            .expect("load held slot usage")
            .launched_global,
        1,
        "an unconfirmed process keeps its launch slot"
    );
    let facts = thala_store::facts::load_claim_facts_with_runtime(
        &fixture.connection,
        &fixture.job.claim,
        runtime_instance_id,
        1_800_000_001,
    )
    .expect("load Core facts with the current runtime identity");
    assert!(matches!(
        thala_domain::job::stage_dispatch_holds(&facts).get(&fixture.job.stage),
        Some(thala_domain::job::DispatchHoldReason::ExitUnconfirmed(job)) if job == &fixture.job.r#ref
    ));

    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());
}

#[test]
fn c8_confirm_absent_with_expected_build_and_live_process_never_redispatches_core_half() {
    let fixture =
        common::harvest::CoreHarvestFixture::reviewer_for_core_confirm4("c8-confirm4-core");
    assert!(fixture.job.input.expected_build.is_some());
    fixture.remove_terminal();
    let runtime_instance_id = "ri-harvest-c8-confirm4-core";
    let mut config = fixture.config.clone();
    config.tick_interval_ms = 5;
    let next_seq: i64 = fixture
        .connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .expect("read decision sequence");
    thala_store::write::insert_decision(
        &fixture.connection,
        &thala_domain::decision::Decision {
            id: thala_domain::ids::DecisionId::from("c8-confirm4-blocked-resolved"),
            claim: Some(fixture.job.claim.clone()),
            kind: thala_domain::decision::DecisionKind::BlockedResolved {
                reason_resolved: "Core fixture decision must not release the stage hold".into(),
            },
            seq: thala_domain::ids::Seq(
                u64::try_from(next_seq).expect("facts sequence is non-negative"),
            ),
        },
    )
    .expect("persist BlockedResolved fixture decision");
    let mut core = common::core_loop::spawn_core(&fixture.runtime, &config, runtime_instance_id)
        .expect("spawn Core without daemon");
    core.wait_for_runtime_identity()
        .expect("Core publishes its runtime identity");
    let tick_path = Path::new(&fixture.config.paths.state_dir).join("core-tick.json");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !tick_path.is_file() {
        assert!(
            Instant::now() < deadline,
            "Core did not finish its first tick"
        );
        thread::sleep(Duration::from_millis(10));
    }

    let mut observed_tick = fs::metadata(&tick_path)
        .and_then(|metadata| metadata.modified())
        .expect("read first Core tick time");
    for _ in 0..5 {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let current_tick = fs::metadata(&tick_path)
                .and_then(|metadata| metadata.modified())
                .expect("read Core tick time");
            if current_tick > observed_tick {
                observed_tick = current_tick;
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Core did not complete another tick"
            );
            thread::sleep(Duration::from_millis(1));
        }

        let jobs = thala_store::facts::load_jobs(&fixture.connection, &fixture.job.claim)
            .expect("load jobs after Core reconciliation");
        let same_stage = jobs
            .iter()
            .filter(|job| job.stage == fixture.job.stage)
            .collect::<Vec<_>>();
        assert_eq!(
            same_stage.len(),
            1,
            "Core must not create a replacement attempt while exit is unconfirmed"
        );
        assert_eq!(same_stage[0].r#ref, fixture.job.r#ref);
        let facts = thala_store::facts::load_claim_facts_with_runtime(
            &fixture.connection,
            &fixture.job.claim,
            runtime_instance_id,
            1_800_000_001,
        )
        .expect("load Core facts with the current runtime identity");
        assert!(matches!(
            thala_domain::job::stage_dispatch_holds(&facts).get(&fixture.job.stage),
            Some(thala_domain::job::DispatchHoldReason::ExitUnconfirmed(job)) if job == &fixture.job.r#ref
        ));
    }

    let before_confirmation = thala_store::facts::load_claim_facts_with_runtime(
        &fixture.connection,
        &fixture.job.claim,
        runtime_instance_id,
        1_800_000_001,
    )
    .expect("load Core facts before mechanical confirmation");
    let waiting = match thala_domain::next_step::derive_next_step(
        &before_confirmation,
        &thala_git::cli::GitCli::open(&fixture.runtime.repo_dir).expect("open fixture Git"),
        &thala_domain::ports::DeterministicFallback,
    ) {
        thala_domain::next_step::Derivation::Continue(step) => step,
        thala_domain::next_step::Derivation::Close(closure) => {
            panic!("open claim unexpectedly closed before confirmation: {closure:?}")
        }
    };
    assert!(waiting.actions().iter().any(|action| matches!(
        action,
        thala_domain::next_step::NextAction::Waiting(
            thala_domain::next_step::WaitingCondition::RunningJob(job)
        ) if job == &fixture.job.r#ref
    )));

    thala_store::write::record_process_tree_exit(
        &fixture.connection,
        &fixture.job.r#ref,
        runtime_instance_id,
        "tree_exited",
    )
    .expect("record mechanical confirmation that the process exited");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let collected: bool = fixture
            .connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
                |row| row.get(0),
            )
            .expect("read collection after mechanical confirmation");
        let jobs = thala_store::facts::load_jobs(&fixture.connection, &fixture.job.claim)
            .expect("load jobs after confirmed collection");
        let review_retry_dispatched = jobs.iter().any(|job| {
            job.stage == fixture.job.stage && job.r#ref.attempt == fixture.job.r#ref.attempt + 1
        });
        if collected && review_retry_dispatched {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not collect and dispatch SemanticRepair after mechanical confirmation"
        );
        thread::sleep(Duration::from_millis(1));
    }
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());

    let result = fixture.result();
    assert_eq!(
        result.outcome,
        thala_domain::job::JobOutcome::Failed(thala_domain::job::FailureClass::ProcessCrash)
    );
    let acceptance: String = fixture
        .connection
        .query_row(
            "SELECT acceptance FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("read post-confirmation result acceptance");
    assert_eq!(acceptance, "history_only");
    let facts = thala_store::facts::load_claim_facts_with_runtime(
        &fixture.connection,
        &fixture.job.claim,
        runtime_instance_id,
        1_800_000_002,
    )
    .expect("load facts after Core SemanticRepair dispatch");
    assert!(facts.jobs.iter().any(|job| {
        job.stage == fixture.job.stage && job.r#ref.attempt == fixture.job.r#ref.attempt + 1
    }));
    let step = match thala_domain::next_step::derive_next_step(
        &facts,
        &thala_git::cli::GitCli::open(&fixture.runtime.repo_dir).expect("open fixture Git"),
        &thala_domain::ports::DeterministicFallback,
    ) {
        thala_domain::next_step::Derivation::Continue(step) => step,
        thala_domain::next_step::Derivation::Close(closure) => {
            panic!("open claim unexpectedly closed after SemanticRepair: {closure:?}")
        }
    };
    assert!(step.trace.producers.iter().any(|producer| matches!(
        producer,
        thala_domain::next_step::Producer::Stage {
            stage,
            reason: thala_domain::next_step::ProduceReason::SemanticRepair { failed_attempt },
            ..
        } if stage == &fixture.job.stage && failed_attempt == &fixture.job.r#ref
    )));
    assert!(!step.actions().iter().any(|action| matches!(
        action,
        thala_domain::next_step::NextAction::Blocked {
            reason: thala_domain::next_step::BlockedReason::JobRecoveryBlocked(_)
        }
    )));
}

#[test]
fn wp10_p1_unrelated_pid_child_holds_until_release() {
    if std::env::var_os("THALA_P1_CHILD_PROCESS").is_none() {
        return;
    }
    let mut byte = [0_u8; 1];
    while std::io::Read::read(&mut std::io::stdin(), &mut byte).unwrap_or(0) > 0 {}
}

#[test]
fn c8_pid_reuse_start_time_mismatch_is_foreign_to_core_and_never_signalled() {
    let fixture = common::harvest::CoreHarvestFixture::reviewer_without_expected_build(
        "wp10-p1-foreign-pid-core",
    );
    fixture.remove_terminal();
    let runtime_dir = Path::new(&fixture.config.paths.runtime_root).join(format!(
        "job-{}@{}",
        fixture.job.r#ref.job, fixture.job.r#ref.attempt
    ));
    let runtime_path = runtime_dir.join("runtime.json");
    let mut runtime: thala_domain::job::RuntimeRecord =
        thala_daemon::envelope_io::read_json(&runtime_path).expect("read runtime record");
    let mut unrelated = Command::new(std::env::current_exe().expect("test executable"))
        .args([
            "--exact",
            "wp10_p1_unrelated_pid_child_holds_until_release",
            "--nocapture",
        ])
        .env("THALA_P1_CHILD_PROCESS", "1")
        .stdin(Stdio::piped())
        .spawn()
        .expect("spawn isolated unrelated process");
    runtime.envelope.pid = u64::from(unrelated.id());
    runtime.envelope.process_start_time = u64::MAX;
    runtime.envelope.process_group_id = u64::from(unrelated.id());
    thala_daemon::envelope_io::write_json_atomic(&runtime_path, &runtime)
        .expect("persist reused PID with a mismatched start time");

    let mut core = common::core_loop::spawn_core(
        &fixture.runtime,
        &fixture.config,
        &runtime.envelope.runtime_instance_id,
    )
    .expect("spawn real Core");
    core.wait_for_runtime_identity()
        .expect("Core publishes runtime identity");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let derived_view_exists: bool = fixture
            .connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM derived_views WHERE claim_id = ?1)",
                [fixture.job.claim.as_ref()],
                |row| row.get(0),
            )
            .expect("read Core projection state");
        if derived_view_exists {
            break;
        }
        assert!(Instant::now() < deadline, "Core did not finish a tick");
        thread::sleep(Duration::from_millis(5));
    }
    assert!(unrelated
        .try_wait()
        .expect("probe unrelated process")
        .is_none());
    let (collected, results): (bool, i64) = fixture
        .connection
        .query_row(
            "SELECT j.terminal_collected,
                    (SELECT count(*) FROM job_results r WHERE r.job_id = j.job_id AND r.attempt = j.attempt)
             FROM jobs j WHERE j.job_id = ?1 AND j.attempt = ?2",
            rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
            |row| Ok((row.get::<_, i64>(0)? != 0, row.get(1)?)),
        )
        .expect("read job state after Core tick");
    assert!(
        !collected,
        "a foreign PID without durable exit evidence is retained"
    );
    assert_eq!(
        results, 0,
        "Core must not synthesize a result for a foreign PID"
    );

    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());
    drop(unrelated.stdin.take());
    assert!(unrelated.wait().expect("unrelated process exits").success());
}

#[cfg(target_os = "linux")]
#[test]
fn wp10_pt1_grandchild_holds_until_parent_release() {
    if std::env::var_os("THALA_PT1_GRANDCHILD").is_none() {
        return;
    }
    let mut byte = [0_u8; 1];
    while std::io::Read::read(&mut std::io::stdin(), &mut byte).unwrap_or(0) > 0 {}
}

#[cfg(target_os = "linux")]
#[test]
fn wp10_pt1_parent_releases_and_joins_grandchild() {
    let Some(pid_path) = std::env::var_os("THALA_PT1_GRANDCHILD_PID_PATH") else {
        return;
    };
    let mut grandchild = Command::new(std::env::current_exe().expect("test executable"))
        .args([
            "--exact",
            "wp10_pt1_grandchild_holds_until_parent_release",
            "--nocapture",
        ])
        .env("THALA_PT1_GRANDCHILD", "1")
        .stdin(Stdio::piped())
        .spawn()
        .expect("spawn grandchild process");
    fs::write(pid_path, grandchild.id().to_string()).expect("publish grandchild PID");
    let mut byte = [0_u8; 1];
    while std::io::Read::read(&mut std::io::stdin(), &mut byte).unwrap_or(0) > 0 {}
    drop(grandchild.stdin.take());
    assert!(grandchild.wait().expect("grandchild exits").success());
}

#[cfg(target_os = "linux")]
#[test]
fn linux_f_pt1_core_harvest_waits_for_grandchild_exit() {
    let fixture = common::harvest::CoreHarvestFixture::reviewer_without_expected_build(
        "wp10-pt1-grandchild-core",
    );
    fixture.remove_terminal();
    let runtime_dir = Path::new(&fixture.config.paths.runtime_root).join(format!(
        "job-{}@{}",
        fixture.job.r#ref.job, fixture.job.r#ref.attempt
    ));
    let runtime_path = runtime_dir.join("runtime.json");
    let mut runtime: thala_domain::job::RuntimeRecord =
        thala_daemon::envelope_io::read_json(&runtime_path).expect("read runtime record");
    let grandchild_pid_path = fixture.runtime.root.path().join("grandchild.pid");
    let mut parent = Command::new(std::env::current_exe().expect("test executable"))
        .args([
            "--exact",
            "wp10_pt1_parent_releases_and_joins_grandchild",
            "--nocapture",
        ])
        .env("THALA_PT1_GRANDCHILD_PID_PATH", &grandchild_pid_path)
        .stdin(Stdio::piped())
        .spawn()
        .expect("spawn process-group parent");
    runtime.envelope.pid = u64::from(parent.id());
    runtime.envelope.process_start_time = u64::MAX;
    runtime.envelope.process_group_id = u64::from(parent.id());
    thala_daemon::envelope_io::write_json_atomic(&runtime_path, &runtime)
        .expect("persist parent runtime identity");

    // The parent creates the PID file before it finishes writing the number, so wait until the
    // content parses instead of only until the file exists.
    let deadline = Instant::now() + Duration::from_secs(10);
    let grandchild_pid: u32 = loop {
        if let Some(pid) = fs::read_to_string(&grandchild_pid_path)
            .ok()
            .and_then(|text| text.trim().parse::<u32>().ok())
        {
            break pid;
        }
        assert!(Instant::now() < deadline, "parent did not start grandchild");
        thread::sleep(Duration::from_millis(5));
    };
    assert!(Path::new("/proc").join(grandchild_pid.to_string()).exists());

    let mut core = common::core_loop::spawn_core(
        &fixture.runtime,
        &fixture.config,
        &runtime.envelope.runtime_instance_id,
    )
    .expect("spawn real Core");
    core.wait_for_runtime_identity()
        .expect("Core publishes runtime identity");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let derived_view_exists: bool = fixture
            .connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM derived_views WHERE claim_id = ?1)",
                [fixture.job.claim.as_ref()],
                |row| row.get(0),
            )
            .expect("read Core projection state");
        if derived_view_exists {
            break;
        }
        assert!(Instant::now() < deadline, "Core did not finish a tick");
        thread::sleep(Duration::from_millis(5));
    }
    assert!(parent.try_wait().expect("probe parent").is_none());
    assert!(Path::new("/proc").join(grandchild_pid.to_string()).exists());
    let collected_before_exit: bool = fixture
        .connection
        .query_row(
            "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
            |row| row.get::<_, i64>(0).map(|value| value != 0),
        )
        .expect("read job collection state");
    assert!(!collected_before_exit, "Core waits while the tree is alive");

    drop(parent.stdin.take());
    assert!(parent.wait().expect("parent and grandchild exit").success());
    assert!(!Path::new("/proc").join(grandchild_pid.to_string()).exists());
    thala_store::write::record_process_tree_exit(
        &fixture.connection,
        &fixture.job.r#ref,
        &runtime.envelope.runtime_instance_id,
        "tree_exited",
    )
    .expect("persist daemon's mechanical tree-exit fact");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let collected: bool = fixture
            .connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
                |row| row.get::<_, i64>(0).map(|value| value != 0),
            )
            .expect("read collection after tree exit");
        if collected {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not harvest exited tree"
        );
        thread::sleep(Duration::from_millis(5));
    }
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());
    assert_eq!(
        fixture.result().outcome,
        thala_domain::job::JobOutcome::Failed(thala_domain::job::FailureClass::ProcessCrash)
    );
}

#[test]
fn wp9_gap_05_timeout_is_harvested_as_failed_timeout_core_half() {
    let fixture =
        common::harvest::CoreHarvestFixture::reviewer_without_expected_build("cli4c-timeout-core");
    fixture.update_terminal(|terminal| {
        terminal.timed_out = true;
        terminal.exit_code = None;
        terminal.failure_markers.clear();
    });
    common::wp10_harvest::confirm_synthetic_exit(&fixture);
    fixture.collect_with_real_core();

    let result = fixture.result();
    assert_eq!(
        result.outcome,
        thala_domain::job::JobOutcome::Failed(thala_domain::job::FailureClass::Timeout)
    );
    let acceptance: String = fixture
        .connection
        .query_row(
            "SELECT acceptance FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("read Core result acceptance");
    assert_eq!(acceptance, "applied");
}

#[test]
fn wp9_gap_05_stale_attempt_cancelled() {
    let fixture = common::harvest::CoreHarvestFixture::non_current_reviewer("cli4d-stale-core");
    common::wp10_harvest::confirm_synthetic_exit(&fixture);
    fixture.collect_with_real_core();

    let current: bool = fixture
        .connection
        .query_row(
            "SELECT is_current FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("read stale attempt flag");
    assert!(!current);
    let acceptance: String = fixture
        .connection
        .query_row(
            "SELECT acceptance FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("read Core result acceptance");
    assert_eq!(acceptance, "history_only");
}

#[test]
fn wp9_gap_05_launch_racing_cancel_core_collects_closed_claim_as_history_only() {
    let fixture = common::harvest::CoreHarvestFixture::reviewer("cli4g-closed-claim-core");
    thala_store::write::cancel_claim(
        &fixture.connection,
        &fixture.job.claim,
        "cancelled while launch was racing",
        1_800_000_001,
        0,
    )
    .expect("close claim and persist its cancellation request");

    common::wp10_harvest::confirm_synthetic_exit(&fixture);

    fixture.collect_with_real_core();

    let result = fixture.result();
    let acceptance: String = fixture
        .connection
        .query_row(
            "SELECT acceptance FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("closed-claim job is durably harvested");
    assert_eq!(acceptance, "history_only");
    let (current, collected): (bool, bool) = fixture
        .connection
        .query_row(
            "SELECT is_current, terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read closed-claim job state after Core collection");
    assert!(!current);
    assert!(collected);
    assert!(matches!(
        result.outcome,
        thala_domain::job::JobOutcome::Completed { .. } | thala_domain::job::JobOutcome::Failed(_)
    ));
}

/// F-RQ5：真 Core 對 reviewer evidence 恰寫一列，重放不增列，gate 與 builder 不寫列。
/// 三輪的同 DB 唯一性另由 store 的 r23_three_reviewer_evidence_have_unique_quality_rows 驗證。
#[cfg(target_os = "linux")]
#[test]
fn r23_every_reviewer_evidence_has_one_quality_row() {
    let fixture = common::harvest::CoreHarvestFixture::reviewer("rq5-reviewer");
    common::wp10_harvest::confirm_synthetic_exit(&fixture);
    fixture.collect_with_real_core();

    let evidence = fixture.evidence().expect("reviewer evidence persisted");
    assert!(matches!(
        evidence.producer,
        thala_domain::evidence::EvidenceProducer::Reviewer { .. }
    ));
    let rows = load_review_quality(&fixture.connection).expect("load reviewer quality");
    assert_eq!(rows.len(), 1, "one quality row per reviewer evidence");
    assert_eq!(rows[0].evidence, evidence.id);

    fixture.collect_with_real_core();
    assert_eq!(
        load_review_quality(&fixture.connection).expect("load quality after replay"),
        rows,
        "replaying an already collected job must preserve its single quality row"
    );
    assert_eq!(
        fixture.evidence().expect("evidence survives replay").id,
        evidence.id
    );

    let gate = common::harvest::CoreHarvestFixture::gate("rq5-gate");
    common::wp10_harvest::confirm_synthetic_exit(&gate);
    gate.collect_with_real_core();
    assert!(matches!(
        gate.evidence().expect("gate evidence persisted").producer,
        thala_domain::evidence::EvidenceProducer::Gate { .. }
    ));
    assert!(
        load_review_quality(&gate.connection)
            .expect("load quality after gate harvest")
            .is_empty(),
        "gate evidence must not produce review quality"
    );

    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    assert_eq!(job.persona, thala_domain::persona::Persona::Builder);
    runtime
        .write_scenario(&serde_json::json!({
            "paid_call": false,
            "model": job.agent_model.model,
            "payload": {
                "findings": [],
                "quality": {
                    "correctness": 5,
                    "maintainability": 4,
                    "scope_discipline": 3,
                    "test_change_quality": 2
                }
            }
        }))
        .expect("builder reports its model and a valid local payload");
    let runtime_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-rq5-builder",
        1_800_000_000,
    )
    .expect("record builder runtime instance");
    let mut wrappers = common::core_loop::launch_fake_ready_job(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        &job,
    )
    .expect("launch local builder fixture");
    assert_eq!(wrappers.len(), 1);
    assert!(wrappers.remove(0).wait().expect("builder exits").success());
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let runtime_record: RuntimeRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("runtime.json"))
            .expect("read builder runtime");
    assert!(thala_daemon::rediscover::record_confirmed_exit(
        &connection,
        &job.r#ref,
        &runtime_record,
        InspectOutcome::Exited,
        "tree_exited",
    )
    .expect("confirm builder exit"));
    let mut core =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn real Core for builder harvest");
    core.wait_for_runtime_identity()
        .expect("Core publishes builder runtime identity");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let collected: bool = connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .expect("read builder collection state");
        if collected {
            break;
        }
        assert!(Instant::now() < deadline, "Core did not collect builder");
        thread::sleep(Duration::from_millis(10));
    }
    core.request_stop().expect("stop builder Core");
    assert!(core.wait().expect("wait for builder Core").success());
    let results = thala_store::facts::load_job_results(&connection, &job.claim)
        .expect("load harvested builder results");
    let result = results
        .iter()
        .find(|result| result.binding.job == job.r#ref)
        .expect("builder result persisted by real Core");
    assert!(
        matches!(
            result.outcome,
            thala_domain::job::JobOutcome::Completed { .. }
        ),
        "builder harvest must complete: {:?}",
        result.outcome
    );
    assert!(
        load_review_quality(&connection)
            .expect("load quality after builder harvest")
            .is_empty(),
        "builder harvest must not produce review quality"
    );
}

/// 共同（F-RQ1/F-RQ8，harvest 半）：reviewer 輸出四維度皆全且 1..=5 時，harvest 寫入 review_quality 列 capture=reported，
/// 且 quality 不改变 verdict（empty findings → Pass）。
#[test]
fn r24_harvest_writes_review_quality_passing_block() {
    let fixture = common::harvest::CoreHarvestFixture::reviewer("rq4-passing-quality");
    fixture.update_terminal(|terminal| {
        terminal.payload = Some(serde_json::json!({
            "verdict": "pass",
            "findings": [],
            "quality": {
                "correctness": 5,
                "maintainability": 4,
                "scope_discipline": 3,
                "test_change_quality": 1
            }
        }));
    });
    common::wp10_harvest::confirm_synthetic_exit(&fixture);
    fixture.collect_with_real_core();

    let evidence = fixture.evidence().expect("review evidence is persisted");
    assert_eq!(
        evidence.verdict,
        thala_domain::evidence::EvidenceVerdict::Pass,
        "empty findings still Pass; quality does not change verdict"
    );

    let rows =
        load_review_quality(&fixture.connection).expect("load review_quality rows from test store");
    assert_eq!(
        rows.len(),
        1,
        "exactly one review_quality row for one reviewer result"
    );
    let row = &rows[0];
    assert_eq!(
        row.evidence, evidence.id,
        "row ties back to the reviewer evidence"
    );
    assert!(
        matches!(
            row.capture,
            thala_domain::evidence::QualityCaptureKind::Reported { .. }
        ),
        "four complete 1..=5 scores are Reported, {:?}",
        row.capture
    );
    assert_eq!(
        row.prompt_revision, "test",
        "recorded build_prompt revision"
    );
}

/// 共同（F-RQ1/F-RQ8，harvest 半）：reviewer 輸出僅三維度時，harvest 寫入 review_quality 列 capture=missing(incomplete)，
/// 不使 harvest 失敗。
#[test]
fn r24_harvest_writes_review_quality_partial_block() {
    let fixture = common::harvest::CoreHarvestFixture::reviewer("rq4-partial-quality");
    fixture.update_terminal(|terminal| {
        terminal.payload = Some(serde_json::json!({
            "verdict": "pass",
            "findings": [],
            "quality": {
                "correctness": 5,
                "maintainability": 4,
                "scope_discipline": 3
            }
        }));
    });
    common::wp10_harvest::confirm_synthetic_exit(&fixture);
    fixture.collect_with_real_core();

    let rows =
        load_review_quality(&fixture.connection).expect("load review_quality rows from test store");
    assert_eq!(
        rows.len(),
        1,
        "a partial block still produces one review_quality row"
    );
    assert!(
        matches!(
            rows[0].capture,
            thala_domain::evidence::QualityCaptureKind::Missing {
                reason: thala_domain::evidence::QualityMissingReason::Incomplete
            }
        ),
        "three of four dimensions are Incomplete, {:?}",
        rows[0].capture
    );
}

/// 共同（F-RQ1/F-RQ8，harvest 半）：reviewer 輸出完全無 quality 時，harvest 寫入 review_quality 列 capture=missing(absent)。
#[test]
fn r24_harvest_writes_review_quality_absent_block() {
    let fixture = common::harvest::CoreHarvestFixture::reviewer("rq4-absent-quality");
    fixture.update_terminal(|terminal| {
        terminal.payload = Some(serde_json::json!({
            "verdict": "pass",
            "findings": []
        }));
    });
    common::wp10_harvest::confirm_synthetic_exit(&fixture);
    fixture.collect_with_real_core();

    let evidence = fixture.evidence().expect("review evidence is persisted");
    assert_eq!(
        evidence.verdict,
        thala_domain::evidence::EvidenceVerdict::Pass,
        "quality absent does not change verdict"
    );
    let rows =
        load_review_quality(&fixture.connection).expect("load review_quality rows from test store");
    assert_eq!(rows.len(), 1, "quality absent still records one row");
    assert!(
        matches!(
            rows[0].capture,
            thala_domain::evidence::QualityCaptureKind::Missing {
                reason: thala_domain::evidence::QualityMissingReason::Absent
            }
        ),
        "absent quality is Absent, {:?}",
        rows[0].capture
    );
    assert_eq!(rows[0].evidence, evidence.id);
}

/// F-RQ8（harvest 半）：相同 findings 的 Reported／Absent／OutOfRange 結論相同，Missing 不補分。
/// 三個 CoreHarvestFixture 各用獨立 DB；同庫彙總由 WP3 的 F-RQ6／F-RQ8 store 半邊驗證。
#[test]
fn m5_rq8_missing_quality_never_counts_as_pass_or_score() {
    use std::collections::BTreeMap;
    use thala_domain::evidence::{
        EvidenceVerdict, Finding, FindingDisposition, QualityCaptureKind,
        QualityDimensionKind as D, QualityMissingReason,
    };

    let cases = [
        (
            "rq8-reported",
            Some(serde_json::json!({
                "correctness": 5,
                "maintainability": 4,
                "scope_discipline": 3,
                "test_change_quality": 2
            })),
            QualityCaptureKind::Reported {
                scores: BTreeMap::from([
                    (D::Correctness, 5),
                    (D::Maintainability, 4),
                    (D::ScopeDiscipline, 3),
                    (D::TestChangeQuality, 2),
                ]),
            },
        ),
        (
            "rq8-absent",
            None,
            QualityCaptureKind::Missing {
                reason: QualityMissingReason::Absent,
            },
        ),
        (
            "rq8-out-of-range",
            Some(serde_json::json!({
                "correctness": 6,
                "maintainability": 4,
                "scope_discipline": 3,
                "test_change_quality": 2
            })),
            QualityCaptureKind::Missing {
                reason: QualityMissingReason::OutOfRange,
            },
        ),
    ];
    let expected_verdict = EvidenceVerdict::Fail {
        findings: vec![Finding {
            id: "rq8-repair".into(),
            disposition: FindingDisposition::Repair,
        }],
    };

    for (name, quality, expected_capture) in cases {
        let fixture = common::harvest::CoreHarvestFixture::reviewer(name);
        fixture.update_terminal(|terminal| {
            let mut payload = serde_json::json!({
                "verdict": "pass",
                "findings": [{"id": "rq8-repair", "disposition": "repair"}]
            });
            if let Some(quality) = quality {
                payload["quality"] = quality;
            }
            terminal.payload = Some(payload);
        });
        common::wp10_harvest::confirm_synthetic_exit(&fixture);
        fixture.collect_with_real_core();

        let evidence = fixture.evidence().expect("reviewer evidence persisted");
        assert!(evidence.accepted, "{name}: reviewer evidence accepted");
        assert_eq!(
            evidence.verdict, expected_verdict,
            "{name}: findings alone determine verdict, regardless of quality or payload verdict"
        );
        let rows = load_review_quality(&fixture.connection).expect("load harvested quality");
        assert_eq!(rows.len(), 1, "{name}: exactly one quality row");
        assert_eq!(rows[0].evidence, evidence.id);
        assert_eq!(rows[0].capture, expected_capture, "{name}: capture");
        if matches!(expected_capture, QualityCaptureKind::Missing { .. }) {
            let scores: Option<String> = fixture
                .connection
                .query_row(
                    "SELECT scores_json FROM review_quality WHERE evidence_id = ?1",
                    [evidence.id.as_ref()],
                    |row| row.get(0),
                )
                .expect("load Missing quality scores");
            assert_eq!(scores, None, "{name}: Missing must not persist any scores");
        }
    }
}

/// 共同（F-RQ5、F-RQ8，harvest 半；WP13-5c）：harvest 把 reviewer evidence 與 review_quality
/// 寫在**同一筆 harvest 交易**內（先 insert_evidence 再 record_review_quality）。若兩者不在同
/// 一交易、或 review_quality 先寫到觸發器看不到 evidence，`review_quality_reviewer_evidence_only`
/// 觸發器會 ABORT 使整筆 harvest 回滾——collect 直接失敗、evidence 與 review_quality 都不存在。
/// 因此「collect 成功 + evidence 存在 + review_quality 列綁回同一份 reviewer evidence」即證明
/// 第 1 轮的假错误情境（evidence 未入庫時觸發器拒絕 review_quality）不會發生；同時 quality 不
/// 改变 verdict（scenario 2）。
#[test]
fn m5_harvest_writes_evidence_and_review_quality_in_one_transaction_no_false_trigger_error() {
    let fixture =
        common::harvest::CoreHarvestFixture::reviewer("m5-harvest-atomic-quality-no-false-error");
    fixture.update_terminal(|terminal| {
        terminal.payload = Some(serde_json::json!({
            "verdict": "pass",
            "findings": [],
            "quality": {
                "correctness": 5,
                "maintainability": 4,
                "scope_discipline": 3,
                "test_change_quality": 2
            }
        }));
    });
    common::wp10_harvest::confirm_synthetic_exit(&fixture);
    // 這一步由真實 Core 執行 harvest 交易；觸發器若拒絕 review_quality 會回滾並讓 collect 失敗。
    fixture.collect_with_real_core();

    // (1) 同時存在：evidence 與 review_quality 都是同筆 harvest 交易的產物（原子性）。
    let evidence = fixture
        .evidence()
        .expect("reviewer evidence persisted by harvest");
    assert_eq!(
        evidence.verdict,
        thala_domain::evidence::EvidenceVerdict::Pass,
        "quality block does not change verdict (F-RQ1/F-RQ8)"
    );

    // 直接查庫確認兩張表各有一列、且 review_quality 綁的 evidence_id 確實是那份 reviewer evidence；
    // 這等同於觸發器 `review_quality_reviewer_evidence_only` 通過（evidence 在觸發器可見）。
    let bound_evidence_id: String = fixture
        .connection
        .query_row(
            "SELECT evidence_id FROM review_quality LIMIT 1",
            rusqlite::params![],
            |row| row.get(0),
        )
        .expect(
            "review_quality row exists → harvest transaction committed (no false trigger ABORT)",
        );
    assert_eq!(
        bound_evidence_id, evidence.id.0,
        "review_quality is bound to the same reviewer evidence written in the same transaction"
    );

    let reviewer_evidence_exists: bool = fixture
        .connection
        .query_row(
            "SELECT COUNT(*) FROM evidence \
             WHERE evidence_id = ?1 AND producer_kind = 'reviewer' AND accepted = 1",
            rusqlite::params![evidence.id.as_ref()],
            |row| row.get(0),
        )
        .expect("count reviewer evidence");
    assert!(
        reviewer_evidence_exists,
        "evidence row exists alongside review_quality"
    );

    let rows =
        load_review_quality(&fixture.connection).expect("load review_quality rows from test store");
    assert_eq!(
        rows.len(),
        1,
        "exactly one review_quality row (F-RQ5, no duplicate on commit)"
    );
    assert!(
        matches!(
            rows[0].capture,
            thala_domain::evidence::QualityCaptureKind::Reported { .. }
        ),
        "complete 1..=5 scores are Reported, {:?}",
        rows[0].capture
    );
}
