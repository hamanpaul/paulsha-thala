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
            source: None,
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
            // 讀取只解析每個 kind 最後採用的列（#105）；Core 之後會追加較新的 skill_list，
            // 故把壞列的 observed_seq 拉到遠大於序號計數器，確保它仍是最新一列。
            "UPDATE snapshots SET body_json = '{', observed_seq = 1099511627776 WHERE snapshot_id = ?1",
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
fn c6_missing_cli_marks_doctor_other_harness_continues() {
    use std::thread;
    use std::time::{Duration, Instant};
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_domain::authorization::AgentModel;
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
    use thala_domain::ids::{BudgetId, Seq};
    use thala_domain::resource::SubscriptionAvailability;
    use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
    use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

    let runtime = common::TestRuntime::new().expect("isolated Core runtime");
    let mut config = common::daemon_config(&runtime).expect("injected daemon config");
    config.tick_interval_ms = 10;
    let connection = common::launch::open_test_store(&runtime).expect("open fixture store");
    let head = thala_git::cli::GitCli::open(&runtime.repo_dir)
        .expect("open fixture repository")
        .head_commit(&runtime.repo_dir)
        .expect("read fixture HEAD")
        .expect("fixture repository has an initial commit");
    let observed_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock follows Unix epoch")
        .as_secs()
        .saturating_sub(60);
    let codex_missing = DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: false,
        version: None,
        available_models: Vec::new(),
        login: LoginState::Unknown,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix,
        login_failure_valid_until_unix: None,
    };
    let claude_available = DiscoveryRecord {
        harness: HarnessKind::Claude,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fake-claude".into()),
        available_models: vec!["claude-haiku-5-5".into()],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix,
        login_failure_valid_until_unix: None,
    };

    let mut claims = Vec::new();
    for (claim_id, harness, model_name, sequence_bump) in [
        ("c6-missing-codex", "codex", "gpt-6-luna", 0),
        ("c6-healthy-claude", "claude", "claude-haiku-5-5", 100),
    ] {
        let mut facts = ClaimFactsBuilder::new(claim_id).build();
        let model = AgentModel {
            harness: harness.into(),
            model: model_name.into(),
        };
        facts.authorization.allowed_agent_models = vec![model.clone()];
        facts.authorization.same_uid_opt_in = true;
        facts.authorization.max_concurrent_jobs_global = 4;
        facts.authorization.max_concurrent_jobs_per_subscription = 4;
        facts.budgets.push(
            Budget::new(
                BudgetId::from(format!("budget-{claim_id}")),
                BudgetScope::Claim,
                BudgetOwner::Claim(facts.claim.id.clone()),
                Units(100),
            )
            .expect("fixture claim budget"),
        );
        facts.merge_queue.current_tip = head.clone();
        facts
            .gate_sources
            .values_mut()
            .for_each(|source| *source = head.clone());
        let target = facts
            .snapshots
            .get(&SnapshotKind::GitTargetTip)
            .expect("fixture target snapshot");
        let SnapshotBody::GitTargetTip(mut target_tip) = target.body.clone() else {
            panic!("fixture target has declared snapshot body");
        };
        target_tip.commit = head.clone();
        facts.snapshots.insert(
            SnapshotKind::GitTargetTip,
            Snapshot::new(
                SnapshotKind::GitTargetTip,
                Seq(target.observed_seq.0 + sequence_bump),
                SnapshotBody::GitTargetTip(target_tip),
            )
            .expect("fixture target snapshot matches its kind"),
        );
        if sequence_bump > 0 {
            facts.observed_seq = Seq(facts.observed_seq.0 + sequence_bump);
            facts.snapshots = facts
                .snapshots
                .iter()
                .map(|(kind, snapshot)| {
                    (
                        *kind,
                        Snapshot::new(
                            *kind,
                            Seq(snapshot.observed_seq.0 + sequence_bump),
                            snapshot.body.clone(),
                        )
                        .expect("claim snapshot has unique facts sequence"),
                    )
                })
                .collect();
        }
        facts.snapshots.insert(
            SnapshotKind::AgentCapability,
            Snapshot::new(
                SnapshotKind::AgentCapability,
                Seq(facts.observed_seq.0 + 1),
                SnapshotBody::AgentCapability {
                    available: vec![model.clone()],
                    discovered: vec![codex_missing.clone(), claude_available.clone()],
                },
            )
            .expect("claim capability snapshot matches its kind"),
        );
        let claim = facts.claim.id.clone();
        let plan = facts.plan.as_ref().expect("fixture has a plan").clone();
        write_claim_facts_fixture(&connection, &facts).expect("persist claim fixture");
        let next_seq: i64 = connection
            .query_row(
                "SELECT next FROM sequence WHERE name = 'facts'",
                [],
                |row| row.get(0),
            )
            .expect("read next facts sequence");
        let adoption_id = thala_domain::ids::DecisionId::from(format!("{claim_id}-adopt"));
        thala_store::write::insert_decision(
            &connection,
            &thala_domain::decision::Decision {
                id: adoption_id.clone(),
                claim: Some(claim.clone()),
                kind: thala_domain::decision::DecisionKind::PlanAdopted {
                    plan: plan.id.clone(),
                    revision: plan.revision,
                    plan_review: None,
                },
                seq: Seq(u64::try_from(next_seq).unwrap()),
            },
        )
        .expect("persist plan adoption");
        thala_store::write::adopt_plan(&connection, &plan.id, plan.revision, &adoption_id, &|_| {
            true
        })
        .expect("adopt plan for the Core");
        claims.push((claim, model));
    }

    thala_store::write::insert_snapshot_if_changed(
        &connection,
        SnapshotKind::AgentCapability,
        SnapshotBody::AgentCapability {
            available: vec![claims[0].1.clone(), claims[1].1.clone()],
            discovered: vec![codex_missing, claude_available],
        },
        observed_unix,
    )
    .expect("persist missing Codex and healthy Claude discovery");
    for (model, credential_ok, cli_present, valid_until_unix) in [
        (&claims[0].1, false, false, None),
        (
            &claims[1].1,
            true,
            true,
            Some(observed_unix.saturating_sub(1)),
        ),
    ] {
        thala_store::write::insert_snapshot_if_changed(
            &connection,
            SnapshotKind::Quota,
            SnapshotBody::Quota(SubscriptionAvailability {
                subscription: model.harness.clone(),
                agent_model: model.clone(),
                weekly_remaining_pct: None,
                five_hour_exhausted: false,
                rate_limited_retry_after_secs: None,
                weekly_reset_unix: None,
                five_hour_reset_unix: None,
                credential_ok,
                cli_present,
                observed_unix: Some(observed_unix),
                valid_until_unix,
                weekly_observed_unix: None,
                five_hour_observed_unix: None,
            }),
            observed_unix,
        )
        .expect("persist harness availability");
    }
    thala_store::write::record_runtime_instance(
        &connection,
        thala_domain::job::RuntimeInstanceSource::Injected,
        "ri-c6-missing-cli",
        observed_unix,
    )
    .expect("record Core runtime instance");

    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-c6-missing-cli")
        .expect("spawn real Core");
    core.wait_for_runtime_identity()
        .expect("Core publishes runtime identity");
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let codex_view = thala_store::facts::load_derived_view(&connection, &claims[0].0)
            .expect("read Codex claim view");
        let claude_jobs = thala_store::facts::load_jobs(&connection, &claims[1].0)
            .expect("read Claude claim jobs");
        if codex_view.as_ref().is_some_and(|view| {
            view.rendered
                .actions
                .iter()
                .any(|action| action.contains("目前受阻：沒有可用的 agent model"))
        }) && claude_jobs.iter().any(|job| {
            job.current
                && job.agent_model.harness == "claude"
                && matches!(job.state, thala_domain::job::JobState::Ready)
        }) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not block the missing Codex claim while dispatching Claude; codex_view={codex_view:#?}; claude_jobs={claude_jobs:#?}; claude_view={:#?}; codex_resources={:#?}; codex_snapshots={:#?}",
            thala_store::facts::load_derived_view(&connection, &claims[1].0)
                .expect("read Claude claim view"),
            thala_store::facts::load_claim_facts(&connection, &claims[0].0)
                .expect("read Codex facts")
                .resources,
            thala_store::facts::load_claim_facts(&connection, &claims[0].0)
                .expect("read Codex facts")
                .snapshots
        );
        thread::sleep(Duration::from_millis(10));
    }
    let status = thala_store::facts::load_runtime_status(&connection, observed_unix)
        .expect("load Core runtime status");
    assert!(status.agents.iter().any(|agent| {
        agent.agent_model.harness == "codex"
            && agent.decision == thala_domain::resource::AvailabilityDecision::UnavailableDoctor
    }));
    assert!(status.agents.iter().any(|agent| {
        agent.agent_model.harness == "claude"
            && agent.decision == thala_domain::resource::AvailabilityDecision::AvailableQuotaUnknown
    }));
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());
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
            source: None,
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
            // 讀取只解析每個 kind 最後採用的列（#105）；Core 之後會追加較新的 skill_list，
            // 故把壞列的 observed_seq 拉到遠大於序號計數器，確保它仍是最新一列。
            "UPDATE snapshots SET body_json = '{', observed_seq = 1099511627776 WHERE snapshot_id = ?1",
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
            unavailable_reason: None,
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

