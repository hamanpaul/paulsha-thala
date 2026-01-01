#![cfg(all(unix, feature = "test-support"))]
mod common;
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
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
    run_agy_wiring(false);
}

#[test]
fn agy_launch_and_harvest_persist_quota_reset() {
    run_agy_wiring(true);
}

fn run_agy_wiring(quota_error: bool) {
    let started = now();
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config.core_uid = None;
    config.tick_interval_ms = 20;
    config
        .harness_tables
        .retain(|table| table.harness == HarnessKind::Agy);
    let root = runtime.root.path();
    let source = root.join("synthetic-source/.gemini/antigravity-cli/antigravity-oauth-token");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(&source, "synthetic-token").unwrap();
    let ctl = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container/thala-ctl");
    let output = Command::new("bash")
        .arg(ctl)
        .args(["sync-creds", "--harness", "agy"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", root)
        .env("THALA_HOST_ROOT", root.join("host"))
        .env("THALA_CREDENTIAL_SOURCE", root.join("synthetic-source"))
        .env("THALA_CONTAINER", "thala-ci-vendor-none")
        .env("THALA_HOST_DISK_PATHS", root)
        .env("THALA_HOST_DISK_CRITICAL_GIB", "0")
        .env("THALA_HOST_DISK_HYSTERESIS_GIB", "0")
        .output()
        .unwrap();
    assert!(output.status.success());
    config.deployment = thala_daemon::config::DeploymentKind::Container;
    config.paths.credential_source_dir = root.join("host/creds").display().to_string();
    assert!(thala_daemon::cred::missing_config_source_files(
        &config,
        &config.harness_tables[0].credential_files
    )
    .is_empty());
    thala_daemon::cred::sync_config(&config).unwrap();
    let fake = runtime.root.path().join("agy-real");
    let fake_script = r##"#!/usr/bin/python3
import json, os, pathlib, sys
args = sys.argv[1:]
if args == ['--version']:
 assert pathlib.Path(os.environ['HOME'], '.gemini/antigravity-cli/antigravity-oauth-token').read_text() == 'synthetic-token'
 print('1.5.23'); sys.exit(0)
pathlib.Path(os.environ['HOME'], 'payload.json').write_text('{}')
model = args[args.index('--model')+1]
prompt = args[args.index('-p')+1]
pathlib.Path(os.environ['HOME'], 'agy-probe.json').write_text(json.dumps({'model':model,'prompt':prompt,'argv':args}))
print(json.dumps({'event':'init','init':{'model':model}}), flush=True)
print(json.dumps({'event':'result','result':{'status':'SUCCESS','response':'ok','usage':{'input_tokens':23,'output_tokens':7,'cache_read_tokens':3,'thinking_tokens':0,'total_tokens':30}}}), flush=True)
"##;
    // #91 與 #88 的省略號是原文，其他事件為合成資料。
    let fake_script = if quota_error {
        fake_script.replace("print(json.dumps({'event':'result','result':{'status':'SUCCESS','response':'ok','usage':{'input_tokens':23,'output_tokens':7,'cache_read_tokens':3,'thinking_tokens':0,'total_tokens':30}}}), flush=True)",
            "print('{\"event\":\"result\",\"result\":{\"status\":\"ERROR\",\"error\":\"Individual quota reached…\"}}', flush=True)\nprint('error: Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 95h35m49s.', file=sys.stderr)\nprint('AGY_ERROR: {\"short_error\":\"RESOURCE_EXHAUSTED (code 429): Individual quota reached. …\",\"status\":\"RESOURCE_EXHAUSTED\",\"error_code\":429,…,\"retryable\":true,…}', file=sys.stderr)\nsys.exit(3)")
    } else {
        fake_script.to_owned()
    };
    fs::write(&fake, fake_script).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    let wrapper = runtime.root.path().join("agy-wrapper");
    fs::write(
        &wrapper,
        include_str!("../../../docker/harness/agy-wrapper.sh")
            .replace("$bin_dir/agy-real", fake.to_str().unwrap()),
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
    assert!(record.cli_present);
    assert_ne!(record.login, thala_domain::agent::LoginState::LoggedOut);
    // 測試環境沒有切換 UID 的權限；容器來源檢查與 discovery 已完成，
    // 後續派工採本機隔離，並沿用同一份同步後的快取。
    config.deployment = thala_daemon::config::DeploymentKind::Local;
    config.paths.credential_source_dir = root.join("synthetic-source").display().to_string();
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
    if quota_error {
        assert_eq!(outcome, "failed");
        let class: String = connection
            .query_row(
                "SELECT failure_class FROM job_results WHERE job_id=?1 AND attempt=?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(class, "weekly_quota_exhausted");
        let load = |time| {
            thala_store::facts::load_claim_facts_with_runtime_and_quota_ttl(
                &connection,
                &ClaimId::from("agy-wiring"),
                "agy-wiring-runtime",
                time,
                21_600,
            )
            .unwrap()
        };
        let current = load(now());
        let quota = current
            .resources
            .subscriptions
            .iter()
            .find(|q| q.agent_model.harness == "agy" && q.agent_model.model == "gemini-4-neon-high")
            .unwrap();
        let reset = quota.weekly_reset_unix.unwrap();
        assert!((started + 344_149..=now() + 344_149).contains(&reset));
        for (time, expected) in [
            (started + 21_600, Some(0)),
            (reset - 1, Some(0)),
            (reset, None),
        ] {
            let loaded = load(time);
            let quota = loaded
                .resources
                .subscriptions
                .iter()
                .find(|q| {
                    q.agent_model.harness == "agy" && q.agent_model.model == "gemini-4-neon-high"
                })
                .unwrap();
            assert_eq!(quota.weekly_remaining_pct, expected);
        }
        core.request_stop().unwrap();
        assert!(core.wait().unwrap().success());
        for child in children {
            let _ = common::wait_for_child(child, Duration::from_secs(5));
        }
        return;
    }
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
