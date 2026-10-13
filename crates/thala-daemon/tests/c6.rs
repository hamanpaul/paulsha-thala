#![cfg(feature = "test-support")]

mod common;

use common::monitor::{Fixture, RunningServer};
use std::path::Path;
use thala_domain::projection::{MonitorError, MonitorQuery, MonitorReply};

#[test]
fn c6_corrupt_derived_view_row_isolated_to_that_claim() {
    let fixture = Fixture::new();
    let (healthy_claim, healthy_view) = fixture.seed_claim("monitor-healthy-claim");
    let _server: RunningServer = fixture.start_server();
    let connection = fixture.open_database();
    connection
        .execute(
            "UPDATE derived_views SET view_json = '{' WHERE claim_id = ?1",
            [fixture.claim.as_ref()],
        )
        .expect("corrupt only one persisted monitor view");

    for (label, sql) in [
        (
            "malformed JSON",
            "UPDATE derived_views SET view_json = '{' WHERE claim_id = ?1",
        ),
        (
            "BLOB JSON column",
            "UPDATE derived_views SET view_json = x'7b' WHERE claim_id = ?1",
        ),
        (
            "invalid facts sequence type",
            "UPDATE derived_views SET facts_seq = 'not-a-number' WHERE claim_id = ?1",
        ),
        (
            "invalid derived time type",
            "UPDATE derived_views SET derived_unix = x'01' WHERE claim_id = ?1",
        ),
    ] {
        connection
            .execute(sql, [fixture.claim.as_ref()])
            .unwrap_or_else(|error| panic!("inject {label}: {error}"));
        assert!(
            matches!(
                fixture.request(MonitorQuery::NextStep {
                    claim: fixture.claim.clone()
                }),
                MonitorReply::Error(MonitorError::ViewUnavailable { claim, .. }) if claim == fixture.claim
            ),
            "{label} must be isolated to its claim"
        );
        assert!(
            matches!(
                fixture.request(MonitorQuery::DecisionQueue),
                MonitorReply::DecisionQueue(questions)
                    if questions.len() == healthy_view.questions.len()
            ),
            "DecisionQueue must skip the {label} row"
        );
        assert!(
            matches!(
                fixture.request(MonitorQuery::Status { claim: None }),
                MonitorReply::Status(status)
                    if status.claims.len() == 1 && status.claims[0].claim == healthy_claim
            ),
            "Status must skip the {label} row"
        );
        thala_store::write::persist_derived_view(&connection, &fixture.view)
            .expect("simulate the next Core tick repairing its cached view");
    }

    let mut mismatched_identity = healthy_view.clone();
    mismatched_identity.claim = healthy_claim.clone();
    connection
        .execute(
            "UPDATE derived_views SET view_json = ?1 WHERE claim_id = ?2",
            rusqlite::params![
                serde_json::to_string(&mismatched_identity).expect("serialize mismatched view"),
                fixture.claim.as_ref()
            ],
        )
        .expect("inject a valid JSON row with a mismatched claim identity");
    assert!(matches!(
        fixture.request(MonitorQuery::NextStep {
            claim: fixture.claim.clone()
        }),
        MonitorReply::Error(MonitorError::ViewUnavailable { claim, .. }) if claim == fixture.claim
    ));
    assert!(matches!(
        fixture.request(MonitorQuery::Status { claim: None }),
        MonitorReply::Status(status)
            if status.claims.len() == 1 && status.claims[0].claim == healthy_claim
    ));
    thala_store::write::persist_derived_view(&connection, &fixture.view)
        .expect("simulate the next Core tick repairing its cached view");
    assert_eq!(
        fixture.request(MonitorQuery::NextStep {
            claim: fixture.claim.clone()
        }),
        MonitorReply::NextStep(fixture.view.clone())
    );
}

