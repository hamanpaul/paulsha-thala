mod common;

use common::seeded;
use thala_domain::decision::{AnswerRecord, AnswerRequest, DecisionOrigin};
use thala_domain::ids::{ClaimId, JobId, Seq, ShipCandidateId};
use thala_domain::job::{JobRef, LaunchRefusal};
use thala_domain::projection::{
    DerivedViewRecord, MonitorCursor, NextStepView, NotificationKind, WorkflowProgress,
};
use thala_store::facts::{
    events_after, load_derived_view, load_derived_views, load_doctor_facts, load_launch_refusals,
    load_pending_answer_requests, load_runtime_status,
};
use thala_store::write::{
    insert_notification, persist_derived_view, record_launch_refusals, request_answer,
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
            actions: actions.iter().map(|value| (*value).to_owned()).collect(),
        },
        questions: Vec::new(),
        progress: WorkflowProgress::Criteria {
            satisfied: 0,
            total: 1,
        },
        closed: false,
        derived_unix,
    }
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
fn answer_requests_outcome_written_once() {
    let connection = seeded();
    let request = AnswerRequest {
        claim: ClaimId::from("claim-1"),
        question: thala_domain::next_step::Question::FinalApproval(ShipCandidateId::from("ship")),
        answer: AnswerRecord::Reject {
            reason: thala_domain::ids::NonEmptyString::new("declined").unwrap(),
        },
        origin: DecisionOrigin::MainAgentCli,
    };
    let id = request_answer(&connection, &request).unwrap();
    assert_eq!(request_answer(&connection, &request).unwrap(), id);
    let pending = load_pending_answer_requests(&connection, &request.claim).unwrap();
    assert_eq!(pending, vec![(id, request)]);
}

#[test]
fn record_launch_refusals_upserts_without_hint_when_unchanged() {
    let connection = seeded();
    let job = JobRef {
        job: JobId::from("job-1"),
        attempt: 1,
    };
    let refusals = vec![LaunchRefusal::AuthorizationDoesNotApply];
    record_launch_refusals(&connection, &job, &refusals).unwrap();
    let count: i64 = connection
        .query_row("SELECT count(*) FROM notifications", [], |row| row.get(0))
        .unwrap();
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
