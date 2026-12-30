mod common;

use common::m3::{dispatch_record, seeded_m3};
use thala_domain::authorization::AgentModel;
use thala_domain::budget::{
    Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, SettlementKey, Units, UsageRecord,
    UsageSourceKind,
};
use thala_domain::ids::{BudgetId, ClaimId, JobId, LedgerEntryId, ReservationId, Seq};
use thala_domain::job::{JobIsolation, JobOutcome, JobResult, JobResultBinding, RuntimeEnvelope};
use thala_domain::resource::SubscriptionAvailability;
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_store::facts::{load_api_budget_remaining_by_profile, load_cost_view};
use thala_store::write::{
    begin_launch, dispatch_job, dispatch_job_with_api_budget, harvest_job_result_with_usage,
    insert_budget, insert_claim, insert_job, insert_snapshot, launch_job, record_job_usage,
    DispatchOutcome, DispatchRecord, HarvestOutcome, HarvestRecord,
};
use thala_testkit::builders::{builder_model, reviewer_model};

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

fn pi_record(
    facts: &thala_domain::facts::ClaimFacts,
    budget: &Budget,
    name: &str,
) -> DispatchRecord {
    let mut record = dispatch_record(facts, budget, name, 1);
    record.job.agent_model = AgentModel {
        harness: "pi".into(),
        model: "test-model".into(),
    };
    record
}

fn claim_units(record: &mut DispatchRecord, amount: u64) {
    record.estimate.amount = Units(amount);
    record.reserve.amount = Units(amount);
}

fn usage_record(
    record: &DispatchRecord,
    source: UsageSourceKind,
    input: u64,
    output: u64,
) -> UsageRecord {
    UsageRecord {
        job: record.job.r#ref.clone(),
        agent_model: record.job.agent_model.clone(),
        source,
        input_tokens: input,
        output_tokens: output,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        cost_micros: None,
    }
}