#[test]
fn c6_one_claim_facts_error_does_not_stop_tick() {
    use std::thread;
    use std::time::Duration;
    use thala_domain::ids::Seq;
    use thala_domain::snapshot::Snapshot;
    use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let config = common::daemon_config(&runtime).expect("injected daemon config");
    let connection = common::launch::open_test_store(&runtime).expect("open fixture store");
    let broken = ClaimFactsBuilder::new("c6-broken-facts").build();
    let mut healthy = ClaimFactsBuilder::new("c6-healthy-facts").build();
    healthy.snapshots = healthy
        .snapshots
        .iter()
        .map(|(kind, snapshot)| {
            (
                *kind,
                Snapshot::new(
                    *kind,
                    Seq(snapshot.observed_seq.0 + 100),
                    snapshot.body.clone(),
                )
                .expect("unique healthy-claim snapshot"),
            )
        })
        .collect();
    healthy.observed_seq = Seq(healthy.observed_seq.0 + 100);
    let broken_id = broken.claim.id.clone();
    let healthy_id = healthy.claim.id.clone();
    write_claim_facts_fixture(&connection, &broken).expect("persist broken-claim fixture");
    write_claim_facts_fixture(&connection, &healthy).expect("persist healthy-claim fixture");
    connection
        .execute_batch("DROP TRIGGER authorization_immutable;")
        .expect("allow controlled on-disk corruption in the fixture database");
    connection
        .execute(
            "UPDATE authorization SET content_json = '{' WHERE claim_id = ?1 AND version = 1",
            [broken_id.as_ref()],
        )
        .expect("inject one malformed authorization row");

    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-c6-facts-isolation")
        .expect("spawn real Core");
    core.wait_for_runtime_identity()
        .expect("Core publishes identity before its first tick");
    let tick_path = Path::new(&config.paths.state_dir).join("core-tick.json");
    while !tick_path.exists() {
        thread::sleep(Duration::from_millis(10));
    }

    let broken_view = thala_store::facts::load_derived_view(&connection, &broken_id)
        .expect("read blocked projection")
        .expect("bad claim still gets a projection");
    let healthy_view = thala_store::facts::load_derived_view(&connection, &healthy_id)
        .expect("read healthy projection")
        .expect("healthy claim continues in the same tick");
    assert_eq!(broken_view.rendered.actions.len(), 1);
    assert!(broken_view.rendered.actions[0].starts_with("目前受阻："));
    assert!(!healthy_view.rendered.actions.is_empty());

    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());
}

#[test]
fn c6_malformed_snapshot_is_not_persisted_and_projection_survives() {
    use std::thread;
    use std::time::{Duration, Instant};
    use thala_domain::digest::Digest;
    use thala_domain::ids::Seq;
    use thala_domain::skill::{SkillListEntry, SkillListSnapshot, SkillValidation};
    use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
    use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let config = common::daemon_config(&runtime).expect("injected daemon config");
    let connection = common::launch::open_test_store(&runtime).expect("open fixture store");
    let facts = ClaimFactsBuilder::new("c6-malformed-snapshot").build();
    let claim = facts.claim.id.clone();
    write_claim_facts_fixture(&connection, &facts).expect("persist claim snapshot history");
    thala_store::write::insert_snapshot_if_changed(
        &connection,
        SnapshotKind::SkillList,
        SnapshotBody::SkillList(SkillListSnapshot {
            entries: vec![SkillListEntry {
                name: "newer-skill-list".into(),
                description: "injected newer valid snapshot".into(),
                digest: Digest::of("newer-skill-list"),
                validation: SkillValidation::Valid,
            }],
            scanned_seq: Seq(100),
        }),
        1_800_000_001,
    )
    .expect("append a newer skill-list observation");
    let corrupted_snapshot: String = connection
        .query_row(
            "SELECT snapshot_id FROM snapshots WHERE kind = 'skill_list' ORDER BY observed_seq DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .expect("read newer skill-list snapshot identity");
    connection
        .execute_batch("DROP TRIGGER snapshots_immutable;")
        .expect("allow isolated corruption in the temporary test database");
    connection
        .execute(
            "UPDATE snapshots SET body_json = '{' WHERE snapshot_id = ?1",
            [&corrupted_snapshot],
        )
        .expect("corrupt the newer global snapshot body");
    let instance = thala_store::write::record_runtime_instance(
        &connection,
        thala_domain::job::RuntimeInstanceSource::Injected,
        "ri-c6-malformed-snapshot",
        1_800_000_002,
    )
    .expect("record Core runtime instance");

    let mut core = common::core_loop::spawn_core(&runtime, &config, &instance.runtime_instance_id)
        .expect("spawn real Core");
    core.wait_for_runtime_identity()
        .expect("Core publishes identity before its first tick");
    let deadline = Instant::now() + Duration::from_secs(10);
    let view = loop {
        let isolated: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM isolated_snapshots WHERE snapshot_id = ?1)",
                [&corrupted_snapshot],
                |row| row.get(0),
            )
            .expect("read snapshot isolation");
        let view = thala_store::facts::load_derived_view(&connection, &claim)
            .expect("read Core projection");
        if isolated {
            if let Some(view) = view {
                break view;
            }
        }
        assert!(
            Instant::now() < deadline,
            "Core did not isolate the bad snapshot"
        );
        thread::sleep(Duration::from_millis(10));
    };
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());

    let recovered = thala_store::facts::load_claim_facts_with_runtime(
        &connection,
        &claim,
        &instance.runtime_instance_id,
        1_800_000_003,
    )
    .expect("Core facts load skips the quarantined snapshot");
    assert!(recovered
        .snapshots
        .get(&SnapshotKind::SkillList)
        .is_some_and(|snapshot| matches!(&snapshot.body, SnapshotBody::SkillList(list) if list.entries.is_empty())));
    assert!(!view.rendered.actions.is_empty());
}

