#![cfg(feature = "test-support")]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::json;
use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
use thala_domain::authorization::AgentModel;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};
use thala_domain::ids::{BudgetId, JobId, LedgerEntryId, ReservationId, Seq};
use thala_domain::job::{
    InputManifest, Job, JobIsolation, JobRef, JobState, RuntimeInstanceSource, Shell,
};
use thala_domain::persona::Persona;
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

fn harness_name(harness: HarnessKind) -> &'static str {
    match harness {
        HarnessKind::Codex => "codex",
        HarnessKind::Claude => "claude",
        HarnessKind::Agy => "agy",
        HarnessKind::Pi => "pi",
        HarnessKind::Copilot => "copilot",
    }
}

#[test]
fn m5_cop7_harness_kind_copilot_exhaustive_and_fake_run_completes() {
    let encoded = serde_json::to_string(&HarnessKind::Copilot).expect("serialize harness kind");
    assert_eq!(encoded, "\"copilot\"");
    assert_eq!(
        serde_json::from_str::<HarnessKind>(&encoded).expect("deserialize harness kind"),
        HarnessKind::Copilot
    );
    assert_eq!(harness_name(HarnessKind::Copilot), "copilot");

    let runtime = common::TestRuntime::new().expect("create isolated test runtime");
    let scenario = runtime
        .write_scenario(&json!({
            "paid_call": false,
            "copilot_version": "copilot 1.0.59",
            "model_by_harness": {"copilot": "mai-code-1.1-flash"}
        }))
        .expect("write fake Copilot scenario");
    let fake_environment = runtime
        .fake_harness_env("copilot", &scenario)
        .expect("build fake Copilot environment");

    let version = Command::new(env!("CARGO_BIN_EXE_thala-fake-harness"))
        .env_clear()
        .envs(fake_environment.iter().cloned())
        .arg("--version")
        .output()
        .expect("run fake Copilot version command");
    assert!(version.status.success());
    assert_eq!(
        String::from_utf8_lossy(&version.stdout).trim(),
        "copilot 1.0.59"
    );

    let prompt = "copilot private fixture prompt";
    let completed = Command::new(env!("CARGO_BIN_EXE_thala-fake-harness"))
        .env_clear()
        .envs(fake_environment.iter().cloned())
        .args(["-p", prompt])
        .output()
        .expect("run fake Copilot prompt command");
    assert!(completed.status.success());
    let completed_output = format!(
        "{}{}",
        String::from_utf8_lossy(&completed.stdout),
        String::from_utf8_lossy(&completed.stderr)
    );
    assert!(completed_output.contains("\"type\":\"session.start\""));
    assert!(completed_output.contains("mai-code-1.1-flash"));
    assert!(
        !completed_output.contains(prompt),
        "fake output leaked prompt"
    );
    let argv_log = runtime.root.path().join("job-homes/job-test/argv.log");
    let argv_log = fs::read_to_string(argv_log).expect("read fake argv log");
    assert!(!argv_log.contains(prompt), "fake argv log leaked prompt");

    let disabled_scenario = runtime
        .write_scenario(&json!({
            "paid_call": false,
            "stdout": "copilot is disabled by the owner for this month (blocked: non-interactive)",
            "exit_code": 77
        }))
        .expect("write disabled fake Copilot scenario");
    let disabled_environment = runtime
        .fake_harness_env("copilot", &disabled_scenario)
        .expect("build disabled Copilot environment");
    let disabled = Command::new(env!("CARGO_BIN_EXE_thala-fake-harness"))
        .env_clear()
        .envs(disabled_environment.iter().cloned())
        .args(["-p", prompt])
        .output()
        .expect("run disabled fake Copilot command");
    assert_eq!(disabled.status.code(), Some(77));
    let disabled_output = format!(
        "{}{}",
        String::from_utf8_lossy(&disabled.stdout),
        String::from_utf8_lossy(&disabled.stderr)
    );
    assert!(disabled_output.contains("disabled by the owner"));
    assert!(
        !disabled_output.contains(prompt),
        "disabled output leaked prompt"
    );

    let throttled_scenario = runtime
        .write_scenario(&json!({
            "paid_call": false,
            "stdout": "429 rate limit",
            "sleep_ms": 250
        }))
        .expect("write throttled fake Copilot scenario");
    let throttled_environment = runtime
        .fake_harness_env("copilot", &throttled_scenario)
        .expect("build throttled Copilot environment");
    let throttled_output_path = runtime.root.path().join("copilot-429.stdout");
    let throttled_output =
        fs::File::create(&throttled_output_path).expect("create throttled output capture");
    let mut throttled = Command::new(env!("CARGO_BIN_EXE_thala-fake-harness"))
        .env_clear()
        .envs(throttled_environment.iter().cloned())
        .args(["-p", prompt])
        .stdout(Stdio::from(throttled_output))
        .spawn()
        .expect("spawn throttled fake Copilot command");
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let output = fs::read_to_string(&throttled_output_path).unwrap_or_default();
        if output.contains("429 rate limit") {
            assert!(
                throttled
                    .try_wait()
                    .expect("poll throttled command")
                    .is_none(),
                "fake Copilot exited immediately after its 429 response"
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "fake Copilot did not emit its 429 response"
        );
        thread::sleep(Duration::from_millis(5));
    }
    assert!(throttled
        .wait()
        .expect("wait for throttled command")
        .success());

    runtime
        .write_scenario(&json!({
            "paid_call": false,
            "model_by_harness": {"copilot": "mai-code-1.1-flash"}
        }))
        .expect("restore normal fake Copilot scenario");

    let mut config = common::daemon_config(&runtime).expect("build isolated daemon config");
    config.tick_interval_ms = 10;
    let copilot = config
        .harness_tables
        .iter_mut()
        .find(|table| table.harness == HarnessKind::Copilot)
        .expect("shipped Copilot table");
    copilot.dispatch_enabled = true;
    copilot.identity_pointer = Some(thala_daemon::agents::copilot::COPILOT_IDENTITY_POINTER.into());

    let credential =
        std::path::Path::new(&config.paths.credential_source_dir).join("copilot/token");
    fs::create_dir_all(credential.parent().expect("credential parent"))
        .expect("create temporary credential source");
    fs::write(&credential, "github_pat_fake_test_fixture")
        .expect("write disposable fixture credential");
    let fake_environment = runtime
        .fake_harness_env("copilot", &scenario)
        .expect("build Copilot job environment");
    common::launch::add_fake_harness_environment(&mut config, fake_environment);

    let connection = common::launch::open_test_store(&runtime).expect("open fixture store");
    let runtime_instance_id = "ri-m5-copilot-fake";
    thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        runtime_instance_id,
        now_unix(),
    )
    .expect("record fixture runtime instance");
    let head = thala_git::cli::GitCli::open(&runtime.repo_dir)
        .expect("open isolated Git repository")
        .head_commit(&runtime.repo_dir)
        .expect("read isolated Git HEAD")
        .expect("fixture repository has a HEAD");
    let model = AgentModel {
        harness: "copilot".into(),
        model: "mai-code-1.1-flash".into(),
    };
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Copilot,
        unavailable_reason: None,
        cli_present: true,
        version: Some("copilot 1.0.59".into()),
        available_models: vec![model.model.clone()],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::Unknown,
        signals: Default::default(),
        observed_unix: now_unix(),
        login_failure_valid_until_unix: None,
    };
    common::skills::create_skill(
        std::path::Path::new(&runtime.paths.skills_root),
        "paulsha-conventions",
    )
    .expect("create disposable fixture skill");
    let skill_list = thala_daemon::skills::scan_skill_root(
        std::path::Path::new(&runtime.paths.skills_root),
        std::path::Path::new(&runtime.paths.skill_cache_root),
        Seq(0),
    )
    .expect("scan disposable fixture skills");
    let job = install_ready_copilot_job(&connection, head, model, discovery, skill_list);

    let mut wrappers = Vec::new();
    let mut doctor_entries = Vec::new();
    let launch_refresh = thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        runtime_instance_id,
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Copilot, discovery_record(&connection, &job))]),
        &mut doctor_entries,
        &mut wrappers,
        &common::launch::TestProcessTree::new(),
    )
    .expect("launch fake Copilot job");
    assert!(
        launch_refresh.is_empty(),
        "Copilot discovery remained fresh"
    );
    assert_eq!(
        wrappers.len(),
        1,
        "one Copilot job reached launch: doctor={doctor_entries:?}; refusals={:?}",
        thala_store::facts::load_launch_refusals(&connection, &job.claim)
            .expect("read Copilot launch refusals")
    );
    wait_for_wrappers(&mut wrappers);

    let mut core = common::core_loop::spawn_core(&runtime, &config, runtime_instance_id)
        .expect("spawn real Core for collect and harvest");
    core.wait_for_runtime_identity()
        .expect("Core publishes its runtime identity");
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let collected: bool = connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .expect("read Copilot collection state");
        if collected {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not collect fake Copilot job"
        );
        thread::sleep(Duration::from_millis(10));
    }
    core.request_stop().expect("request Core shutdown");
    assert!(core.wait().expect("wait for Core").success());

    let runtime_dir = std::path::Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let terminal: thala_domain::job::TerminalRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("terminal.json"))
            .expect("read collected terminal");
    assert_eq!(terminal.observed_agent_model, Some(job.agent_model.clone()));
    let (outcome, acceptance, mismatch): (String, String, Option<String>) = connection
        .query_row(
            "SELECT outcome, acceptance, mismatch_json FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("read harvested Copilot result");
    assert_eq!(outcome, "completed");
    assert_eq!(acceptance, "applied", "C5 accepted observed Copilot model");
    assert_eq!(mismatch, None);
}