#[test]
fn c6_7_ready_local_gate_runs_through_daemon_and_real_core_without_paid_cli_calls() {
    use std::thread;
    use std::time::{Duration, Instant};

    let mut fixture = common::wp10_core::ready_local_gate_fixture("c6-7-real-local-gate");
    let scenario = fixture
        .runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .expect("write isolated fake CLI scenario");
    let fake_env = fixture
        .runtime
        .fake_harness_env("codex", &scenario)
        .expect("build fake CLI counters");
    let exec_count = fake_env
        .iter()
        .find(|(key, _)| key == "THALA_FAKE_EXEC_COUNT")
        .map(|(_, value)| value.clone())
        .expect("fake CLI execution counter");
    let paid_count = fake_env
        .iter()
        .find(|(key, _)| key == "THALA_FAKE_PAID_COUNT")
        .map(|(_, value)| value.clone())
        .expect("fake CLI paid-call counter");
    common::launch::add_fake_harness_environment(&mut fixture.config, fake_env);
    let mut daemon = common::daemon::spawn_daemon(&fixture.runtime, &fixture.config)
        .expect("spawn real daemon with Core supervision");
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let collected: bool = fixture
            .connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
                |row| row.get(0),
            )
            .expect("read gate collection state");
        let evidence_count: i64 = fixture
            .connection
            .query_row(
                "SELECT count(*) FROM evidence WHERE origin_job_id = ?1 AND origin_attempt = ?2
                   AND producer_kind = 'gate'",
                rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
                |row| row.get(0),
            )
            .expect("read gate evidence count");
        if collected && evidence_count > 0 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "daemon launch and Core harvest did not finish"
        );
        if let Some(status) = daemon.try_wait().expect("poll real daemon") {
            panic!(
                "daemon exited before local-gate harvest: {status}\n{}",
                common::daemon::stderr_text(&daemon)
            );
        }
        thread::sleep(Duration::from_millis(10));
    }
    let (outcome, failure): (String, Option<String>) = fixture
        .connection
        .query_row(
            "SELECT outcome, failure_class FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read local-gate result");
    assert_eq!(outcome, "completed");
    assert_eq!(failure, None);
    assert!(
        !std::path::Path::new(&exec_count).exists(),
        "local gate must not launch a harness"
    );
    assert!(
        !std::path::Path::new(&paid_count).exists(),
        "local gate must not make a paid call"
    );
    daemon.kill().expect("stop the guarded daemon");
    daemon.wait().expect("wait for daemon shutdown");
}