#[test]
fn c6_malformed_global_snapshot_quarantined_all_claims_keep_next_step() {
    use std::thread;
    use std::time::{Duration, Instant};
    use thala_domain::digest::Digest;
    use thala_domain::ids::Seq;
    use thala_domain::skill::{SkillListEntry, SkillListSnapshot, SkillValidation};
    use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
    use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let config = common::daemon_config(&runtime).expect("injected daemon config");
    let connection = common::launch::open_test_store(&runtime).expect("open fixture store");
    let first = ClaimFactsBuilder::new("c6-global-snapshot-a").build();
    let mut second = ClaimFactsBuilder::new("c6-global-snapshot-b").build();
    second.snapshots = second
        .snapshots
        .iter()
        .map(|(kind, snapshot)| {
            (
                *kind,
                thala_domain::snapshot::Snapshot::new(
                    *kind,
                    Seq(snapshot.observed_seq.0 + 100),
                    snapshot.body.clone(),
                )
                .expect("second claim uses a unique snapshot sequence"),
            )
        })
        .collect();
    second.observed_seq = Seq(second.observed_seq.0 + 100);
    let claims = [first.claim.id.clone(), second.claim.id.clone()];
    write_claim_facts_fixture(&connection, &first).expect("persist first claim");
    write_claim_facts_fixture(&connection, &second).expect("persist second claim");
    thala_store::write::insert_snapshot_if_changed(
        &connection,
        SnapshotKind::SkillList,
        SnapshotBody::SkillList(SkillListSnapshot {
            entries: vec![SkillListEntry {
                name: "global-newer-skill".into(),
                description: "injected newer valid global snapshot".into(),
                digest: Digest::of("global-newer-skill"),
                validation: SkillValidation::Valid,
            }],
            scanned_seq: Seq(100),
        }),
        1_800_000_001,
    )
    .expect("append one newer global skill-list observation");
    let corrupted_snapshot: String = connection
        .query_row(
            "SELECT snapshot_id FROM snapshots WHERE kind = 'skill_list' ORDER BY observed_seq DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .expect("read global snapshot identity");
    connection
        .execute_batch("DROP TRIGGER snapshots_immutable;")
        .expect("allow isolated corruption in the temporary test database");
    connection
        .execute(
            "UPDATE snapshots SET body_json = '{' WHERE snapshot_id = ?1",
            [&corrupted_snapshot],
        )
        .expect("corrupt one snapshot shared by both claims");
    let instance = thala_store::write::record_runtime_instance(
        &connection,
        thala_domain::job::RuntimeInstanceSource::Injected,
        "ri-c6-global-snapshot",
        1_800_000_002,
    )
    .expect("record Core runtime instance");

    let mut core = common::core_loop::spawn_core(&runtime, &config, &instance.runtime_instance_id)
        .expect("spawn real Core");
    core.wait_for_runtime_identity()
        .expect("Core publishes identity before its first tick");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let projections = claims
            .iter()
            .map(|claim| thala_store::facts::load_derived_view(&connection, claim))
            .collect::<Result<Vec<_>, _>>()
            .expect("read projections for both claims");
        let isolated: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM isolated_snapshots WHERE snapshot_id = ?1)",
                [&corrupted_snapshot],
                |row| row.get(0),
            )
            .expect("read global snapshot isolation");
        if isolated && projections.iter().all(Option::is_some) {
            for projection in projections.into_iter().flatten() {
                assert!(!projection.rendered.actions.is_empty());
            }
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not quarantine the shared snapshot and project both claims"
        );
        thread::sleep(Duration::from_millis(10));
    }
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());

    let isolation_count: i64 = connection
        .query_row(
            "SELECT count(*) FROM isolated_snapshots WHERE snapshot_id = ?1",
            [&corrupted_snapshot],
            |row| row.get(0),
        )
        .expect("count global snapshot quarantine rows");
    assert_eq!(
        isolation_count, 1,
        "the shared bad snapshot is quarantined once"
    );
    for claim in claims {
        thala_store::facts::load_claim_facts_with_runtime(
            &connection,
            &claim,
            &instance.runtime_instance_id,
            1_800_000_003,
        )
        .expect("the following Core load skips the quarantined global snapshot");
    }
}