#[test]
#[cfg(unix)]
fn s17_1_copilot_429_hang_harvest_cools_subscription() {
    // F-COP4（審查 #3）：fake copilot 輸出 429 後不退出 → wrapper 逾時 → Core harvest。
    // job 分類仍為 timeout（classify_failure 不變），但 copilot 的限流冷卻投影必須寫入，
    // discovery 不得再把 copilot 列為可派。
    let runtime = common::TestRuntime::new().expect("create isolated test runtime");
    let scenario = runtime
        .write_scenario(&json!({
            "paid_call": false,
            "copilot_version": "copilot 1.0.59",
            "model_by_harness": {"copilot": "mai-code-1.1-flash"},
            "stdout": "429 rate limit",
            "sleep_secs": 30
        }))
        .expect("write hanging 429 fake Copilot scenario");
    let fake_environment = runtime
        .fake_harness_env("copilot", &scenario)
        .expect("build hanging 429 Copilot environment");

    let mut config = common::daemon_config(&runtime).expect("build isolated daemon config");
    config.tick_interval_ms = 10;
    config.job_timeout_secs.insert(Persona::Builder, 1);
    let copilot = config
        .harness_tables
        .iter_mut()
        .find(|table| table.harness == HarnessKind::Copilot)
        .expect("shipped Copilot table");
    copilot.dispatch_enabled = true;
    copilot.identity_pointer = Some(thala_daemon::agents::copilot::COPILOT_IDENTITY_POINTER.into());

    let credential =
        std::path::Path::new(&config.paths.credential_source_dir).join("copilot/token");
    fs::create_dir_all(credential.parent().expect("credential parent"))
        .expect("create temporary credential source");
    fs::write(&credential, "github_pat_fake_test_fixture")
        .expect("write disposable fixture credential");
    common::launch::add_fake_harness_environment(&mut config, fake_environment);

    let connection = common::launch::open_test_store(&runtime).expect("open fixture store");
    let runtime_instance_id = "ri-m5-copilot-429-hang";
    thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        runtime_instance_id,
        now_unix(),
    )
    .expect("record fixture runtime instance");
    let head = thala_git::cli::GitCli::open(&runtime.repo_dir)
        .expect("open isolated Git repository")
        .head_commit(&runtime.repo_dir)
        .expect("read isolated Git HEAD")
        .expect("fixture repository has a HEAD");
    let model = AgentModel {
        harness: "copilot".into(),
        model: "mai-code-1.1-flash".into(),
    };
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Copilot,
        unavailable_reason: None,
        cli_present: true,
        version: Some("copilot 1.0.59".into()),
        available_models: vec![model.model.clone()],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::Unknown,
        signals: Default::default(),
        observed_unix: now_unix(),
        login_failure_valid_until_unix: None,
    };
    common::skills::create_skill(
        std::path::Path::new(&runtime.paths.skills_root),
        "paulsha-conventions",
    )
    .expect("create disposable fixture skill");
    let skill_list = thala_daemon::skills::scan_skill_root(
        std::path::Path::new(&runtime.paths.skills_root),
        std::path::Path::new(&runtime.paths.skill_cache_root),
        Seq(0),
    )
    .expect("scan disposable fixture skills");
    let job = install_ready_copilot_job(&connection, head, model, discovery, skill_list);

    let mut wrappers = Vec::new();
    let mut doctor_entries = Vec::new();
    let launch_refresh = thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        runtime_instance_id,
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Copilot, discovery_record(&connection, &job))]),
        &mut doctor_entries,
        &mut wrappers,
        &common::launch::TestProcessTree::new(),
    )
    .expect("launch hanging 429 Copilot job");
    assert!(
        launch_refresh.is_empty(),
        "Copilot discovery remained fresh"
    );
    assert_eq!(wrappers.len(), 1, "one Copilot job reached launch");
    // 逾時的 wrapper 會被 kill；等它結束後才有 terminal 與確認的程序樹結束。
    wait_for_wrappers(&mut wrappers);

    let mut core = common::core_loop::spawn_core(&runtime, &config, runtime_instance_id)
        .expect("spawn real Core for collect and harvest");
    core.wait_for_runtime_identity()
        .expect("Core publishes its runtime identity");
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let collected: bool = connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .expect("read Copilot collection state");
        if collected {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not collect the timed-out Copilot job"
        );
        thread::sleep(Duration::from_millis(10));
    }
    core.request_stop().expect("request Core shutdown");
    assert!(core.wait().expect("wait for Core").success());

    let runtime_dir = std::path::Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let terminal: thala_domain::job::TerminalRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("terminal.json"))
            .expect("read collected terminal");
    assert!(
        terminal.timed_out,
        "the hung job must be cut off by the job timeout"
    );
    assert!(
        terminal
            .failure_markers
            .contains(&thala_domain::agent::FailureMarker::RateLimited),
        "the 429 printed before the hang must be observed"
    );

    // job 分類維持 timeout（不改 classify_failure）。
    let failure: Option<String> = connection
        .query_row(
            "SELECT failure_class FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("read harvested Copilot timeout result");
    assert_eq!(failure.as_deref(), Some("timeout"));

    // 冷卻投影：copilot 的 subscription 必須帶 rate_limited 冷卻，discovery 不得再派。
    let now = now_unix();
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim)
        .expect("load Copilot claim facts after harvest");
    let cooled = facts
        .resources
        .subscriptions
        .iter()
        .find(|availability| availability.agent_model == job.agent_model)
        .expect("copilot subscription projected after the 429 timeout");
    assert_eq!(cooled.rate_limited_retry_after_secs, Some(3600));
    assert!(
        cooled.valid_until_unix.is_some_and(|until| until > now),
        "cooldown must still be in force: {cooled:?}"
    );
    assert!(
        matches!(
            thala_domain::resource::decide_availability(cooled),
            thala_domain::resource::AvailabilityDecision::WaitingOnly { .. }
        ),
        "a cooling copilot subscription must not be dispatchable"
    );
}

