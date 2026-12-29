mod common;

use common::m3::{dispatch_record, seeded_m3};
use common::seeded;
use thala_domain::decision::{AnswerRecord, AnswerRequest, DecisionKind, DecisionOrigin};
use thala_domain::ids::{ClaimId, JobId, Seq, ShipCandidateId, TreeId};
use thala_domain::job::{JobRef, LaunchRefusal};
use thala_domain::next_step::{DerivationTrace, NextAction, NextStep, Question, ReconcileSummary};
use thala_domain::projection::{
    DerivedViewRecord, MonitorCursor, NextStepView, NotificationKind, WorkflowProgress,
};
use thala_domain::ship_candidate::MergeStrategy;
use thala_store::facts::{
    events_after, load_derived_view, load_derived_views, load_doctor_facts, load_launch_refusals,
    load_pending_answer_requests, load_runtime_status,
};
use thala_store::write::{
    apply_answer_request, cancel_claim, close_claim, insert_notification, persist_derived_view,
    record_launch_refusals, request_answer,
};

fn derived_view(
    claim: ClaimId,
    facts_seq: u64,
    actions: &[&str],
    derived_unix: u64,
) -> DerivedViewRecord {
    DerivedViewRecord {
        claim,
        facts_seq: Seq(facts_seq),
        rendered: NextStepView {
            selection_traces: Default::default(),
            actions: actions.iter().map(|value| (*value).to_owned()).collect(),
            action_attempts: vec![None; actions.len()],
            blocked_reasons: None,
            waiting_conditions: None,
            projection_errors: None,
        },
        questions: Vec::new(),
        progress: WorkflowProgress::Criteria {
            satisfied: 0,
            total: 1,
        },
        closed: false,
        derived_unix,
        repo: None,
        workflow_identity: None,
        workflow_kind: None,
        target_branch: None,
        issue: None,
        parent: None,
        root: None,
    }
}

fn step_asking(question: Question) -> NextStep {
    NextStep::new(
        NextAction::AskMainAgent(question),
        Vec::new(),
        Vec::new(),
        DerivationTrace {
            reconciled: ReconcileSummary {
                applied_results: Vec::new(),
                history_only: Vec::new(),
                pending_git_ops: Vec::new(),
                target_moved_to: None,
                merge_reconciliation: None,
                current_tip: thala_domain::ids::CommitId::from("T0"),
                current_source: None,
                active_ship: None,
                children_terminal: Default::default(),
                running_current: Vec::new(),
                retry_counts: Default::default(),
                adversarial_rounds: 0,
            },
            definitions: thala_domain::next_step::DefinitionStatus {
                ok: true,
                problems: Vec::new(),
                low_confidence: Vec::new(),
            },
            criteria: Vec::new(),
            producers: Vec::new(),
            authorized: Vec::new(),
            removed: Vec::new(),
            scheduled: Vec::new(),
            judgments: Vec::new(),
            queue_event: None,
            derived_approval: None,
        },
    )
}

#[test]
fn persist_derived_view_emits_hint_only_on_change() {
    let connection = seeded();
    let claim = ClaimId::from("claim-1");
    let first = derived_view(claim.clone(), 7, &["dispatch"], 100);
    assert!(persist_derived_view(&connection, &first).unwrap());
    let updated = derived_view(claim.clone(), 8, &["dispatch"], 101);
    assert!(!persist_derived_view(&connection, &updated).unwrap());
    assert_eq!(
        load_derived_view(&connection, &claim).unwrap(),
        Some(updated.clone())
    );
    assert_eq!(load_derived_views(&connection).unwrap(), vec![updated]);
    let (events, next) = events_after(&connection, MonitorCursor(0), 20).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, NotificationKind::NextStepChanged);
    assert_eq!(next, events[0].cursor);
}