#[test]
fn c6_executor_config_corruption_blocks_only_dependent_claim() {
    use std::fs;
    use std::thread;
    use std::time::{Duration, Instant};
    use thala_domain::ids::Seq;
    use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

    let (runtime, mut config, connection, job) = common::launch_recovery::ready_launch_fixture();
    config.tick_interval_ms = 10;
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture provides a fake harness scenario");
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    scenario["stderr"] = serde_json::json!("config invalid");
    scenario["exit_code"] = serde_json::json!(101);
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();
    let instance = thala_store::write::record_runtime_instance(
        &connection,
        thala_domain::job::RuntimeInstanceSource::Injected,
        "ri-c6-config-invalid",
        1_800_000_000,
    )
    .expect("record Core runtime instance");
    let mut wrappers = common::core_loop::launch_fake_ready_job(
        &config,
        &connection,
        &instance.runtime_instance_id,
        &job,
    )
    .expect("launch the fake Codex process");
    assert_eq!(wrappers.len(), 1);
    assert!(wrappers.remove(0).wait().unwrap().success());

    let mut healthy = ClaimFactsBuilder::new("c6-healthy-after-config-invalid").build();
    healthy.snapshots = healthy
        .snapshots
        .iter()
        .map(|(kind, snapshot)| {
            (
                *kind,
                thala_domain::snapshot::Snapshot::new(
                    *kind,
                    Seq(snapshot.observed_seq.0 + 100),
                    snapshot.body.clone(),
                )
                .expect("healthy claim uses a unique snapshot sequence"),
            )
        })
        .collect();
    healthy.observed_seq = Seq(healthy.observed_seq.0 + 100);
    healthy.authorization.allowed_agent_models.clear();
    healthy.resources.subscriptions.clear();
    let healthy_claim = healthy.claim.id.clone();
    write_claim_facts_fixture(&connection, &healthy).expect("persist independent healthy claim");

    let mut core = common::core_loop::spawn_core(&runtime, &config, &instance.runtime_instance_id)
        .expect("spawn real Core");
    core.wait_for_runtime_identity()
        .expect("Core publishes its locked runtime identity");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let collected: bool = connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .unwrap();
        let healthy_view = thala_store::facts::load_derived_view(&connection, &healthy_claim)
            .expect("read independent claim projection");
        if collected && healthy_view.is_some() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not process both claims"
        );
        thread::sleep(Duration::from_millis(10));
    }
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());

    let (failure, acceptance): (Option<String>, Option<String>) = connection
        .query_row(
            "SELECT failure_class, acceptance FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read collected config-invalid result");
    assert_eq!(failure.as_deref(), Some("executor_config"));
    assert_eq!(acceptance.as_deref(), Some("applied"));
    let dependent_view = thala_store::facts::load_derived_view(&connection, &job.claim)
        .expect("read dependent claim projection")
        .expect("dependent claim remains visible");
    assert!(!dependent_view.rendered.actions.is_empty());
    let retried: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM jobs WHERE claim_id = ?1 AND stage_id = ?2
             AND attempt > ?3 AND is_current = 1)",
            rusqlite::params![job.claim.as_ref(), job.stage.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!retried, "executor configuration failure is not retried");
    assert!(
        !thala_store::facts::load_derived_view(&connection, &healthy_claim)
            .expect("read healthy claim projection")
            .expect("healthy claim remains visible")
            .rendered
            .actions
            .is_empty()
    );
}

