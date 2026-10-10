mod common;

use common::m3::{dispatch_record, seeded_m3};
use rusqlite::params;
use std::collections::BTreeSet;
use thala_domain::budget::{LedgerEntry, LedgerKind, SettlementKey, Units};
use thala_domain::candidate::{
    AcceptanceRecord, Candidate, CandidateChecks, CandidateIdentity, CandidateOrigin, Lineage,
};
use thala_domain::closure::{Closure, DoneRecord};
use thala_domain::decision::DecisionOrigin;
use thala_domain::evidence::{
    Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict, Provenance,
};
use thala_domain::ids::{
    BuildId, CommitId, DecisionId, LedgerEntryId, NonEmptyString, OperationId, Seq,
    ShipCandidateId, TreeId, WorkDiffId,
};
use thala_domain::job::{
    CancelIntent, CancelReason, JobIsolation, JobOutcome, JobResult, JobResultBinding,
    ResultAcceptance, RuntimeEnvelope,
};
use thala_domain::resource::SubscriptionAvailability;
use thala_store::write::{
    begin_launch, dispatch_job, harvest_job_result, launch_job, DispatchOutcome, HarvestOutcome,
    HarvestRecord,
};

fn launched_job() -> (
    thala_store::connection::Connection,
    thala_domain::facts::ClaimFacts,
    HarvestRecord,
) {
    launched_job_with_build(None, None)
}