#[test]
fn derived_view_keeps_text_decoding_and_column_errors() {
    use thala_store::connection::StoreError;
    let connection = seeded();
    let claim = ClaimId::from("claim-1");
    let view = derived_view(claim.clone(), 7, &["換行\n", "引號\"", "🦀"], 100);
    assert!(persist_derived_view(&connection, &view).unwrap());
    let load = || load_derived_view(&connection, &claim);
    assert_eq!(load().unwrap(), Some(view));
    connection
        .execute_batch("CREATE TEMP TABLE derived_views AS SELECT * FROM main.derived_views")
        .unwrap();
    for input in ["{", r#"{"claim":"文\uD800"}"#, r#"{"claim":true}"#, "[]"] {
        connection
            .execute("UPDATE temp.derived_views SET view_json=?1", [input])
            .unwrap();
        let expected = serde_json::from_str::<DerivedViewRecord>(input).unwrap_err();
        let Err(StoreError::Json(err)) = load() else {
            panic!("投影格式錯誤未回報")
        };
        assert_eq!(err.to_string(), expected.to_string());
    }
    connection
        .execute("UPDATE temp.derived_views SET derived_unix=x'ff'", [])
        .unwrap();
    assert!(matches!(
        load(),
        Err(StoreError::Sqlite(rusqlite::Error::InvalidColumnType(
            2,
            _,
            _
        )))
    ));
    connection
        .execute("UPDATE temp.derived_views SET view_json=x'ff'", [])
        .unwrap();
    assert!(matches!(
        load(),
        Err(StoreError::Sqlite(rusqlite::Error::InvalidColumnType(
            1,
            _,
            _
        )))
    ));
}

#[test]
fn derived_view_change_detection_includes_rendered_content() {
    let connection = seeded();
    let first = derived_view(ClaimId::from("claim-1"), 5, &["first"], 10);
    assert!(persist_derived_view(&connection, &first).unwrap());
    let second = derived_view(ClaimId::from("claim-1"), 5, &["second"], 11);
    assert!(persist_derived_view(&connection, &second).unwrap());
    assert_eq!(
        load_derived_view(&connection, &ClaimId::from("claim-1")).unwrap(),
        Some(second)
    );
    let hints: i64 = connection
        .query_row(
            "SELECT count(*) FROM notifications WHERE kind = 'next_step_changed'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(hints, 2);
}

#[test]
fn events_after_reports_expired_cursor_and_replays_remaining_rows() {
    let connection = seeded();
    for kind in [
        "claim_submitted",
        "snapshot_changed",
        "runtime_instance_changed",
    ] {
        insert_notification(&connection, None, kind).unwrap();
    }
    connection
        .execute("DELETE FROM notifications WHERE notification_seq = 1", [])
        .unwrap();
    let error = events_after(&connection, MonitorCursor(0), 10).unwrap_err();
    assert_eq!(
        error,
        thala_domain::projection::MonitorError::CursorExpired {
            oldest: MonitorCursor(2)
        }
    );
    let (events, next) = events_after(&connection, MonitorCursor(1), 10).unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].cursor, MonitorCursor(2));
    assert_eq!(events[1].cursor, MonitorCursor(3));
    assert_eq!(next, MonitorCursor(3));
}

#[test]
fn events_after_assigns_stable_identity_to_pre_m3_notification_rows() {
    let connection = seeded();
    connection
        .execute("DROP TRIGGER notifications_kind_known", [])
        .unwrap();
    connection
        .execute(
            "INSERT INTO notifications(claim_id, kind, cursor_seq, event_id, created_at_core)
             VALUES ('claim-1', 'snapshot_changed', 4, NULL, NULL)",
            [],
        )
        .unwrap();
    let (events, _) = events_after(&connection, MonitorCursor(0), 1).unwrap();
    assert_eq!(events.len(), 1);
    assert!(!events[0].event_id.is_empty());
    assert_eq!(events[0].created_at_core, None);
}

