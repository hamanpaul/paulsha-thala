mod common;

use common::m3::{dispatch_record, seeded_m3};
use thala_domain::authorization::AgentModel;
use thala_domain::budget::{
    Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, SettlementKey, Units, UsageRecord,
    UsageSourceKind,
};
use thala_domain::candidate::{Candidate, CandidateIdentity, CandidateOrigin, Lineage};
use thala_domain::decision::{AnswerRecord, AnswerRequest, DecisionOrigin};
use thala_domain::ids::{
    BudgetId, CommitId, LedgerEntryId, Seq, ShipCandidateId, TreeId, WorkDiffId,
};
use thala_domain::job::{JobIsolation, JobOutcome, JobResult, JobResultBinding, RuntimeEnvelope};
use thala_domain::projection::SubmitRecord;
use thala_domain::release::{DispatchGateReason, ReleaseRequestKind, ReleaseRequestRecord};
use thala_domain::resource::SubscriptionAvailability;
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_store::facts::{load_claim_facts, load_claim_facts_with_runtime, load_dispatch_gates};
use thala_store::write::{
    advance_release_promotion, begin_launch, begin_launch_with_uid_pool, cancel_claim,
    clear_launch_pending, dispatch_job, dispatch_job_with_api_budget, harvest_job_result,
    harvest_job_result_with_capability_before_commit_and_touched_paths_and_usage,
    harvest_job_result_with_usage, insert_authorization_version, insert_budget,
    insert_release_promotion, insert_release_request, insert_snapshot, insert_spec, launch_job,
    record_job_usage, request_answer, set_dispatch_gate, set_dispatch_gate_checked, submit_claim,
    submit_smoke_claim, supersede_ready_job, DispatchOutcome, HarvestOutcome, HarvestRecord,
};
use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