/// The rendered view of a claim blocked by `NoEligibleAgentModel`: the blocked action, then the
/// `ResolveBlocked` question the domain derives from the same reason.
fn no_agent_model_actions() -> Vec<String> {
    vec![
        "目前受阻：沒有可用的 agent model".to_owned(),
        "請主 agent 處理阻塞：沒有可用的 agent model".to_owned(),
    ]
}

/// Rows of `sql` as one line per row, each cell in `Debug` form. Query failures are reported in
/// place of the rows, so a diagnostic never hides the timeout it is explaining.
fn c6_1_query_rows(
    connection: &thala_store::connection::Connection,
    sql: &str,
    params: &[&str],
) -> String {
    let run = || -> rusqlite::Result<Vec<String>> {
        let mut statement = connection.prepare(sql)?;
        let columns = statement.column_count();
        let rows = statement.query_map(rusqlite::params_from_iter(params.iter()), |row| {
            let mut cells = Vec::with_capacity(columns);
            for index in 0..columns {
                cells.push(format!(
                    "{:?}",
                    row.get::<_, rusqlite::types::Value>(index)?
                ));
            }
            Ok(cells.join(" | "))
        })?;
        rows.collect()
    };
    match run() {
        Ok(lines) if lines.is_empty() => "<no rows>".to_owned(),
        Ok(lines) => lines.join("\n"),
        Err(error) => format!("<query failed: {error}>"),
    }
}

