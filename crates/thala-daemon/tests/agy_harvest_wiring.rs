#![cfg(all(unix, feature = "test-support"))]
mod common;
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use thala_domain::{
    agent::HarnessKind,
    authorization::{AgentModel, ApiFallback},
    budget::{Budget, BudgetOwner, BudgetScope, Units, UsageSourceKind},
    ids::{BudgetId, ClaimId, Seq},
    snapshot::Snapshot,
};
use thala_store::connection::Connection;
use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn install_claim(connection: &Connection, runtime: &common::TestRuntime, name: &str) {
    let mut facts = ClaimFactsBuilder::new(name).build();
    facts.authorization.allowed_agent_models = vec![AgentModel {
        harness: "agy".into(),
        model: "gemini-4-neon-high".into(),
    }];
    facts.authorization.api_fallback = ApiFallback::AllowedAfterSubscriptions;
    facts.authorization.same_uid_opt_in = true;
    facts.authorization.max_concurrent_jobs_global = 8;
    facts.authorization.max_concurrent_jobs_per_subscription = 8;
    let git = thala_git::cli::GitCli::open(&runtime.repo_dir).unwrap();
    let head = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
    common::launch_recovery::make_gate_configuration_valid(&mut facts, runtime, &head).unwrap();
    let seq: u64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    facts.snapshots = facts
        .snapshots
        .into_iter()
        .enumerate()
        .map(|(i, (kind, snapshot))| {
            (
                kind,
                Snapshot::new(kind, Seq(seq + i as u64 + 1), snapshot.body).unwrap(),
            )
        })
        .collect();
    write_claim_facts_fixture(connection, &facts).unwrap();
    thala_store::write::insert_budget(
        connection,
        &Budget::new(
            BudgetId::from(format!("{name}-budget")),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id),
            Units(100),
        )
        .unwrap(),
    )
    .unwrap();
}