#[test]
fn f_e3_events_after_replays_every_notification_kind_across_pages() {
    let connection = seeded();
    let expected = [
        NotificationKind::WorktreeNotRegistered,
        NotificationKind::WorktreeCleanupFailed,
        NotificationKind::ClaimSubmitted,
        NotificationKind::NextStepChanged,
        NotificationKind::JobDispatched,
        NotificationKind::LaunchRefused,
        NotificationKind::JobLaunched,
        NotificationKind::JobTerminalCollected,
        NotificationKind::JobCancelRequested,
        NotificationKind::DecisionRecorded,
        NotificationKind::ClaimClosed,
        NotificationKind::SnapshotChanged,
        NotificationKind::RuntimeInstanceChanged,
        NotificationKind::AnswerRequested,
    ];
    for kind in expected {
        insert_notification(
            &connection,
            None,
            serde_json::to_value(kind).unwrap().as_str().unwrap(),
        )
        .unwrap();
    }
    let mut cursor = MonitorCursor(0);
    let mut replayed = Vec::new();
    while replayed.len() < expected.len() {
        let (page, next) = events_after(&connection, cursor, 3).unwrap();
        assert_eq!(page.len(), 3.min(expected.len() - replayed.len()));
        assert_eq!(next, page.last().unwrap().cursor);
        assert_eq!(
            page.iter().map(|event| event.cursor.0).collect::<Vec<_>>(),
            (cursor.0 + 1..=next.0).collect::<Vec<_>>()
        );
        replayed.extend(page.into_iter().map(|event| event.kind));
        cursor = next;
    }
    assert_eq!(replayed, expected);
}

#[test]
fn pending_requests_keep_question_errors_and_column_order() {
    use thala_store::connection::StoreError;

    let connection = seeded();
    let request = AnswerRequest {
        claim: ClaimId::from("claim-1"),
        question: Question::FinalApproval(ShipCandidateId::from("下一步\n\"🙂")),
        answer: AnswerRecord::Approve,
        origin: DecisionOrigin::MainAgentCli,
    };
    let id = request_answer(&connection, &request).unwrap();
    let load = || load_pending_answer_requests(&connection, &request.claim);
    assert_eq!(load().unwrap(), [(id, request.clone())]);
    connection
        .execute_batch("CREATE TEMP TABLE answer_requests AS SELECT * FROM main.answer_requests")
        .unwrap();
    for input in [
        "{",
        r#"{"final_approval":"文\uD800"}"#,
        "false",
        r#"{"bad":"x"}"#,
    ] {
        connection
            .execute("UPDATE temp.answer_requests SET question_json=?1", [input])
            .unwrap();
        let expected = serde_json::from_str::<Question>(input).unwrap_err();
        let Err(StoreError::Json(err)) = load() else {
            panic!("問題格式錯誤未回報")
        };
        assert_eq!(err.to_string(), expected.to_string());
    }
    for (column, index) in [("origin", 3), ("answer_json", 2), ("question_json", 1)] {
        connection
            .execute(
                &format!("UPDATE temp.answer_requests SET {column}=x'ff'"),
                [],
            )
            .unwrap();
        assert!(matches!(
            load(),
            Err(StoreError::Sqlite(rusqlite::Error::InvalidColumnType(i, _, _))) if i == index
        ));
    }
}