/// Everything c6_1 needs to explain a timeout: both NextStep replies, the derived views and job rows
/// of both claims, the discovery snapshot each claim sees, and the daemon's stderr (the Core writes
/// to the same log). Printed with the panic so the next CI run names the state that never arrived.
fn c6_1_timeout_diagnostics(
    connection: &thala_store::connection::Connection,
    blocked: &thala_domain::ids::ClaimId,
    healthy: &thala_domain::ids::ClaimId,
    blocked_reply: &str,
    healthy_reply: &str,
    daemon_stderr: &str,
) -> String {
    use std::fmt::Write as _;
    use thala_domain::snapshot::SnapshotKind;

    let mut out = String::new();
    let _ = writeln!(out, "--- blocked claim NextStep reply: {blocked_reply}");
    let _ = writeln!(out, "--- healthy claim NextStep reply: {healthy_reply}");
    let blocked_id: &str = blocked.as_ref();
    let healthy_id: &str = healthy.as_ref();
    let claims = [blocked_id, healthy_id];
    let _ = writeln!(
        out,
        "--- jobs (job_id | attempt | claim | stage | harness | model | state | is_current | terminal_collected):\n{}",
        c6_1_query_rows(
            connection,
            "SELECT job_id, attempt, claim_id, stage_id, agent_harness, agent_model, state, \
             is_current, terminal_collected FROM jobs WHERE claim_id IN (?1, ?2) ORDER BY claim_id, created_seq",
            &claims,
        )
    );
    let _ = writeln!(
        out,
        "--- job_results:\n{}",
        c6_1_query_rows(
            connection,
            "SELECT job_id, attempt, outcome, failure_class FROM job_results WHERE job_id IN \
             (SELECT job_id FROM jobs WHERE claim_id IN (?1, ?2))",
            &claims,
        )
    );
    let _ = writeln!(
        out,
        "--- derived_views:\n{}",
        c6_1_query_rows(
            connection,
            "SELECT claim_id, facts_seq, view_json FROM derived_views WHERE claim_id IN (?1, ?2)",
            &claims,
        )
    );
    for (label, claim) in [("blocked", blocked), ("healthy", healthy)] {
        let discovery = match thala_store::facts::load_claim_facts(connection, claim) {
            Ok(facts) => facts
                .snapshots
                .get(&SnapshotKind::AgentCapability)
                .map(|snapshot| format!("{:?}", snapshot.body))
                .unwrap_or_else(|| "<no AgentCapability snapshot>".to_owned()),
            Err(error) => format!("<load failed: {error:?}>"),
        };
        let _ = writeln!(
            out,
            "--- {label} claim AgentCapability snapshot: {discovery}"
        );
    }
    let _ = writeln!(out, "--- daemon stderr:\n{daemon_stderr}");
    out
}