#[test]
fn c6_timeout_classified_timeout_not_unknown() {
    use std::fs;
    use std::thread;
    use std::time::{Duration, Instant};
    use thala_domain::persona::Persona;

    let (runtime, mut config, connection, job) = common::launch_recovery::ready_launch_fixture();
    config.tick_interval_ms = 10;
    config.job_timeout_secs.insert(Persona::Builder, 1);
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture provides a fake harness scenario");
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    scenario["sleep_ms"] = serde_json::json!(2_000);
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();
    let instance = thala_store::write::record_runtime_instance(
        &connection,
        thala_domain::job::RuntimeInstanceSource::Injected,
        "ri-c6-timeout",
        1_800_000_000,
    )
    .expect("record Core runtime instance");
    let mut wrappers = common::core_loop::launch_fake_ready_job(
        &config,
        &connection,
        &instance.runtime_instance_id,
        &job,
    )
    .expect("launch timeout fixture harness");
    assert_eq!(wrappers.len(), 1);
    assert!(wrappers.remove(0).wait().unwrap().success());

    let runtime_dir = std::path::Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let runtime_record: thala_domain::job::RuntimeRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("runtime.json")).unwrap();
    thala_store::write::record_process_tree_exit(
        &connection,
        &job.r#ref,
        &runtime_record.envelope.runtime_instance_id,
        "tree_exited",
    )
    .expect("persist wrapper's confirmed process-tree exit");

    let mut core = common::core_loop::spawn_core(&runtime, &config, &instance.runtime_instance_id)
        .expect("spawn real Core");
    core.wait_for_runtime_identity()
        .expect("Core publishes its locked runtime identity");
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
            "Core did not collect the timed-out wrapper"
        );
        thread::sleep(Duration::from_millis(10));
    }
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());

    let failure: Option<String> = connection
        .query_row(
            "SELECT failure_class FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("read timeout result");
    assert_eq!(failure.as_deref(), Some("timeout"));
}

#[test]
fn c6_local_gate_completes_when_all_subscriptions_unavailable() {
    use std::path::Path;
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};

    let mut fixture = common::harvest::CoreHarvestFixture::gate("c6-local-gate-unavailable");
    let facts = thala_store::facts::load_claim_facts(&fixture.connection, &fixture.job.claim)
        .expect("load local-gate claim facts");
    assert_eq!(
        fixture.job.agent_model,
        thala_domain::authorization::AgentModel::local_gate()
    );
    let discovered = [HarnessKind::Codex, HarnessKind::Claude, HarnessKind::Agy]
        .into_iter()
        .map(|harness| DiscoveryRecord {
            harness,
            cli_present: false,
            version: None,
            available_models: Vec::new(),
            login: LoginState::Unknown,
            quota_readable: false,
            skill_support: SkillSupport::Unknown,
            signals: Default::default(),
            observed_unix: 1_800_000_001,
            login_failure_valid_until_unix: None,
        })
        .collect();
    let unavailable = Snapshot::new(
        SnapshotKind::AgentCapability,
        thala_domain::ids::Seq(facts.observed_seq.0.saturating_add(100)),
        SnapshotBody::AgentCapability {
            available: Vec::new(),
            discovered,
        },
    )
    .expect("all harnesses are unavailable");
    thala_store::write::insert_snapshot(&fixture.connection, &unavailable)
        .expect("persist unavailable harness observations");

    let scenario = fixture
        .runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .expect("write fake harness scenario");
    let fake_exec_count = fixture
        .runtime
        .fake_harness_env("codex", &scenario)
        .expect("build isolated fake environment")
        .into_iter()
        .find(|(key, _)| key == "THALA_FAKE_EXEC_COUNT")
        .map(|(_, value)| value)
        .expect("fake environment has an execution counter");
    let fake_env = fixture
        .runtime
        .fake_harness_env("codex", &scenario)
        .expect("build isolated fake environment");
    common::launch::add_fake_harness_environment(&mut fixture.config, fake_env);

    common::wp10_harvest::confirm_synthetic_exit(&fixture);
    fixture.collect_with_real_core();

    let (outcome, failure): (String, Option<String>) = fixture
        .connection
        .query_row(
            "SELECT outcome, failure_class FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read completed local-gate result");
    assert_eq!(outcome, "completed");
    assert_eq!(failure, None);
    let evidence_count: i64 = fixture
        .connection
        .query_row(
            "SELECT count(*) FROM evidence WHERE claim_id = ?1",
            [fixture.job.claim.as_ref()],
            |row| row.get(0),
        )
        .expect("count local-gate evidence");
    assert!(
        evidence_count > 0,
        "the local gate result produces evidence"
    );
    assert!(
        !Path::new(&fake_exec_count).exists(),
        "an unavailable harness must not run for a local gate"
    );
}