fn install_ready_copilot_job(
    connection: &thala_store::connection::Connection,
    head: thala_domain::ids::CommitId,
    model: AgentModel,
    discovery: DiscoveryRecord,
    mut skill_list: thala_domain::skill::SkillListSnapshot,
) -> Job {
    use thala_domain::ids::StageId;

    let mut facts = ClaimFactsBuilder::development_m3().build();
    facts.authorization.allowed_agent_models = vec![model.clone()];
    facts.authorization.same_uid_opt_in = true;
    facts.authorization.max_concurrent_jobs_global = 8;
    facts
        .plan
        .as_mut()
        .expect("development plan")
        .skill_list_digest = skill_list.list_digest();
    facts
        .plan
        .as_mut()
        .expect("development plan")
        .stages
        .iter_mut()
        .find(|stage| stage.id.as_ref() == "build")
        .expect("builder stage")
        .required_skill_names
        .clear();
    facts
        .plan
        .as_mut()
        .expect("development plan")
        .stages
        .iter_mut()
        .find(|stage| stage.id.as_ref() == "build")
        .expect("builder stage")
        .required_skill_digests
        .clear();

    let mut sequence_seed = 2_166_136_261_u64;
    for byte in facts.claim.id.as_ref().bytes() {
        sequence_seed = (sequence_seed ^ u64::from(byte)).wrapping_mul(16_777_619);
    }
    facts.observed_seq = Seq(sequence_seed % 1_000_000 + 10);
    let prior_snapshots = std::mem::take(&mut facts.snapshots);
    for (index, (kind, snapshot)) in prior_snapshots.into_iter().enumerate() {
        facts.snapshots.insert(
            kind,
            Snapshot::new(
                kind,
                Seq(facts.observed_seq.0 + index as u64 + 1),
                snapshot.body,
            )
            .expect("re-sequence fixture snapshot"),
        );
    }
    skill_list.scanned_seq = facts.observed_seq;
    facts.snapshots.insert(
        SnapshotKind::SkillList,
        Snapshot::new(
            SnapshotKind::SkillList,
            skill_list.scanned_seq,
            SnapshotBody::SkillList(skill_list.clone()),
        )
        .expect("insert scanned skill-list snapshot"),
    );
    facts.merge_queue.current_tip = head.clone();
    if let Some(snapshot) = facts.snapshots.get(&SnapshotKind::GitTargetTip).cloned() {
        let SnapshotBody::GitTargetTip(mut tip) = snapshot.body else {
            panic!("fixture target tip has Git body");
        };
        tip.commit = head;
        facts.snapshots.insert(
            SnapshotKind::GitTargetTip,
            Snapshot::new(
                SnapshotKind::GitTargetTip,
                snapshot.observed_seq,
                SnapshotBody::GitTargetTip(tip),
            )
            .expect("update fixture target tip"),
        );
    }
    facts.snapshots.insert(
        SnapshotKind::AgentCapability,
        Snapshot::new(
            SnapshotKind::AgentCapability,
            facts.observed_seq,
            SnapshotBody::AgentCapability {
                available: vec![model.clone()],
                discovered: vec![discovery],
            },
        )
        .expect("create Copilot capability snapshot"),
    );

    let stage = facts
        .plan
        .as_ref()
        .expect("development plan")
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("build"))
        .cloned()
        .expect("builder stage");
    let skill_list_digest = facts
        .snapshots
        .get(&SnapshotKind::SkillList)
        .and_then(|snapshot| match &snapshot.body {
            SnapshotBody::SkillList(list) => Some(list.list_digest()),
            _ => None,
        })
        .expect("skill-list snapshot");
    let job = Job {
        r#ref: JobRef {
            job: JobId::from("job-m5-copilot-c7"),
            attempt: 1,
        },
        claim: facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona: Persona::Builder,
        agent_model: model,
        shell: if cfg!(windows) {
            Shell::PowerShell
        } else {
            Shell::Bash
        },
        stage_contract_digest: stage.contract_digest(),
        input: InputManifest {
            skill_list_digest,
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input: None,
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
            child_inputs: BTreeMap::new(),
        },
        reservation: ReservationId::from("reservation-m5-copilot-c7"),
        generation: 1,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: true,
    };
    facts.jobs.push(job.clone());

    let budget = Budget::new(
        BudgetId::from("budget-m5-copilot-c7"),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(4),
    )
    .expect("claim budget");
    facts.ledger.extend([
        LedgerEntry {
            id: LedgerEntryId::from("budget-m5-copilot-c7-estimate"),
            budget: budget.id.clone(),
            reservation: job.reservation.clone(),
            kind: LedgerKind::Estimate,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(facts.observed_seq.0 + 1),
        },
        LedgerEntry {
            id: LedgerEntryId::from("budget-m5-copilot-c7-reserve"),
            budget: budget.id.clone(),
            reservation: job.reservation.clone(),
            kind: LedgerKind::Reserve,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(facts.observed_seq.0 + 2),
        },
    ]);
    facts.budgets.push(budget);
    write_claim_facts_fixture(connection, &facts).expect("persist ready Copilot job fixture");
    job
}

fn discovery_record(
    connection: &thala_store::connection::Connection,
    job: &Job,
) -> DiscoveryRecord {
    thala_store::facts::load_claim_facts(connection, &job.claim)
        .expect("load Copilot fixture facts")
        .snapshots
        .get(&SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness == HarnessKind::Copilot)
                .cloned(),
            _ => None,
        })
        .expect("Copilot discovery snapshot")
}

fn wait_for_wrappers(wrappers: &mut [std::process::Child]) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if wrappers.iter_mut().all(|wrapper| {
            wrapper
                .try_wait()
                .expect("poll fake Copilot wrapper")
                .is_some()
        }) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "fake Copilot wrapper did not exit"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time follows Unix epoch")
        .as_secs()
}

#[test]
#[cfg(unix)]
fn s11_12_copilot_wrapper_rejects_missing_empty_and_nonregular_tokens() {
    use std::os::unix::fs::{symlink, PermissionsExt};

    let root = tempfile::tempdir().expect("temporary job HOME");
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docker/harness/copilot-wrapper.sh");
    let recorder = root.path().join("record-copilot");
    fs::write(&recorder, "#!/bin/sh\ntouch \"$HOME/copilot-started\"\n")
        .expect("write recording executable");
    fs::set_permissions(&recorder, fs::Permissions::from_mode(0o700)).unwrap();
    let rewritten = Command::new("sed")
        .arg(format!(
            "s|$harness_root/node_modules/.bin/copilot|{}|g",
            recorder.display()
        ))
        .arg(source)
        .output()
        .expect("replace real Copilot path with recorder");
    assert!(rewritten.status.success(), "Copilot wrapper must exist");
    let wrapper = root.path().join("copilot-wrapper.sh");
    fs::write(&wrapper, rewritten.stdout).unwrap();
    fs::create_dir(root.path().join("copilot")).unwrap();
    let token = root.path().join("copilot/token");
    let symlink_target = root.path().join("fixture-token");
    let secret = concat!("github_", "pat_synthetic_wrapper_test");
    fs::write(&symlink_target, secret).unwrap();

    for case in ["missing", "empty", "newlines", "symlink", "directory"] {
        match case {
            "missing" => {}
            "empty" => fs::write(&token, "").unwrap(),
            "newlines" => fs::write(&token, "\r\n").unwrap(),
            "symlink" => symlink(&symlink_target, &token).unwrap(),
            "directory" => fs::create_dir(&token).unwrap(),
            _ => unreachable!(),
        }
        let output = Command::new("sh")
            .arg(&wrapper)
            .env_clear()
            .env("HOME", root.path())
            .env("PATH", "/usr/bin:/bin")
            .env("COPILOT_GITHUB_TOKEN", secret)
            .output()
            .expect("run wrapper with invalid token file");
        assert_eq!(output.status.code(), Some(78), "case: {case}");
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.starts_with("thala copilot wrapper: config invalid: "));
        assert!(
            stderr.contains("copilot/token"),
            "token rejection for {case}"
        );
        assert!(!stderr.contains(secret), "credential leaked for {case}");
        assert!(!root.path().join("copilot-started").exists());
        if case == "directory" {
            fs::remove_dir(&token).unwrap();
        } else if case != "missing" {
            fs::remove_file(&token).unwrap();
        }
    }
}