fn launched_record(
    connection: &thala_store::connection::Connection,
    record: &thala_store::write::DispatchRecord,
    budget: &thala_domain::budget::Budget,
    runtime_id: &str,
    settle_units: u64,
    release_units: u64,
) -> HarvestRecord {
    assert!(begin_launch(connection, &record.job.r#ref, JobIsolation::UidSeparated).unwrap());
    let envelope = RuntimeEnvelope {
        runtime_instance_id: runtime_id.into(),
        pid: 201,
        process_start_time: 202,
        process_group_id: 203,
        nonce: format!("nonce-{runtime_id}"),
    };
    launch_job(connection, &record.job.r#ref, &envelope, 12).unwrap();
    HarvestRecord {
        job: record.job.r#ref.clone(),
        result: JobResult {
            binding: JobResultBinding {
                job: record.job.r#ref.clone(),
                stage_contract_digest: record.job.stage_contract_digest,
                input_manifest_digest: record.job.input.digest(),
                runtime_instance_id: envelope.runtime_instance_id,
                resolved_agent_model: record.job.agent_model.clone(),
                actual_build: None,
            },
            outcome: JobOutcome::Completed {
                payload: serde_json::json!({"status": "ok"}),
            },
            used_skills: Vec::new(),
            result_seq: Seq(0),
            terminal_exit: Some(0),
        },
        isolation: JobIsolation::UidSeparated,
        candidate: None,
        evidence: None,
        settle: (settle_units > 0).then(|| LedgerEntry {
            id: LedgerEntryId::from(format!("settle-{}", record.job.r#ref.job)),
            budget: budget.id.clone(),
            reservation: record.job.reservation.clone(),
            kind: LedgerKind::Settle,
            amount: Units(settle_units),
            job: Some(record.job.r#ref.clone()),
            settlement_key: Some(SettlementKey::new(format!(
                "{}:{}:terminal",
                record.job.r#ref.job, record.job.r#ref.attempt
            ))),
            seq: Seq(0),
        }),
        release: Some(LedgerEntry {
            id: LedgerEntryId::from(format!("release-{}", record.job.r#ref.job)),
            budget: budget.id.clone(),
            reservation: record.job.reservation.clone(),
            kind: LedgerKind::Release,
            amount: Units(release_units),
            job: None,
            settlement_key: None,
            seq: Seq(0),
        }),
        quota: None,
        quality: None,
    }
}

#[test]
fn s17c_10_begin_launch_rechecks_gates_in_same_transaction() {
    let (connection, facts, budget) = seeded_m3(4);
    let record = dispatch_record(&facts, &budget, "gate-rechecked", 1);
    assert_eq!(
        dispatch_job(&connection, &record, 8, 10).unwrap(),
        DispatchOutcome::Dispatched
    );

    for reason in [
        DispatchGateReason::Drain,
        DispatchGateReason::DiskCritical,
        DispatchGateReason::ReleaseSwitch,
        DispatchGateReason::HostDiskLow,
        DispatchGateReason::DockerApiReachable,
    ] {
        set_dispatch_gate(&connection, reason, "test", "blocked", true).unwrap();
        assert!(!begin_launch_with_uid_pool(
            &connection,
            &record.job.r#ref,
            JobIsolation::UidSeparated,
            &[(23001, 23001)],
        )
        .unwrap());
        assert_eq!(
            connection
                .query_row(
                    "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                    rusqlite::params![record.job.r#ref.job.as_ref(), record.job.r#ref.attempt],
                    |row| row.get::<_, Option<i64>>(0),
                )
                .unwrap(),
            None
        );
        assert_eq!(
            connection
                .query_row(
                    "SELECT count(*) FROM uid_leases WHERE job_id = ?1 AND attempt = ?2",
                    rusqlite::params![record.job.r#ref.job.as_ref(), record.job.r#ref.attempt],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap(),
            0
        );
        set_dispatch_gate(&connection, reason, "test", "", false).unwrap();
    }

    set_dispatch_gate(
        &connection,
        DispatchGateReason::IntakeClosed,
        "test",
        "new intake only",
        true,
    )
    .unwrap();
    assert!(begin_launch_with_uid_pool(
        &connection,
        &record.job.r#ref,
        JobIsolation::UidSeparated,
        &[(23001, 23001)],
    )
    .unwrap());
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM uid_leases WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![record.job.r#ref.job.as_ref(), record.job.r#ref.attempt],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        1
    );

    for gate_first in [true, false] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("interleaving.sqlite");
        let setup = thala_store::connection::open_path(&path).unwrap();
        let mut race_facts = ClaimFactsBuilder::development_m3().build();
        race_facts.authorization.max_concurrent_jobs_global = 2;
        race_facts
            .authorization
            .max_concurrent_jobs_per_subscription = 2;
        write_claim_facts_fixture(&setup, &race_facts).unwrap();
        let race_budget = Budget::new(
            BudgetId::from("gate-race-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(race_facts.claim.id.clone()),
            Units(20),
        )
        .unwrap();
        insert_budget(&setup, &race_budget).unwrap();
        let race_record = dispatch_record(
            &race_facts,
            &race_budget,
            if gate_first {
                "gate-first"
            } else {
                "launch-first"
            },
            1,
        );
        dispatch_job(&setup, &race_record, 8, 10).unwrap();
        drop(setup);

        let gate_connection = thala_store::connection::open_path(&path).unwrap();
        let launch_connection = thala_store::connection::open_path(&path).unwrap();
        if gate_first {
            set_dispatch_gate(
                &gate_connection,
                DispatchGateReason::Drain,
                "operator",
                "drain begins first",
                true,
            )
            .unwrap();
            assert!(!begin_launch_with_uid_pool(
                &launch_connection,
                &race_record.job.r#ref,
                JobIsolation::UidSeparated,
                &[(23002, 23002)],
            )
            .unwrap());
            let launch_pending: Option<i64> = launch_connection
                .query_row(
                    "SELECT launch_pending_seq FROM jobs WHERE job_id = 'gate-first'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(launch_pending, None);
        } else {
            assert!(begin_launch_with_uid_pool(
                &launch_connection,
                &race_record.job.r#ref,
                JobIsolation::UidSeparated,
                &[(23003, 23003)],
            )
            .unwrap());
            set_dispatch_gate(
                &gate_connection,
                DispatchGateReason::Drain,
                "operator",
                "drain follows launch",
                true,
            )
            .unwrap();
            let active_jobs: i64 = gate_connection
                .query_row(
                    "SELECT count(*) FROM jobs
                     WHERE (state = 'launched' AND terminal_collected = 0)
                        OR (state = 'ready' AND launch_pending_seq IS NOT NULL)",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(active_jobs, 1);
        }
    }
}

#[test]
fn s17c_9_cli_writes_refused_during_release_switch() {
    let (connection, facts, _) = seeded_m3(2);
    set_dispatch_gate(
        &connection,
        DispatchGateReason::ReleaseSwitch,
        "test",
        "promotion in progress",
        true,
    )
    .unwrap();

    let submit_facts = ClaimFactsBuilder::new("release-switch-submit").build();
    let submit_budget = Budget::new(
        BudgetId::from("release-switch-submit-budget"),
        BudgetScope::Claim,
        BudgetOwner::Claim(submit_facts.claim.id.clone()),
        Units(10),
    )
    .unwrap();
    let submit = SubmitRecord {
        claim: submit_facts.claim.id.clone(),
        issue: Some("#456".into()),
        repo: submit_facts.claim.repo.to_string(),
        target_branch: submit_facts.claim.target_branch.to_string(),
        spec: submit_facts.spec.clone(),
        authorization: submit_facts.authorization.clone(),
        budget: submit_budget,
        workflow: submit_facts.workflow.kind,
    };
    let mut revised_spec = facts.spec.clone();
    revised_spec.version += 1;
    let mut revised_authorization = facts.authorization.clone();
    revised_authorization.version += 1;
    let answer = AnswerRequest {
        claim: facts.claim.id.clone(),
        question: thala_domain::next_step::Question::FinalApproval(ShipCandidateId::from(
            "release-switch-answer",
        )),
        answer: AnswerRecord::Reject {
            reason: thala_domain::ids::NonEmptyString::new("declined").unwrap(),
        },
        origin: DecisionOrigin::MainAgentCli,
    };
    let api_budget = Budget::new(
        BudgetId::from("release-switch-api-budget"),
        BudgetScope::Api,
        BudgetOwner::Api {
            provider: "pi".into(),
        },
        Units(10),
    )
    .unwrap();
    let release_request = ReleaseRequestRecord {
        kind: ReleaseRequestKind::Install,
        release: None,
        source_path: Some("candidate.tar".into()),
        expect_source_tree: None,
        approved_sha256: None,
        origin: "operator".into(),
        requested_seq: Seq(0),
    };

    let before: (i64, i64, i64, i64, i64, i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM claims), (SELECT count(*) FROM specs),
                    (SELECT count(*) FROM authorization), (SELECT count(*) FROM budgets),
                    (SELECT count(*) FROM answer_requests), (SELECT count(*) FROM release_requests),
                    (SELECT count(*) FROM dispatch_gates)",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ))
            },
        )
        .unwrap();

    assert!(matches!(
        submit_claim(&connection, &submit, &submit_facts.workflow),
        Err(thala_store::connection::StoreError::ReleaseSwitchInProgress)
    ));
    assert!(matches!(
        submit_smoke_claim(&connection, &submit, &submit_facts.workflow),
        Err(thala_store::connection::StoreError::ReleaseSwitchInProgress)
    ));
    assert!(matches!(
        insert_spec(&connection, &revised_spec),
        Err(thala_store::connection::StoreError::ReleaseSwitchInProgress)
    ));
    assert!(matches!(
        insert_authorization_version(
            &connection,
            &facts.claim.id,
            revised_authorization.version,
            &revised_authorization,
        ),
        Err(thala_store::connection::StoreError::ReleaseSwitchInProgress)
    ));
    assert!(matches!(
        request_answer(&connection, &answer),
        Err(thala_store::connection::StoreError::ReleaseSwitchInProgress)
    ));
    assert!(matches!(
        set_dispatch_gate_checked(
            &connection,
            DispatchGateReason::Drain,
            "operator",
            "draining",
            true,
        ),
        Err(thala_store::connection::StoreError::ReleaseSwitchInProgress)
    ));
    assert!(matches!(
        insert_budget(&connection, &api_budget),
        Err(thala_store::connection::StoreError::ReleaseSwitchInProgress)
    ));
    assert!(matches!(
        insert_release_request(&connection, &release_request, 10),
        Err(thala_store::connection::StoreError::ReleaseSwitchInProgress)
    ));

    let error = cancel_claim(&connection, &facts.claim.id, "operator request", 10, 60)
        .expect_err("a valid cancel must be rejected during ReleaseSwitch");
    assert!(matches!(
        error,
        thala_store::connection::StoreError::ReleaseSwitchInProgress
    ));
    assert_eq!(
        connection
            .query_row(
                "SELECT closure_kind FROM claims WHERE claim_id = ?1",
                [facts.claim.id.as_ref()],
                |row| row.get::<_, Option<String>>(0),
            )
            .unwrap(),
        None
    );
    let after: (i64, i64, i64, i64, i64, i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM claims), (SELECT count(*) FROM specs),
                    (SELECT count(*) FROM authorization), (SELECT count(*) FROM budgets),
                    (SELECT count(*) FROM answer_requests), (SELECT count(*) FROM release_requests),
                    (SELECT count(*) FROM dispatch_gates)",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(after, before);
}

#[test]
fn m4_wp3_smoke_claim_retry_is_idempotent_while_intake_is_closed() {
    let connection = thala_store::connection::open_in_memory().unwrap();
    set_dispatch_gate(
        &connection,
        DispatchGateReason::IntakeClosed,
        "installer",
        "installation is not complete",
        true,
    )
    .unwrap();
    let facts = ClaimFactsBuilder::new("installer-smoke").build();
    let budget = Budget::new(
        BudgetId::from("installer-smoke-budget"),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(10),
    )
    .unwrap();
    let submit = SubmitRecord {
        claim: facts.claim.id.clone(),
        issue: None,
        repo: facts.claim.repo.to_string(),
        target_branch: facts.claim.target_branch.to_string(),
        spec: facts.spec.clone(),
        authorization: facts.authorization.clone(),
        budget,
        workflow: facts.workflow.kind,
    };

    let first = submit_smoke_claim(&connection, &submit, &facts.workflow).unwrap();
    let retry = submit_smoke_claim(&connection, &submit, &facts.workflow).unwrap();
    assert_eq!(first, submit.claim);
    assert_eq!(retry, first);
    assert_eq!(
        connection
            .query_row(
                "SELECT (SELECT count(*) FROM claims), (SELECT count(*) FROM notifications)",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .unwrap(),
        (1, 2)
    );

    set_dispatch_gate(
        &connection,
        DispatchGateReason::IntakeClosed,
        "installer",
        "",
        false,
    )
    .unwrap();
    set_dispatch_gate(
        &connection,
        DispatchGateReason::ReleaseSwitch,
        "promotion",
        "switching release",
        true,
    )
    .unwrap();
    assert!(matches!(
        submit_smoke_claim(&connection, &submit, &facts.workflow),
        Err(thala_store::connection::StoreError::ReleaseSwitchInProgress)
    ));
}

#[test]
fn s17c_10_uid_pool_query_error_fails_closed() {
    let (connection, facts, budget) = seeded_m3(4);
    let record = dispatch_record(&facts, &budget, "uid-query-error", 1);
    dispatch_job(&connection, &record, 8, 10).unwrap();
    connection
        .execute(
            "INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
             VALUES ('malformed-active-lease', 'builder', 'not-a-uid', 23001, ?1, ?2, 900)",
            rusqlite::params![record.job.r#ref.job.as_ref(), record.job.r#ref.attempt],
        )
        .unwrap();

    assert!(begin_launch_with_uid_pool(
        &connection,
        &record.job.r#ref,
        JobIsolation::UidSeparated,
        &[(23002, 23002)],
    )
    .is_err());
    assert_eq!(
        connection
            .query_row(
                "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![record.job.r#ref.job.as_ref(), record.job.r#ref.attempt],
                |row| row.get::<_, Option<i64>>(0),
            )
            .unwrap(),
        None
    );
}

fn pi_dispatch_record(
    facts: &thala_domain::facts::ClaimFacts,
    budget: &Budget,
    name: &str,
) -> thala_store::write::DispatchRecord {
    let mut record = dispatch_record(facts, budget, name, 1);
    record.job.agent_model = AgentModel {
        harness: "pi".into(),
        model: "test-model".into(),
    };
    record
}

fn api_budget(profile: &str, version: u32, limit: u64) -> Budget {
    Budget::new(
        BudgetId::from(format!("api:pi:{profile}:v{version}")),
        BudgetScope::Api,
        BudgetOwner::Api {
            provider: format!("pi:{profile}"),
        },
        Units(limit),
    )
    .unwrap()
}

#[test]
fn s12_api_budget_insert_sets_kilo_tokens_and_dispatches_pi_job() {
    let (connection, facts, claim_budget) = seeded_m3(4);
    let api = api_budget("p", 1, 100);
    insert_budget(&connection, &api).unwrap();
    assert_eq!(
        connection
            .query_row(
                "SELECT unit_kind FROM budgets WHERE budget_id = 'api:pi:p:v1'",
                [],
                |row| row.get::<_, String>(0),
            )
            .unwrap(),
        "kilo_tokens"
    );

    let record = pi_dispatch_record(&facts, &claim_budget, "api-budget-public-entry");
    assert_eq!(
        dispatch_job_with_api_budget(
            &connection,
            &record,
            8,
            10,
            Some("p"),
            Some(Units(100)),
            &common::m3::pi_provider_mapping(&record.job.agent_model),
        )
        .unwrap(),
        DispatchOutcome::Dispatched
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT budget_id FROM job_api_reservations
                 WHERE job_id = 'api-budget-public-entry' AND attempt = 1",
                [],
                |row| row.get::<_, String>(0),
            )
            .unwrap(),
        "api:pi:p:v1"
    );
}

#[test]
fn s12_api_reservation_released_when_ready_pi_job_is_superseded_or_cancelled() {
    for cancel in [false, true] {
        let (connection, facts, claim_budget) = seeded_m3(4);
        let api = api_budget("p", 1, 100);
        insert_budget(&connection, &api).unwrap();
        let name = if cancel {
            "api-cancel"
        } else {
            "api-supersede"
        };
        let record = pi_dispatch_record(&facts, &claim_budget, name);
        assert_eq!(
            dispatch_job_with_api_budget(
                &connection,
                &record,
                8,
                10,
                Some("p"),
                Some(Units(100)),
                &common::m3::pi_provider_mapping(&record.job.agent_model),
            )
            .unwrap(),
            DispatchOutcome::Dispatched
        );

        if cancel {
            cancel_claim(&connection, &facts.claim.id, "operator request", 11, 60).unwrap();
        } else {
            supersede_ready_job(&connection, &record.job.r#ref, 11).unwrap();
        }
        let expected_reservation = format!("api:{name}:1");
        let releases: (i64, i64) = connection
            .query_row(
                "SELECT count(*), coalesce(sum(amount), 0) FROM budget_ledger
                 WHERE budget_id = 'api:pi:p:v1' AND reservation_id = ?1 AND kind = 'release'",
                [&expected_reservation],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(releases, (1, 100));
        supersede_ready_job(&connection, &record.job.r#ref, 12).unwrap();
        let replay_count: i64 = connection
            .query_row(
                "SELECT count(*) FROM budget_ledger WHERE budget_id = 'api:pi:p:v1'
                 AND reservation_id = ?1 AND kind = 'release'",
                [&expected_reservation],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(replay_count, 1);
        assert_eq!(
            thala_store::facts::load_claim_facts(&connection, &facts.claim.id)
                .unwrap()
                .resources
                .api_budget_remaining,
            Units(100)
        );
    }
}

#[test]
fn s12_api_reservation_release_failure_rolls_back_supersede() {
    let (connection, facts, claim_budget) = seeded_m3(4);
    insert_budget(&connection, &api_budget("p", 1, 100)).unwrap();
    let record = pi_dispatch_record(&facts, &claim_budget, "api-release-rollback");
    assert_eq!(
        dispatch_job_with_api_budget(
            &connection,
            &record,
            8,
            10,
            Some("p"),
            Some(Units(100)),
            &common::m3::pi_provider_mapping(&record.job.agent_model),
        )
        .unwrap(),
        DispatchOutcome::Dispatched
    );
    connection
        .execute_batch(
            "CREATE TRIGGER fail_api_release BEFORE INSERT ON budget_ledger
             WHEN NEW.budget_id = 'api:pi:p:v1' AND NEW.kind = 'release'
             BEGIN SELECT RAISE(ABORT, 'forced API release failure'); END;",
        )
        .unwrap();

    assert!(supersede_ready_job(&connection, &record.job.r#ref, 11).is_err());
    assert_eq!(
        connection
            .query_row(
                "SELECT is_current FROM jobs WHERE job_id = 'api-release-rollback' AND attempt = 1",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        1
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM budget_ledger WHERE budget_id = 'api:pi:p:v1' AND kind = 'release'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        0
    );
}

#[test]
fn s12_api_launch_harvest_usage_settlement_and_release_are_one_transaction() {
    let (connection, facts, claim_budget) = seeded_m3(8);
    insert_budget(&connection, &api_budget("p", 1, 300)).unwrap();

    let successful = pi_dispatch_record(&facts, &claim_budget, "api-settle-ok");
    assert_eq!(
        dispatch_job_with_api_budget(
            &connection,
            &successful,
            8,
            10,
            Some("p"),
            Some(Units(100)),
            &common::m3::pi_provider_mapping(&successful.job.agent_model),
        )
        .unwrap(),
        DispatchOutcome::Dispatched
    );
    let successful_harvest = launched_record(
        &connection,
        &successful,
        &claim_budget,
        "runtime-api-settle-ok",
        10,
        0,
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT kind, amount FROM budget_ledger
                 WHERE budget_id = 'api:pi:p:v1' AND reservation_id = 'api:api-settle-ok:1'
                 ORDER BY seq DESC LIMIT 1",
                [],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
            )
            .unwrap(),
        ("bind".into(), 0),
        "launch_job must bind the API reservation in its transaction"
    );
    let observed = UsageRecord {
        job: successful.job.r#ref.clone(),
        agent_model: successful.job.agent_model.clone(),
        source: UsageSourceKind::ApiResponse,
        input_tokens: 12_000,
        output_tokens: 8_000,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        cost_micros: Some(25),
    };
    assert!(matches!(
        harvest_job_result_with_usage(&connection, &successful_harvest, Some(&observed), 20)
            .unwrap(),
        HarvestOutcome::Collected(_)
    ));
    let api_ledger: Vec<(String, i64, Option<String>)> = connection
        .prepare(
            "SELECT kind, amount, settlement_key FROM budget_ledger
             WHERE budget_id = 'api:pi:p:v1' AND reservation_id = 'api:api-settle-ok:1'
             ORDER BY seq",
        )
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        api_ledger,
        vec![
            ("estimate".into(), 100, None),
            ("reserve".into(), 100, None),
            ("bind".into(), 0, None),
            ("usage".into(), 20, None),
            (
                "settle".into(),
                20,
                Some("api-settle-ok:1:terminal:api".into())
            ),
            ("release".into(), 80, None),
        ]
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT settled_units, overrun_units FROM job_usage
                 WHERE job_id = 'api-settle-ok' AND attempt = 1",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .unwrap(),
        (20, 0)
    );
    assert_eq!(
        harvest_job_result_with_usage(&connection, &successful_harvest, Some(&observed), 21)
            .unwrap(),
        HarvestOutcome::AlreadyCollected,
        "harvest replay must not duplicate usage or ledger entries"
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM budget_ledger
                 WHERE budget_id = 'api:pi:p:v1' AND reservation_id = 'api:api-settle-ok:1'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        6
    );
    let mut conflicting = observed.clone();
    conflicting.input_tokens += 1;
    assert!(matches!(
        harvest_job_result_with_usage(&connection, &successful_harvest, Some(&conflicting), 22),
        Err(thala_store::connection::StoreError::InvalidData(_))
    ));
    let mut conflicting = observed.clone();
    conflicting.source = UsageSourceKind::HarnessEvents;
    assert!(matches!(
        harvest_job_result_with_usage(&connection, &successful_harvest, Some(&conflicting), 23),
        Err(thala_store::connection::StoreError::InvalidData(_))
    ));
    let mut conflicting = observed.clone();
    conflicting.agent_model.model.push_str("-different");
    assert!(matches!(
        harvest_job_result_with_usage(&connection, &successful_harvest, Some(&conflicting), 24),
        Err(thala_store::connection::StoreError::InvalidData(_))
    ));
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM budget_ledger
                 WHERE budget_id = 'api:pi:p:v1' AND reservation_id = 'api:api-settle-ok:1'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        6,
        "conflicting replays must not settle the API reservation again"
    );

    let unobservable = pi_dispatch_record(&facts, &claim_budget, "api-settle-unobserved");
    dispatch_job_with_api_budget(
        &connection,
        &unobservable,
        8,
        22,
        Some("p"),
        Some(Units(100)),
        &common::m3::pi_provider_mapping(&unobservable.job.agent_model),
    )
    .unwrap();
    let unobservable_harvest = launched_record(
        &connection,
        &unobservable,
        &claim_budget,
        "runtime-api-unobserved",
        10,
        0,
    );
    harvest_job_result(&connection, &unobservable_harvest, 23).unwrap();
    assert_eq!(
        connection
            .query_row(
                "SELECT source, settled_units, overrun_units FROM job_usage
                 WHERE job_id = 'api-settle-unobserved' AND attempt = 1",
                [],
                |row| Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?
                )),
            )
            .unwrap(),
        ("unobservable".into(), 100, 0)
    );

    let overrun = pi_dispatch_record(&facts, &claim_budget, "api-settle-overrun");
    dispatch_job_with_api_budget(
        &connection,
        &overrun,
        8,
        24,
        Some("p"),
        Some(Units(100)),
        &common::m3::pi_provider_mapping(&overrun.job.agent_model),
    )
    .unwrap();
    let overrun_harvest = launched_record(
        &connection,
        &overrun,
        &claim_budget,
        "runtime-api-overrun",
        10,
        0,
    );
    let excessive = UsageRecord {
        job: overrun.job.r#ref.clone(),
        agent_model: overrun.job.agent_model.clone(),
        source: UsageSourceKind::ApiResponse,
        input_tokens: 120_000,
        output_tokens: 5_000,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        cost_micros: None,
    };
    harvest_job_result_with_usage(&connection, &overrun_harvest, Some(&excessive), 25).unwrap();
    assert_eq!(
        connection
            .query_row(
                "SELECT settled_units, overrun_units FROM job_usage
                 WHERE job_id = 'api-settle-overrun' AND attempt = 1",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .unwrap(),
        (100, 25)
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT amount FROM budget_ledger
                 WHERE budget_id = 'api:pi:p:v1' AND reservation_id = 'api:api-settle-overrun:1'
                   AND kind = 'usage'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        125
    );
    assert_eq!(
        thala_store::facts::load_api_budget_remaining_by_profile(&connection).unwrap()["p"],
        Units(55)
    );
}

#[test]
fn s12_api_harvest_recomputes_pre_recorded_overrun_and_is_idempotent() {
    let (connection, facts, claim_budget) = seeded_m3(4);
    insert_budget(&connection, &api_budget("p", 1, 200)).unwrap();
    let record = pi_dispatch_record(&facts, &claim_budget, "api-usage-pre-recorded");
    dispatch_job_with_api_budget(
        &connection,
        &record,
        8,
        10,
        Some("p"),
        Some(Units(100)),
        &common::m3::pi_provider_mapping(&record.job.agent_model),
    )
    .unwrap();
    let harvest = launched_record(
        &connection,
        &record,
        &claim_budget,
        "runtime-api-usage-pre-recorded",
        10,
        0,
    );
    let usage = UsageRecord {
        job: record.job.r#ref.clone(),
        agent_model: record.job.agent_model.clone(),
        source: UsageSourceKind::ApiResponse,
        input_tokens: 250_000,
        output_tokens: 0,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        cost_micros: None,
    };

    assert!(matches!(
        record_job_usage(&connection, &usage, Units(100), Units(0)),
        Err(thala_store::connection::StoreError::InvalidData(_))
    ));
    assert_eq!(
        connection
            .query_row("SELECT count(*) FROM job_usage", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        0,
        "inconsistent API settlement must not persist"
    );

    record_job_usage(&connection, &usage, Units(100), Units(150)).unwrap();
    assert!(matches!(
        harvest_job_result_with_usage(&connection, &harvest, Some(&usage), 20).unwrap(),
        HarvestOutcome::Collected(_)
    ));

    assert_eq!(
        connection
            .query_row(
                "SELECT settled_units, overrun_units FROM job_usage
                 WHERE job_id = 'api-usage-pre-recorded' AND attempt = 1",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .unwrap(),
        (100, 150),
        "harvest keeps only the settlement derived from observed usage and reservation"
    );
    let api_settlement: Vec<(String, i64)> = connection
        .prepare(
            "SELECT kind, amount FROM budget_ledger
             WHERE budget_id = 'api:pi:p:v1' AND reservation_id = 'api:api-usage-pre-recorded:1'
               AND kind IN ('usage', 'settle', 'release') ORDER BY seq",
        )
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        api_settlement,
        vec![
            ("usage".into(), 250),
            ("settle".into(), 100),
            ("release".into(), 0),
        ]
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM budget_ledger
                 WHERE budget_id = 'api:pi:p:v1' AND reservation_id = 'api:api-usage-pre-recorded:1'
                   AND kind = 'settle' AND amount = 100",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        1,
        "the API ledger still settles from observed tokens"
    );
    assert_eq!(
        thala_store::facts::load_api_budget_remaining_by_profile(&connection).unwrap()["p"],
        Units(0)
    );

    let next = pi_dispatch_record(&facts, &claim_budget, "api-usage-after-overrun");
    assert_eq!(
        dispatch_job_with_api_budget(
            &connection,
            &next,
            8,
            21,
            Some("p"),
            Some(Units(100)),
            &common::m3::pi_provider_mapping(&next.job.agent_model)
        )
        .unwrap(),
        DispatchOutcome::BudgetExhausted
    );
    assert_eq!(
        harvest_job_result_with_usage(&connection, &harvest, Some(&usage), 22).unwrap(),
        HarvestOutcome::AlreadyCollected
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM budget_ledger
                 WHERE budget_id = 'api:pi:p:v1' AND reservation_id = 'api:api-usage-pre-recorded:1'
                   AND kind = 'settle'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        1,
        "harvest replay must not settle API usage twice"
    );
    assert_eq!(
        thala_store::facts::load_api_budget_remaining_by_profile(&connection).unwrap()["p"],
        Units(0)
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT state, terminal_collected FROM jobs
                 WHERE job_id = 'api-usage-pre-recorded' AND attempt = 1",
                [],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)),
            )
            .unwrap(),
        ("terminal".into(), true)
    );
}

/// m4-wp14-vendor-r1-rulings (2): cache write and cache read tokens count toward the pi API
/// budget (one token each), so a cache-heavy job settles and overruns like any other usage.
#[test]
fn m4_vendor_api_usage_units_count_cache_write_and_read_tokens() {
    let (connection, facts, claim_budget) = seeded_m3(4);
    insert_budget(&connection, &api_budget("p", 1, 200)).unwrap();
    let record = pi_dispatch_record(&facts, &claim_budget, "api-usage-cache");
    dispatch_job_with_api_budget(
        &connection,
        &record,
        8,
        10,
        Some("p"),
        Some(Units(100)),
        &common::m3::pi_provider_mapping(&record.job.agent_model),
    )
    .unwrap();
    let harvest = launched_record(
        &connection,
        &record,
        &claim_budget,
        "runtime-api-usage-cache",
        10,
        0,
    );
    let usage = UsageRecord {
        job: record.job.r#ref.clone(),
        agent_model: record.job.agent_model.clone(),
        source: UsageSourceKind::ApiResponse,
        input_tokens: 9_500,
        output_tokens: 500,
        cache_read_tokens: 100_000,
        cache_write_tokens: 140_000,
        cost_micros: None,
    };

    // input+output alone (10 kilo tokens) would settle 10 and release 90: rejected.
    assert!(matches!(
        record_job_usage(&connection, &usage, Units(10), Units(0)),
        Err(thala_store::connection::StoreError::InvalidData(_))
    ));
    record_job_usage(&connection, &usage, Units(100), Units(150)).unwrap();
    assert!(matches!(
        harvest_job_result_with_usage(&connection, &harvest, Some(&usage), 20).unwrap(),
        HarvestOutcome::Collected(_)
    ));
    let api_settlement: Vec<(String, i64)> = connection
        .prepare(
            "SELECT kind, amount FROM budget_ledger
             WHERE budget_id = 'api:pi:p:v1' AND reservation_id = 'api:api-usage-cache:1'
               AND kind IN ('usage', 'settle', 'release') ORDER BY seq",
        )
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        api_settlement,
        vec![
            ("usage".into(), 250),
            ("settle".into(), 100),
            ("release".into(), 0),
        ]
    );
    assert_eq!(
        thala_store::facts::load_api_budget_remaining_by_profile(&connection).unwrap()["p"],
        Units(0)
    );
}

#[test]
fn s12_non_api_usage_rejects_settlement_that_disagrees_with_job_units_reservation() {
    let (connection, facts, budget) = seeded_m3(4);
    let mut record = dispatch_record(&facts, &budget, "non-api-usage-settlement", 1);
    record.estimate.amount = Units(1);
    record.reserve.amount = Units(1);
    dispatch_job(&connection, &record, 8, 10).unwrap();
    let usage = UsageRecord {
        job: record.job.r#ref.clone(),
        agent_model: record.job.agent_model.clone(),
        source: UsageSourceKind::HarnessEvents,
        input_tokens: 250_000,
        output_tokens: 0,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        cost_micros: None,
    };

    assert!(matches!(
        record_job_usage(&connection, &usage, Units(1), Units(1)),
        Err(thala_store::connection::StoreError::InvalidData(_))
    ));
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM job_usage WHERE job_id = 'non-api-usage-settlement'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        0,
        "inconsistent claim budget settlement must not persist"
    );

    record_job_usage(&connection, &usage, Units(1), Units(0)).unwrap();
    assert_eq!(
        connection
            .query_row(
                "SELECT settled_units, overrun_units FROM job_usage
                 WHERE job_id = 'non-api-usage-settlement' AND attempt = 1",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .unwrap(),
        (1, 0)
    );
}

#[test]
fn s12_non_api_harvest_without_usage_records_unobservable_usage() {
    let (connection, facts, budget) = seeded_m3(2);
    let mut record = dispatch_record(&facts, &budget, "non-api-unobservable-usage", 1);
    record.estimate.amount = Units(1);
    record.reserve.amount = Units(1);
    dispatch_job(&connection, &record, 8, 10).unwrap();
    let harvest = launched_record(
        &connection,
        &record,
        &budget,
        "runtime-non-api-unobservable",
        1,
        0,
    );

    harvest_job_result(&connection, &harvest, 20).unwrap();

    assert_eq!(
        connection
            .query_row(
                "SELECT source, input_tokens, output_tokens, settled_units, overrun_units
                 FROM job_usage WHERE job_id = 'non-api-unobservable-usage' AND attempt = 1",
                [],
                |row| Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                )),
            )
            .unwrap(),
        ("unobservable".into(), 0, 0, 1, 0)
    );
}

#[test]
fn s12_observable_api_harvest_keeps_candidate_paths_and_rolls_back_as_one_transaction() {
    for fail_api_usage in [false, true] {
        let (connection, facts, claim_budget) = seeded_m3(4);
        insert_budget(&connection, &api_budget("p", 1, 100)).unwrap();
        let name = if fail_api_usage {
            "observable-api-harvest-rollback"
        } else {
            "observable-api-harvest"
        };
        let record = pi_dispatch_record(&facts, &claim_budget, name);
        dispatch_job_with_api_budget(
            &connection,
            &record,
            8,
            10,
            Some("p"),
            Some(Units(100)),
            &common::m3::pi_provider_mapping(&record.job.agent_model),
        )
        .unwrap();
        let mut harvest = launched_record(
            &connection,
            &record,
            &claim_budget,
            "runtime-observable-api-harvest",
            10,
            0,
        );
        let candidate = Candidate::new(
            facts.claim.id.clone(),
            CandidateIdentity::Git {
                tree: TreeId::from(format!("{name}-tree")),
                base: CommitId::from("observable-api-base"),
                work_diff: WorkDiffId::from(format!("{name}-diff")),
            },
            facts.spec.version,
            Lineage {
                parent: None,
                origin: CandidateOrigin::JobOutput(record.job.r#ref.clone()),
            },
            None,
        );
        let paths = std::collections::BTreeSet::from(["src/observed.rs".to_owned()]);
        let capability = SnapshotBody::AgentCapability {
            available: facts.authorization.allowed_agent_models.clone(),
            discovered: Vec::new(),
        };
        let usage = UsageRecord {
            job: record.job.r#ref.clone(),
            agent_model: record.job.agent_model.clone(),
            source: UsageSourceKind::ApiResponse,
            input_tokens: 4_000,
            output_tokens: 3_000,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            cost_micros: Some(9),
        };
        harvest.candidate = Some(candidate.clone());
        if fail_api_usage {
            connection
                .execute_batch(
                    "CREATE TRIGGER fail_observable_api_usage BEFORE INSERT ON budget_ledger
                     WHEN NEW.budget_id = 'api:pi:p:v1' AND NEW.kind = 'usage'
                     BEGIN SELECT RAISE(ABORT, 'forced observable API settlement failure'); END;",
                )
                .unwrap();
        }
        let hook_called = std::cell::Cell::new(false);
        let result = harvest_job_result_with_capability_before_commit_and_touched_paths_and_usage(
            &connection,
            &harvest,
            Some(&capability),
            Some(paths.clone()),
            Some(&usage),
            20,
            || hook_called.set(true),
        );

        if fail_api_usage {
            assert!(result.is_err());
            assert!(
                !hook_called.get(),
                "failed transaction must not reach its commit hook"
            );
            assert_eq!(
                connection
                    .query_row(
                        "SELECT state, terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = 1",
                        [name],
                        |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)),
                    )
                    .unwrap(),
                ("launched".into(), false)
            );
            for table in ["job_results", "job_usage"] {
                let count: i64 = connection
                    .query_row(
                        &format!("SELECT count(*) FROM {table} WHERE job_id = ?1"),
                        [name],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(count, 0, "{table} writes roll back with API settlement");
            }
            assert_eq!(
                connection
                    .query_row(
                        "SELECT count(*) FROM candidates WHERE candidate_id = ?1",
                        [candidate.id.as_ref()],
                        |row| row.get::<_, i64>(0),
                    )
                    .unwrap(),
                0,
                "candidate and changed-path writes roll back with API settlement"
            );
            assert_eq!(
                connection
                    .query_row(
                        "SELECT count(*) FROM budget_ledger
                         WHERE budget_id = ?1 AND reservation_id = ?2
                           AND kind IN ('settle','release')",
                        [claim_budget.id.as_ref(), record.job.reservation.as_ref()],
                        |row| row.get::<_, i64>(0),
                    )
                    .unwrap(),
                0,
                "claim budget settlement also rolls back"
            );
            assert_eq!(
                connection
                    .query_row(
                        "SELECT count(*) FROM budget_ledger WHERE budget_id = 'api:pi:p:v1'
                           AND reservation_id = ?1 AND kind IN ('usage','settle','release')",
                        [format!("api:{name}:1")],
                        |row| row.get::<_, i64>(0),
                    )
                    .unwrap(),
                0
            );
        } else {
            assert!(matches!(result.unwrap(), HarvestOutcome::Collected(_)));
            assert!(
                hook_called.get(),
                "the caller hook runs before successful commit"
            );
            let stored_paths: String = connection
                .query_row(
                    "SELECT touched_paths_json FROM candidates WHERE candidate_id = ?1",
                    [candidate.id.as_ref()],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(
                serde_json::from_str::<std::collections::BTreeSet<String>>(&stored_paths).unwrap(),
                paths
            );
            assert_eq!(
                thala_store::facts::load_job_usage(&connection, &record.job.r#ref)
                    .unwrap()
                    .unwrap(),
                usage
            );
        }
    }
}

#[test]
fn s12_api_harvest_failures_roll_back_usage_ledger_and_terminal_state() {
    for failed_kind in ["usage", "settle", "release"] {
        let (connection, facts, claim_budget) = seeded_m3(4);
        insert_budget(&connection, &api_budget("p", 1, 100)).unwrap();
        let record = pi_dispatch_record(&facts, &claim_budget, &format!("api-fail-{failed_kind}"));
        dispatch_job_with_api_budget(
            &connection,
            &record,
            8,
            10,
            Some("p"),
            Some(Units(100)),
            &common::m3::pi_provider_mapping(&record.job.agent_model),
        )
        .unwrap();
        let harvest = launched_record(
            &connection,
            &record,
            &claim_budget,
            &format!("runtime-api-fail-{failed_kind}"),
            10,
            0,
        );
        connection
            .execute_batch(&format!(
                "CREATE TRIGGER fail_api_{failed_kind} BEFORE INSERT ON budget_ledger
                 WHEN NEW.budget_id = 'api:pi:p:v1' AND NEW.kind = '{failed_kind}'
                 BEGIN SELECT RAISE(ABORT, 'forced API {failed_kind} failure'); END;"
            ))
            .unwrap();
        let usage = UsageRecord {
            job: record.job.r#ref.clone(),
            agent_model: record.job.agent_model.clone(),
            source: UsageSourceKind::ApiResponse,
            input_tokens: 10_000,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            cost_micros: None,
        };
        assert!(harvest_job_result_with_usage(&connection, &harvest, Some(&usage), 20).is_err());
        assert_eq!(
            connection
                .query_row(
                    "SELECT state, terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = 1",
                    [record.job.r#ref.job.as_ref()],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)),
                )
                .unwrap(),
            ("launched".into(), false)
        );
        assert_eq!(
            connection
                .query_row(
                    "SELECT count(*) FROM job_usage WHERE job_id = ?1 AND attempt = 1",
                    [record.job.r#ref.job.as_ref()],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap(),
            0
        );
        assert_eq!(
            connection
                .query_row(
                    "SELECT count(*) FROM budget_ledger
                     WHERE budget_id = 'api:pi:p:v1' AND reservation_id = ?1
                       AND kind IN ('usage', 'settle', 'release')",
                    [format!("api:{}:1", record.job.r#ref.job)],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap(),
            0,
            "failure at API {failed_kind} must roll back the entire harvest transaction"
        );
    }
}

#[test]
fn s17c_10_cancel_before_clear_launch_pending_releases_uid_and_api_reservations() {
    let (connection, facts, claim_budget) = seeded_m3(4);
    insert_budget(&connection, &api_budget("p", 1, 100)).unwrap();
    let record = pi_dispatch_record(&facts, &claim_budget, "cancel-before-clear");
    dispatch_job_with_api_budget(
        &connection,
        &record,
        8,
        10,
        Some("p"),
        Some(Units(100)),
        &common::m3::pi_provider_mapping(&record.job.agent_model),
    )
    .unwrap();
    assert!(begin_launch_with_uid_pool(
        &connection,
        &record.job.r#ref,
        JobIsolation::UidSeparated,
        &[(23001, 23001)],
    )
    .unwrap());
    cancel_claim(
        &connection,
        &facts.claim.id,
        "cancel pending launch",
        11,
        60,
    )
    .unwrap();
    clear_launch_pending(&connection, &record.job.r#ref).unwrap();
    clear_launch_pending(&connection, &record.job.r#ref).unwrap();

    assert!(connection
        .query_row(
            "SELECT released_seq IS NOT NULL FROM uid_leases
             WHERE job_id = 'cancel-before-clear' AND attempt = 1",
            [],
            |row| row.get::<_, bool>(0),
        )
        .unwrap());
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*), coalesce(sum(amount), 0) FROM budget_ledger
                 WHERE budget_id = 'api:pi:p:v1' AND reservation_id = 'api:cancel-before-clear:1'
                   AND kind = 'release'",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .unwrap(),
        (1, 100)
    );
}

#[test]
fn s17c_10_begin_launch_rechecks_each_gate_without_uid_pool() {
    let (connection, facts, budget) = seeded_m3(4);
    let record = dispatch_record(&facts, &budget, "begin-launch-gate-recheck", 1);
    dispatch_job(&connection, &record, 8, 10).unwrap();

    for reason in [
        DispatchGateReason::Drain,
        DispatchGateReason::DiskCritical,
        DispatchGateReason::ReleaseSwitch,
        DispatchGateReason::HostDiskLow,
        DispatchGateReason::DockerApiReachable,
    ] {
        set_dispatch_gate(&connection, reason, "test", "closed", true).unwrap();
        assert!(!begin_launch(&connection, &record.job.r#ref, JobIsolation::UidSeparated).unwrap());
        assert_eq!(
            connection
                .query_row(
                    "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                    rusqlite::params![record.job.r#ref.job.as_ref(), record.job.r#ref.attempt],
                    |row| row.get::<_, Option<i64>>(0),
                )
                .unwrap(),
            None,
            "closed {reason:?} gate must leave begin_launch without a pending marker"
        );
        set_dispatch_gate(&connection, reason, "test", "", false).unwrap();
    }

    assert!(begin_launch(&connection, &record.job.r#ref, JobIsolation::UidSeparated).unwrap());
}

#[test]
fn s16_release_promotion_requires_backup_path_and_digest_before_current_switch() {
    use thala_domain::digest::Digest;
    use thala_domain::release::{
        PromotionEvent, PromotionId, PromotionOutcome, PromotionStateKind, ReleaseId,
        ReleasePromotionRecord,
    };

    let requested = |id: &str| ReleasePromotionRecord {
        id: PromotionId(id.into()),
        from: None,
        to: ReleaseId("release-new".into()),
        approved_sha256: Digest::of(b"approved release"),
        origin: "test".into(),
        state: PromotionStateKind::Requested,
        backup: None,
        backup_sha256: None,
        reason: None,
        requested_seq: Seq(0),
        updated_seq: Seq(0),
    };

    let connection = thala_store::connection::open_in_memory().unwrap();
    connection
        .execute(
            "INSERT INTO release_records(release_id, manifest_json, binary_sha256, installed_seq)
             VALUES ('release-new', '{}', 'approved', 1)",
            [],
        )
        .unwrap();
    let direct =
        insert_release_promotion(&connection, &requested("promotion-direct-switch")).unwrap();
    assert!(advance_release_promotion(
        &connection,
        &direct.id,
        &PromotionEvent::CurrentSwitched,
        None,
    )
    .is_err());
    assert_eq!(
        connection
            .query_row(
                "SELECT state, backup_path, backup_sha256 FROM release_promotions
                 WHERE promotion_id = 'promotion-direct-switch'",
                [],
                |row| Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?
                )),
            )
            .unwrap(),
        ("requested".into(), None, None),
        "failed CurrentSwitched must roll back the state transition"
    );

    let mut missing_digest = requested("promotion-backed-up-no-digest");
    missing_digest.backup = Some("backup/state.db".into());
    let missing_digest = insert_release_promotion(&connection, &missing_digest).unwrap();
    connection
        .execute(
            "UPDATE release_promotions SET state = 'backed_up' WHERE promotion_id = ?1",
            [missing_digest.id.0.as_str()],
        )
        .unwrap();
    assert!(advance_release_promotion(
        &connection,
        &missing_digest.id,
        &PromotionEvent::CurrentSwitched,
        None,
    )
    .is_err());

    let legal =
        insert_release_promotion(&connection, &requested("promotion-switch-legal")).unwrap();
    let backup_digest = Digest::of(b"verified backup");
    advance_release_promotion(
        &connection,
        &legal.id,
        &PromotionEvent::BackupWritten {
            path: "backup/verified.db".into(),
        },
        Some(&backup_digest),
    )
    .unwrap();
    let (switched, outcome) = advance_release_promotion(
        &connection,
        &legal.id,
        &PromotionEvent::CurrentSwitched,
        None,
    )
    .unwrap();
    assert_eq!(switched.state, PromotionStateKind::Switched);
    assert_eq!(switched.backup.as_deref(), Some("backup/verified.db"));
    assert_eq!(switched.backup_sha256, Some(backup_digest));
    assert_eq!(outcome, PromotionOutcome::RestartCore);
    let (replayed, replay_outcome) = advance_release_promotion(
        &connection,
        &legal.id,
        &PromotionEvent::CurrentSwitched,
        None,
    )
    .unwrap();
    assert_eq!(replayed.backup_sha256, Some(backup_digest));
    assert_eq!(replay_outcome, PromotionOutcome::RestartCore);
}

#[test]
fn s17_2_store_reload_expires_quota_windows_on_their_independent_clocks() {
    let (connection, facts, _) = seeded_m3(2);
    let model = AgentModel {
        harness: "claude".into(),
        model: "fixture-model".into(),
    };
    let quota = SubscriptionAvailability {
        subscription: "claude-primary".into(),
        agent_model: model.clone(),
        weekly_remaining_pct: Some(5),
        five_hour_exhausted: true,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: Some(10_000),
        five_hour_reset_unix: Some(2_000),
        observed_unix: Some(1_500),
        valid_until_unix: Some(2_000),
        weekly_observed_unix: Some(1_000),
        five_hour_observed_unix: Some(1_500),
    };
    let snapshot =
        Snapshot::new(SnapshotKind::Quota, Seq(700), SnapshotBody::Quota(quota)).unwrap();
    insert_snapshot(&connection, &snapshot).unwrap();

    let loaded = thala_store::facts::load_claim_facts_with_runtime(
        &connection,
        &facts.claim.id,
        "runtime-independent-quota",
        2_500,
    )
    .unwrap();
    let quota = loaded
        .resources
        .subscriptions
        .iter()
        .find(|value| value.agent_model == model)
        .expect("quota snapshot remains visible after reload");
    assert_eq!(quota.weekly_remaining_pct, Some(5));
    assert!(!quota.five_hour_exhausted);
    assert_eq!(quota.weekly_observed_unix, Some(1_000));
    assert_eq!(quota.five_hour_observed_unix, Some(1_500));
}

#[test]
fn s17c_10_uid_lease_is_reused_after_spawn_failure_and_released_on_cancel() {
    let (connection, facts, budget) = seeded_m3(4);
    let record = dispatch_record(&facts, &budget, "uid-retry", 1);
    dispatch_job(&connection, &record, 8, 10).unwrap();
    let pool = [(23001, 23001)];
    assert!(begin_launch_with_uid_pool(
        &connection,
        &record.job.r#ref,
        JobIsolation::UidSeparated,
        &pool,
    )
    .unwrap());
    clear_launch_pending(&connection, &record.job.r#ref).unwrap();
    assert!(begin_launch_with_uid_pool(
        &connection,
        &record.job.r#ref,
        JobIsolation::UidSeparated,
        &pool,
    )
    .unwrap());
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM uid_leases WHERE job_id = 'uid-retry' AND attempt = 1 AND released_seq IS NULL",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        1
    );
    clear_launch_pending(&connection, &record.job.r#ref).unwrap();
    cancel_claim(&connection, &facts.claim.id, "operator request", 11, 60).unwrap();
    assert!(connection
        .query_row(
            "SELECT released_seq IS NOT NULL FROM uid_leases WHERE job_id = 'uid-retry' AND attempt = 1",
            [],
            |row| row.get::<_, bool>(0),
        )
        .unwrap());
}

#[test]
fn s17c_10_mark_uid_processes_cleared_is_allowed_during_release_switch() {
    let (connection, facts, budget) = seeded_m3(4);
    let record = dispatch_record(&facts, &budget, "uid-release-switch", 1);
    dispatch_job(&connection, &record, 8, 10).unwrap();
    assert!(begin_launch_with_uid_pool(
        &connection,
        &record.job.r#ref,
        JobIsolation::UidSeparated,
        &[(23001, 23001)],
    )
    .unwrap());
    set_dispatch_gate(
        &connection,
        DispatchGateReason::ReleaseSwitch,
        "promotion",
        "switching",
        true,
    )
    .unwrap();
    thala_store::write::mark_uid_processes_cleared(&connection, &record.job.r#ref).unwrap();
    thala_store::write::release_uid_lease(&connection, &record.job.r#ref, "test cleanup").unwrap();
}

#[test]
fn s17c_10_checked_gate_open_reports_whether_this_call_opened_it() {
    let connection = thala_store::connection::open_in_memory().unwrap();
    assert!(thala_store::write::set_dispatch_gate_checked_changed(
        &connection,
        DispatchGateReason::Drain,
        "upgrade",
        "upgrade drain",
        true,
    )
    .unwrap());
    assert!(!thala_store::write::set_dispatch_gate_checked_changed(
        &connection,
        DispatchGateReason::Drain,
        "down",
        "down request",
        true,
    )
    .unwrap());
    let gate = load_dispatch_gates(&connection).unwrap();
    assert_eq!(gate.len(), 1);
    assert_eq!(gate[0].detail, "upgrade drain");
    assert_eq!(gate[0].reason, DispatchGateReason::Drain);
}

#[test]
fn s17c_9_intake_closed_blocks_new_claims_but_allows_revisions_cancel_and_decide() {
    let (connection, facts, _) = seeded_m3(2);
    set_dispatch_gate(
        &connection,
        DispatchGateReason::IntakeClosed,
        "installer",
        "intake closed",
        true,
    )
    .unwrap();
    let new_facts = ClaimFactsBuilder::new("intake-closed-submit").build();
    let new_budget = Budget::new(
        BudgetId::from("intake-closed-submit-budget"),
        BudgetScope::Claim,
        BudgetOwner::Claim(new_facts.claim.id.clone()),
        Units(10),
    )
    .unwrap();
    let submit = SubmitRecord {
        claim: new_facts.claim.id.clone(),
        issue: None,
        repo: new_facts.claim.repo.to_string(),
        target_branch: new_facts.claim.target_branch.to_string(),
        spec: new_facts.spec.clone(),
        authorization: new_facts.authorization.clone(),
        budget: new_budget,
        workflow: new_facts.workflow.kind,
    };
    assert!(matches!(
        submit_claim(&connection, &submit, &new_facts.workflow),
        Err(thala_store::connection::StoreError::IntakeClosed)
    ));
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM claims WHERE claim_id = ?1",
                [new_facts.claim.id.as_ref()],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        0
    );

    let mut revised_spec = facts.spec.clone();
    revised_spec.version += 1;
    insert_spec(&connection, &revised_spec).unwrap();
    let mut revised_authorization = facts.authorization.clone();
    revised_authorization.version += 1;
    insert_authorization_version(
        &connection,
        &facts.claim.id,
        revised_authorization.version,
        &revised_authorization,
    )
    .unwrap();
    request_answer(
        &connection,
        &AnswerRequest {
            claim: facts.claim.id.clone(),
            question: thala_domain::next_step::Question::FinalApproval(ShipCandidateId::from(
                "intake-closed-decide",
            )),
            answer: AnswerRecord::Reject {
                reason: thala_domain::ids::NonEmptyString::new("declined").unwrap(),
            },
            origin: DecisionOrigin::MainAgentCli,
        },
    )
    .unwrap();
    cancel_claim(&connection, &facts.claim.id, "operator request", 10, 60).unwrap();
}

#[test]
fn s12a_subscription_slot_and_cost_reserved_in_same_transaction() {
    let (connection, facts, budget) = seeded_m3(4);
    let record = dispatch_record(&facts, &budget, "reservation-atomic", 1);
    connection
        .execute_batch(
            "CREATE TRIGGER reject_subscription_reservation
             BEFORE INSERT ON subscription_reservations
             BEGIN SELECT RAISE(ABORT, 'forced reservation failure'); END;",
        )
        .unwrap();

    assert!(dispatch_job(&connection, &record, 8, 10).is_err());
    let counts: (i64, i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM jobs WHERE job_id = 'reservation-atomic'),
                    (SELECT count(*) FROM budget_ledger),
                    (SELECT count(*) FROM subscription_reservations)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(counts, (0, 0, 0));

    connection
        .execute_batch("DROP TRIGGER reject_subscription_reservation;")
        .unwrap();
    assert_eq!(
        dispatch_job(&connection, &record, 8, 11).unwrap(),
        DispatchOutcome::Dispatched
    );
    let reservation: (String, i64, Option<i64>) = connection
        .query_row(
            "SELECT subscription, quota_pct, released_seq
             FROM subscription_reservations WHERE job_id = 'reservation-atomic' AND attempt = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(reservation, ("codex".into(), 5, None));

    supersede_ready_job(&connection, &record.job.r#ref, 12).unwrap();
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM subscription_reservations
                 WHERE job_id = 'reservation-atomic' AND released_seq IS NOT NULL",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        1
    );
}

#[test]
fn s12a_concurrent_dispatch_never_exceeds_per_subscription_slots() {
    for seed in 1..=32u64 {
        let (connection, facts, budget) = seeded_m3(3);
        let mut ready = Vec::new();
        let mut launched = Vec::new();
        let mut next_job = 0;
        let mut random = seed;

        for step in 0..48 {
            random = random
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let operation = ((random >> 32) % 3) as u8;
            match operation {
                0 => {
                    let record = dispatch_record(&facts, &budget, &format!("slot-{next_job}"), 1);
                    next_job += 1;
                    if dispatch_job(&connection, &record, 8, step as u64 + 10).unwrap()
                        == DispatchOutcome::Dispatched
                    {
                        ready.push(record);
                    }
                }
                1 if !ready.is_empty() => {
                    let record = ready.remove(0);
                    supersede_ready_job(&connection, &record.job.r#ref, step as u64 + 10).unwrap();
                }
                2 if !launched.is_empty() => {
                    let harvest = launched.remove(0);
                    assert!(matches!(
                        harvest_job_result(&connection, &harvest, step as u64 + 10).unwrap(),
                        HarvestOutcome::Collected(_)
                    ));
                }
                2 if !ready.is_empty() => {
                    let record = ready.remove(0);
                    let harvest = launched_record(
                        &connection,
                        &record,
                        &budget,
                        &format!("slot-runtime-{step}"),
                        2,
                        8,
                    );
                    launched.push(harvest);
                }
                _ => {}
            }

            let active: i64 = connection
                .query_row(
                    "SELECT count(*) FROM subscription_reservations WHERE released_seq IS NULL",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(
                active <= 3,
                "seed={seed}, step={step}: active subscription reservations exceeded limit: {active}"
            );
        }
    }
}

#[test]
fn s12a_reservation_released_exactly_once_on_harvest_and_supersede() {
    let (connection, facts, budget) = seeded_m3(4);

    let harvested = dispatch_record(&facts, &budget, "reservation-harvest", 1);
    dispatch_job(&connection, &harvested, 8, 10).unwrap();
    let harvest = launched_record(&connection, &harvested, &budget, "runtime-harvest", 2, 8);
    assert!(matches!(
        harvest_job_result(&connection, &harvest, 20).unwrap(),
        HarvestOutcome::Collected(_)
    ));
    let released_at: i64 = connection
        .query_row(
            "SELECT released_seq FROM subscription_reservations
             WHERE job_id = 'reservation-harvest' AND attempt = 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(matches!(
        harvest_job_result(&connection, &harvest, 21).unwrap(),
        HarvestOutcome::AlreadyCollected
    ));
    assert_eq!(
        connection
            .query_row(
                "SELECT released_seq FROM subscription_reservations
                 WHERE job_id = 'reservation-harvest' AND attempt = 1",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        released_at
    );

    let superseded = dispatch_record(&facts, &budget, "reservation-supersede", 1);
    dispatch_job(&connection, &superseded, 8, 22).unwrap();
    supersede_ready_job(&connection, &superseded.job.r#ref, 23).unwrap();
    let superseded_at: i64 = connection
        .query_row(
            "SELECT released_seq FROM subscription_reservations
             WHERE job_id = 'reservation-supersede' AND attempt = 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    supersede_ready_job(&connection, &superseded.job.r#ref, 24).unwrap();
    assert_eq!(
        connection
            .query_row(
                "SELECT released_seq FROM subscription_reservations
                 WHERE job_id = 'reservation-supersede' AND attempt = 1",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        superseded_at
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM budget_ledger
                 WHERE reservation_id IN ('reservation-reservation-harvest-1',
                                          'reservation-reservation-supersede-1')
                   AND kind = 'release'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        2
    );
}

#[test]
fn s12_job_usage_replay_idempotent_conflict_rejected() {
    let (connection, facts, budget) = seeded_m3(2);
    let record = dispatch_record(&facts, &budget, "usage-idempotent", 1);
    dispatch_job(&connection, &record, 8, 10).unwrap();
    let usage = UsageRecord {
        job: record.job.r#ref.clone(),
        agent_model: record.job.agent_model.clone(),
        source: UsageSourceKind::HarnessEvents,
        input_tokens: 120,
        output_tokens: 40,
        cache_read_tokens: 10,
        cache_write_tokens: 5,
        cost_micros: Some(25),
    };

    record_job_usage(&connection, &usage, record.reserve.amount, Units(0)).unwrap();
    record_job_usage(&connection, &usage, record.reserve.amount, Units(0)).unwrap();
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM job_usage WHERE job_id = 'usage-idempotent' AND attempt = 1",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        1
    );

    let mut conflicting = usage;
    conflicting.output_tokens += 1;
    assert!(record_job_usage(&connection, &conflicting, Units(1), Units(0)).is_err());
    assert_eq!(
        connection
            .query_row(
                "SELECT output_tokens FROM job_usage WHERE job_id = 'usage-idempotent' AND attempt = 1",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        40
    );
}

#[test]
fn s12_6_job_units_claim_budget_chain_unchanged_plus_usage_row() {
    let (connection, facts, budget) = seeded_m3(2);
    let mut record = dispatch_record(&facts, &budget, "job-budget-units", 1);
    record.estimate.amount = Units(1);
    record.reserve.amount = Units(1);
    assert_eq!(
        dispatch_job(&connection, &record, 8, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
    let usage = UsageRecord {
        job: record.job.r#ref.clone(),
        agent_model: record.job.agent_model.clone(),
        source: UsageSourceKind::HarnessEvents,
        input_tokens: 120,
        output_tokens: 40,
        cache_read_tokens: 10,
        cache_write_tokens: 5,
        cost_micros: Some(25),
    };
    record_job_usage(&connection, &usage, Units(1), Units(0)).unwrap();
    let harvest = launched_record(&connection, &record, &budget, "runtime-budget-units", 1, 0);
    assert!(matches!(
        harvest_job_result(&connection, &harvest, 20).unwrap(),
        HarvestOutcome::Collected(_)
    ));

    let ledger: Vec<(String, i64)> = connection
        .prepare(
            "SELECT kind, amount FROM budget_ledger
             WHERE budget_id = 'wp4-budget' ORDER BY seq",
        )
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        ledger,
        vec![
            ("estimate".into(), 1),
            ("reserve".into(), 1),
            // M3's frozen supersede fixture and the launch writer encode Bind as a zero-value
            // transition; the M4 F-B9 text currently asks for Units(1), so this assertion
            // records the existing M1/M3 behavior and the mismatch is reported as a spec gap.
            ("bind".into(), 0),
            ("settle".into(), 1),
            ("release".into(), 0),
        ]
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM job_usage WHERE job_id = 'job-budget-units'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
    assert_eq!(
        connection
            .query_row("SELECT input_tokens + output_tokens FROM job_usage WHERE job_id = 'job-budget-units'", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        160
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM budget_ledger WHERE budget_id = 'wp4-budget' AND kind = 'usage'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        0
    );
}

#[test]
fn s12_6_api_budget_remaining_is_profile_total_minus_all_versions() {
    let (connection, facts, budget) = seeded_m3(2);
    let record = dispatch_record(&facts, &budget, "api-budget-profile", 1);
    dispatch_job(&connection, &record, 8, 10).unwrap();
    for (id, provider, limit) in [
        ("api:pi:p:v1", "pi:p", 500),
        ("api:pi:p:v2", "pi:p", 1000),
        ("api:other:v1", "other", 1000),
    ] {
        let api_budget = Budget::new(
            BudgetId::from(id),
            BudgetScope::Api,
            BudgetOwner::Api {
                provider: provider.into(),
            },
            Units(limit),
        )
        .unwrap();
        insert_budget(&connection, &api_budget).unwrap();
    }
    connection
        .execute_batch(
            "INSERT INTO budget_ledger(entry_id, budget_id, reservation_id, kind, amount,
                                       job_id, attempt, settlement_key, seq)
                 VALUES ('v1-reserve', 'api:pi:p:v1', 'v1-api-reserve', 'reserve', 400,
                         NULL, NULL, NULL, 10),
                        ('v1-settle', 'api:pi:p:v1', 'v1-api-reserve', 'settle', 400,
                         'api-budget-profile', 1, 'profile-v1-settle', 11),
                        ('v2-reserve', 'api:pi:p:v2', 'v2-api-reserve', 'reserve', 150,
                         NULL, NULL, NULL, 12),
                        ('v2-settle', 'api:pi:p:v2', 'v2-api-reserve', 'settle', 50,
                         'api-budget-profile', 1, 'profile-v2-settle', 13);
             INSERT INTO job_api_reservations(job_id, attempt, budget_id, reservation_id, profile)
                 VALUES ('api-budget-profile', 1, 'api:pi:p:v1', 'v1-api-reserve', 'p');
             INSERT INTO job_usage(job_id, attempt, agent_harness, agent_model, source,
                                   input_tokens, output_tokens, cache_read_tokens,
                                   cache_write_tokens, settled_units, overrun_units, recorded_seq)
                 VALUES ('api-budget-profile', 1, 'pi', 'model', 'api_response', 500, 500, 0, 0,
                         400, 30, 14);",
        )
        .unwrap();

    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert_eq!(loaded.resources.api_budget_remaining, Units(420));
    assert_eq!(
        thala_domain::budget::pi_dispatchable_remaining(Units(420), Units(500)),
        Units(0)
    );
}

#[test]
fn s12_api_budget_version_parser_handles_v_prefixed_profiles_and_skips_malformed_ids() {
    for profile in ["vllm", "v1", "v2"] {
        let (connection, facts, claim_budget) = seeded_m3(4);
        for (version, limit) in [(1, 20), (2, 100)] {
            insert_budget(
                &connection,
                &Budget::new(
                    BudgetId::from(format!("api:pi:{profile}:v{version}")),
                    BudgetScope::Api,
                    BudgetOwner::Api {
                        provider: format!("pi:{profile}"),
                    },
                    Units(limit),
                )
                .unwrap(),
            )
            .unwrap();
        }
        insert_budget(
            &connection,
            &Budget::new(
                BudgetId::from(format!("api:pi:{profile}:invalid")),
                BudgetScope::Api,
                BudgetOwner::Api {
                    provider: format!("pi:{profile}"),
                },
                Units(10_000),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(load_claim_facts(&connection, &facts.claim.id).is_ok());

        let record = pi_dispatch_record(&facts, &claim_budget, &format!("profile-{profile}"));
        assert_eq!(
            dispatch_job_with_api_budget(
                &connection,
                &record,
                8,
                10,
                Some(profile),
                Some(Units(50)),
                &common::m3::pi_provider_mapping(&record.job.agent_model),
            )
            .unwrap(),
            DispatchOutcome::Dispatched,
            "profile {profile} should select v2 and ignore the malformed id"
        );
        let selected: String = connection
            .query_row(
                "SELECT budget_id FROM job_api_reservations WHERE job_id = ?1 AND attempt = 1",
                [format!("profile-{profile}")],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(selected, format!("api:pi:{profile}:v2"));
    }
}

#[test]
fn s17_2_store_quota_windows_expire_independently() {
    let connection = thala_store::connection::open_in_memory().unwrap();
    let facts = ClaimFactsBuilder::development_m3().build();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    let quota = SubscriptionAvailability {
        subscription: "claude".into(),
        agent_model: AgentModel {
            harness: "claude".into(),
            model: "sonnet".into(),
        },
        weekly_remaining_pct: Some(5),
        five_hour_exhausted: true,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: Some(20_000),
        five_hour_reset_unix: Some(6_000),
        observed_unix: Some(5_000),
        valid_until_unix: Some(6_000),
        weekly_observed_unix: Some(1_000),
        five_hour_observed_unix: Some(5_000),
    };
    let snapshot =
        Snapshot::new(SnapshotKind::Quota, Seq(100), SnapshotBody::Quota(quota)).unwrap();
    insert_snapshot(&connection, &snapshot).unwrap();

    let loaded =
        load_claim_facts_with_runtime(&connection, &facts.claim.id, "runtime-quota", 7_000)
            .unwrap();
    let quota = loaded
        .resources
        .subscriptions
        .iter()
        .find(|value| value.subscription == "claude")
        .unwrap();
    assert_eq!(quota.weekly_remaining_pct, Some(5));
    assert!(!quota.five_hour_exhausted);
}
