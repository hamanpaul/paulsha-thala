use super::*;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope};
use thala_domain::ids::{BudgetId, ReservationId};
use thala_domain::job::{
    InputManifest, JobIsolation, JobState, LaunchKind, LaunchRecord, ProcessTreeRef,
    RuntimeEnvelope, Shell,
};
use thala_store::write::{self, DispatchRecord};

fn fixture(
    harness: &str,
) -> (
    tempfile::TempDir,
    thala_store::connection::StoreConnectionReceipt,
    DaemonConfig,
    Job,
    LaunchRecord,
) {
    let root = tempfile::tempdir().unwrap();
    let git_config = root.path().join("gitconfig");
    fs::write(&git_config, b"").unwrap();
    assert!(std::process::Command::new("git")
        .env_clear()
        .env("HOME", root.path())
        .env("GIT_CONFIG_GLOBAL", git_config)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .current_dir(root.path())
        .args(["init", "-q"])
        .status()
        .unwrap()
        .success());
    let connection = thala_store::connection::open_path(&root.path().join("state.db")).unwrap();
    let mut facts = thala_testkit::builders::ClaimFactsBuilder::new("wp7-harvest").build();
    let model = AgentModel {
        harness: harness.into(),
        model: "m".into(),
    };
    facts.authorization.allowed_agent_models.push(model.clone());
    facts.authorization.max_concurrent_jobs_per_subscription = 3;
    facts.authorization.max_concurrent_jobs_global = 8;
    facts.authorization.api_fallback =
        thala_domain::authorization::ApiFallback::AllowedAfterSubscriptions;
    thala_testkit::builders::write_claim_facts_fixture(&connection, &facts).unwrap();
    let config: DaemonConfig = serde_json::from_value(serde_json::json!({
        "paths": { "state_dir": root.path(), "state_db": root.path().join("state.db"),
            "runtime_root":root.path(),"worktree_root":root.path(),"isolation_root":root.path(),
            "job_home_root":root.path(),"skill_mount_root":root.path(),"skills_root":root.path(),
            "skill_cache_root":root.path(),"credential_source_home":root.path(),"monitor_endpoint":root.path().join("monitor.sock") },
        "repo_dir":root.path(),"harness_tables":[],"persona_uids":{},"core_uid":null,"same_uid_execution_enabled":true,
        "discovery_concurrency":1,"launch_quota_max_age_secs":3600,"job_timeout_secs":{},"gate_timeout_secs":1,
        "straggler_grace_secs":1,"kill_grace_secs":1,"retention_secs":1,"tick_interval_ms":1,"worktree_capacity":8,
        "job_git_identity":["test","test@example.invalid"],"powershell_bin":"pwsh","inherited_env":{},"toolchain_executables":{}
    })).unwrap();
    let budget = Budget::new(
        BudgetId::from("wp7-claim-budget"),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(100),
    )
    .unwrap();
    write::insert_budget(&connection, &budget).unwrap();
    if harness == "pi" {
        write::insert_budget(
            &connection,
            &Budget::new(
                BudgetId::from("api:pi:p:v1"),
                BudgetScope::Api,
                BudgetOwner::Api {
                    provider: "pi:p".into(),
                },
                Units(200),
            )
            .unwrap(),
        )
        .unwrap();
    } else {
        write::insert_snapshot(
            &connection,
            &thala_domain::snapshot::Snapshot::new(
                SnapshotKind::Quota,
                Seq(1),
                SnapshotBody::Quota(quota_base(harness)),
            )
            .unwrap(),
        )
        .unwrap();
    }
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.persona == Persona::Reviewer)
        .unwrap();
    let mut job = Job {
        r#ref: JobRef {
            job: JobId::from("wp7-collect"),
            attempt: 1,
        },
        claim: facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona: stage.persona,
        agent_model: model.clone(),
        shell: Shell::Bash,
        stage_contract_digest: stage.contract_digest(),
        input: InputManifest {
            skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input: None,
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
            child_inputs: BTreeMap::new(),
        },
        reservation: ReservationId::from("wp7-reserve"),
        generation: 0,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: true,
    };
    let ledger = |id: &str, kind| LedgerEntry {
        id: LedgerEntryId::from(id),
        budget: budget.id.clone(),
        reservation: job.reservation.clone(),
        kind,
        amount: Units(1),
        job: None,
        settlement_key: None,
        seq: Seq(0),
    };
    let record = DispatchRecord {
        job: job.clone(),
        estimate: ledger("wp7-estimate", LedgerKind::Estimate),
        reserve: ledger("wp7-reserve", LedgerKind::Reserve),
    };
    let trace = thala_domain::resource::fallback_trace(
        std::slice::from_ref(&model),
        &thala_domain::resource::ResourceFacts {
            subscriptions: vec![],
            api_budget_remaining: Units(200),
            running_jobs_global: 0,
            running_jobs_per_subscription: BTreeMap::new(),
            workspace_capacity: 8,
            subscription_reservations: vec![],
            concurrency_limits: None,
            running_jobs_per_provider: Default::default(),
            provider_of_model: Default::default(),
            capability_tiers: None,
            reviewer_tier_rule: Default::default(),
            reservation_quota_pct: Default::default(),
            policy_slot_caps: Default::default(),
        },
        thala_domain::authorization::ApiFallback::AllowedAfterSubscriptions,
        Units(100),
    );
    assert_eq!(
        write::dispatch_job_with_api_budget_and_trace(
            &connection,
            &record,
            8,
            1000,
            (harness == "pi").then_some("p"),
            (harness == "pi").then_some(Units(100)),
            Some(&trace),
            &pi_provider_mapping(&record.job.agent_model),
        )
        .unwrap(),
        write::DispatchOutcome::Dispatched
    );
    assert!(write::begin_launch(&connection, &job.r#ref, JobIsolation::UidSeparated).unwrap());
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "wp7-runtime".into(),
        pid: 99999999,
        process_start_time: 1,
        process_group_id: 99999999,
        nonce: "wp7-nonce".into(),
    };
    write::launch_job(&connection, &job.r#ref, &envelope, 1000).unwrap();
    write::record_process_tree_exit(&connection, &job.r#ref, "wp7-runtime", "tree_exited").unwrap();
    job.state = JobState::Launched(envelope.clone());
    job.last_runtime_envelope = Some(envelope.clone());
    let home = root.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let launch = LaunchRecord {
        format_version: 1,
        job: job.r#ref.clone(),
        claim: job.claim.clone(),
        stage: job.stage.clone(),
        persona: job.persona,
        kind: LaunchKind::Harness,
        agent_model: model,
        shell: Shell::Bash,
        shell_program: "bash".into(),
        stage_contract_digest: job.stage_contract_digest,
        input_manifest_digest: job.input.digest(),
        skill_list_digest: job.input.skill_list_digest,
        materialized_skills: vec![],
        skill_mount: home.to_string_lossy().into(),
        runtime_instance_id: envelope.runtime_instance_id.clone(),
        nonce: envelope.nonce.clone(),
        isolation: JobIsolation::UidSeparated,
        worktree_path: None,
        job_home: home.to_string_lossy().into(),
        argv: vec![],
        env: BTreeMap::new(),
        uid_gid: None,
        timeout_secs: 60,
        launch_commit: None,
        worktrees_before: BTreeSet::new(),
        seed_digests: BTreeMap::new(),
        checkout_baseline_digest: None,
        build_input: None,
    };
    let runtime = RuntimeRecord {
        format_version: 1,
        job: job.r#ref.clone(),
        envelope: envelope.clone(),
        resolved_agent_model: job.agent_model.clone(),
        process_tree: ProcessTreeRef::ProcessGroup {
            pgid: envelope.process_group_id,
        },
        isolation: JobIsolation::UidSeparated,
        launched_unix: 1000,
    };
    let dir = root.path().join("job-wp7-collect@1");
    fs::create_dir_all(&dir).unwrap();
    crate::envelope_io::write_json_atomic(dir.join("launch.json"), &launch).unwrap();
    crate::envelope_io::write_json_atomic(dir.join("runtime.json"), &runtime).unwrap();
    (root, connection, config, job, launch)
}

fn collect(connection: &Connection, config: &DaemonConfig, job: &Job, now: u64) {
    let git = thala_git::cli::GitCli::open(&config.repo_dir).unwrap();
    let process = crate::platform::unix::process_tree_port(BTreeMap::new());
    harvest_job(connection, config, "wp7-runtime", &git, &process, job, now).unwrap();
    assert!(matches!(
        thala_store::facts::load_jobs(connection, &job.claim)
            .unwrap()
            .into_iter()
            .find(|stored| stored.r#ref == job.r#ref)
            .unwrap()
            .state,
        thala_domain::job::JobState::Terminal { collected: true }
    ));
}

#[test]
fn s17_2_optional_rollout_read_failure_never_prevents_collection() {
    let (root, connection, config, job, launch) = fixture("codex");
    let dir = root.path().join("job-wp7-collect@1");
    fs::write(dir.join("stdout.log"), b"{\"type\":\"thread.started\",\"thread_id\":\"bound\"}\n").unwrap();
    fs::create_dir_all(Path::new(&launch.job_home).join(".codex")).unwrap();
    // An unavailable optional source must not strand terminal collection and reservations.
    std::os::unix::fs::symlink(root.path().join("missing"), Path::new(&launch.job_home).join(".codex/sessions")).unwrap();
    collect(&connection, &config, &job, 3000);
    assert_eq!(connection.query_row("SELECT count(*) FROM subscription_reservations WHERE released_seq IS NULL", [], |row| row.get::<_, i64>(0)).unwrap(), 0);
    assert_eq!(connection.query_row("SELECT count(*) FROM job_usage", [], |row| row.get::<_, i64>(0)).unwrap(), 1);
}

fn forward_wrapper_quota(dir: &Path, launch: &LaunchRecord, launched: u64) {
    let terminal = TerminalRecord {
        format_version: 1, job: launch.job.clone(), runtime_instance_id: launch.runtime_instance_id.clone(), nonce: launch.nonce.clone(),
        exit_code: Some(0), timed_out: false, stragglers_killed: 0, rate_limit_retry_after_secs: None,
        quota_windows: rollout_quota_windows(dir, launch, launched), observed_agent_model: Some(launch.agent_model.clone()), payload: None,
        failure_markers: BTreeSet::new(), used_skills: vec![], skill_usage_reported: false, skills_after: vec![], build_location: None, workspace_check: None,
    };
    crate::envelope_io::write_json_atomic(dir.join("terminal.json"), &terminal).unwrap();
}

#[test]
fn s17_2_real_job_quota_event_updates_snapshot_from_thread_rollout() {
    let (root, connection, config, job, launch) = fixture("codex");
    let dir = root.path().join("job-wp7-collect@1");
    fs::write(dir.join("stdout.log"), b"{\"type\":\"thread.started\",\"thread_id\":\"quota-thread\"}\n{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":12,\"output_tokens\":3}}\n").unwrap();
    let samples: serde_json::Value = serde_json::from_str(include_str!(
        "../fixtures/m4_wp7/codex-token-count-samples.json"
    ))
    .unwrap();
    let mut limits = samples["rate_limits_variants"][0].clone();
    limits["primary"]["used_percent"] = 95.into();
    let sessions = Path::new(&launch.job_home).join(".codex/sessions/2026/10/15");
    fs::create_dir_all(&sessions).unwrap();
    let event = serde_json::json!({"timestamp":"2026-10-15T00:00:00.123Z","type":"event_msg","payload":{"type":"token_count","rate_limits":limits}});
    fs::write(
        sessions.join("rollout-fixture-quota-thread.jsonl"),
        serde_json::to_vec(&event).unwrap(),
    )
    .unwrap();
    forward_wrapper_quota(&dir, &launch, 1000);
    collect(&connection, &config, &job, 1792022410);
    let (_, quotas) = thala_store::facts::load_runtime_agent_observations(&connection).unwrap();
    let quota = quotas
        .iter()
        .find(|quota| quota.agent_model == job.agent_model)
        .unwrap();
    assert_eq!(quota.weekly_remaining_pct, Some(5));
    assert_eq!(quota.weekly_observed_unix, Some(1792022400));
    let usage = thala_store::facts::load_job_usage(&connection, &job.r#ref)
        .unwrap()
        .unwrap();
    assert_eq!(usage.input_tokens, 12);
}

#[test]
fn s17_2_two_jobs_reverse_harvest_does_not_replace_newer_quota() {
    let (root, connection, config, job, launch) = fixture("codex");
    let mut second = job.clone();
    second.r#ref.job = JobId::from("wp7-second");
    second.stage = thala_domain::ids::StageId::from("parallel-review");
    second.reservation = ReservationId::from("wp7-second-reservation");
    let mut second_envelope = second.last_runtime_envelope.clone().unwrap();
    second_envelope.nonce = "second-nonce".into();
    second.state = JobState::Launched(second_envelope.clone());
    second.last_runtime_envelope = Some(second_envelope.clone());
    let mut ready = second.clone();
    ready.state = JobState::Ready;
    ready.last_runtime_envelope = None;
    let entry = |kind| LedgerEntry {
        id: LedgerEntryId::from(format!("second-{kind:?}")),
        budget: BudgetId::from("wp7-claim-budget"),
        reservation: second.reservation.clone(),
        kind,
        amount: Units(1),
        job: None,
        settlement_key: None,
        seq: Seq(0),
    };
    assert_eq!(
        write::dispatch_job(
            &connection,
            &DispatchRecord {
                job: ready,
                estimate: entry(LedgerKind::Estimate),
                reserve: entry(LedgerKind::Reserve)
            },
            8,
            2000
        )
        .unwrap(),
        write::DispatchOutcome::Dispatched
    );
    assert!(write::begin_launch(&connection, &second.r#ref, JobIsolation::UidSeparated).unwrap());
    write::launch_job(&connection, &second.r#ref, &second_envelope, 2000).unwrap();
    write::record_process_tree_exit(&connection, &second.r#ref, "wp7-runtime", "tree_exited")
        .unwrap();
    let dir = root.path().join("job-wp7-second@1");
    fs::create_dir_all(&dir).unwrap();
    let mut second_launch = launch.clone();
    second_launch.job = second.r#ref.clone();
    second_launch.stage = second.stage.clone();
    second_launch.nonce = second_envelope.nonce.clone();
    let mut runtime: RuntimeRecord =
        crate::envelope_io::read_json(root.path().join("job-wp7-collect@1/runtime.json")).unwrap();
    runtime.job = second.r#ref.clone();
    runtime.launched_unix = 2000;
    runtime.envelope = second_envelope;
    crate::envelope_io::write_json_atomic(dir.join("launch.json"), &second_launch).unwrap();
    crate::envelope_io::write_json_atomic(dir.join("runtime.json"), &runtime).unwrap();
    let sessions = Path::new(&launch.job_home).join(".codex/sessions/2026/10/15");
    fs::create_dir_all(&sessions).unwrap();
    for (dir, id, time, used) in [
        (root.path().join("job-wp7-collect@1"), "old", 1000, 20),
        (dir, "new", 2000, 95),
    ] {
        fs::write(
            dir.join("stdout.log"),
            serde_json::to_vec(&serde_json::json!({"type":"thread.started","thread_id":id}))
                .unwrap(),
        )
        .unwrap();
        fs::write(sessions.join(format!("rollout-fixture-{id}.jsonl")),serde_json::to_vec(&serde_json::json!({"timestamp":time,"type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":used,"window_minutes":10080,"resets_at":100000},"secondary":null}}})).unwrap()).unwrap();
    }
    forward_wrapper_quota(&root.path().join("job-wp7-collect@1"), &launch, 1000);
    forward_wrapper_quota(&root.path().join("job-wp7-second@1"), &second_launch, 2000);
    collect(&connection, &config, &second, 3000);
    collect(&connection, &config, &job, 4000);
    let (_, quotas) = thala_store::facts::load_runtime_agent_observations(&connection).unwrap();
    let quota = quotas
        .iter()
        .find(|quota| quota.agent_model == job.agent_model)
        .unwrap();
    assert_eq!(quota.weekly_remaining_pct, Some(5));
    assert_eq!(quota.weekly_observed_unix, Some(2000));
}

#[test]
fn s17_2_delayed_claude_sp4_event_without_time_keeps_launch_ttl() {
    let (root, connection, config, job, _) = fixture("claude");
    let samples: serde_json::Value = serde_json::from_str(include_str!(
        "../fixtures/m4_wp7/claude-stream-samples.json"
    ))
    .unwrap();
    fs::write(
        root.path().join("job-wp7-collect@1/stdout.log"),
        serde_json::to_vec(&samples["events"][0]["event"]).unwrap(),
    )
    .unwrap();
    collect(&connection, &config, &job, 30000);
    let (_, quotas) = thala_store::facts::load_runtime_agent_observations(&connection).unwrap();
    let quota = quotas
        .iter()
        .find(|quota| quota.agent_model == job.agent_model)
        .unwrap();
    assert_eq!(quota.weekly_remaining_pct, None);
    assert_eq!(quota.weekly_observed_unix, Some(1000));
}

#[test]
fn s17_2_rollout_uses_launch_codex_home_and_refuses_ambiguous_or_linked_sources() {
    let (root, _connection, _config, _job, mut launch) = fixture("codex");
    let dir = root.path().join("job-wp7-collect@1");
    fs::write(
        dir.join("stdout.log"),
        b"{\"type\":\"thread.started\",\"thread_id\":\"bound\"}\n",
    )
    .unwrap();
    let home = root.path().join("custom-codex");
    let sessions = home.join("sessions/2026/10/15");
    fs::create_dir_all(&sessions).unwrap();
    launch
        .env
        .insert("CODEX_HOME".into(), home.to_string_lossy().into());
    let event=br#"{"timestamp":2000,"type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":95,"window_minutes":10080,"resets_at":100000},"secondary":null}}}"#;
    let source = sessions.join("rollout-one-bound.jsonl");
    fs::write(&source, event).unwrap();
    let output = read_job_output(&dir, &launch, 1000).unwrap();
    assert_eq!(
        quota_windows_from_stdout("codex", &output, 3000)[0].used_pct,
        Some(95)
    );
    let duplicate = sessions.join("rollout-two-bound.jsonl");
    fs::write(&duplicate, event).unwrap();
    assert!(quota_windows_from_stdout(
        "codex",
        &read_job_output(&dir, &launch, 1000).unwrap(),
        3000
    )
    .is_empty());
    fs::remove_file(duplicate).unwrap();
    fs::remove_file(&source).unwrap();
    let canary_dir = root.path().join("canary");
    fs::create_dir_all(&canary_dir).unwrap();
    let canary = canary_dir.join("rollout-canary-bound.jsonl");
    fs::write(&canary, event).unwrap();
    std::os::unix::fs::symlink(&canary, &source).unwrap();
    assert!(quota_windows_from_stdout(
        "codex",
        &read_job_output(&dir, &launch, 1000).unwrap(),
        3000
    )
    .is_empty());
    fs::remove_file(source).unwrap();
    fs::remove_dir_all(&sessions).unwrap();
    std::os::unix::fs::symlink(&canary_dir, &sessions).unwrap();
    assert!(quota_windows_from_stdout(
        "codex",
        &read_job_output(&dir, &launch, 1000).unwrap(),
        3000
    )
    .is_empty());
}

#[test]
fn s12_settle_overrun_long_stdout_harvest_and_inspect_real_rows() {
    use std::io::Write;
    let (root, connection, config, job, _) = fixture("pi");
    let dir = root.path().join("job-wp7-collect@1");
    let mut log = fs::File::create(dir.join("stdout.log")).unwrap();
    for _ in 0..17000 {
        writeln!(log, "{}", "x".repeat(1024)).unwrap();
    }
    writeln!(log,r#"{{"type":"message_end","message":{{"role":"assistant","model":"m","usage":{{"input":250000,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":250000}}}}}}"#).unwrap();
    drop(log);
    collect(&connection, &config, &job, 2000);
    let row: (i64, i64) = connection
        .query_row(
            "SELECT settled_units,overrun_units FROM job_usage",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(row, (100, 150));
    assert_eq!(
        thala_store::facts::load_api_budget_remaining_by_profile(&connection).unwrap()["p"],
        Units(0)
    );
    let kinds: Vec<String> = connection
        .prepare("SELECT kind FROM budget_ledger WHERE budget_id='api:pi:p:v1' ORDER BY seq")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        kinds,
        vec!["estimate", "reserve", "bind", "usage", "settle", "release"]
    );
    let reply = crate::monitor::server::query(
        &connection,
        &thala_domain::projection::MonitorQuery::Inspect {
            claim: job.claim.clone(),
            target: thala_domain::projection::InspectTarget::Job(job.r#ref.clone()),
        },
        root.path(),
        root.path(),
    );
    let thala_domain::projection::MonitorReply::Inspect(
        thala_domain::projection::InspectView::Job {
            usage: Some(usage),
            trace: Some(trace),
            results,
            ..
        },
    ) = reply
    else {
        panic!("{reply:?}")
    };
    assert_eq!(usage.input_tokens, 250000);
    assert_eq!(trace.selected, Some(job.agent_model.clone()));
    assert!(trace.entered_api);
    assert_eq!(results.len(), 1);
    let text = crate::cli::inspect_job(&config, job.claim.as_ref(), "wp7-collect@1", true).unwrap();
    assert!(text.contains("input 250000"), "{text}");
    assert!(text.contains("選中 pi/m"), "{text}");
    let json =
        crate::cli::inspect_job(&config, job.claim.as_ref(), "wp7-collect@1", false).unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&json).unwrap()["job"]["usage"]["input_tokens"],
        250000
    );

    // A subsequent dispatch uses the overrun-adjusted budget, even on this same tick.
    let mut next = job.clone();
    next.r#ref.job = JobId::from("wp7-next");
    next.state = JobState::Ready;
    next.reservation = ReservationId::from("wp7-next-reserve");
    next.last_runtime_envelope = None;
    let entry = |kind| LedgerEntry {
        id: LedgerEntryId::from(format!("next-{kind:?}")),
        budget: BudgetId::from("wp7-claim-budget"),
        reservation: next.reservation.clone(),
        kind,
        amount: Units(1),
        job: None,
        settlement_key: None,
        seq: Seq(0),
    };
    assert_eq!(
        write::dispatch_job_with_api_budget(
            &connection,
            &DispatchRecord {
                job: next.clone(),
                estimate: entry(LedgerKind::Estimate),
                reserve: entry(LedgerKind::Reserve)
            },
            8,
            2000,
            Some("p"),
            Some(Units(100)),
            &pi_provider_mapping(&next.agent_model),
        )
        .unwrap(),
        write::DispatchOutcome::BudgetExhausted
    );
    let quotas: i64 = connection
        .query_row(
            "SELECT count(*) FROM snapshots WHERE kind='quota'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(quotas, 0);
}

#[test]
fn s17_2_claude_concurrent_jobs_reverse_harvest_without_timestamps() {
    let (root, connection, config, job, launch) = fixture("claude");
    let mut second = job.clone();
    second.r#ref.job = JobId::from("wp7-second");
    second.stage = thala_domain::ids::StageId::from("parallel-review");
    second.reservation = ReservationId::from("wp7-second-reservation");
    let mut second_envelope = second.last_runtime_envelope.clone().unwrap();
    second_envelope.nonce = "second-nonce".into();
    second.state = JobState::Launched(second_envelope.clone());
    second.last_runtime_envelope = Some(second_envelope.clone());
    let mut ready = second.clone();
    ready.state = JobState::Ready;
    ready.last_runtime_envelope = None;
    let entry = |kind| LedgerEntry {
        id: LedgerEntryId::from(format!("second-{kind:?}")),
        budget: BudgetId::from("wp7-claim-budget"),
        reservation: second.reservation.clone(),
        kind,
        amount: Units(1),
        job: None,
        settlement_key: None,
        seq: Seq(0),
    };
    assert_eq!(
        write::dispatch_job(
            &connection,
            &DispatchRecord {
                job: ready,
                estimate: entry(LedgerKind::Estimate),
                reserve: entry(LedgerKind::Reserve)
            },
            8,
            2000
        )
        .unwrap(),
        write::DispatchOutcome::Dispatched
    );
    assert!(write::begin_launch(&connection, &second.r#ref, JobIsolation::UidSeparated).unwrap());
    write::launch_job(&connection, &second.r#ref, &second_envelope, 2000).unwrap();
    write::record_process_tree_exit(&connection, &second.r#ref, "wp7-runtime", "tree_exited")
        .unwrap();
    let dir = root.path().join("job-wp7-second@1");
    fs::create_dir_all(&dir).unwrap();
    let mut second_launch = launch.clone();
    second_launch.job = second.r#ref.clone();
    second_launch.stage = second.stage.clone();
    second_launch.nonce = second_envelope.nonce.clone();
    let mut runtime: RuntimeRecord =
        crate::envelope_io::read_json(root.path().join("job-wp7-collect@1/runtime.json")).unwrap();
    runtime.job = second.r#ref.clone();
    runtime.launched_unix = 2000;
    runtime.envelope = second_envelope;
    crate::envelope_io::write_json_atomic(dir.join("launch.json"), &second_launch).unwrap();
    crate::envelope_io::write_json_atomic(dir.join("runtime.json"), &runtime).unwrap();
    for (dir, used) in [(root.path().join("job-wp7-collect@1"), 0.95), (dir, 0.35)] {
        let samples: serde_json::Value = serde_json::from_str(include_str!("../fixtures/m4_wp7/claude-stream-samples.json")).unwrap();
        let mut event = samples["events"][0]["event"].clone();
        event["rate_limit_info"]["unifiedWindows"]["seven_day"]["utilization"] = used.into();
        event["rate_limit_info"]["unifiedWindows"]["seven_day"]["resetsAt"] = 100000.into();
        fs::write(dir.join("stdout.log"), serde_json::to_vec(&event).unwrap()).unwrap();
    }
    collect(&connection, &config, &second, 3000);
    collect(&connection, &config, &job, 4000);
    let (_, quotas) = thala_store::facts::load_runtime_agent_observations(&connection).unwrap();
    let quota = quotas
        .iter()
        .find(|quota| quota.agent_model == job.agent_model)
        .unwrap();
    assert_eq!(quota.weekly_remaining_pct, Some(5));
    assert_eq!(quota.weekly_observed_unix, Some(2000));
}

fn pi_provider_mapping(
    model: &thala_domain::authorization::AgentModel,
) -> std::collections::BTreeMap<
    thala_domain::authorization::AgentModel,
    thala_domain::measurement::ProviderClassKind,
> {
    if model.harness != "pi" {
        return Default::default();
    }
    std::collections::BTreeMap::from([(
        model.clone(),
        thala_domain::measurement::ProviderClassKind::Classified(thala_domain::trial::ProviderKind::Anthropic),
    )])
}