#[test]
#[cfg(unix)]
fn s11_12_copilot_wrapper_delivers_prompt_without_leaking_to_logs() {
    use std::os::unix::fs::PermissionsExt;

    let root = tempfile::tempdir().expect("temporary job HOME");
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docker/harness/copilot-wrapper.sh");
    let recorder = root.path().join("record-copilot");
    fs::write(
        &recorder,
        r#"#!/bin/sh
printf '%s\0' "$@" > "$HOME/received-argv"
printf '%s\n' "$COPILOT_GITHUB_TOKEN" "$COPILOT_HOME" "$COPILOT_AUTO_UPDATE" "$GH_CONFIG_DIR" > "$HOME/wrapper-env"
exec "$FAKE_COPILOT_BIN" "$@"
"#,
    )
    .expect("write recording executable");
    fs::set_permissions(&recorder, fs::Permissions::from_mode(0o700)).unwrap();
    let rewritten = Command::new("sed")
        .arg(format!(
            "s|$harness_root/node_modules/.bin/copilot|{}|g",
            recorder.display()
        ))
        .arg(source)
        .output()
        .expect("replace real Copilot path with recorder");
    assert!(rewritten.status.success(), "Copilot wrapper must exist");
    let wrapper = root.path().join("copilot-wrapper.sh");
    fs::write(&wrapper, rewritten.stdout).unwrap();
    fs::create_dir(root.path().join("copilot")).unwrap();
    let token = root.path().join("copilot/token");
    let secret = concat!("github_", "pat_synthetic_wrapper_test");
    fs::write(&token, format!("{secret}\r\n")).unwrap();
    fs::set_permissions(&token, fs::Permissions::from_mode(0o600)).unwrap();

    let prompt_path = root.path().join("prompt with spaces.md");
    let prompt = "  private prompt: 'quotes' $(touch injected) `echo hidden`\nsecond line\n\n";
    fs::write(&prompt_path, prompt).unwrap();
    let output = Command::new("sh")
        .arg(&wrapper)
        .arg("-p")
        .arg(&prompt_path)
        .args(["--model", "mai-code-1.1-flash", "--output-format", "json"])
        .env_clear()
        .current_dir(root.path())
        .env("HOME", root.path())
        .env("FAKE_COPILOT_BIN", env!("CARGO_BIN_EXE_thala-fake-harness"))
        .env("THALA_FAKE_AS", "copilot")
        .env("THALA_FAKE_DEBUG", "1")
        .env("THALA_FAKE_ARGV_LOG", root.path().join("argv.log"))
        .env("PATH", "/usr/bin:/bin")
        .env("COPILOT_HOME", root.path().join("inherited-copilot"))
        .env("COPILOT_AUTO_UPDATE", "true")
        .env("GH_CONFIG_DIR", root.path().join("inherited-gh"))
        .stdin(Stdio::from(fs::File::open(&prompt_path).unwrap()))
        .output()
        .expect("run wrapper with a disposable credential");
    assert!(output.status.success());
    for stream in [&output.stdout, &output.stderr] {
        let text = String::from_utf8_lossy(stream);
        assert!(!text.contains(secret));
        assert!(!text.contains("private prompt:"));
    }
    let recorded = fs::read(root.path().join("received-argv")).unwrap();
    let argv: Vec<_> = recorded.split(|byte| *byte == 0).collect();
    assert_eq!(
        argv,
        [
            b"-p".as_slice(),
            prompt.as_bytes(),
            b"--no-auto-update",
            b"--model",
            b"mai-code-1.1-flash",
            b"--output-format",
            b"json",
            b""
        ]
    );
    assert!(!root.path().join("injected").exists());
    let log = fs::read_to_string(root.path().join("argv.log")).unwrap();
    assert!(!log.contains("private prompt:"));
    assert!(!log.contains(secret));
    let logged: serde_json::Value = serde_json::from_str(log.trim()).unwrap();
    assert_eq!(logged["argv"][0], "-p");
    assert_eq!(logged["argv"][1], "<redacted>");

    let environment = fs::read_to_string(root.path().join("wrapper-env")).unwrap();
    let environment: Vec<_> = environment.lines().collect();
    assert_eq!(environment.len(), 4);
    assert!(environment[0] == secret, "token must come from job HOME");
    assert_eq!(
        std::path::Path::new(environment[1]),
        root.path().join(".copilot")
    );
    assert_eq!(environment[2], "false");
    let gh_config = std::path::Path::new(environment[3]);
    assert!(gh_config.starts_with(root.path()));
    assert!(gh_config.is_dir());
    assert_eq!(fs::read_dir(gh_config).unwrap().count(), 0);
}

#[test]
#[cfg(unix)]
fn s11_12_copilot_wrapper_rejects_prompt_over_single_argument_limit() {
    use std::os::unix::fs::PermissionsExt;

    let root = tempfile::tempdir().expect("temporary job HOME");
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docker/harness/copilot-wrapper.sh");
    let recorder = root.path().join("record-copilot");
    fs::write(&recorder, "#!/bin/sh\ntouch \"$HOME/copilot-started\"\n").unwrap();
    fs::set_permissions(&recorder, fs::Permissions::from_mode(0o700)).unwrap();
    let rewritten = Command::new("sed")
        .arg(format!(
            "s|$harness_root/node_modules/.bin/copilot|{}|g",
            recorder.display()
        ))
        .arg(source)
        .output()
        .expect("replace real Copilot path with recorder");
    assert!(rewritten.status.success(), "Copilot wrapper must exist");
    let wrapper = root.path().join("copilot-wrapper.sh");
    fs::write(&wrapper, rewritten.stdout).unwrap();
    fs::create_dir(root.path().join("copilot")).unwrap();
    fs::write(root.path().join("copilot/token"), "github_pat_synthetic\n").unwrap();

    // Linux MAX_ARG_STRLEN = 131072 含結尾 NUL；本文（含結尾換行）最多 131071 bytes。
    for (len, accepted) in [(131_071usize, true), (131_072, false)] {
        let _ = fs::remove_file(root.path().join("copilot-started"));
        let prompt_path = root.path().join("big-prompt.md");
        let mut body = vec![b'a'; len - 1];
        body.push(b'\n');
        fs::write(&prompt_path, body).unwrap();
        let output = Command::new("sh")
            .arg(&wrapper)
            .arg("-p")
            .arg("/nonexistent/placeholder-prompt.md")
            .env_clear()
            .env("HOME", root.path())
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::from(fs::File::open(&prompt_path).unwrap()))
            .output()
            .expect("run wrapper with a large prompt");
        if accepted {
            assert!(output.status.success(), "len {len}");
            assert!(root.path().join("copilot-started").exists());
        } else {
            assert_eq!(output.status.code(), Some(78), "len {len}");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(stderr.starts_with("thala copilot wrapper: config invalid: "));
            assert!(stderr.contains("prompt"), "{stderr}");
            assert!(!root.path().join("copilot-started").exists());
        }
    }
}