#[test]
fn answer_requests_outcome_written_once() {
    let (connection, facts, _) = common::m3::seeded_m3(2);
    let request = AnswerRequest {
        claim: facts.claim.id.clone(),
        question: thala_domain::next_step::Question::FinalApproval(ShipCandidateId::from("ship")),
        answer: AnswerRecord::Reject {
            reason: thala_domain::ids::NonEmptyString::new("declined").unwrap(),
        },
        origin: DecisionOrigin::MainAgentCli,
    };
    let id = request_answer(&connection, &request).unwrap();
    assert!(id.starts_with("ar-"));
    assert_eq!(id.len(), 19);
    assert_eq!(request_answer(&connection, &request).unwrap(), id);
    let stale_step = step_asking(thala_domain::next_step::Question::FinalApproval(
        ShipCandidateId::from("other-ship"),
    ));
    apply_answer_request(&connection, &id, &stale_step).unwrap();
    apply_answer_request(&connection, &id, &step_asking(request.question.clone())).unwrap();
    let outcome: (String, i64) = connection
        .query_row(
            "SELECT outcome, processed_seq FROM answer_requests WHERE request_id = ?1",
            [&id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(outcome.0, "question_not_open");
    assert!(outcome.1 > 0);

    let not_applicable = AnswerRequest {
        claim: facts.claim.id.clone(),
        question: thala_domain::next_step::Question::FinalApproval(ShipCandidateId::from(
            "missing-ship",
        )),
        answer: AnswerRecord::Approve,
        origin: DecisionOrigin::MainAgentCli,
    };
    let not_applicable_id = request_answer(&connection, &not_applicable).unwrap();
    apply_answer_request(
        &connection,
        &not_applicable_id,
        &step_asking(not_applicable.question.clone()),
    )
    .unwrap();
    let not_applicable_outcome: String = connection
        .query_row(
            "SELECT outcome FROM answer_requests WHERE request_id = ?1",
            [&not_applicable_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(not_applicable_outcome, "answer_not_applicable");

    let new_id = request_answer(&connection, &request).unwrap();
    assert_ne!(new_id, id);
    let different = AnswerRequest {
        answer: AnswerRecord::Reject {
            reason: thala_domain::ids::NonEmptyString::new("different answer").unwrap(),
        },
        ..request.clone()
    };
    let different_id = request_answer(&connection, &different).unwrap();
    assert_ne!(different_id, new_id);
    let pending = load_pending_answer_requests(&connection, &request.claim).unwrap();
    assert_eq!(pending, vec![(new_id, request), (different_id, different)]);
}

#[test]
fn apply_answer_request_persists_approved_final_approval_and_sequence() {
    let (connection, facts, _) = seeded_m3(2);
    let source = thala_domain::candidate::Candidate::new(
        facts.claim.id.clone(),
        thala_domain::candidate::CandidateIdentity::Git {
            tree: TreeId::from("approval-source-tree"),
            base: thala_domain::ids::CommitId::from("approval-source-base"),
            work_diff: thala_domain::ids::WorkDiffId::from("approval-source-diff"),
        },
        facts.spec.version,
        thala_domain::candidate::Lineage {
            parent: None,
            origin: thala_domain::candidate::CandidateOrigin::Imported,
        },
        None,
    );
    thala_store::write::insert_candidate(&connection, &source).unwrap();
    let target = thala_domain::ship_candidate::TargetTip {
        repo: facts.claim.repo.clone(),
        branch: facts.claim.target_branch.clone(),
        commit: thala_domain::ids::CommitId::from("T0"),
    };
    let ship = thala_domain::ship_candidate::ShipCandidate::new(
        facts.claim.id.clone(),
        source.id.clone(),
        target,
        MergeStrategy::MergeCommit,
        TreeId::from("approval-result-tree"),
        None,
        Seq(10_000),
    );
    thala_store::write::insert_ship_candidate(&connection, &ship).unwrap();
    let request = AnswerRequest {
        claim: facts.claim.id.clone(),
        question: Question::FinalApproval(ship.id.clone()),
        answer: AnswerRecord::Approve,
        origin: DecisionOrigin::MainAgentCli,
    };
    let request_id = request_answer(&connection, &request).unwrap();
    apply_answer_request(
        &connection,
        &request_id,
        &step_asking(request.question.clone()),
    )
    .unwrap();

    let decision_id = thala_domain::ids::DecisionId::from(format!("answer-{request_id}"));
    let stored: (String, String, i64, String) = connection
        .query_row(
            "SELECT d.kind, d.content_json, d.created_seq, a.outcome
             FROM decisions d JOIN answer_requests a ON a.request_id = ?2
             WHERE d.decision_id = ?1",
            rusqlite::params![decision_id.as_ref(), request_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    let (processed_seq,): (i64,) = connection
        .query_row(
            "SELECT processed_seq FROM answer_requests WHERE request_id = ?1",
            [&request_id],
            |row| Ok((row.get(0)?,)),
        )
        .unwrap();
    let kind: DecisionKind = serde_json::from_str(&stored.1).unwrap();
    let DecisionKind::FinalApproval(content) = kind else {
        panic!("Approve must persist FinalApproval")
    };
    let work_diff = match &source.identity {
        thala_domain::candidate::CandidateIdentity::Git { work_diff, .. } => work_diff.clone(),
        thala_domain::candidate::CandidateIdentity::Blob { .. } => unreachable!(),
    };
    assert_eq!(stored.0, "final_approval");
    assert_eq!(stored.2, processed_seq);
    assert_eq!(stored.3, "applied");
    assert_eq!(content.work_diff, work_diff);
    assert_eq!(content.spec_version, facts.spec.version);
    assert_eq!(content.source_candidate, source.id);
}

#[test]
fn answer_request_dedup_key_includes_origin_and_question() {
    let (connection, facts, _) = common::m3::seeded_m3(2);
    let base = AnswerRequest {
        claim: facts.claim.id.clone(),
        question: thala_domain::next_step::Question::FinalApproval(ShipCandidateId::from("ship-a")),
        answer: AnswerRecord::Reject {
            reason: thala_domain::ids::NonEmptyString::new("declined").unwrap(),
        },
        origin: DecisionOrigin::MainAgentCli,
    };
    let original = request_answer(&connection, &base).unwrap();
    let other_origin = AnswerRequest {
        origin: DecisionOrigin::ManualRecovery,
        ..base.clone()
    };
    let other_question = AnswerRequest {
        question: thala_domain::next_step::Question::FinalApproval(ShipCandidateId::from("ship-b")),
        ..base
    };
    assert_ne!(
        request_answer(&connection, &other_origin).unwrap(),
        original
    );
    assert_ne!(
        request_answer(&connection, &other_question).unwrap(),
        original
    );
}

#[test]
fn apply_answer_request_closed_claim_and_unsupported_answer_outcomes() {
    let (connection, facts, _) = common::m3::seeded_m3(2);
    cancel_claim(&connection, &facts.claim.id, "closed before answer", 10, 60).unwrap();
    let closed_request = AnswerRequest {
        claim: facts.claim.id.clone(),
        question: thala_domain::next_step::Question::FinalApproval(ShipCandidateId::from("ship")),
        answer: AnswerRecord::Reject {
            reason: thala_domain::ids::NonEmptyString::new("declined").unwrap(),
        },
        origin: DecisionOrigin::MainAgentCli,
    };
    let closed_id = request_answer(&connection, &closed_request).unwrap();
    apply_answer_request(
        &connection,
        &closed_id,
        &step_asking(closed_request.question.clone()),
    )
    .unwrap();
    let closed_outcome: String = connection
        .query_row(
            "SELECT outcome FROM answer_requests WHERE request_id = ?1",
            [&closed_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(closed_outcome, "claim_closed");

    let (connection, facts, _) = common::m3::seeded_m3(2);
    let unsupported = AnswerRequest {
        claim: facts.claim.id.clone(),
        question: thala_domain::next_step::Question::ApproveSpecChange {
            evidence: thala_domain::ids::EvidenceId::from("spec-evidence"),
        },
        answer: AnswerRecord::Approve,
        origin: DecisionOrigin::MainAgentCli,
    };
    let unsupported_id = request_answer(&connection, &unsupported).unwrap();
    apply_answer_request(
        &connection,
        &unsupported_id,
        &step_asking(unsupported.question.clone()),
    )
    .unwrap();
    let unsupported_outcome: String = connection
        .query_row(
            "SELECT outcome FROM answer_requests WHERE request_id = ?1",
            [&unsupported_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(unsupported_outcome, "unsupported");
}

#[test]
fn apply_answer_request_applied_records_origin_and_hint() {
    let (connection, facts, _) = common::m3::seeded_m3(2);
    let request = AnswerRequest {
        claim: facts.claim.id.clone(),
        question: thala_domain::next_step::Question::FinalApproval(ShipCandidateId::from("ship")),
        answer: AnswerRecord::Reject {
            reason: thala_domain::ids::NonEmptyString::new("declined").unwrap(),
        },
        origin: DecisionOrigin::MainAgentCli,
    };
    let id = request_answer(&connection, &request).unwrap();
    apply_answer_request(&connection, &id, &step_asking(request.question.clone())).unwrap();

    let stored: (String, String, i64) = connection
        .query_row(
            "SELECT a.outcome, d.origin,
                    (SELECT count(*) FROM notifications WHERE claim_id = a.claim_id AND kind = 'decision_recorded')
             FROM answer_requests a JOIN decisions d ON d.claim_id = a.claim_id
             WHERE a.request_id = ?1 AND d.decision_id = 'answer-' || ?1",
            [&id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(stored, ("applied".into(), "main_agent_cli".into(), 1));
}

#[test]
fn events_after_reports_expired_cursor_when_all_notifications_were_deleted() {
    let connection = seeded();
    for _ in 0..3 {
        insert_notification(&connection, None, "next_step_changed").unwrap();
    }
    connection.execute("DELETE FROM notifications", []).unwrap();
    assert_eq!(
        events_after(&connection, MonitorCursor(0), 10).unwrap_err(),
        thala_domain::projection::MonitorError::CursorExpired {
            oldest: MonitorCursor(4)
        }
    );
    assert_eq!(
        events_after(&connection, MonitorCursor(3), 10).unwrap(),
        (Vec::new(), MonitorCursor(3))
    );
}

#[test]
fn done_close_supersedes_ready_and_closes_pending_answers() {
    let (connection, facts, budget) = seeded_m3(2);
    let dispatch = dispatch_record(&facts, &budget, "done-close-ready", 1);
    thala_store::write::dispatch_job(&connection, &dispatch, 8, 10).unwrap();
    let request = AnswerRequest {
        claim: facts.claim.id.clone(),
        question: thala_domain::next_step::Question::FinalApproval(ShipCandidateId::from("ship")),
        answer: AnswerRecord::Reject {
            reason: thala_domain::ids::NonEmptyString::new("declined").unwrap(),
        },
        origin: DecisionOrigin::MainAgentCli,
    };
    let request_id = request_answer(&connection, &request).unwrap();
    close_claim(
        &connection,
        &facts.claim.id,
        &thala_domain::closure::Closure::Done(thala_domain::closure::DoneRecord {
            ship_candidate: ShipCandidateId::from("done-ship"),
            merge_operation: thala_domain::ids::OperationId::from("done-merge"),
            merge_commit: thala_domain::ids::CommitId::from("done-commit"),
            closing_operations: Vec::new(),
        }),
        100,
        60,
    )
    .unwrap();

    let state: (i64, String) = connection
        .query_row(
            "SELECT j.is_current, a.outcome FROM jobs j CROSS JOIN answer_requests a
             WHERE j.job_id = 'done-close-ready' AND a.request_id = ?1",
            [&request_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(state, (0, "claim_closed".into()));
    assert_eq!(
        thala_store::facts::load_ledger(&connection, &facts.claim.id)
            .unwrap()
            .len(),
        5
    );
}

#[test]
fn record_launch_refusals_upserts_without_hint_when_unchanged() {
    let connection = seeded();
    let job = JobRef {
        job: JobId::from("job-1"),
        attempt: 1,
    };
    let refusal_kinds = [
        LaunchRefusal::JobNotCurrent,
        LaunchRefusal::AuthorizationDoesNotApply,
        LaunchRefusal::AgentModelIneligible,
        LaunchRefusal::ReservationInvalid,
        LaunchRefusal::PinnedSnapshotMissing,
    ];
    let before: i64 = connection
        .query_row("SELECT count(*) FROM notifications", [], |row| row.get(0))
        .unwrap();
    let mut refusals = Vec::new();
    for refusal in refusal_kinds {
        refusals.push(refusal);
        record_launch_refusals(&connection, &job, &refusals).unwrap();
    }
    let count: i64 = connection
        .query_row("SELECT count(*) FROM notifications", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, before + 5);
    record_launch_refusals(&connection, &job, &refusals).unwrap();
    let repeated_count: i64 = connection
        .query_row("SELECT count(*) FROM notifications", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, repeated_count);
    assert_eq!(
        load_launch_refusals(&connection, &ClaimId::from("claim-1")).unwrap(),
        vec![(job, refusals)]
    );
}

#[test]
fn runtime_status_and_doctor_read_only_empty_database_observations() {
    let connection = seeded();
    let runtime = load_runtime_status(&connection, 1_000).unwrap();
    assert!(runtime.runtime_instance_id.is_none());
    assert!(runtime.agents.is_empty());
    assert!(runtime.skills.is_none());
    assert!(runtime.tick.is_none());
    let doctor = load_doctor_facts(&connection).unwrap();
    assert_eq!(doctor.orphan_worktrees, 0);
    assert_eq!(doctor.residual_local_branches, 0);
    assert_eq!(doctor.temporary_refs, 0);
    assert_eq!(doctor.candidate_refs, 0);
    assert!(doctor.entries.is_empty());
}