#[test]
fn c6_1_unavailable_claim_is_exactly_blocked_while_independent_ready_job_finishes() {
    use std::thread;
    use std::time::{Duration, Instant};
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
    use thala_domain::ids::{BudgetId, Seq};
    use thala_domain::projection::{MonitorQuery, MonitorReply};
    use thala_domain::snapshot::Snapshot;
    use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

    let (runtime, config, connection, healthy_job) =
        common::launch_recovery::ready_launch_fixture_with_valid_gates();
    let head = thala_git::cli::GitCli::open(runtime.repo_dir.clone())
        .expect("open fixture Git repository")
        .head_commit(&runtime.repo_dir)
        .expect("read fixture HEAD")
        .expect("fixture repository has an initial commit");
    // A scaffold claim: the gate records are store-wide, so a development plan's ship-required gates
    // would reach the healthy claim too, and that plan has no pins for them.
    let mut blocked = ClaimFactsBuilder::new("claim-c6-1-no-agent").build();
    blocked.authorization.allowed_agent_models.clear();
    blocked.authorization.same_uid_opt_in = true;
    common::launch_recovery::make_gate_configuration_valid(&mut blocked, &runtime, &head)
        .expect("blocked claim gets a valid gate configuration");
    blocked.observed_seq = Seq(blocked.observed_seq.0 + 100);
    blocked.snapshots = blocked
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
                .expect("blocked claim gets distinct snapshot identities"),
            )
        })
        .collect();
    blocked.budgets.push(
        Budget::new(
            BudgetId::from("budget-c6-1-no-agent"),
            BudgetScope::Claim,
            BudgetOwner::Claim(blocked.claim.id.clone()),
            Units(100),
        )
        .expect("blocked claim has dispatch capacity"),
    );
    let blocked_claim = blocked.claim.id.clone();
    write_claim_facts_fixture(&connection, &blocked).expect("persist unavailable-model claim");

    let mut daemon = common::daemon::spawn_daemon(&runtime, &config)
        .expect("spawn real daemon with Core and launch manager");
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut observed_blocked = false;
    loop {
        let collected: bool = connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![healthy_job.r#ref.job.as_ref(), healthy_job.r#ref.attempt],
                |row| row.get(0),
            )
            .expect("read independent job state");
        let response = common::wp10_core::request(
            &runtime.paths.monitor_endpoint,
            MonitorQuery::NextStep {
                claim: blocked_claim.clone(),
            },
        );
        if let Ok(MonitorReply::NextStep(view)) = &response {
            observed_blocked = view.rendered.actions == no_agent_model_actions();
        }
        if collected && observed_blocked {
            break;
        }
        if Instant::now() >= deadline {
            let healthy_reply = common::wp10_core::request(
                &runtime.paths.monitor_endpoint,
                MonitorQuery::NextStep {
                    claim: healthy_job.claim.clone(),
                },
            );
            let diagnostics = c6_1_timeout_diagnostics(
                &connection,
                &blocked_claim,
                &healthy_job.claim,
                &format!("{response:?}"),
                &format!("{healthy_reply:?}"),
                &common::daemon::stderr_text(daemon.child()),
            );
            panic!(
                "healthy job or exact blocked view did not arrive \
                 (collected={collected}, observed_blocked={observed_blocked})\n{diagnostics}"
            );
        }
        if let Some(status) = daemon.try_wait().expect("poll real daemon") {
            panic!("daemon exited before C6 isolation assertions: {status}");
        }
        thread::sleep(Duration::from_millis(10));
    }
    let (outcome, failure): (String, Option<String>) = connection
        .query_row(
            "SELECT outcome, failure_class FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![healthy_job.r#ref.job.as_ref(), healthy_job.r#ref.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("independent ready job produced a result");
    assert!(matches!(outcome.as_str(), "completed" | "failed"));
    assert!(failure.is_none() || failure.as_deref() == Some("output_invalid"));
    let final_reply = common::wp10_core::request(
        &runtime.paths.monitor_endpoint,
        MonitorQuery::NextStep {
            claim: blocked_claim,
        },
    )
    .expect("monitor answers for the blocked claim");
    assert!(matches!(
        final_reply,
        MonitorReply::NextStep(view)
            if view.rendered.actions == no_agent_model_actions()
    ));
    daemon.kill().expect("stop guarded daemon");
    daemon.wait().expect("wait for daemon shutdown");
}