/// 以 argv 記錄器取代真 CLI，並在 job HOME 放入有效 token；prompt 只經 stdin 交付。
#[cfg(unix)]
fn copilot_stdin_prompt_wrapper(root: &std::path::Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let recorder = root.join("record-copilot");
    fs::write(
        &recorder,
        r#"#!/bin/sh
printf '%s\0' "$@" > "$HOME/received-argv"
"#,
    )
    .unwrap();
    fs::set_permissions(&recorder, fs::Permissions::from_mode(0o700)).unwrap();
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docker/harness/copilot-wrapper.sh");
    let rewritten = Command::new("sed")
        .arg(format!(
            "s|$harness_root/node_modules/.bin/copilot|{}|g",
            recorder.display()
        ))
        .arg(source)
        .output()
        .expect("replace real Copilot path with recorder");
    assert!(rewritten.status.success(), "Copilot wrapper must exist");
    let wrapper = root.join("copilot-wrapper.sh");
    fs::write(&wrapper, rewritten.stdout).unwrap();
    fs::create_dir_all(root.join("copilot")).unwrap();
    fs::write(root.join("copilot/token"), "github_pat_synthetic\n").unwrap();
    wrapper
}

#[test]
#[cfg(unix)]
fn s11_12_copilot_wrapper_rejects_empty_stdin_prompt() {
    let root = tempfile::tempdir().expect("temporary job HOME");
    let wrapper = copilot_stdin_prompt_wrapper(root.path());
    let output = Command::new("sh")
        .arg(&wrapper)
        .arg("-p")
        .arg("/nonexistent/placeholder-prompt.md")
        .env_clear()
        .env("HOME", root.path())
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::null())
        .output()
        .expect("run wrapper with empty stdin");
    assert_eq!(output.status.code(), Some(78));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("empty prompt on stdin"), "{stderr}");
    assert!(!root.path().join("received-argv").exists());
}

#[test]
#[cfg(unix)]
fn s11_12_copilot_wrapper_delivers_stdin_prompt_when_argument_path_is_unreadable() {
    let root = tempfile::tempdir().expect("temporary job HOME");
    let wrapper = copilot_stdin_prompt_wrapper(root.path());
    let prompt = "stdin only prompt\nsecond line\n";
    let prompt_path = root.path().join("prompt.md");
    fs::write(&prompt_path, prompt).unwrap();
    let output = Command::new("sh")
        .arg(&wrapper)
        .arg("-p")
        .arg("/nonexistent/placeholder-prompt.md")
        .env_clear()
        .env("HOME", root.path())
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::from(fs::File::open(&prompt_path).unwrap()))
        .output()
        .expect("run wrapper with unreadable prompt path");
    assert!(output.status.success(), "{:?}", output);
    let recorded = fs::read(root.path().join("received-argv")).unwrap();
    let argv: Vec<_> = recorded.split(|byte| *byte == 0).collect();
    assert_eq!(
        argv,
        [
            b"-p".as_slice(),
            prompt.as_bytes(),
            b"--no-auto-update",
            b""
        ]
    );
}

#[test]
#[cfg(unix)]
fn s11_12_copilot_wrapper_version_without_credentials() {
    let root = tempfile::tempdir().expect("temporary wrapper and HOME");
    let wrapper = copilot_version_wrapper(root.path());
    let home = root.path().join("home");
    fs::create_dir(&home).unwrap();

    for (exit, stdout, stderr) in [
        (0, "copilot version-fixture 1.0.92\n", ""),
        (77, "", "copilot is disabled by the owner\n"),
    ] {
        let output = Command::new(&wrapper)
            .arg("--version")
            .env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .env("COPILOT_AUTO_UPDATE", "true")
            .env("VERSION_TEST_EXIT", exit.to_string())
            .output()
            .expect("run production wrapper version without credentials");
        assert_eq!(
            output.status.code(),
            Some(exit),
            "version must reach the CLI before credential/prompt validation: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, stdout.as_bytes());
        assert_eq!(output.stderr, stderr.as_bytes());
        assert_eq!(fs::read_dir(&home).unwrap().count(), 0);
    }

    // A version flag mixed with other arguments must still require credentials.
    for args in [
        vec!["--version", "--help"],
        vec!["--version", "-p", "/unused-prompt"],
        vec!["-p", "/unused-prompt", "--version"],
        vec!["--version", ""],
    ] {
        let output = Command::new(&wrapper)
            .args(&args)
            .env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .output()
            .expect("run wrapper with non-version-only arguments");
        assert_eq!(output.status.code(), Some(78), "argv: {args:?}");
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("copilot/token"));
        assert_eq!(fs::read_dir(&home).unwrap().count(), 0);
    }
}

#[test]
#[cfg(unix)]
fn s11_12_copilot_production_wrapper_version_collection_without_credentials() {
    let root = tempfile::tempdir().expect("temporary version collection");
    let home = root.path().join("home");
    fs::create_dir(&home).unwrap();
    let destination = root.path().join("harness-versions.json");
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let versions_env = repo.join("docker/versions.env");
    // Stub only the external CLIs. Use the shipped manifest and real collector,
    // as prod does, with the real Copilot wrapper in front of its CLI stub.
    let generated = Command::new("python3")
        .arg(repo.join("docker/generate-ci-harness-wrappers.py"))
        .arg("--versions-env")
        .arg(&versions_env)
        .arg("--bin-dir")
        .arg(root.path())
        .env_clear()
        .env("HOME", &home)
        .env("PATH", "/usr/bin:/bin")
        .output()
        .expect("generate offline version stubs for the other harnesses");
    assert!(generated.status.success());
    fs::remove_file(root.path().join("copilot")).unwrap();
    copilot_version_wrapper(root.path());
    let output = Command::new("python3")
        .arg(repo.join("docker/generate-harness-versions.py"))
        .arg("--versions-env")
        .arg(versions_env)
        .arg("--bin-dir")
        .arg(root.path())
        .arg("--output")
        .arg(&destination)
        .env_clear()
        .env("HOME", &home)
        .env("PATH", "/usr/bin:/bin")
        .output()
        .expect("collect version through the production Copilot wrapper");
    assert!(
        output.status.success(),
        "production version collection failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let versions: serde_json::Value =
        serde_json::from_slice(&fs::read(destination).unwrap()).unwrap();
    assert_eq!(versions["copilot"], "copilot version-fixture 1.0.92");
    assert_eq!(fs::read_dir(&home).unwrap().count(), 0);
}

#[cfg(unix)]
fn copilot_version_wrapper(root: &std::path::Path) -> std::path::PathBuf {
    let cli = root.join("copilot-cli-stub");
    write_executable_without_write_fd(
        &cli,
        r#"#!/bin/sh
[ "$#" -eq 2 ] && [ "$1" = "--no-auto-update" ] && [ "$2" = "--version" ] || exit 64
[ "$COPILOT_AUTO_UPDATE" = false ] || exit 65
if [ "${VERSION_TEST_EXIT:-0}" != 0 ]; then
  printf 'copilot is disabled by the owner\n' >&2
  exit "$VERSION_TEST_EXIT"
fi
printf 'copilot version-fixture 1.0.92\n'
"#,
    );
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docker/harness/copilot-wrapper.sh");
    // Replace only the external CLI path; credential and argv handling stay real.
    let wrapper = root.join("copilot");
    write_executable_without_write_fd(
        &wrapper,
        &fs::read_to_string(source).unwrap().replace(
            "$harness_root/node_modules/.bin/copilot",
            cli.to_str().unwrap(),
        ),
    );
    wrapper
}

/// 稍後要 exec 的檔案交由子程序 `/bin/sh` 寫入：本程序從不持有它的寫入 fd，其他測試執行緒
/// fork 的子程序便無從繼承，exec 不會遇到 ETXTBSY（同 `m5_judgment_provider::write_fake_curl`）。
#[cfg(unix)]
fn write_executable_without_write_fd(path: &std::path::Path, content: &str) {
    use std::os::unix::fs::PermissionsExt;

    let status = Command::new("/bin/sh")
        .args([
            "-c",
            "umask 077 && set -C && printf '%s' \"$2\" > \"$1\"",
            "write-executable",
        ])
        .arg(path)
        .arg(content)
        .env_clear()
        .status()
        .expect("spawn executable writer");
    assert!(status.success(), "write executable: {status}");
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).expect("chmod executable");
}

