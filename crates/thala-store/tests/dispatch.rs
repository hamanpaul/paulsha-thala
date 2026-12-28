mod common;

use common::m3::{dispatch_record, seeded_m3, seeded_m3_with_planner};
use thala_domain::job::{
    reconcile_pending_ready, stage_dispatch_holds, DispatchHoldReason, JobIsolation,
    RuntimeEnvelope,
};
use thala_domain::next_step::{NextAction, ReadyJob};
use thala_domain::persona::Persona;
use thala_store::facts::{load_ledger, load_slot_usage};
use thala_store::write::{
    begin_launch, clear_launch_pending, dispatch_job, launch_job, supersede_ready_job,
    DispatchOutcome,
};

#[test]
fn dispatch_job_writes_job_and_reserve_atomically() {
    let (connection, facts, budget) = seeded_m3(2);
    let record = dispatch_record(&facts, &budget, "dispatch-once", 1);

    assert_eq!(
        dispatch_job(&connection, &record, 8, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
    assert_eq!(
        dispatch_job(&connection, &record, 8, 11).unwrap(),
        DispatchOutcome::AlreadyDispatched
    );
    let counts: (i64, i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM jobs WHERE job_id = 'dispatch-once'),
                    (SELECT count(*) FROM budget_ledger),
                    (SELECT count(*) FROM notifications WHERE kind = 'job_dispatched')",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(counts, (1, 2, 1));
}

#[test]
fn dispatch_idempotence_ignores_lifecycle_fields_but_rejects_binding_changes() {
    let (connection, facts, budget) = seeded_m3(3);
    let record = dispatch_record(&facts, &budget, "dispatch-after-launch", 1);
    dispatch_job(&connection, &record, 8, 10).unwrap();
    assert!(begin_launch(&connection, &record.job.r#ref, JobIsolation::UidSeparated).unwrap());
    launch_job(
        &connection,
        &record.job.r#ref,
        &RuntimeEnvelope {
            runtime_instance_id: "runtime-idempotent".into(),
            pid: 701,
            process_start_time: 702,
            process_group_id: 703,
            nonce: "nonce-idempotent".into(),
        },
        11,
    )
    .unwrap();
    let before: (i64, i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM budget_ledger),
                    (SELECT count(*) FROM notifications WHERE kind = 'job_dispatched'),
                    (SELECT count(*) FROM jobs)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        dispatch_job(&connection, &record, 8, 12).unwrap(),
        DispatchOutcome::AlreadyDispatched
    );
    let after: (i64, i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM budget_ledger),
                    (SELECT count(*) FROM notifications WHERE kind = 'job_dispatched'),
                    (SELECT count(*) FROM jobs)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(before, after);

    let mut mismatch = record;
    mismatch.job.shell = thala_domain::job::Shell::PowerShell;
    assert!(dispatch_job(&connection, &mismatch, 8, 13).is_err());
}

#[test]
fn dispatch_idempotence_rejects_each_frozen_binding_dimension_without_writes() {
    for field in [
        "persona",
        "stage",
        "claim",
        "agent_model",
        "stage_contract_digest",
        "generation",
        "reservation",
        "input",
    ] {
        let (connection, facts, budget) = seeded_m3(3);
        let record = dispatch_record(&facts, &budget, "dispatch-binding-matrix", 1);
        assert_eq!(
            dispatch_job(&connection, &record, 8, 10).unwrap(),
            DispatchOutcome::Dispatched
        );
        let before = write_counts(&connection);
        let mut changed = record.clone();
        match field {
            "persona" => changed.job.persona = Persona::Reviewer,
            "stage" => changed.job.stage = "different-stage".into(),
            "claim" => changed.job.claim = "other-claim".into(),
            "agent_model" => changed.job.agent_model = thala_testkit::builders::reviewer_model(),
            "stage_contract_digest" => {
                changed.job.stage_contract_digest = thala_domain::digest::Digest::of(field)
            }
            "generation" => changed.job.generation += 1,
            "reservation" => changed.job.reservation = "different-reservation".into(),
            "input" => {
                changed
                    .job
                    .input
                    .seed_inputs
                    .insert("changed".into(), thala_domain::digest::Digest::of("digest"));
            }
            _ => unreachable!(),
        }
        assert!(
            dispatch_job(&connection, &changed, 8, 11).is_err(),
            "{field}"
        );
        assert_eq!(write_counts(&connection), before, "{field}");
    }
}

#[test]
fn dispatch_idempotence_survives_supersede_without_new_accounting() {
    let (connection, facts, budget) = seeded_m3(2);
    let record = dispatch_record(&facts, &budget, "dispatch-after-supersede", 1);
    dispatch_job(&connection, &record, 8, 10).unwrap();
    supersede_ready_job(&connection, &record.job.r#ref, 11).unwrap();
    let before: i64 = connection
        .query_row("SELECT count(*) FROM budget_ledger", [], |row| row.get(0))
        .unwrap();
    assert_eq!(
        dispatch_job(&connection, &record, 8, 12).unwrap(),
        DispatchOutcome::AlreadyDispatched
    );
    let after: i64 = connection
        .query_row("SELECT count(*) FROM budget_ledger", [], |row| row.get(0))
        .unwrap();
    assert_eq!(before, after);
}

#[test]
fn dispatch_job_ledger_sequence_passes_ledger_apply() {
    let (connection, facts, budget) = seeded_m3(2);
    let record = dispatch_record(&facts, &budget, "ledger-sequence", 1);
    dispatch_job(&connection, &record, 8, 10).unwrap();
    let ledger = load_ledger(&connection, &facts.claim.id).unwrap();
    let loaded_budget = thala_store::facts::load_budgets(&connection, &facts.claim.id).unwrap();
    let budget = loaded_budget
        .iter()
        .find(|entry| entry.id == budget.id)
        .unwrap();
    let mut history = Vec::new();
    for entry in &ledger {
        thala_domain::budget::ledger_apply(budget, &history, entry).unwrap();
        history.push(entry.clone());
    }
}

#[test]
fn dispatch_rechecks_the_ledger_after_job_insert_and_uses_the_allocated_reserve_seq() {
    for (when, expected) in [
        ("before", "budget ledger Reserve"),
        ("after", "budget ledger Estimate"),
        ("broken", "ledger job reference"),
    ] {
        let (connection, facts, budget) = seeded_m3(2);
        let record = dispatch_record(&facts, &budget, "recheck", 1);
        // 試算的 Reserve 序號為 0，先於超額釋放。真正入帳的序號在兩筆舊分錄之後。
        if when == "before" {
            connection.execute_batch(
                "INSERT INTO budget_ledger(entry_id, budget_id, reservation_id, kind, amount, seq)
                 VALUES ('old-1','wp4-budget','other','release',10,1),
                        ('old-2','wp4-budget','other','reserve',95,2);
                 UPDATE sequence SET next = 1000 WHERE name = 'facts';"
            ).unwrap();
        } else {
            let (amount, attempt) = if when == "broken" {
                (0, "1")
            } else {
                (101, "NULL")
            };
            connection.execute_batch(&format!(
                "CREATE TEMP TRIGGER on_dispatch AFTER INSERT ON jobs BEGIN
                 INSERT INTO budget_ledger(entry_id, budget_id, reservation_id, kind, amount, attempt, seq)
                 VALUES ('new','wp4-budget','other','reserve',{amount},{attempt},1); END;"
            )).unwrap();
        }
        let before = load_ledger(&connection, &facts.claim.id).unwrap();
        let error = dispatch_job(&connection, &record, 8, 10)
            .unwrap_err()
            .to_string();
        assert!(error.contains(expected), "{when}: {error}");
        assert_eq!(load_ledger(&connection, &facts.claim.id).unwrap(), before);
        let count: i64 = connection
            .query_row(
                "SELECT count(*) FROM jobs WHERE job_id='recheck'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
    }
}

#[test]
fn dispatch_job_refuses_when_slots_full() {
    let (connection, facts, budget) = seeded_m3(1);
    let first = dispatch_record(&facts, &budget, "first", 1);
    let second = dispatch_record(&facts, &budget, "second", 1);
    assert_eq!(
        dispatch_job(&connection, &first, 8, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
    assert_eq!(
        dispatch_job(&connection, &second, 8, 11).unwrap(),
        DispatchOutcome::CapacityFull
    );
    let jobs: i64 = connection
        .query_row("SELECT count(*) FROM jobs", [], |row| row.get(0))
        .unwrap();
    assert_eq!(jobs, 1);
}

#[test]
fn dispatch_job_uses_configured_worktree_capacity_and_exempts_planner() {
    let (connection, facts, budget) = seeded_m3(3);
    let blocked = dispatch_record(&facts, &budget, "capacity-zero", 1);
    assert_eq!(
        dispatch_job(&connection, &blocked, 0, 10).unwrap(),
        DispatchOutcome::CapacityFull
    );
    let empty: (i64, i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM jobs), (SELECT count(*) FROM budget_ledger),
                    (SELECT count(*) FROM notifications WHERE kind = 'job_dispatched')",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(empty, (0, 0, 0));

    let (connection, facts, budget) = seeded_m3_with_planner(3);
    let mut planner = dispatch_record(&facts, &budget, "planner-zero-capacity", 1);
    let planner_stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.persona == Persona::Planner)
        .unwrap();
    planner.job.stage = planner_stage.id.clone();
    planner.job.persona = Persona::Planner;
    planner.job.stage_contract_digest = planner_stage.contract_digest();
    assert_eq!(
        dispatch_job(&connection, &planner, 0, 11).unwrap(),
        DispatchOutcome::Dispatched
    );
    assert_eq!(load_slot_usage(&connection).unwrap().reserved_worktrees, 0);

    let (connection, facts, budget) = seeded_m3(3);
    let first = dispatch_record(&facts, &budget, "capacity-one-first", 1);
    assert_eq!(
        dispatch_job(&connection, &first, 1, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
    let mut reviewer = dispatch_record(&facts, &budget, "capacity-one-reviewer", 1);
    let reviewer_stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.persona == Persona::Reviewer)
        .unwrap();
    reviewer.job.stage = reviewer_stage.id.clone();
    reviewer.job.persona = Persona::Reviewer;
    reviewer.job.stage_contract_digest = reviewer_stage.contract_digest();
    assert_eq!(
        dispatch_job(&connection, &reviewer, 1, 11).unwrap(),
        DispatchOutcome::CapacityFull
    );

    let (connection, facts, budget) = seeded_m3(2);
    let above_default = dispatch_record(&facts, &budget, "capacity-nine", 1);
    assert_eq!(
        dispatch_job(&connection, &above_default, 9, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
}

#[test]
fn dispatch_job_capacity_counts_live_worktrees_and_pending_reservations() {
    let (connection, facts, budget) = seeded_m3(3);
    let pending = dispatch_record(&facts, &budget, "capacity-pending", 1);
    assert_eq!(
        dispatch_job(&connection, &pending, 2, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
    let live = dispatch_record(&facts, &budget, "capacity-live", 1);
    assert_eq!(
        dispatch_job(&connection, &live, 2, 11).unwrap(),
        DispatchOutcome::Dispatched
    );
    connection
        .execute(
            "INSERT INTO worktrees(worktree_id, job_id, attempt, claim_id, path, branch, temp_ref, created_seq)
             VALUES ('capacity-live-wt', 'capacity-live', 1, ?1, 'fake-path', NULL, NULL, 100)",
            [facts.claim.id.as_ref()],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO worktree_events(worktree_id, seq, kind, detail_json)
             VALUES ('capacity-live-wt', 101, 'intended', '{}'), ('capacity-live-wt', 102, 'created', '{}')",
            [],
        )
        .unwrap();
    let blocked = dispatch_record(&facts, &budget, "capacity-over-live-and-reserved", 1);
    assert_eq!(
        dispatch_job(&connection, &blocked, 2, 12).unwrap(),
        DispatchOutcome::CapacityFull
    );
    let usage = load_slot_usage(&connection).unwrap();
    assert_eq!(usage.live_worktrees, 1);
    assert_eq!(usage.reserved_worktrees, 1);
}

#[test]
fn dispatch_ninth_reserved_worktree_fits_capacity_nine() {
    let (connection, facts, budget) = seeded_m3(10);
    let template = dispatch_record(&facts, &budget, "reserved-template", 1);
    for index in 0..8 {
        let mut job = template.job.clone();
        job.r#ref.job = format!("reserved-{index}").into();
        job.reservation = format!("reserved-reservation-{index}").into();
        thala_store::write::insert_job(&connection, &job).unwrap();
    }
    assert_eq!(load_slot_usage(&connection).unwrap().reserved_worktrees, 8);
    let ninth = dispatch_record(&facts, &budget, "reserved-ninth", 1);
    assert_eq!(
        dispatch_job(&connection, &ninth, 9, 20).unwrap(),
        DispatchOutcome::Dispatched
    );
    assert_eq!(load_slot_usage(&connection).unwrap().reserved_worktrees, 9);
}

#[test]
fn dispatch_capacity_is_per_subscription_and_gate_is_exempt() {
    let (connection, facts, budget) = seeded_m3(3);
    let mut authorization = facts.authorization.clone();
    authorization.version = 2;
    authorization.max_concurrent_jobs_per_subscription = 1;
    thala_store::write::insert_authorization_version(
        &connection,
        &facts.claim.id,
        2,
        &authorization,
    )
    .unwrap();

    let first = dispatch_record(&facts, &budget, "sub-builder", 1);
    assert_eq!(
        dispatch_job(&connection, &first, 8, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
    let mut second = dispatch_record(&facts, &budget, "sub-builder-second", 1);
    second.job.stage = thala_domain::ids::StageId::from("review");
    second.job.stage_contract_digest = thala_domain::digest::Digest::of("review-stage-contract");
    assert_eq!(
        dispatch_job(&connection, &second, 8, 11).unwrap(),
        DispatchOutcome::CapacityFull
    );

    let mut gate = dispatch_record(&facts, &budget, "sub-gate", 1);
    let gate_stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| {
            stage
                .outputs
                .iter()
                .any(|output| matches!(output, thala_domain::plan::StageOutput::Evidence { .. }))
        })
        .unwrap();
    gate.job.stage = gate_stage.id.clone();
    gate.job.persona = gate_stage.persona;
    gate.job.agent_model = thala_domain::authorization::AgentModel::local_gate();
    gate.job.stage_contract_digest = gate_stage.contract_digest();
    assert_eq!(
        dispatch_job(&connection, &gate, 8, 12).unwrap(),
        DispatchOutcome::Dispatched
    );
    let usage = load_slot_usage(&connection).unwrap();
    assert_eq!(usage.pending_ready_global, 2);
    assert!(!usage.pending_ready_per_subscription.contains_key("local"));

    let (connection, facts, budget) = seeded_m3(3);
    let mut authorization = facts.authorization.clone();
    authorization.version = 2;
    authorization.max_concurrent_jobs_per_subscription = 0;
    thala_store::write::insert_authorization_version(
        &connection,
        &facts.claim.id,
        2,
        &authorization,
    )
    .unwrap();
    let mut zero_cap_gate = dispatch_record(&facts, &budget, "zero-cap-gate", 1);
    let gate_stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| {
            stage
                .outputs
                .iter()
                .any(|output| matches!(output, thala_domain::plan::StageOutput::Evidence { .. }))
        })
        .unwrap();
    zero_cap_gate.job.stage = gate_stage.id.clone();
    zero_cap_gate.job.persona = gate_stage.persona;
    zero_cap_gate.job.agent_model = thala_domain::authorization::AgentModel::local_gate();
    zero_cap_gate.job.stage_contract_digest = gate_stage.contract_digest();
    assert_eq!(
        dispatch_job(&connection, &zero_cap_gate, 8, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
}

#[test]
fn dispatch_job_refuses_while_same_stage_process_unconfirmed() {
    let (connection, facts, budget) = seeded_m3(2);
    let first = dispatch_record(&facts, &budget, "stage-owner", 1);
    let second = dispatch_record(&facts, &budget, "stage-contender", 1);
    assert_eq!(
        dispatch_job(&connection, &first, 8, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
    assert!(begin_launch(&connection, &first.job.r#ref, JobIsolation::UidSeparated).unwrap());
    assert_eq!(
        dispatch_job(&connection, &second, 8, 11).unwrap(),
        DispatchOutcome::StageOccupied
    );
    assert_eq!(
        connection
            .query_row("SELECT count(*) FROM jobs", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[test]
fn dispatch_stage_occupancy_rechecks_pending_currentity_and_exit_evidence() {
    for (suffix, make_noncurrent) in [("current", false), ("noncurrent", true)] {
        let (connection, facts, budget) = seeded_m3(3);
        let first = dispatch_record(&facts, &budget, &format!("pending-{suffix}"), 1);
        dispatch_job(&connection, &first, 8, 10).unwrap();
        assert!(begin_launch(&connection, &first.job.r#ref, JobIsolation::UidSeparated).unwrap());
        if make_noncurrent {
            connection
                .execute(
                    "UPDATE jobs SET is_current = 0 WHERE job_id = ?1 AND attempt = 1",
                    [first.job.r#ref.job.as_ref()],
                )
                .unwrap();
        }
        let loaded = thala_store::facts::load_claim_facts_with_runtime(
            &connection,
            &facts.claim.id,
            "runtime-stage-occupancy",
            10,
        )
        .unwrap();
        assert!(loaded.launch_pending_jobs.contains(&first.job.r#ref));
        let second = dispatch_record(&facts, &budget, &format!("contender-{suffix}"), 1);
        let before = write_counts(&connection);
        assert_eq!(
            dispatch_job(&connection, &second, 8, 11).unwrap(),
            DispatchOutcome::StageOccupied
        );
        assert_eq!(write_counts(&connection), before);
        clear_launch_pending(&connection, &first.job.r#ref).unwrap();
        assert_eq!(
            dispatch_job(&connection, &second, 8, 12).unwrap(),
            DispatchOutcome::Dispatched
        );
    }

    let (connection, facts, budget) = seeded_m3(3);
    let first = dispatch_record(&facts, &budget, "launched-stage-owner", 1);
    dispatch_job(&connection, &first, 8, 10).unwrap();
    assert!(begin_launch(&connection, &first.job.r#ref, JobIsolation::UidSeparated).unwrap());
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "runtime-stage-owner".into(),
        pid: 801,
        process_start_time: 802,
        process_group_id: 803,
        nonce: "nonce-stage-owner".into(),
    };
    launch_job(&connection, &first.job.r#ref, &envelope, 11).unwrap();
    let second = dispatch_record(&facts, &budget, "launched-stage-contender", 1);
    let before = write_counts(&connection);
    assert_eq!(
        dispatch_job(&connection, &second, 8, 12).unwrap(),
        DispatchOutcome::StageOccupied
    );
    assert_eq!(write_counts(&connection), before);
    thala_store::write::record_process_tree_exit(
        &connection,
        &first.job.r#ref,
        &envelope.runtime_instance_id,
        "tree_exited",
    )
    .unwrap();
    assert_eq!(
        dispatch_job(&connection, &second, 8, 13).unwrap(),
        DispatchOutcome::Dispatched
    );
}

#[test]
fn launch_pending_survives_supersede_until_cleared() {
    let (connection, facts, budget) = seeded_m3(3);
    let first = dispatch_record(&facts, &budget, "pending-superseded", 1);
    assert_eq!(
        dispatch_job(&connection, &first, 8, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
    assert!(begin_launch(&connection, &first.job.r#ref, JobIsolation::UidSeparated).unwrap());
    supersede_ready_job(&connection, &first.job.r#ref, 11).unwrap();

    let loaded = thala_store::facts::load_claim_facts_with_runtime(
        &connection,
        &facts.claim.id,
        "runtime-pending-superseded",
        12,
    )
    .unwrap();
    assert!(loaded.launch_pending_jobs.contains(&first.job.r#ref));
    assert_eq!(
        stage_dispatch_holds(&loaded).get(&first.job.stage),
        Some(&DispatchHoldReason::ExitUnconfirmed(
            first.job.r#ref.clone()
        ))
    );

    let contender = dispatch_record(&facts, &budget, "pending-contender", 1);
    assert_eq!(
        dispatch_job(&connection, &contender, 8, 13).unwrap(),
        DispatchOutcome::StageOccupied
    );
    let ready_action = ReadyJob {
        stage: contender.job.stage.clone(),
        persona: contender.job.persona,
        attempt: contender.job.r#ref.attempt,
        agent_model: contender.job.agent_model.clone(),
        input: contender.job.input.clone(),
        stage_contract_digest: contender.job.stage_contract_digest,
        estimated_units: contender.estimate.amount,
    };
    let action = NextAction::ReadyJob(ready_action.clone());
    let outcome = reconcile_pending_ready(
        &loaded,
        std::slice::from_ref(&action),
        std::slice::from_ref(&action),
    );
    assert!(outcome.dispatch.is_empty());
    assert_eq!(
        outcome.held,
        vec![(
            first.job.stage.clone(),
            DispatchHoldReason::ExitUnconfirmed(first.job.r#ref.clone())
        )]
    );

    clear_launch_pending(&connection, &first.job.r#ref).unwrap();
    let cleared = thala_store::facts::load_claim_facts_with_runtime(
        &connection,
        &facts.claim.id,
        "runtime-pending-superseded",
        14,
    )
    .unwrap();
    assert!(stage_dispatch_holds(&cleared).is_empty());
    assert_eq!(
        reconcile_pending_ready(
            &cleared,
            std::slice::from_ref(&action),
            std::slice::from_ref(&action),
        )
        .dispatch,
        vec![ready_action]
    );
}

fn write_counts(connection: &thala_store::connection::Connection) -> (i64, i64, i64, i64) {
    connection
        .query_row(
            "SELECT (SELECT count(*) FROM jobs), (SELECT count(*) FROM budget_ledger),
                    (SELECT next FROM sequence WHERE name = 'facts'),
                    (SELECT count(*) FROM notifications)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap()
}

#[test]
fn begin_launch_rechecks_current_authorization_and_clear_is_idempotent() {
    let (connection, facts, budget) = seeded_m3(2);
    let record = dispatch_record(&facts, &budget, "launch-pending", 1);
    dispatch_job(&connection, &record, 8, 10).unwrap();
    assert!(begin_launch(&connection, &record.job.r#ref, JobIsolation::SameUidOptIn).unwrap());
    let first_pending_seq: i64 = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![record.job.r#ref.job.as_ref(), record.job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert!(begin_launch(&connection, &record.job.r#ref, JobIsolation::SameUidOptIn).unwrap());
    let refreshed_pending_seq: i64 = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![record.job.r#ref.job.as_ref(), record.job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert!(refreshed_pending_seq > first_pending_seq);
    clear_launch_pending(&connection, &record.job.r#ref).unwrap();
    clear_launch_pending(&connection, &record.job.r#ref).unwrap();
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![record.job.r#ref.job.as_ref(), record.job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(pending, None);
}

#[test]
fn begin_launch_refuses_nonready_noncurrent_closed_and_unapproved_same_uid_jobs() {
    // A non-current Ready row cannot enter the launch-pending state.
    let (connection, facts, budget) = seeded_m3(2);
    let noncurrent = dispatch_record(&facts, &budget, "launch-noncurrent", 1);
    dispatch_job(&connection, &noncurrent, 8, 10).unwrap();
    connection
        .execute(
            "UPDATE jobs SET is_current = 0 WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![
                noncurrent.job.r#ref.job.as_ref(),
                noncurrent.job.r#ref.attempt
            ],
        )
        .unwrap();
    assert_begin_launch_refused(&connection, &noncurrent.job.r#ref);

    // A launched row is no longer eligible for a new pre-spawn reservation.
    let (connection, facts, budget) = seeded_m3(2);
    let nonready = dispatch_record(&facts, &budget, "launch-nonready", 1);
    dispatch_job(&connection, &nonready, 8, 10).unwrap();
    assert!(begin_launch(&connection, &nonready.job.r#ref, JobIsolation::UidSeparated).unwrap());
    launch_job(
        &connection,
        &nonready.job.r#ref,
        &RuntimeEnvelope {
            runtime_instance_id: "launch-nonready-runtime".into(),
            pid: 901,
            process_start_time: 902,
            process_group_id: 903,
            nonce: "launch-nonready-nonce".into(),
        },
        11,
    )
    .unwrap();
    assert_begin_launch_refused(&connection, &nonready.job.r#ref);

    // Closing the claim supersedes the Ready row, so no spawn reservation is allowed.
    let (connection, facts, budget) = seeded_m3(2);
    let closed = dispatch_record(&facts, &budget, "launch-closed-claim", 1);
    dispatch_job(&connection, &closed, 8, 10).unwrap();
    thala_store::write::cancel_claim(&connection, &facts.claim.id, "closed", 11, 60).unwrap();
    assert_begin_launch_refused(&connection, &closed.job.r#ref);

    // SameUidOptIn must use the latest authorization version.
    let (connection, facts, budget) = seeded_m3(2);
    let mut authorization = facts.authorization.clone();
    authorization.version = 2;
    authorization.same_uid_opt_in = false;
    thala_store::write::insert_authorization_version(
        &connection,
        &facts.claim.id,
        2,
        &authorization,
    )
    .unwrap();
    let same_uid = dispatch_record(&facts, &budget, "launch-same-uid-refused", 1);
    dispatch_job(&connection, &same_uid, 8, 10).unwrap();
    assert_begin_launch_refused(&connection, &same_uid.job.r#ref);
}

fn assert_begin_launch_refused(
    connection: &thala_store::connection::Connection,
    job: &thala_domain::job::JobRef,
) {
    let before = write_counts(connection);
    let pending_before: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.job.as_ref(), job.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!begin_launch(connection, job, JobIsolation::SameUidOptIn).unwrap());
    assert_eq!(write_counts(connection), before);
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.job.as_ref(), job.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(pending, pending_before);
}

#[test]
fn supersede_ready_job_releases_once() {
    let (connection, facts, budget) = seeded_m3(2);
    let record = dispatch_record(&facts, &budget, "superseded", 1);
    dispatch_job(&connection, &record, 8, 10).unwrap();
    let before_hints: i64 = connection
        .query_row(
            "SELECT count(*) FROM notifications WHERE kind = 'next_step_changed'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    supersede_ready_job(&connection, &record.job.r#ref, 12).unwrap();
    supersede_ready_job(&connection, &record.job.r#ref, 13).unwrap();
    let ledger = load_ledger(&connection, &facts.claim.id).unwrap();
    assert_eq!(ledger.len(), 5);
    assert_eq!(ledger[2].kind, thala_domain::budget::LedgerKind::Bind);
    assert_eq!(ledger[3].amount, thala_domain::budget::Units(0));
    assert_eq!(ledger[4].kind, thala_domain::budget::LedgerKind::Release);
    assert_eq!(ledger[4].amount, thala_domain::budget::Units(10));
    assert_eq!(
        ledger[3].settlement_key.as_ref().map(|key| key.as_str()),
        Some("superseded:1:superseded")
    );
    let current: i64 = connection
        .query_row(
            "SELECT is_current FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![record.job.r#ref.job.as_ref(), record.job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(current, 0);
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM notifications WHERE kind = 'next_step_changed'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap()
            - before_hints,
        1
    );
}

#[test]
fn supersede_checks_other_reservations_even_after_writing_the_bind() {
    for during_write in [false, true] {
        let (connection, facts, budget) = seeded_m3(2);
        let record = dispatch_record(&facts, &budget, "keep-ready", 1);
        dispatch_job(&connection, &record, 8, 10).unwrap();

        // 另一筆 reservation 只有 attempt 而缺 job_id，完整讀取和單筆核對都要拒絕。
        let broken = "INSERT INTO budget_ledger(
            entry_id, budget_id, reservation_id, kind, amount, attempt, seq)
            SELECT 'broken', budget_id, 'other', 'estimate', 0, 1, seq + 100
            FROM budget_ledger WHERE kind = 'reserve' LIMIT 1;";
        if during_write {
            connection
                .execute_batch(&format!(
                    "CREATE TEMP TRIGGER break_after_bind AFTER INSERT ON budget_ledger
                 WHEN NEW.kind='bind' BEGIN {broken} END;"
                ))
                .unwrap();
        } else {
            connection.execute_batch(broken).unwrap();
        }
        let before = load_ledger(&connection, &facts.claim.id);
        assert_eq!(before.is_ok(), during_write);
        let error = supersede_ready_job(&connection, &record.job.r#ref, 12).unwrap_err();
        assert!(
            matches!(error, thala_store::connection::StoreError::InvalidData(ref text)
            if text == "ledger job reference 不完整")
        );
        let job = thala_store::facts::load_jobs(&connection, &facts.claim.id).unwrap();
        assert!(job
            .iter()
            .any(|job| job.r#ref == record.job.r#ref && job.current));
        let after = load_ledger(&connection, &facts.claim.id);
        if during_write {
            assert_eq!(after.unwrap(), before.unwrap());
        } else {
            assert_eq!(after.unwrap_err().to_string(), error.to_string());
        }
    }
}

#[test]
fn supersede_ready_job_rejects_launched_jobs_without_mutation() {
    let (connection, facts, budget) = seeded_m3(2);
    let record = dispatch_record(&facts, &budget, "supersede-launched", 1);
    dispatch_job(&connection, &record, 8, 10).unwrap();
    assert!(begin_launch(&connection, &record.job.r#ref, JobIsolation::UidSeparated).unwrap());
    launch_job(
        &connection,
        &record.job.r#ref,
        &RuntimeEnvelope {
            runtime_instance_id: "supersede-launched-runtime".into(),
            pid: 111,
            process_start_time: 112,
            process_group_id: 113,
            nonce: "supersede-launched-nonce".into(),
        },
        12,
    )
    .unwrap();
    let before: (String, i64, i64) = connection
        .query_row(
            "SELECT state, is_current,
                    (SELECT count(*) FROM budget_ledger WHERE reservation_id = ?3)
             FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![
                record.job.r#ref.job.as_ref(),
                record.job.r#ref.attempt,
                record.job.reservation.as_ref()
            ],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    let error = supersede_ready_job(&connection, &record.job.r#ref, 13).unwrap_err();
    assert!(error
        .to_string()
        .contains("supersede_ready_job 只接受 Ready job"));
    let after: (String, i64, i64) = connection
        .query_row(
            "SELECT state, is_current,
                    (SELECT count(*) FROM budget_ledger WHERE reservation_id = ?3)
             FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![
                record.job.r#ref.job.as_ref(),
                record.job.r#ref.attempt,
                record.job.reservation.as_ref()
            ],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(after, before);
}

#[test]
fn current_and_uncollected_job_counts_keep_local_distinct() {
    use std::collections::BTreeMap;

    let (db, facts, _) = seeded_m3(8);
    // 其他 claim 的 job 只會影響全域和訂閱計數。依序重讀，確認陳述式的狀態參數沒有沿用前一次的值。
    db.execute_batch(
        "CREATE TEMP TABLE jobs AS SELECT * FROM main.jobs WHERE 0;
         INSERT INTO jobs(claim_id, agent_harness, state, is_current, terminal_collected) VALUES
            ('other','local','ready',1,0),
            ('other','codex','ready',1,0),
            ('other','codex','ready',0,0),
            ('other','local','launched',1,0),
            ('other','codex','launched',1,0),
            ('other','codex','launched',0,0);",
    )
    .unwrap();
    for _ in 0..2 {
        let usage = load_slot_usage(&db).unwrap();
        assert_eq!(usage.pending_ready_global, 2);
        assert_eq!(usage.launched_global, 3);
        assert_eq!(
            usage.pending_ready_per_subscription,
            BTreeMap::from([("codex".to_string(), 1)])
        );
        assert_eq!(
            usage.launched_per_subscription,
            BTreeMap::from([("codex".to_string(), 2)])
        );
        let resources = thala_store::facts::load_claim_facts(&db, &facts.claim.id)
            .unwrap()
            .resources;
        assert_eq!(resources.running_jobs_global, 2);
        assert_eq!(
            resources.running_jobs_per_subscription,
            BTreeMap::from([("local".to_string(), 1), ("codex".to_string(), 1)])
        );
    }
}

#[test]
fn load_slot_usage_counts_ready_and_uncollected_launched() {
    let (connection, facts, budget) = seeded_m3(2);
    let launched = dispatch_record(&facts, &budget, "slot-launched", 1);
    let mut pending = dispatch_record(&facts, &budget, "slot-pending", 1);
    pending.job.stage = thala_domain::ids::StageId::from("different-stage");
    pending.job.stage_contract_digest = thala_domain::digest::Digest::of("different-stage");
    dispatch_job(&connection, &launched, 8, 10).unwrap();
    assert!(begin_launch(&connection, &launched.job.r#ref, JobIsolation::UidSeparated).unwrap());
    launch_job(
        &connection,
        &launched.job.r#ref,
        &RuntimeEnvelope {
            runtime_instance_id: "runtime-slot".into(),
            pid: 301,
            process_start_time: 302,
            process_group_id: 303,
            nonce: "nonce-slot".into(),
        },
        12,
    )
    .unwrap();
    assert_eq!(
        dispatch_job(&connection, &pending, 8, 13).unwrap(),
        DispatchOutcome::Dispatched
    );
    let usage = load_slot_usage(&connection).unwrap();
    assert_eq!(usage.pending_ready_global, 1);
    assert_eq!(usage.launched_global, 1);
    assert_eq!(usage.pending_ready_per_subscription.get("codex"), Some(&1));
    assert_eq!(usage.launched_per_subscription.get("codex"), Some(&1));
    assert_eq!(usage.live_worktrees, 0);
    assert_eq!(usage.reserved_worktrees, 1);
    connection
        .execute(
            "UPDATE jobs SET is_current = 0 WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![pending.job.r#ref.job.as_ref(), pending.job.r#ref.attempt],
        )
        .unwrap();
    let noncurrent = load_slot_usage(&connection).unwrap();
    assert_eq!(noncurrent.launched_global, 1);
    assert_eq!(noncurrent.launched_per_subscription.get("codex"), Some(&1));
    assert_eq!(noncurrent.pending_ready_global, 0);
    assert!(noncurrent.pending_ready_per_subscription.is_empty());
    assert_eq!(noncurrent.reserved_worktrees, 0);

    connection
        .execute(
            "UPDATE jobs SET is_current = 0 WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![launched.job.r#ref.job.as_ref(), launched.job.r#ref.attempt],
        )
        .unwrap();
    let noncurrent_launched = load_slot_usage(&connection).unwrap();
    assert_eq!(noncurrent_launched.launched_global, 1);
    assert_eq!(
        noncurrent_launched.launched_per_subscription.get("codex"),
        Some(&1)
    );
}

#[test]
fn load_slot_usage_counts_live_worktrees_separately_from_reservations() {
    let (connection, facts, budget) = seeded_m3(2);
    let record = dispatch_record(&facts, &budget, "live-worktree", 1);
    dispatch_job(&connection, &record, 8, 10).unwrap();
    connection
        .execute(
            "INSERT INTO worktrees(worktree_id, job_id, attempt, claim_id, path, branch, temp_ref, created_seq)
             VALUES ('live-wt', 'live-worktree', 1, ?1, 'fake-path', NULL, NULL, 100)",
            [facts.claim.id.as_ref()],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO worktree_events(worktree_id, seq, kind, detail_json)
             VALUES ('live-wt', 101, 'intended', '{}'), ('live-wt', 102, 'created', '{}')",
            [],
        )
        .unwrap();
    let usage = load_slot_usage(&connection).unwrap();
    assert_eq!(usage.pending_ready_global, 1);
    assert_eq!(usage.live_worktrees, 1);
    assert_eq!(usage.reserved_worktrees, 0);
}

#[test]
fn launch_job_writes_runtime_envelope_columns_once() {
    let (connection, facts, budget) = seeded_m3(2);
    let record = dispatch_record(&facts, &budget, "launch-write-once", 1);
    dispatch_job(&connection, &record, 8, 10).unwrap();
    assert!(begin_launch(&connection, &record.job.r#ref, JobIsolation::UidSeparated).unwrap());
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "runtime-write-once".into(),
        pid: 401,
        process_start_time: 402,
        process_group_id: 403,
        nonce: "nonce-write-once".into(),
    };
    launch_job(&connection, &record.job.r#ref, &envelope, 20).unwrap();
    launch_job(&connection, &record.job.r#ref, &envelope, 21).unwrap();
    let row: (String, i64, i64, i64, String, i64, Option<i64>) = connection
        .query_row(
            "SELECT runtime_instance_id, pid, process_start_time, process_group_id, nonce, launched_unix, launch_pending_seq
             FROM jobs WHERE job_id = 'launch-write-once' AND attempt = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?)),
        )
        .unwrap();
    assert_eq!(
        (row.0, row.1, row.2, row.3, row.4, row.5),
        (
            "runtime-write-once".into(),
            401,
            402,
            403,
            "nonce-write-once".into(),
            20
        )
    );
    assert!(
        row.6.is_some(),
        "launch_pending_seq stays set after Launched"
    );
    let bind_count: i64 = connection
        .query_row(
            "SELECT count(*) FROM budget_ledger WHERE kind = 'bind'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(bind_count, 1);
}
