mod common;

use common::m3::{dispatch_record, seeded_m3};
use thala_domain::job::{JobIsolation, RuntimeEnvelope};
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
        dispatch_job(&connection, &record, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
    assert_eq!(
        dispatch_job(&connection, &record, 11).unwrap(),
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
fn dispatch_job_ledger_sequence_passes_ledger_apply() {
    let (connection, facts, budget) = seeded_m3(2);
    let record = dispatch_record(&facts, &budget, "ledger-sequence", 1);
    dispatch_job(&connection, &record, 10).unwrap();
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
fn dispatch_job_refuses_when_slots_full() {
    let (connection, facts, budget) = seeded_m3(1);
    let first = dispatch_record(&facts, &budget, "first", 1);
    let second = dispatch_record(&facts, &budget, "second", 1);
    assert_eq!(
        dispatch_job(&connection, &first, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
    assert_eq!(
        dispatch_job(&connection, &second, 11).unwrap(),
        DispatchOutcome::CapacityFull
    );
    let jobs: i64 = connection
        .query_row("SELECT count(*) FROM jobs", [], |row| row.get(0))
        .unwrap();
    assert_eq!(jobs, 1);
}

#[test]
fn dispatch_job_refuses_while_same_stage_process_unconfirmed() {
    let (connection, facts, budget) = seeded_m3(2);
    let first = dispatch_record(&facts, &budget, "stage-owner", 1);
    let second = dispatch_record(&facts, &budget, "stage-contender", 1);
    assert_eq!(
        dispatch_job(&connection, &first, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
    assert!(begin_launch(&connection, &first.job.r#ref, JobIsolation::UidSeparated).unwrap());
    assert_eq!(
        dispatch_job(&connection, &second, 11).unwrap(),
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
fn begin_launch_rechecks_current_authorization_and_clear_is_idempotent() {
    let (connection, facts, budget) = seeded_m3(2);
    let record = dispatch_record(&facts, &budget, "launch-pending", 1);
    dispatch_job(&connection, &record, 10).unwrap();
    assert!(begin_launch(&connection, &record.job.r#ref, JobIsolation::SameUidOptIn).unwrap());
    assert!(begin_launch(&connection, &record.job.r#ref, JobIsolation::SameUidOptIn).unwrap());
    clear_launch_pending(&connection, &record.job.r#ref).unwrap();
    clear_launch_pending(&connection, &record.job.r#ref).unwrap();
}

#[test]
fn supersede_ready_job_releases_once() {
    let (connection, facts, budget) = seeded_m3(2);
    let record = dispatch_record(&facts, &budget, "superseded", 1);
    dispatch_job(&connection, &record, 10).unwrap();
    supersede_ready_job(&connection, &record.job.r#ref, 12).unwrap();
    supersede_ready_job(&connection, &record.job.r#ref, 13).unwrap();
    let ledger = load_ledger(&connection, &facts.claim.id).unwrap();
    assert_eq!(ledger.len(), 5);
    assert_eq!(ledger[2].kind, thala_domain::budget::LedgerKind::Bind);
    assert_eq!(ledger[3].amount, thala_domain::budget::Units(0));
    assert_eq!(ledger[4].kind, thala_domain::budget::LedgerKind::Release);
    assert_eq!(ledger[4].amount, thala_domain::budget::Units(10));
}

#[test]
fn load_slot_usage_counts_ready_and_uncollected_launched() {
    let (connection, facts, budget) = seeded_m3(2);
    let launched = dispatch_record(&facts, &budget, "slot-launched", 1);
    let mut pending = dispatch_record(&facts, &budget, "slot-pending", 1);
    pending.job.stage = thala_domain::ids::StageId::from("different-stage");
    pending.job.stage_contract_digest = thala_domain::digest::Digest::of("different-stage");
    dispatch_job(&connection, &launched, 10).unwrap();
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
        dispatch_job(&connection, &pending, 13).unwrap(),
        DispatchOutcome::Dispatched
    );
    let usage = load_slot_usage(&connection).unwrap();
    assert_eq!(usage.pending_ready_global, 1);
    assert_eq!(usage.launched_global, 1);
    assert_eq!(usage.live_worktrees, 0);
    assert_eq!(usage.reserved_worktrees, 1);
}

#[test]
fn load_slot_usage_counts_live_worktrees_separately_from_reservations() {
    let (connection, facts, budget) = seeded_m3(2);
    let record = dispatch_record(&facts, &budget, "live-worktree", 1);
    dispatch_job(&connection, &record, 10).unwrap();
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
    dispatch_job(&connection, &record, 10).unwrap();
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
    let row: (String, i64, i64, i64, String, i64) = connection
        .query_row(
            "SELECT runtime_instance_id, pid, process_start_time, process_group_id, nonce, launched_unix
             FROM jobs WHERE job_id = 'launch-write-once' AND attempt = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?)),
        )
        .unwrap();
    assert_eq!(
        row,
        (
            "runtime-write-once".into(),
            401,
            402,
            403,
            "nonce-write-once".into(),
            20
        )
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