#[test]
#[cfg(unix)]
fn s11_12_copilot_wrapper_has_valid_shell_syntax() {
    let root = tempfile::tempdir().expect("temporary job HOME");
    let output = Command::new("sh")
        .arg("-n")
        .arg(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../docker/harness/copilot-wrapper.sh"),
        )
        .env_clear()
        .env("HOME", root.path())
        .env("PATH", "/usr/bin:/bin")
        .output()
        .expect("check Copilot wrapper syntax");
    assert!(output.status.success(), "Copilot wrapper must parse");
}

#[test]
fn s11_12_copilot_image_dependency_is_pinned_to_sp3_version() {
    let harness_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docker/harness");
    let package: serde_json::Value =
        serde_json::from_slice(&fs::read(harness_dir.join("package.json")).unwrap()).unwrap();
    let lock: serde_json::Value =
        serde_json::from_slice(&fs::read(harness_dir.join("package-lock.json")).unwrap()).unwrap();

    let versions_env = fs::read_to_string(harness_dir.join("../versions.env")).unwrap();
    let expected_version = versions_env
        .lines()
        .find_map(|line| line.strip_prefix("COPILOT_VERSION="))
        .unwrap();
    assert_eq!(package["dependencies"]["@github/copilot"], expected_version);
    assert_eq!(
        package["dependencies"]["@github/copilot-linux-x64"], expected_version,
        "the platform binary must be a direct dependency for npm ci --omit=optional"
    );
    assert_eq!(
        lock["packages"][""]["dependencies"], package["dependencies"],
        "package-lock root dependencies must match package.json"
    );

    let copilot = &lock["packages"]["node_modules/@github/copilot"];
    assert_eq!(copilot["version"], expected_version);
    assert!(copilot["integrity"]
        .as_str()
        .is_some_and(|value| value.starts_with("sha512-")));

    let linux_x64 = &lock["packages"]["node_modules/@github/copilot-linux-x64"];
    assert_eq!(linux_x64["version"], expected_version);
    assert!(linux_x64["integrity"]
        .as_str()
        .is_some_and(|value| value.starts_with("sha512-")));

    let repo = harness_dir.join("../..");
    for (path, prefix) in [
        ("docker/versions.env", "COPILOT_VERSION="),
        ("docker/Dockerfile", "ARG COPILOT_VERSION="),
    ] {
        let contents = fs::read_to_string(repo.join(path)).unwrap();
        let versions: Vec<_> = contents
            .lines()
            .filter_map(|line| line.strip_prefix(prefix))
            .collect();
        assert_eq!(
            versions,
            [expected_version],
            "{path} must agree with both locked npm packages"
        );
    }
}

#[test]
fn s11_12_sp3_spike_records_the_shipped_copilot_decisions() {
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let spikes = fs::read_to_string(repo.join("docs/m5-spikes.md")).unwrap();
    let start = spikes
        .find("## SP3 ")
        .expect("spike doc has an SP3 section");
    let end = spikes[start..]
        .find("## SP4 ")
        .map(|offset| start + offset)
        .expect("SP3 section is followed by SP4");
    let sp3 = &spikes[start..end];

    // 寫回的結論必須與出貨表的實際值一致，否則退化時此測試會紅。
    let table: serde_json::Value = serde_json::from_slice(
        &fs::read(repo.join("crates/thala-daemon/harness/copilot.json")).unwrap(),
    )
    .unwrap();
    let launch_argv: Vec<&str> = table["launch_argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap())
        .collect();
    for flag in [
        "--allow-all-tools",
        "--no-ask-user",
        "--no-auto-update",
        "--output-format",
        "--secret-env-vars",
        "COPILOT_GITHUB_TOKEN",
        "--model",
    ] {
        assert!(
            launch_argv.contains(&flag),
            "launch_argv must contain {flag}"
        );
        assert!(sp3.contains(flag), "SP3 must record {flag}");
    }
    assert!(!launch_argv.contains(&"--deny-tool"));
    assert_eq!(
        table["credential_files"],
        serde_json::json!(["copilot/token"])
    );
    assert_eq!(
        table["models"],
        serde_json::json!(["mai-code-1.1-flash", "mai-code-2"])
    );

    for recorded in [
        "1.0.92",
        "copilot/token",
        "mai-code-1.1-flash",
        "不加 `--deny-tool`",
        "assistant.message:/data/model",
    ] {
        assert!(sp3.contains(recorded), "SP3 must record {recorded}");
    }
    assert!(
        !sp3.contains("建議鎖 **1.0.59**"),
        "SP3 must not keep the pre-implementation lock proposal"
    );
}

#[test]
#[ignore = "requires Docker; WP18 runs the real-harness stage that executes npm ci"]
fn s11_12_copilot_locked_dependencies_install_in_docker_image() {
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let tag = format!(
        "thala-copilot-lockfile-test:{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is after Unix epoch")
            .as_nanos()
    );
    let output = Command::new("docker")
        .current_dir(&repo)
        .args([
            "build",
            "--platform",
            "linux/amd64",
            "--file",
            "docker/Dockerfile",
            "--target",
            "real-harness",
            "--tag",
            &tag,
        ])
        .arg(".")
        .output()
        .expect("run Docker build for the real-harness stage");
    assert!(
        output.status.success(),
        "real-harness Docker build (including npm ci) failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let removed = Command::new("docker")
        .args(["image", "rm", &tag])
        .output()
        .expect("remove the temporary real-harness image");
    assert!(
        removed.status.success(),
        "could not remove temporary Docker image {tag}:\n{}",
        String::from_utf8_lossy(&removed.stderr)
    );
}

#[test]
#[cfg(unix)]
fn s11_12_copilot_image_default_includes_disabled_shipped_table() {
    let root = tempfile::tempdir().expect("temporary output and HOME");
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let destination = root.path().join("daemon.json");
    let output = Command::new("python3")
        .arg(repo.join("docker/generate-default-config.py"))
        .arg(repo.join("crates/thala-daemon/harness"))
        .arg(&destination)
        .env_clear()
        .env("HOME", root.path())
        .env("PATH", "/usr/bin:/bin")
        .output()
        .expect("generate image default configuration");
    assert!(output.status.success());
    let config: serde_json::Value =
        serde_json::from_slice(&fs::read(destination).unwrap()).unwrap();
    let copilot = config["harness_tables"]
        .as_array()
        .unwrap()
        .iter()
        .find(|table| table["harness"] == "copilot")
        .expect("image default must include shipped Copilot table");
    assert_eq!(copilot["dispatch_enabled"], false);
    assert_eq!(
        copilot["models"],
        json!(["mai-code-1.1-flash", "mai-code-2"])
    );
    assert_eq!(copilot["credential_files"], json!(["copilot/token"]));
}

#[test]
#[cfg(unix)]
fn s11_12_copilot_image_default_reports_missing_shipped_table_without_traceback() {
    let root = tempfile::tempdir().expect("temporary output and HOME");
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let harness_dir = root.path().join("harness");
    fs::create_dir(&harness_dir).unwrap();
    for name in ["codex", "claude", "agy", "pi"] {
        fs::copy(
            repo.join(format!("crates/thala-daemon/harness/{name}.json")),
            harness_dir.join(format!("{name}.json")),
        )
        .unwrap();
    }
    let destination = root.path().join("daemon.json");
    let output = Command::new("python3")
        .arg(repo.join("docker/generate-default-config.py"))
        .arg(&harness_dir)
        .arg(&destination)
        .env_clear()
        .env("HOME", root.path())
        .env("PATH", "/usr/bin:/bin")
        .output()
        .expect("generate configuration without shipped Copilot table");
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("Traceback"), "{stderr}");
    assert_eq!(
        stderr,
        format!(
            "generate-default-config: missing shipped harness table: {}\n",
            harness_dir.join("copilot.json").display()
        )
    );
    assert!(
        !destination.exists(),
        "incomplete config must not be written"
    );
}