use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn c6_7_r11_argv_log_proves_local_gate_makes_no_harness_invocations() {
    use std::fs;
    use std::thread;
    use std::time::{Duration, Instant};
    use thala_domain::agent::{HarnessCommandKind, HarnessKind};
    use thala_domain::snapshot::{SnapshotBody, SnapshotKind};

    let mut fixture = common::wp10_core::ready_local_gate_fixture("c6-7-real-local-gate");
    let expected_gate_command = if cfg!(windows) { "exit 0" } else { "true" };
    assert_eq!(
        fixture.gate_command, expected_gate_command,
        "the local gate fixture uses a command supported by the platform shell"
    );
    let scenario = fixture
        .runtime
        .write_scenario(&serde_json::json!({
            "paid_call": false,
            "version": "wp10-c6-7-startup-discovery"
        }))
        .expect("write isolated fake CLI scenario");
    let fake_env = fixture
        .runtime
        .fake_harness_env("codex", &scenario)
        .expect("build fake CLI counters");
    let exec_count = fake_env
        .iter()
        .find(|(key, _)| key == "THALA_FAKE_EXEC_COUNT")
        .map(|(_, value)| value.clone())
        .expect("fake CLI execution counter");
    let paid_count = fake_env
        .iter()
        .find(|(key, _)| key == "THALA_FAKE_PAID_COUNT")
        .map(|(_, value)| value.clone())
        .expect("fake CLI paid-call counter");
    let argv_log = fake_env
        .iter()
        .find(|(key, _)| key == "THALA_FAKE_ARGV_LOG")
        .map(|(_, value)| value.clone())
        .expect("fake CLI argv log");
    std::fs::create_dir_all(Path::new(&argv_log).parent().unwrap())
        .expect("create isolated argv log directory");
    common::launch::add_fake_harness_environment(&mut fixture.config, fake_env);
    let expected_startup_invocations = fixture
        .config
        .harness_tables
        .iter()
        .filter(|table| {
            fixture
                .config
                .harness_executables
                .contains_key(&table.harness)
        })
        .map(|table| {
            table
                .commands
                .keys()
                .filter(|kind| {
                    matches!(
                        **kind,
                        HarnessCommandKind::Version
                            | HarnessCommandKind::LoginStatus
                            | HarnessCommandKind::FreeQuota
                    )
                })
                .count()
        })
        .sum::<usize>();
    assert!(
        expected_startup_invocations > 0,
        "fixture must exercise discovery"
    );
    let pause_path = fixture
        .runtime
        .root
        .path()
        .join("c6-7-pause-before-harvest");
    fs::write(&pause_path, b"pause").expect("pause Core before harvesting the gate");
    let pause_path = pause_path.to_string_lossy().into_owned();
    fixture.config.inherited_env.insert(
        "THALA_TEST_CORE_PAUSE_BEFORE_HARVEST".into(),
        pause_path.clone(),
    );
    let mut daemon = common::daemon::spawn_daemon(&fixture.runtime, &fixture.config)
        .expect("spawn real daemon with Core supervision");
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let invocations = fs::read_to_string(&argv_log).unwrap_or_default();
        let invocation_count = invocations.lines().count();
        let facts = thala_store::facts::load_claim_facts(&fixture.connection, &fixture.job.claim)
            .expect("read startup discovery snapshot");
        let startup_discovery_persisted = facts
            .snapshots
            .get(&SnapshotKind::AgentCapability)
            .and_then(|snapshot| match &snapshot.body {
                SnapshotBody::AgentCapability { discovered, .. } => discovered
                    .iter()
                    .find(|record| record.harness == HarnessKind::Codex)
                    .and_then(|record| record.version.as_deref()),
                _ => None,
            })
            == Some("wp10-c6-7-startup-discovery");
        if invocation_count == expected_startup_invocations && startup_discovery_persisted {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "startup discovery did not finish before the local-gate check; {}",
            common::wp10_core::core_diagnostics(&fixture.runtime, &mut daemon)
        );
        if let Some(status) = daemon.try_wait().expect("poll real daemon") {
            panic!(
                "daemon exited before startup discovery completed: {status}\n{}",
                common::wp10_core::core_diagnostics(&fixture.runtime, &mut daemon)
            );
        }
        thread::sleep(Duration::from_millis(10));
    }
    // Startup discovery is complete. Clear its recorded calls and release the Core so only
    // invocations caused by the local-gate path remain in this log.
    fs::write(&argv_log, b"").expect("clear startup discovery argv records");
    fs::remove_file(&pause_path).expect("release Core to harvest the local gate");
    loop {
        let collected: bool = fixture
            .connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
                |row| row.get(0),
            )
            .expect("read gate collection state");
        let evidence_count: i64 = fixture
            .connection
            .query_row(
                "SELECT count(*) FROM evidence WHERE origin_job_id = ?1 AND origin_attempt = ?2
                   AND producer_kind = 'gate'",
                rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
                |row| row.get(0),
            )
            .expect("read gate evidence count");
        if collected && evidence_count > 0 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "daemon launch and Core harvest did not finish; {}",
            common::wp10_core::core_diagnostics(&fixture.runtime, &mut daemon)
        );
        if let Some(status) = daemon.try_wait().expect("poll real daemon") {
            panic!(
                "daemon exited before local-gate harvest: {status}\n{}",
                common::wp10_core::core_diagnostics(&fixture.runtime, &mut daemon)
            );
        }
        thread::sleep(Duration::from_millis(10));
    }
    let (outcome, failure): (String, Option<String>) = fixture
        .connection
        .query_row(
            "SELECT outcome, failure_class FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read local-gate result");
    assert_eq!(outcome, "completed");
    assert_eq!(failure, None);
    assert!(
        !std::path::Path::new(&exec_count).exists(),
        "local gate must not launch a harness"
    );
    assert!(
        !std::path::Path::new(&paid_count).exists(),
        "local gate must not make a paid call"
    );
    let invocations = fs::read_to_string(&argv_log).unwrap_or_default();
    assert!(
        invocations.trim().is_empty(),
        "local gate must not invoke launch, quota, or discovery commands: {invocations}"
    );
    daemon.kill().expect("stop the guarded daemon");
    daemon.wait().expect("wait for daemon shutdown");
}
