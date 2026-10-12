#![cfg(feature = "test-support")]

mod common;

use std::fs;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use thala_domain::job::{InspectOutcome, RuntimeInstanceSource, RuntimeRecord};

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