fn owner_disabled_record(harness: HarnessKind, model: &str, disabled: bool) -> DiscoveryRecord {
    DiscoveryRecord {
        harness,
        cli_present: true,
        version: Some("fake 1.0".into()),
        available_models: if disabled {
            Vec::new()
        } else {
            vec![model.to_owned()]
        },
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: BTreeSet::new(),
        observed_unix: 1_000,
        login_failure_valid_until_unix: None,
        unavailable_reason: disabled
            .then_some(thala_domain::agent::UnavailableReasonKind::OwnerDisabled),
    }
}

fn owner_disabled_facts(
    allowed: Vec<AgentModel>,
    copilot_disabled: bool,
) -> thala_domain::facts::ClaimFacts {
    let mut facts = ClaimFactsBuilder::development_m3().build();
    facts.authorization.allowed_agent_models = allowed;
    facts.resources.subscriptions.clear();
    facts.budgets.push(
        Budget::new(
            BudgetId::from("budget-m5-cop2-owner-disabled"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(10),
        )
        .expect("claim budget"),
    );
    let seq = Seq(facts.observed_seq.0 + 1);
    facts.snapshots.insert(
        SnapshotKind::AgentCapability,
        Snapshot::new(
            SnapshotKind::AgentCapability,
            seq,
            SnapshotBody::AgentCapability {
                available: Vec::new(),
                discovered: vec![
                    owner_disabled_record(HarnessKind::Copilot, "copilot-model", copilot_disabled),
                    owner_disabled_record(HarnessKind::Codex, "codex-model", false),
                ],
            },
        )
        .expect("capability snapshot"),
    );
    facts
}

fn derived_ready_models(facts: &thala_domain::facts::ClaimFacts) -> Vec<AgentModel> {
    let git = thala_testkit::builders::facts_git_for_test(facts);
    let thala_domain::next_step::Derivation::Continue(step) =
        thala_domain::next_step::derive_next_step(
            facts,
            &git,
            &thala_domain::ports::DeterministicFallback,
        )
    else {
        panic!("expected Continue derivation");
    };
    eprintln!("ACTIONS {:?}", step.actions());
    step.actions()
        .iter()
        .filter_map(|action| match action {
            thala_domain::next_step::NextAction::ReadyJob(ready) => Some(ready.agent_model.clone()),
            _ => None,
        })
        .collect()
}

fn cop2_models() -> (AgentModel, AgentModel) {
    (
        AgentModel {
            harness: "copilot".into(),
            model: "copilot-model".into(),
        },
        AgentModel {
            harness: "codex".into(),
            model: "codex-model".into(),
        },
    )
}

#[test]
fn m5_cop2_owner_disabled_copilot_is_skipped_for_codex_without_failure() {
    let (copilot, codex) = cop2_models();
    let enabled = owner_disabled_facts(vec![copilot.clone(), codex.clone()], false);
    assert_eq!(derived_ready_models(&enabled), vec![copilot.clone()]);

    let disabled = owner_disabled_facts(vec![copilot, codex.clone()], true);
    assert_eq!(derived_ready_models(&disabled), vec![codex]);
    let git = thala_testkit::builders::facts_git_for_test(&disabled);
    let thala_domain::next_step::Derivation::Continue(step) =
        thala_domain::next_step::derive_next_step(
            &disabled,
            &git,
            &thala_domain::ports::DeterministicFallback,
        )
    else {
        panic!("expected Continue derivation");
    };
    assert!(
        step.actions()
            .iter()
            .all(|action| matches!(action, thala_domain::next_step::NextAction::ReadyJob(_))),
        "owner_disabled must not create failure or intervention actions: {:?}",
        step.actions()
    );
    assert!(
        step.selection_traces
            .values()
            .all(|trace| trace.skipped.is_empty()),
        "owner_disabled is not a fallback skip failure: {:?}",
        step.selection_traces
    );
}

#[test]
fn m5_cop2_owner_disabled_only_authorized_copilot_yields_no_ready_job_and_no_failure() {
    let (copilot, _) = cop2_models();
    let disabled = owner_disabled_facts(vec![copilot], true);
    assert!(derived_ready_models(&disabled).is_empty());
    let git = thala_testkit::builders::facts_git_for_test(&disabled);
    let thala_domain::next_step::Derivation::Continue(step) =
        thala_domain::next_step::derive_next_step(
            &disabled,
            &git,
            &thala_domain::ports::DeterministicFallback,
        )
    else {
        panic!("expected Continue derivation");
    };
    assert!(
        step.selection_traces
            .values()
            .all(|trace| trace.skipped.is_empty()),
        "owner_disabled is not a fallback skip failure: {:?}",
        step.selection_traces
    );
}

#[test]
fn m5_cop2_launch_recheck_rejects_ready_copilot_job_after_owner_disabled() {
    let (copilot, codex) = cop2_models();
    let recheck = |disabled: bool| {
        let mut facts = owner_disabled_facts(vec![copilot.clone(), codex.clone()], disabled);
        let ready = match &facts.plan {
            Some(plan) => plan
                .stages
                .iter()
                .find(|stage| stage.id.as_ref() == "build")
                .cloned(),
            None => None,
        }
        .expect("builder stage");
        let job = Job {
            r#ref: JobRef {
                job: JobId::from("job-m5-cop2"),
                attempt: 1,
            },
            claim: facts.claim.id.clone(),
            stage: ready.id.clone(),
            persona: Persona::Builder,
            agent_model: copilot.clone(),
            shell: Shell::Bash,
            stage_contract_digest: ready.contract_digest(),
            input: InputManifest {
                skill_list_digest: thala_domain::digest::Digest::of(&"cop2"),
                required_skill_digests: BTreeSet::new(),
                seed_inputs: BTreeMap::new(),
                candidate_input: None,
                ship_candidate_input: None,
                memory_bundle: None,
                expected_build: None,
                child_inputs: BTreeMap::new(),
            },
            reservation: ReservationId::from("reservation-m5-cop2"),
            generation: 1,
            state: JobState::Ready,
            last_runtime_envelope: None,
            current: true,
        };
        facts.jobs.push(job.clone());
        thala_domain::agent::launch_recheck_for(
            &job,
            &facts,
            true,
            true,
            SkillSupport::MaterializedDirectory,
            JobIsolation::UidSeparated,
            true,
            true,
            1_001,
        )
    };
    assert!(recheck(false).agent_model_eligible);
    assert!(!recheck(true).agent_model_eligible);
}

