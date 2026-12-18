use thala_domain::decision::{AnswerRecord, AnswerRequest, DecisionOrigin};
use thala_domain::ids::{Seq, WorktreeId};
use thala_domain::job::LaunchRefusal;
mod common;

use thala_domain::next_step::derive_next_step;
use thala_domain::next_step::Question;
use thala_domain::ports::DeterministicFallback;
use thala_domain::projection::{DerivedViewRecord, NextStepView, WorkflowProgress};
use thala_store::connection::open_in_memory;
use thala_store::facts::{
    load_claim_facts, load_claim_facts_with_runtime, load_derived_views, load_launch_refusals,
    load_pending_answer_requests, load_runtime_status, load_slot_usage,
};
use thala_testkit::builders::{facts_git_for_test, write_claim_facts_fixture, ClaimFactsBuilder};

#[test]
fn deleting_notifications_does_not_change_derived_next_step() {
    let facts = ClaimFactsBuilder::scenario_b();
    let connection = open_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &facts).unwrap();
    thala_store::write::insert_notification(&connection, Some(&facts.claim.id), "snapshot_changed")
        .unwrap();

    let before_facts = load_claim_facts(&connection, &facts.claim.id).unwrap();
    let before = derive_next_step(
        &before_facts,
        &facts_git_for_test(&before_facts),
        &DeterministicFallback,
    );
    connection.execute("DELETE FROM notifications", []).unwrap();
    let after_facts = load_claim_facts(&connection, &facts.claim.id).unwrap();
    let after = derive_next_step(
        &after_facts,
        &facts_git_for_test(&after_facts),
        &DeterministicFallback,
    );

    assert_eq!(before_facts, after_facts);
    assert_eq!(before, after);
}

#[test]
fn v7_delete_notifications_leaves_query_unchanged_m3() {
    let (connection, facts, budget) = common::m3::seeded_m3(2);
    let dispatch = common::m3::dispatch_record(&facts, &budget, "hint-loader-job", 1);
    thala_store::write::dispatch_job(&connection, &dispatch, 8, 99).unwrap();
    let job = dispatch.job.r#ref.clone();
    thala_store::write::request_answer(
        &connection,
        &AnswerRequest {
            claim: facts.claim.id.clone(),
            question: Question::FinalApproval("hint-fixture-ship".into()),
            answer: AnswerRecord::Reject {
                reason: thala_domain::ids::NonEmptyString::new("fixture").unwrap(),
            },
            origin: DecisionOrigin::MainAgentCli,
        },
    )
    .unwrap();
    thala_store::write::record_launch_refusals(&connection, &job, &[LaunchRefusal::JobNotCurrent])
        .unwrap();
    let intent = thala_domain::worktree::WorktreeIntent {
        id: WorktreeId("wp4-live-loader-fact@1".into()),
        job,
        claim: facts.claim.id.clone(),
        path: "/tmp/wp4-live-loader-fact".into(),
        branch: None,
        temp_ref: None,
    };
    thala_store::write::insert_worktree_intent(&connection, &intent).unwrap();
    thala_store::write::append_worktree_event(
        &connection,
        &intent.id,
        &thala_domain::worktree::WorktreeEvent::Created,
    )
    .unwrap();
    thala_store::write::persist_derived_view(
        &connection,
        &DerivedViewRecord {
            claim: facts.claim.id.clone(),
            facts_seq: Seq(1),
            rendered: NextStepView {
                selection_traces: Default::default(),
                actions: vec!["loader fixture".into()],
                action_attempts: vec![None],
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
            derived_unix: 100,
            repo: None,
            workflow_identity: None,
            workflow_kind: None,
            target_branch: None,
            issue: None,
            parent: None,
            root: None,
        },
    )
    .unwrap();
    thala_store::write::record_runtime_instance(
        &connection,
        thala_domain::job::RuntimeInstanceSource::Injected,
        "hint-loader-runtime",
        100,
    )
    .unwrap();
    thala_store::write::insert_notification(
        &connection,
        Some(&facts.claim.id),
        "next_step_changed",
    )
    .unwrap();
    let before = (
        load_claim_facts_with_runtime(&connection, &facts.claim.id, "runtime-m3", 100).unwrap(),
        load_slot_usage(&connection).unwrap(),
        load_runtime_status(&connection, 100).unwrap(),
        load_pending_answer_requests(&connection, &facts.claim.id).unwrap(),
        load_launch_refusals(&connection, &facts.claim.id).unwrap(),
        load_derived_views(&connection).unwrap(),
    );
    assert!(!before.3.is_empty(), "answer request loader is populated");
    assert!(!before.4.is_empty(), "launch refusal loader is populated");
    assert!(!before.5.is_empty(), "derived view loader is populated");
    assert!(
        before.1.live_worktrees > 0,
        "live worktree is loaded separately"
    );
    assert!(
        before.2.runtime_instance_id.is_some(),
        "runtime status loader is populated"
    );
    connection.execute("DELETE FROM notifications", []).unwrap();
    let after = (
        load_claim_facts_with_runtime(&connection, &facts.claim.id, "runtime-m3", 100).unwrap(),
        load_slot_usage(&connection).unwrap(),
        load_runtime_status(&connection, 100).unwrap(),
        load_pending_answer_requests(&connection, &facts.claim.id).unwrap(),
        load_launch_refusals(&connection, &facts.claim.id).unwrap(),
        load_derived_views(&connection).unwrap(),
    );
    assert_eq!(before, after);
}

#[test]
fn f_e4b_same_facts_seq_notifications_have_distinct_event_ids() {
    let connection = open_in_memory().unwrap();
    let source = ClaimFactsBuilder::development_m3().build();
    let facts = write_claim_facts_fixture(&connection, &source).unwrap();
    let facts_seq: i64 = connection
        .query_row(
            "SELECT next - 1 FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let before: i64 = connection
        .query_row("SELECT count(*) FROM notifications", [], |row| row.get(0))
        .unwrap();
    thala_store::write::insert_notification(
        &connection,
        Some(&facts.claim.id),
        "next_step_changed",
    )
    .unwrap();
    thala_store::write::insert_notification(
        &connection,
        Some(&facts.claim.id),
        "next_step_changed",
    )
    .unwrap();
    let rows: (i64, i64, i64, i64) = connection
        .query_row(
            "SELECT count(*), count(DISTINCT event_id), min(cursor_seq), max(cursor_seq)
             FROM (SELECT event_id, cursor_seq FROM notifications
                   ORDER BY notification_seq DESC LIMIT 2)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(rows, (2, 2, facts_seq, facts_seq));
    let after: i64 = connection
        .query_row("SELECT count(*) FROM notifications", [], |row| row.get(0))
        .unwrap();
    assert_eq!(after, before + 2);
}