fn launched_job_with_build(
    expected_build: Option<BuildId>,
    actual_build: Option<BuildId>,
) -> (
    thala_store::connection::Connection,
    thala_domain::facts::ClaimFacts,
    HarvestRecord,
) {
    let (connection, facts, budget) = seeded_m3(2);
    let mut dispatch = dispatch_record(&facts, &budget, "harvest-once", 1);
    dispatch.job.input.expected_build = expected_build;
    assert_eq!(
        dispatch_job(&connection, &dispatch, 8, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
    assert!(begin_launch(&connection, &dispatch.job.r#ref, JobIsolation::UidSeparated).unwrap());
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "runtime-harvest".into(),
        pid: 201,
        process_start_time: 202,
        process_group_id: 203,
        nonce: "nonce-harvest".into(),
    };
    launch_job(&connection, &dispatch.job.r#ref, &envelope, 12).unwrap();
    let result = JobResult {
        binding: JobResultBinding {
            job: dispatch.job.r#ref.clone(),
            stage_contract_digest: dispatch.job.stage_contract_digest,
            input_manifest_digest: dispatch.job.input.digest(),
            runtime_instance_id: envelope.runtime_instance_id,
            resolved_agent_model: dispatch.job.agent_model.clone(),
            actual_build,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::json!({"status": "ok"}),
        },
        used_skills: Vec::new(),
        result_seq: Seq(0),
        terminal_exit: Some(0),
    };
    let settle = LedgerEntry {
        id: LedgerEntryId::from("harvest-settle"),
        budget: budget.id.clone(),
        reservation: dispatch.job.reservation.clone(),
        kind: LedgerKind::Settle,
        amount: Units(2),
        job: Some(dispatch.job.r#ref.clone()),
        settlement_key: Some(SettlementKey::new("harvest-once:1:terminal")),
        seq: Seq(0),
    };
    let release = LedgerEntry {
        id: LedgerEntryId::from("harvest-release"),
        budget: budget.id,
        reservation: dispatch.job.reservation.clone(),
        kind: LedgerKind::Release,
        amount: Units(8),
        job: None,
        settlement_key: None,
        seq: Seq(0),
    };
    (
        connection,
        facts,
        HarvestRecord {
            job: dispatch.job.r#ref,
            result,
            isolation: JobIsolation::UidSeparated,
            candidate: None,
            evidence: None,
            settle: Some(settle),
            release: Some(release),
            quota: None,
        },
    )
}

#[test]
fn harvest_job_result_is_idempotent() {
    let (connection, _facts, record) = launched_job();
    assert!(matches!(
        harvest_job_result(&connection, &record, 20).unwrap(),
        HarvestOutcome::Collected(ResultAcceptance::Applied)
    ));
    assert_eq!(
        harvest_job_result(&connection, &record, 21).unwrap(),
        HarvestOutcome::AlreadyCollected
    );
    let rows: (i64, i64, Option<String>) = connection
        .query_row(
            "SELECT count(*), max(result_seq), max(isolation) FROM job_results",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(rows.0, 1);
    assert!(rows.1 > 0);
    assert_eq!(rows.2, Some("uid_separated".into()));
    let ledger: i64 = connection
        .query_row("SELECT count(*) FROM budget_ledger", [], |row| row.get(0))
        .unwrap();
    assert_eq!(ledger, 5);
    let budget = thala_store::facts::load_budgets(&connection, &_facts.claim.id)
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    let dispatch = dispatch_record(&_facts, &budget, "harvest-once", 1);
    assert_eq!(
        dispatch_job(&connection, &dispatch, 8, 22).unwrap(),
        DispatchOutcome::AlreadyDispatched
    );
    assert_eq!(
        connection
            .query_row("SELECT count(*) FROM budget_ledger", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        ledger
    );
}

#[test]
fn s15_2_event_written_in_same_transaction_as_state_change() {
    let (connection, facts, record) = launched_job();
    let before: (i64, i64, i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM job_results),
                    (SELECT count(*) FROM budget_ledger),
                    (SELECT count(*) FROM notifications WHERE kind = 'job_terminal_collected'),
                    (SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2)",
            params![record.job.job.as_ref(), record.job.attempt],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    connection
        .execute_batch(
            "CREATE TRIGGER fail_terminal_notification BEFORE INSERT ON notifications
             WHEN NEW.kind = 'job_terminal_collected'
             BEGIN SELECT RAISE(ABORT, 'forced event failure'); END;",
        )
        .unwrap();
    assert!(harvest_job_result(&connection, &record, 20).is_err());
    let rolled_back: (i64, i64, i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM job_results),
                    (SELECT count(*) FROM budget_ledger),
                    (SELECT count(*) FROM notifications WHERE kind = 'job_terminal_collected'),
                    (SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2)",
            params![record.job.job.as_ref(), record.job.attempt],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(rolled_back, before);

    connection
        .execute_batch("DROP TRIGGER fail_terminal_notification;")
        .unwrap();
    assert!(matches!(
        harvest_job_result(&connection, &record, 21).unwrap(),
        HarvestOutcome::Collected(_)
    ));
    let committed: (i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM job_results WHERE job_id = ?1 AND attempt = ?2),
                    (SELECT count(*) FROM notifications WHERE claim_id = ?3 AND kind = 'job_terminal_collected')",
            params![record.job.job.as_ref(), record.job.attempt, facts.claim.id.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(committed, (1, 1));
}

#[test]
fn harvest_rejects_result_for_ready_job() {
    let (connection, facts, budget) = seeded_m3(2);
    let dispatch = dispatch_record(&facts, &budget, "ready-harvest", 1);
    dispatch_job(&connection, &dispatch, 8, 10).unwrap();
    let (_, _, record) = launched_job();
    let mut ready_record = record;
    ready_record.job = dispatch.job.r#ref;
    let error = harvest_job_result(&connection, &ready_record, 20).unwrap_err();
    assert!(error.to_string().contains("只有已 launch 且尚未收取的 job"));
}

#[test]
fn harvest_build_id_mismatch_is_history_only_and_still_settles() {
    let expected = BuildId::of_candidate(&CandidateIdentity::Git {
        tree: TreeId::from("harvest-expected-tree"),
        base: CommitId::from("harvest-base"),
        work_diff: WorkDiffId::from("harvest-work-diff"),
    });
    let actual = BuildId::of_candidate(&CandidateIdentity::Git {
        tree: TreeId::from("harvest-actual-tree"),
        base: CommitId::from("harvest-base"),
        work_diff: WorkDiffId::from("harvest-work-diff"),
    });
    let (connection, facts, record) = launched_job_with_build(Some(expected), Some(actual));
    assert_eq!(
        harvest_job_result(&connection, &record, 20).unwrap(),
        HarvestOutcome::Collected(ResultAcceptance::HistoryOnly(vec![
            thala_domain::job::BindingMismatch::BuildId
        ]))
    );
    let result: (String, String, i64) = connection
        .query_row(
            "SELECT r.acceptance, j.state, j.terminal_collected
             FROM job_results r JOIN jobs j USING(job_id, attempt)
             WHERE r.job_id = ?1 AND r.attempt = ?2",
            params![record.job.job.as_ref(), record.job.attempt],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(result, ("history_only".into(), "terminal".into(), 1));
    let ledger = thala_store::facts::load_ledger(&connection, &facts.claim.id).unwrap();
    let reservation = ledger
        .iter()
        .filter(|entry| entry.reservation == record.settle.as_ref().unwrap().reservation)
        .collect::<Vec<_>>();
    assert!(reservation
        .iter()
        .any(|entry| entry.kind == LedgerKind::Settle));
    assert!(reservation
        .iter()
        .any(|entry| entry.kind == LedgerKind::Release));
}

#[test]
fn harvest_writes_quota_snapshot_and_hint_in_same_transaction() {
    let (connection, _facts, mut record) = launched_job();
    record.quota = Some(SubscriptionAvailability {
        subscription: record.result.binding.resolved_agent_model.harness.clone(),
        agent_model: record.result.binding.resolved_agent_model.clone(),
        weekly_remaining_pct: Some(70),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: None,
        five_hour_reset_unix: None,
        observed_unix: Some(20),
        valid_until_unix: Some(3_620),
    });
    let before: (i64, i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM job_results),
                    (SELECT count(*) FROM snapshots WHERE kind = 'quota'),
                    (SELECT count(*) FROM notifications WHERE kind = 'snapshot_changed')",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    connection
        .execute_batch(
            "CREATE TRIGGER fail_harvest_quota_hint BEFORE INSERT ON notifications
             WHEN NEW.kind = 'snapshot_changed'
             BEGIN SELECT RAISE(ABORT, 'forced quota hint failure'); END;",
        )
        .unwrap();
    assert!(harvest_job_result(&connection, &record, 20).is_err());
    let rolled_back: (i64, i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM job_results),
                    (SELECT count(*) FROM snapshots WHERE kind = 'quota'),
                    (SELECT count(*) FROM notifications WHERE kind = 'snapshot_changed')",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(rolled_back, before);
    connection
        .execute_batch("DROP TRIGGER fail_harvest_quota_hint;")
        .unwrap();
    assert!(matches!(
        harvest_job_result(&connection, &record, 21).unwrap(),
        HarvestOutcome::Collected(_)
    ));
    let after: (i64, i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM job_results WHERE job_id = ?1 AND attempt = ?2),
                    (SELECT count(*) FROM snapshots WHERE kind = 'quota'),
                    (SELECT count(*) FROM notifications WHERE kind = 'snapshot_changed')",
            params![record.job.job.as_ref(), record.job.attempt],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(after.0, 1);
    assert_eq!(after.1, before.1 + 1);
    assert_eq!(after.2, before.2 + 1);
}

#[test]
fn s12_6_reserve_bind_settle_once_per_attempt() {
    let (connection, _facts, record) = launched_job();
    harvest_job_result(&connection, &record, 20).unwrap();
    harvest_job_result(&connection, &record, 21).unwrap();
    let transitions: Vec<(String, i64)> = connection
        .prepare(
            "SELECT kind, count(*) FROM budget_ledger
             WHERE reservation_id = ?1 GROUP BY kind ORDER BY kind",
        )
        .unwrap()
        .query_map(
            [record.settle.as_ref().unwrap().reservation.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        transitions,
        vec![
            ("bind".into(), 1),
            ("estimate".into(), 1),
            ("release".into(), 1),
            ("reserve".into(), 1),
            ("settle".into(), 1),
        ]
    );
}

#[test]
fn dispatch_after_terminal_collected_stage_owner_is_allowed() {
    let (connection, facts, record) = launched_job();
    harvest_job_result(&connection, &record, 20).unwrap();
    let budget = thala_store::facts::load_budgets(&connection, &facts.claim.id)
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    let next = dispatch_record(&facts, &budget, "after-collected-stage", 1);
    assert_eq!(
        dispatch_job(&connection, &next, 8, 21).unwrap(),
        DispatchOutcome::Dispatched
    );
}

#[test]
fn reject_close_cancels_noncurrent_uncollected_launched_job() {
    let (connection, facts, record) = launched_job();
    connection
        .execute(
            "UPDATE jobs SET is_current = 0 WHERE job_id = ?1 AND attempt = ?2",
            params![record.job.job.as_ref(), record.job.attempt],
        )
        .unwrap();
    thala_store::write::close_claim_with_retention(
        &connection,
        &facts.claim.id,
        &Closure::Reject {
            reason: NonEmptyString::new("reject all attempts").unwrap(),
            decided_by: DecisionId::from("reject-noncurrent-launched"),
        },
        30,
        60,
    )
    .unwrap();
    let cancellation: (String, String) = connection
        .query_row(
            "SELECT reason_kind, origin FROM job_cancel_requests WHERE job_id = ?1 AND attempt = ?2",
            params![record.job.job.as_ref(), record.job.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(cancellation, ("claim_rejected".into(), "core".into()));
}

#[test]
fn done_close_defensively_cancels_noncurrent_uncollected_launched_job() {
    let (connection, facts, record) = launched_job();
    connection
        .execute(
            "UPDATE jobs SET is_current = 0 WHERE job_id = ?1 AND attempt = ?2",
            params![record.job.job.as_ref(), record.job.attempt],
        )
        .unwrap();
    thala_store::write::close_claim_with_retention(
        &connection,
        &facts.claim.id,
        &Closure::Done(DoneRecord {
            ship_candidate: ShipCandidateId::from("done-close-ship"),
            merge_operation: OperationId::from("done-close-operation"),
            merge_commit: "done-close-commit".into(),
            closing_operations: Vec::new(),
        }),
        30,
        60,
    )
    .unwrap();
    let cancellation: (String, String) = connection
        .query_row(
            "SELECT reason_kind, origin FROM job_cancel_requests WHERE job_id = ?1 AND attempt = ?2",
            params![record.job.job.as_ref(), record.job.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(cancellation, ("stale_attempt".into(), "core".into()));
}

#[test]
fn s11_7_settled_reservation_refuses_relaunch() {
    let (connection, facts, record) = launched_job();
    harvest_job_result(&connection, &record, 20).unwrap();
    let budget = thala_store::facts::load_budgets(&connection, &facts.claim.id)
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    let mut relaunch = dispatch_record(&facts, &budget, "settled-relaunch", 1);
    let reservation: String = connection
        .query_row(
            "SELECT reservation_id FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            params![record.job.job.as_ref(), record.job.attempt],
            |row| row.get(0),
        )
        .unwrap();
    relaunch.job.reservation = reservation.clone().into();
    relaunch.estimate.reservation = reservation.clone().into();
    relaunch.reserve.reservation = reservation.into();
    assert!(dispatch_job(&connection, &relaunch, 8, 22).is_err());
    let exists: i64 = connection
        .query_row(
            "SELECT count(*) FROM jobs WHERE job_id = 'settled-relaunch'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(exists, 0);
}

#[test]
fn harvest_after_cancel_keeps_candidate_history_only_and_admission_refusal_does_not_rollback() {
    let (connection, mut facts, mut record) = launched_job();
    let source = Candidate::new(
        facts.claim.id.clone(),
        CandidateIdentity::Git {
            tree: TreeId::from("harvest-source-tree"),
            base: CommitId::from("harvest-source-base"),
            work_diff: WorkDiffId::from("harvest-source-diff"),
        },
        facts.spec.version,
        Lineage {
            parent: None,
            origin: CandidateOrigin::Imported,
        },
        None,
    );
    thala_store::write::insert_candidate(&connection, &source).unwrap();
    facts.candidates.push(source);
    let source = &facts.candidates[0];
    let (base, work_diff) = match &source.identity {
        CandidateIdentity::Git {
            base, work_diff, ..
        } => (base.clone(), work_diff.clone()),
        CandidateIdentity::Blob { .. } => unreachable!(),
    };
    let candidate = Candidate::new(
        facts.claim.id.clone(),
        CandidateIdentity::Git {
            tree: "history-only-tree".into(),
            base,
            work_diff,
        },
        source.spec_version,
        Lineage {
            parent: Some(source.id.clone()),
            origin: CandidateOrigin::JobOutput(record.job.clone()),
        },
        Some(
            AcceptanceRecord::new(
                Some(record.job.clone()),
                None,
                Seq(1),
                CandidateChecks {
                    commit_exists: true,
                    lineage_ok: true,
                    within_allowed_scope: true,
                    branch_rules_ok: true,
                    terminal_collected: true,
                },
            )
            .unwrap(),
        ),
    );
    record.candidate = Some(candidate.clone());
    record.evidence = Some(Evidence {
        id: thala_domain::ids::EvidenceId::from("history-only-evidence"),
        claim: facts.claim.id.clone(),
        subject: EvidenceSubject::Candidate(source.id.clone()),
        producer: EvidenceProducer::Reviewer { round: 1 },
        criteria: BTreeSet::new(),
        required_surfaces: source.surfaces(facts.spec.content_digest()).surfaces,
        verdict: EvidenceVerdict::Pass,
        origin: record.job.clone(),
        provenance: Provenance {
            agent_model: record.result.binding.resolved_agent_model.clone(),
            persona: thala_domain::persona::Persona::Reviewer,
            workflow_kind: facts.workflow.kind,
            candidate_origin: None,
        },
        freshness: None,
        accepted: true,
    });
    thala_store::write::request_job_cancel(
        &connection,
        &CancelIntent {
            job: record.job.clone(),
            reason: CancelReason::StaleAttempt,
            detail: thala_domain::ids::NonEmptyString::new("stale before harvest").unwrap(),
            origin: DecisionOrigin::Core,
        },
    )
    .unwrap();

    assert_eq!(
        harvest_job_result(&connection, &record, 20).unwrap(),
        HarvestOutcome::Collected(ResultAcceptance::HistoryOnly(Vec::new()))
    );
    let stored: (Option<i64>, i64, String, i64) = connection
        .query_row(
            "SELECT c.accepted_seq, e.accepted, j.state, j.terminal_collected
             FROM candidates c JOIN evidence e ON e.evidence_id = 'history-only-evidence'
             JOIN jobs j ON j.job_id = ?1 AND j.attempt = ?2
             WHERE c.candidate_id = ?3",
            params![
                record.job.job.as_ref(),
                record.job.attempt,
                candidate.id.as_ref()
            ],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(stored, (None, 0, "terminal".into(), 1));
}