#[test]
#[cfg(unix)]
fn m5_r54_wrapper_replaces_subagent_defaults_with_session_inheritance() {
    let root = tempfile::tempdir().unwrap();
    let wrapper = copilot_stdin_prompt_wrapper(root.path());
    let config_dir = root.path().join(".copilot");
    fs::create_dir(&config_dir).unwrap();
    let settings = config_dir.join("settings.json");
    fs::write(
        &settings,
        r#"{"subagents":{"agents":{"task":{"model":"claude-haiku-4.5"}}}}"#,
    )
    .unwrap();
    fs::write(root.path().join("prompt.md"), "R54 synthetic prompt").unwrap();
    let prompt = fs::File::open(root.path().join("prompt.md")).unwrap();
    let output = Command::new("sh")
        .arg(wrapper)
        .args([
            "-p",
            "/unreadable/prompt.md",
            "--model",
            "mai-code-1.1-flash",
        ])
        .env_clear()
        .env("HOME", root.path())
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::from(prompt))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let settings: serde_json::Value = serde_json::from_slice(&fs::read(settings).unwrap()).unwrap();
    for agent in ["task", "explore", "general-purpose", "code-review"] {
        assert_eq!(
            settings["subagents"]["agents"][agent]["model"], "inherit",
            "{agent} must inherit the authorized session model"
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(config_dir.join("settings.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
}

#[test]
#[cfg(unix)]
fn m5_r54_core_rejects_unauthorized_or_unobservable_subagent_answers() {
    for (child, valid) in [
        (Some("mai-code-1.1-flash"), true),
        (Some("claude-haiku-4.5"), false),
        (None, false),
    ] {
        r54_core_collect_subagent(child, valid);
    }
}

#[cfg(unix)]
fn r54_core_collect_subagent(child_model: Option<&str>, valid: bool) {
    let runtime = common::TestRuntime::new().unwrap();
    let mut child = json!({"type":"assistant.message", "agentId":"task-child", "parentToolCallId":"task-call", "data":{"content":"synthetic child answer"}});
    if let Some(model) = child_model {
        child["data"]["model"] = json!(model);
    }
    let events = [
        json!({"type":"assistant.message","data":{"model":"mai-code-1.1-flash","content":"synthetic main answer"}}),
        json!({"type":"subagent.started","agentId":"task-child","data":{"agentName":"task","modelSelectionSource":"agent_definition_default"}}),
        child,
    ].iter().map(|event| format!("{event}\n")).collect::<String>();
    let scenario = runtime.write_scenario(&json!({"paid_call":false,"stdout":events,"model_by_harness":{"copilot":"mai-code-1.1-flash"}})).unwrap();
    let mut config = common::daemon_config(&runtime).expect("build isolated daemon config");
    config.tick_interval_ms = 10;
    let copilot = config
        .harness_tables
        .iter_mut()
        .find(|table| table.harness == HarnessKind::Copilot)
        .expect("shipped Copilot table");
    copilot.dispatch_enabled = true;
    copilot.identity_pointer = Some(thala_daemon::agents::copilot::COPILOT_IDENTITY_POINTER.into());

    let credential =
        std::path::Path::new(&config.paths.credential_source_dir).join("copilot/token");
    fs::create_dir_all(credential.parent().expect("credential parent"))
        .expect("create temporary credential source");
    fs::write(&credential, "github_pat_fake_test_fixture")
        .expect("write disposable fixture credential");
    let fake_environment = runtime
        .fake_harness_env("copilot", &scenario)
        .expect("build Copilot job environment");
    common::launch::add_fake_harness_environment(&mut config, fake_environment);

    let connection = common::launch::open_test_store(&runtime).expect("open fixture store");
    let runtime_instance_id = "ri-m5-copilot-fake";
    thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        runtime_instance_id,
        now_unix(),
    )
    .expect("record fixture runtime instance");
    let head = thala_git::cli::GitCli::open(&runtime.repo_dir)
        .expect("open isolated Git repository")
        .head_commit(&runtime.repo_dir)
        .expect("read isolated Git HEAD")
        .expect("fixture repository has a HEAD");
    let model = AgentModel {
        harness: "copilot".into(),
        model: "mai-code-1.1-flash".into(),
    };
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Copilot,
        unavailable_reason: None,
        cli_present: true,
        version: Some("copilot 1.0.59".into()),
        available_models: vec![model.model.clone()],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::Unknown,
        signals: Default::default(),
        observed_unix: now_unix(),
        login_failure_valid_until_unix: None,
    };
    common::skills::create_skill(
        std::path::Path::new(&runtime.paths.skills_root),
        "paulsha-conventions",
    )
    .expect("create disposable fixture skill");
    let skill_list = thala_daemon::skills::scan_skill_root(
        std::path::Path::new(&runtime.paths.skills_root),
        std::path::Path::new(&runtime.paths.skill_cache_root),
        Seq(0),
    )
    .expect("scan disposable fixture skills");
    let job = install_ready_copilot_job(&connection, head, model, discovery, skill_list);

    let mut wrappers = Vec::new();
    let mut doctor_entries = Vec::new();
    let launch_refresh = thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        runtime_instance_id,
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Copilot, discovery_record(&connection, &job))]),
        &mut doctor_entries,
        &mut wrappers,
        &common::launch::TestProcessTree::new(),
    )
    .expect("launch fake Copilot job");
    assert!(
        launch_refresh.is_empty(),
        "Copilot discovery remained fresh"
    );
    assert_eq!(
        wrappers.len(),
        1,
        "one Copilot job reached launch: doctor={doctor_entries:?}; refusals={:?}",
        thala_store::facts::load_launch_refusals(&connection, &job.claim)
            .expect("read Copilot launch refusals")
    );
    wait_for_wrappers(&mut wrappers);

    let mut core = common::core_loop::spawn_core(&runtime, &config, runtime_instance_id)
        .expect("spawn real Core for collect and harvest");
    core.wait_for_runtime_identity()
        .expect("Core publishes its runtime identity");
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let collected: bool = connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .expect("read Copilot collection state");
        if collected {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not collect fake Copilot job"
        );
        thread::sleep(Duration::from_millis(10));
    }
    core.request_stop().expect("request Core shutdown");
    assert!(core.wait().expect("wait for Core").success());

    let runtime_dir = std::path::Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let terminal: thala_domain::job::TerminalRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("terminal.json"))
            .expect("read collected terminal");
    assert_eq!(
        terminal.observed_agent_model,
        valid.then(|| job.agent_model.clone())
    );
    if !valid {
        assert!(terminal
            .failure_markers
            .contains(&thala_domain::agent::FailureMarker::OutputUnparseable));
    }
    let (outcome, acceptance, mismatch, failure): (String, String, Option<String>, Option<String>) = connection
        .query_row(
            "SELECT outcome, acceptance, mismatch_json, failure_class FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .expect("read harvested Copilot result");
    assert_eq!(outcome, if valid { "completed" } else { "failed" });
    assert_eq!(acceptance, "applied", "C5 accepted observed Copilot model");
    assert_eq!(mismatch, None);
    assert_eq!(
        failure.as_deref(),
        if valid { None } else { Some("output_invalid") }
    );
}