fn launched_harvest(
    connection: &thala_store::connection::Connection,
    record: &DispatchRecord,
    budget: &Budget,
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
    let job = record.job.r#ref.clone();
    HarvestRecord {
        job: job.clone(),
        result: JobResult {
            binding: JobResultBinding {
                job: job.clone(),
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
        settle: Some(LedgerEntry {
            id: LedgerEntryId::from(format!("settle-{}", job.job)),
            budget: budget.id.clone(),
            reservation: record.job.reservation.clone(),
            kind: LedgerKind::Settle,
            amount: Units(settle_units),
            job: Some(job.clone()),
            settlement_key: Some(SettlementKey::new(format!(
                "{}:{}:terminal",
                job.job, job.attempt
            ))),
            seq: Seq(0),
        }),
        release: Some(LedgerEntry {
            id: LedgerEntryId::from(format!("release-{}", job.job)),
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

fn ledger_kinds(
    connection: &thala_store::connection::Connection,
    budget_id: &str,
    reservation_id: &str,
) -> Vec<(String, i64)> {
    connection
        .prepare(
            "SELECT kind, amount FROM budget_ledger
             WHERE budget_id = ?1 AND reservation_id = ?2 ORDER BY seq",
        )
        .unwrap()
        .query_map(rusqlite::params![budget_id, reservation_id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

fn insert_codex_quota(connection: &thala_store::connection::Connection, now: u64, remaining: u8) {
    let quota = SubscriptionAvailability {
        subscription: "codex".into(),
        agent_model: builder_model(),
        weekly_remaining_pct: Some(remaining),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: Some(now.saturating_add(1_000_000)),
        five_hour_reset_unix: None,
        observed_unix: Some(now),
        valid_until_unix: None,
        weekly_observed_unix: Some(now),
        five_hour_observed_unix: None,
    };
    let snapshot =
        Snapshot::new(SnapshotKind::Quota, Seq(now), SnapshotBody::Quota(quota)).unwrap();
    insert_snapshot(connection, &snapshot).unwrap();
}

#[test]
fn s12_non_api_harvest_keeps_prerecorded_usage_when_record_settle_differs() {
    let (connection, facts, budget) = seeded_m3(4);
    let mut record = dispatch_record(&facts, &budget, "non-api-keep-usage", 1);
    claim_units(&mut record, 1);
    assert_eq!(
        dispatch_job(&connection, &record, 8, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
    let usage = usage_record(&record, UsageSourceKind::HarnessEvents, 250_000, 0);
    record_job_usage(&connection, &usage, Units(1), Units(0)).unwrap();

    let harvest = launched_harvest(&connection, &record, &budget, "runtime-keep-usage", 0, 1);
    assert!(matches!(
        harvest_job_result_with_usage(&connection, &harvest, None, 20).unwrap(),
        HarvestOutcome::Collected(_)
    ));

    assert_eq!(
        connection
            .query_row(
                "SELECT source, input_tokens, output_tokens, settled_units, overrun_units
                 FROM job_usage WHERE job_id = 'non-api-keep-usage' AND attempt = 1",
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
        ("harness_events".into(), 250_000, 0, 1, 0),
        "harvest 沿用 record_job_usage 的派生 settled，不改成 HarvestRecord.settle"
    );
    assert_eq!(
        ledger_kinds(&connection, "wp4-budget", record.job.reservation.as_ref()),
        vec![
            ("estimate".into(), 1),
            ("reserve".into(), 1),
            ("bind".into(), 0),
            ("settle".into(), 0),
            ("release".into(), 1),
        ]
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM budget_ledger
                 WHERE budget_id = 'wp4-budget' AND kind = 'usage'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        0
    );
}

#[test]
fn s12_settle_overrun_never_fails_harvest() {
    let (connection, facts, claim_budget) = seeded_m3(4);
    insert_budget(&connection, &api_budget("p", 1, 200)).unwrap();
    let mut record = pi_record(&facts, &claim_budget, "pi-overrun-harvest");
    claim_units(&mut record, 1);
    assert_eq!(
        dispatch_job_with_api_budget(
            &connection,
            &record,
            8,
            10,
            Some("p"),
            Some(Units(100)),
            &common::m3::pi_provider_mapping(&record.job.agent_model)
        )
        .unwrap(),
        DispatchOutcome::Dispatched
    );
    let harvest = launched_harvest(
        &connection,
        &record,
        &claim_budget,
        "runtime-pi-overrun-harvest",
        1,
        0,
    );
    let usage = usage_record(&record, UsageSourceKind::ApiResponse, 250_000, 0);
    assert!(matches!(
        harvest_job_result_with_usage(&connection, &harvest, Some(&usage), 20).unwrap(),
        HarvestOutcome::Collected(_)
    ));

    assert_eq!(
        ledger_kinds(&connection, "api:pi:p:v1", "api:pi-overrun-harvest:1"),
        vec![
            ("estimate".into(), 100),
            ("reserve".into(), 100),
            ("bind".into(), 0),
            ("usage".into(), 250),
            ("settle".into(), 100),
            ("release".into(), 0),
        ]
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT settled_units, overrun_units FROM job_usage
                 WHERE job_id = 'pi-overrun-harvest' AND attempt = 1",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .unwrap(),
        (100, 150)
    );
    assert_eq!(
        load_api_budget_remaining_by_profile(&connection).unwrap()["p"],
        Units(0)
    );

    let mut next = pi_record(&facts, &claim_budget, "pi-overrun-blocked");
    claim_units(&mut next, 1);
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
}

#[test]
fn s17_2_pi_overrun_reduces_remaining_and_blocks_next() {
    let (connection, facts, claim_budget) = seeded_m3(4);
    insert_budget(&connection, &api_budget("p", 1, 200)).unwrap();
    let mut record = pi_record(&facts, &claim_budget, "pi-remaining-below-next");
    claim_units(&mut record, 1);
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
    let harvest = launched_harvest(
        &connection,
        &record,
        &claim_budget,
        "runtime-pi-remaining-below-next",
        1,
        0,
    );
    let usage = usage_record(&record, UsageSourceKind::ApiResponse, 150_000, 0);
    harvest_job_result_with_usage(&connection, &harvest, Some(&usage), 20).unwrap();

    assert_eq!(
        load_api_budget_remaining_by_profile(&connection).unwrap()["p"],
        Units(50)
    );
    let mut next = pi_record(&facts, &claim_budget, "pi-next-blocked");
    claim_units(&mut next, 1);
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
}

#[test]
fn s12_unobservable_usage_settles_full_reservation() {
    let (connection, facts, claim_budget) = seeded_m3(4);
    insert_budget(&connection, &api_budget("p", 1, 200)).unwrap();
    let mut record = pi_record(&facts, &claim_budget, "pi-unobservable");
    claim_units(&mut record, 1);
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
    let harvest = launched_harvest(
        &connection,
        &record,
        &claim_budget,
        "runtime-pi-unobservable",
        1,
        0,
    );
    harvest_job_result_with_usage(&connection, &harvest, None, 20).unwrap();

    assert_eq!(
        ledger_kinds(&connection, "api:pi:p:v1", "api:pi-unobservable:1"),
        vec![
            ("estimate".into(), 100),
            ("reserve".into(), 100),
            ("bind".into(), 0),
            ("settle".into(), 100),
            ("release".into(), 0),
        ]
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT source, input_tokens, output_tokens, settled_units, overrun_units
                 FROM job_usage WHERE job_id = 'pi-unobservable' AND attempt = 1",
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
        ("unobservable".into(), 0, 0, 100, 0)
    );
    assert_eq!(
        load_api_budget_remaining_by_profile(&connection).unwrap()["p"],
        Units(100)
    );
    assert_eq!(
        load_cost_view(&connection, &facts.claim.id)
            .unwrap()
            .unobserved_jobs,
        1
    );
}

#[test]
fn s12_api_budget_created_from_config_versioned() {
    let (connection, facts, claim_budget) = seeded_m3(32);
    insert_budget(&connection, &api_budget("p", 1, 1_000)).unwrap();
    let mut records = Vec::new();
    for index in 0..10 {
        let mut record = pi_record(&facts, &claim_budget, &format!("pi-versioned-{index}"));
        claim_units(&mut record, 1);
        assert_eq!(
            dispatch_job_with_api_budget(
                &connection,
                &record,
                32,
                10,
                Some("p"),
                Some(Units(100)),
                &common::m3::pi_provider_mapping(&record.job.agent_model)
            )
            .unwrap(),
            DispatchOutcome::Dispatched,
            "第 {index} 筆必須在任何 harvest 之前預留成功"
        );
        records.push(record);
    }

    for (index, record) in records.iter().enumerate() {
        let harvest = launched_harvest(
            &connection,
            record,
            &claim_budget,
            &format!("runtime-pi-versioned-{index}"),
            1,
            0,
        );
        let usage = usage_record(record, UsageSourceKind::ApiResponse, 115_000, 0);
        assert!(matches!(
            harvest_job_result_with_usage(&connection, &harvest, Some(&usage), 20 + index as u64)
                .unwrap(),
            HarvestOutcome::Collected(_)
        ));
    }

    assert_eq!(
        connection
            .query_row(
                "SELECT coalesce(sum(amount), 0) FROM budget_ledger
                 WHERE budget_id = 'api:pi:p:v1' AND kind = 'settle'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        1_000
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT coalesce(sum(overrun_units), 0) FROM job_usage",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        150
    );
    assert_eq!(
        load_api_budget_remaining_by_profile(&connection).unwrap()["p"],
        Units(0)
    );

    insert_budget(&connection, &api_budget("p", 2, 2_000)).unwrap();
    assert_eq!(
        load_api_budget_remaining_by_profile(&connection).unwrap()["p"],
        Units(850)
    );
    insert_budget(&connection, &api_budget("p", 3, 1_100)).unwrap();
    assert_eq!(
        load_api_budget_remaining_by_profile(&connection).unwrap()["p"],
        Units(0)
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM budgets WHERE provider = 'pi:p' AND scope = 'api'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        3
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM job_api_reservations WHERE budget_id = 'api:pi:p:v1'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        10
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM job_api_reservations WHERE budget_id <> 'api:pi:p:v1'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        0
    );

    let mut next = pi_record(&facts, &claim_budget, "pi-versioned-after-1100");
    claim_units(&mut next, 1);
    assert_eq!(
        dispatch_job_with_api_budget(
            &connection,
            &next,
            32,
            40,
            Some("p"),
            Some(Units(100)),
            &common::m3::pi_provider_mapping(&next.job.agent_model)
        )
        .unwrap(),
        DispatchOutcome::BudgetExhausted
    );
}

#[test]
fn s12_cost_view_root_aggregates_children() {
    let (connection, facts, budget) = seeded_m3(8);
    let mut observed = dispatch_record(&facts, &budget, "root-observed", 1);
    claim_units(&mut observed, 1);
    let mut unobserved = dispatch_record(&facts, &budget, "root-unobserved", 1);
    claim_units(&mut unobserved, 1);
    dispatch_job(&connection, &observed, 8, 10).unwrap();
    dispatch_job(&connection, &unobserved, 8, 11).unwrap();
    record_job_usage(
        &connection,
        &usage_record(&observed, UsageSourceKind::HarnessEvents, 100, 40),
        Units(1),
        Units(0),
    )
    .unwrap();
    let harvest = launched_harvest(
        &connection,
        &unobserved,
        &budget,
        "runtime-root-unobserved",
        1,
        0,
    );
    harvest_job_result_with_usage(&connection, &harvest, None, 20).unwrap();

    for (name, input, output) in [("child-1", 10, 20), ("child-2", 7, 3)] {
        let mut child = facts.claim.clone();
        child.id = ClaimId::from(name);
        child.parent = Some(facts.claim.id.clone());
        child.root = facts.claim.root.clone();
        child.closure = None;
        insert_claim(&connection, &child).unwrap();
        let mut job = observed.job.clone();
        job.r#ref.job = JobId::from(name);
        job.claim = child.id.clone();
        job.reservation = ReservationId::from(format!("reservation-{name}"));
        insert_job(&connection, &job).unwrap();
        let mut child_record = observed.clone();
        child_record.job = job;
        record_job_usage(
            &connection,
            &usage_record(&child_record, UsageSourceKind::HarnessEvents, input, output),
            Units(0),
            Units(0),
        )
        .unwrap();
    }

    let cost = load_cost_view(&connection, &facts.claim.id).unwrap();
    assert_eq!(cost.claim_tokens, 140);
    assert_eq!(cost.root_tokens, 180);
    assert_eq!(cost.unobserved_jobs, 1);
}

#[test]
fn s12_6_job_units_claim_budget_chain_unchanged_plus_usage_row() {
    let (connection, facts, budget) = seeded_m3(4);
    let now = 1_700_000_000;
    insert_codex_quota(&connection, now, 80);
    let mut record = dispatch_record(&facts, &budget, "subscription-usage-chain", 1);
    claim_units(&mut record, 1);
    assert_eq!(
        dispatch_job(&connection, &record, 8, now).unwrap(),
        DispatchOutcome::Dispatched
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT subscription, quota_pct, released_seq IS NULL
                 FROM subscription_reservations WHERE job_id = 'subscription-usage-chain'",
                [],
                |row| Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, bool>(2)?
                )),
            )
            .unwrap(),
        ("codex".into(), 5, true)
    );

    let harvest = launched_harvest(
        &connection,
        &record,
        &budget,
        "runtime-subscription-usage-chain",
        1,
        0,
    );
    let usage = usage_record(&record, UsageSourceKind::HarnessEvents, 120, 40);
    assert!(matches!(
        harvest_job_result_with_usage(&connection, &harvest, Some(&usage), now).unwrap(),
        HarvestOutcome::Collected(_)
    ));

    assert_eq!(
        ledger_kinds(&connection, "wp4-budget", record.job.reservation.as_ref()),
        vec![
            ("estimate".into(), 1),
            ("reserve".into(), 1),
            ("bind".into(), 0),
            ("settle".into(), 1),
            ("release".into(), 0),
        ]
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
    assert_eq!(
        connection
            .query_row(
                "SELECT input_tokens, output_tokens, settled_units, overrun_units
                 FROM job_usage WHERE job_id = 'subscription-usage-chain'",
                [],
                |row| Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                )),
            )
            .unwrap(),
        (120, 40, 1, 0)
    );
    assert!(connection
        .query_row(
            "SELECT released_seq IS NOT NULL FROM subscription_reservations
             WHERE job_id = 'subscription-usage-chain'",
            [],
            |row| row.get::<_, bool>(0),
        )
        .unwrap());
}

#[test]
fn s12a_quota_reservation_skips_to_next_before_overrun() {
    let (connection, facts, budget) = seeded_m3(8);
    let now = 1_700_000_000;
    // 先在較高觀測下建立 3 筆 builder 預留，再發布規格給定的 20% 觀測。
    // subscription_reservation_ok 會把即將寫入的 5 點也算進 10% 門檻，20% 當下只能成立兩筆。
    insert_codex_quota(&connection, now, 80);
    for index in 0..3 {
        let record = dispatch_record(&facts, &budget, &format!("quota-codex-{index}"), 1);
        assert_eq!(
            dispatch_job(&connection, &record, 8, now).unwrap(),
            DispatchOutcome::Dispatched
        );
    }
    insert_codex_quota(&connection, now + 1, 20);
    assert_eq!(
        connection
            .query_row(
                "SELECT coalesce(sum(quota_pct), 0) FROM subscription_reservations
                 WHERE subscription = 'codex' AND released_seq IS NULL",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        15
    );

    let fourth = dispatch_record(&facts, &budget, "quota-codex-4", 1);
    assert_eq!(
        dispatch_job(&connection, &fourth, 8, now + 1).unwrap(),
        DispatchOutcome::CapacityFull,
        "觀測 20% 且已有 3 筆各 5 點預留時，第 4 個同訂閱 CapacityFull，store 不自動改選"
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM jobs WHERE job_id = 'quota-codex-4'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        0
    );

    let mut other = dispatch_record(&facts, &budget, "quota-claude-1", 1);
    other.job.agent_model = reviewer_model();
    assert_eq!(
        dispatch_job(&connection, &other, 8, now + 1).unwrap(),
        DispatchOutcome::Dispatched
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT subscription, quota_pct FROM subscription_reservations
                 WHERE job_id = 'quota-claude-1'",
                [],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
            )
            .unwrap(),
        ("claude".into(), 5)
    );
}

#[test]
fn pause_before_launch_returns_api_budget_and_creates_no_usage() {
    let (db, facts, claim_budget) = seeded_m3(4);
    insert_budget(&db, &api_budget("p", 1, 200)).unwrap();
    let record = pi_record(&facts, &claim_budget, "pi-paused");
    let outcome = dispatch_job_with_api_budget(
        &db,
        &record,
        8,
        10,
        Some("p"),
        Some(Units(100)),
        &common::m3::pi_provider_mapping(&record.job.agent_model),
    )
    .unwrap();
    assert_eq!(outcome, DispatchOutcome::Dispatched);
    assert_eq!(
        load_api_budget_remaining_by_profile(&db).unwrap()["p"],
        Units(100)
    );
    thala_store::write::pauses::pause(
        &db,
        &thala_domain::projection::PauseKey::Claim(facts.claim.id),
        "cli",
        "等候",
    )
    .unwrap();
    thala_store::write::pauses::apply_queued(&db).unwrap();
    assert_eq!(
        load_api_budget_remaining_by_profile(&db).unwrap()["p"],
        Units(200)
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM job_usage", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
}