#[test]
fn agy_launch_and_harvest_persist_result_and_usage() {
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config.core_uid = None;
    config.tick_interval_ms = 20;
    config
        .harness_tables
        .retain(|table| table.harness == HarnessKind::Agy);
    let relative = ".gemini/antigravity-cli/antigravity-oauth-token";
    for dir in [
        &config.paths.credential_source_home,
        &config.paths.credential_cache_dir,
    ] {
        let file = Path::new(dir).join(relative);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "synthetic-token").unwrap();
    }
    let fake = runtime.root.path().join("agy-real");
    fs::write(&fake, r##"#!/usr/bin/python3
import json, os, pathlib, sys
args = sys.argv[1:]
if args == ['--version']:
 print('1.5.23'); sys.exit(0)
pathlib.Path(os.environ['HOME'], 'payload.json').write_text('{}')
model = args[args.index('--model')+1]
prompt = args[args.index('-p')+1]
pathlib.Path(os.environ['HOME'], 'agy-probe.json').write_text(json.dumps({'model':model,'prompt':prompt,'argv':args}))
print(json.dumps({'event':'init','init':{'model':model}}), flush=True)
print(json.dumps({'event':'result','result':{'status':'SUCCESS','response':'ok','usage':{'input_tokens':23,'output_tokens':7,'cache_read_tokens':3,'thinking_tokens':0,'total_tokens':30}}}), flush=True)
"##).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    let wrapper = runtime.root.path().join("agy-wrapper");
    fs::write(
        &wrapper,
        include_str!("../../../docker/harness/agy-wrapper.sh")
            .replace("/opt/harness/bin/agy-real", fake.to_str().unwrap()),
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    config
        .harness_executables
        .insert(HarnessKind::Agy, wrapper.display().to_string());
    let connection = common::launch::open_test_store(&runtime).unwrap();
    install_claim(&connection, &runtime, "agy-wiring");
    let record = thala_daemon::discovery::try_queue_discovery_for_config(
        &config,
        config.harness_tables.clone(),
    )
    .unwrap()
    .recv_timeout(Duration::from_secs(5))
    .unwrap();
    thala_store::write::persist_discovery_batch(
        &connection,
        &thala_domain::snapshot::SnapshotBody::AgentCapability {
            available: record
                .available_models
                .iter()
                .map(|model| AgentModel {
                    harness: "agy".into(),
                    model: model.clone(),
                })
                .collect(),
            discovered: vec![record],
        },
        None,
        now(),
    )
    .unwrap();
    let mut core = common::core_loop::spawn_core(&runtime, &config, "agy-wiring-runtime").unwrap();
    core.wait_for_first_tick().unwrap();
    let process_tree = common::launch::TestProcessTree::new();
    let mut children = Vec::new();
    let mut doctor = Vec::new();
    let finished = common::poll_until(Duration::from_secs(15), || {
        let facts = thala_store::facts::load_claim_facts(&connection, &ClaimId::from("agy-wiring"))
            .unwrap();
        let discoveries = facts
            .snapshots
            .values()
            .filter_map(|s| match &s.body {
                thala_domain::snapshot::SnapshotBody::AgentCapability { discovered, .. } => Some(
                    discovered
                        .iter()
                        .map(|r| (r.harness, r.clone()))
                        .collect::<BTreeMap<_, _>>(),
                ),
                _ => None,
            })
            .next()
            .unwrap_or_default();
        thala_daemon::launch::launch_ready_jobs(
            &config,
            &connection,
            "agy-wiring-runtime",
            Some(thala_domain::job::JobIsolation::SameUidOptIn),
            &discoveries,
            &mut doctor,
            &mut children,
            &process_tree,
        )
        .unwrap();
        for child in &mut children {
            let _ = child.try_wait();
        }
        connection
            .query_row("SELECT EXISTS(SELECT 1 FROM job_results)", [], |row| {
                row.get::<_, bool>(0)
            })
            .unwrap()
    });
    assert!(
        finished,
        "{}; doctor={doctor:?}; jobs={:?}",
        core.stderr_diagnostics(),
        thala_store::facts::load_claim_facts(&connection, &ClaimId::from("agy-wiring"))
            .unwrap()
            .jobs
    );
    let facts =
        thala_store::facts::load_claim_facts(&connection, &ClaimId::from("agy-wiring")).unwrap();
    let job = &facts.jobs[0];
    let outcome: String = connection
        .query_row(
            "SELECT outcome FROM job_results WHERE job_id=?1 AND attempt=?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(outcome, "completed");
    let usage = thala_store::facts::load_job_usage(&connection, &job.r#ref)
        .unwrap()
        .unwrap();
    assert_eq!(usage.source, UsageSourceKind::HarnessEvents);
    assert_eq!(
        (
            usage.input_tokens,
            usage.output_tokens,
            usage.cache_read_tokens
        ),
        (23, 7, 3)
    );
    assert_eq!(usage.agent_model.model, "gemini-4-neon-high");
    let probe = fs::read_dir(&runtime.paths.job_home_root)
        .unwrap()
        .filter_map(|e| fs::read(e.ok()?.path().join("agy-probe.json")).ok())
        .next()
        .unwrap();
    let probe: serde_json::Value = serde_json::from_slice(&probe).unwrap();
    assert_eq!(probe["model"], "gemini-4-neon-high");
    let prompt = probe["prompt"].as_str().unwrap();
    let prompt_file = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt))
        .join("prompt.md");
    assert_eq!(prompt, fs::read_to_string(prompt_file).unwrap());
    assert!(prompt.len() > 100 && prompt.contains("payload.json"));
    assert_eq!(
        probe["argv"][probe["argv"].as_array().unwrap().len() - 1],
        json!(prompt)
    );
    core.request_stop().unwrap();
    assert!(core.wait().unwrap().success());
    for child in children {
        let _ = common::wait_for_child(child, Duration::from_secs(5));
    }
}
