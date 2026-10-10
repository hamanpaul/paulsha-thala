mod common;

use common::m3::{dispatch_record, seeded_m3};
use common::seeded;
use thala_domain::ids::WorktreeId;
use thala_domain::job::{JobIsolation, RuntimeEnvelope};
use thala_domain::worktree::{WorktreeEvent, WorktreeIntent};
use thala_store::facts::load_claim_facts_with_runtime;
use thala_store::write::{
    append_worktree_event, begin_launch, dispatch_job, insert_worktree_intent, launch_job,
    record_process_tree_exit, record_worktree_cleanup_failed, DispatchOutcome,
};

#[test]
fn record_worktree_cleanup_failed_writes_observation_not_event() {
    let connection = seeded();
    connection
        .execute(
            "INSERT INTO worktrees(worktree_id, job_id, attempt, claim_id, path, branch, temp_ref, created_seq, deleted_seq)
             VALUES ('wt-cleanup', 'job-1', 1, 'claim-1', '/tmp/wp4-wt', NULL, 'refs/thala/tmp/wt-cleanup', 6, 7)",
            [],
        )
        .unwrap();

    record_worktree_cleanup_failed(
        &connection,
        &WorktreeId("wt-cleanup".into()),
        "remove returned busy",
    )
    .unwrap();
    record_worktree_cleanup_failed(
        &connection,
        &WorktreeId("wt-cleanup".into()),
        "retry still busy",
    )
    .unwrap();
    let rows: (i64, i64, i64, String, String, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM worktree_cleanup_failures),
                    (SELECT count(*) FROM worktree_events WHERE worktree_id = 'wt-cleanup' AND kind = 'cleanup_failed'),
                    (SELECT max(attempt_no) FROM worktree_cleanup_failures WHERE worktree_id = 'wt-cleanup'),
                    (SELECT reason FROM worktree_cleanup_failures WHERE worktree_id = 'wt-cleanup' ORDER BY attempt_no DESC LIMIT 1),
                    (SELECT kind FROM notifications ORDER BY notification_seq DESC LIMIT 1),
                    (SELECT count(*) FROM notifications WHERE kind = 'worktree_cleanup_failed')",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(
        rows,
        (
            2,
            0,
            2,
            "retry still busy".into(),
            "worktree_cleanup_failed".into(),
            2
        )
    );
}

#[test]
fn s17f_4_live_condition_one_from_daemon_exit_record() {
    fn load(exit_record: bool) -> thala_domain::facts::ClaimFacts {
        let (connection, facts, budget) = seeded_m3(2);
        let dispatch = dispatch_record(&facts, &budget, "worktree-exit-proof", 1);
        assert_eq!(
            dispatch_job(&connection, &dispatch, 8, 10).unwrap(),
            DispatchOutcome::Dispatched
        );
        assert!(
            begin_launch(&connection, &dispatch.job.r#ref, JobIsolation::UidSeparated).unwrap()
        );
        let envelope = RuntimeEnvelope {
            runtime_instance_id: "worktree-exit-runtime".into(),
            pid: 901,
            process_start_time: 902,
            process_group_id: 903,
            nonce: "worktree-exit-nonce".into(),
        };
        launch_job(&connection, &dispatch.job.r#ref, &envelope, 12).unwrap();
        let intent = WorktreeIntent {
            id: WorktreeId("worktree-exit-proof@1".into()),
            job: dispatch.job.r#ref.clone(),
            claim: facts.claim.id.clone(),
            path: "/tmp/worktree-exit-proof".into(),
            branch: None,
            temp_ref: None,
        };
        insert_worktree_intent(&connection, &intent).unwrap();
        append_worktree_event(&connection, &intent.id, &WorktreeEvent::Created).unwrap();
        if exit_record {
            record_process_tree_exit(
                &connection,
                &dispatch.job.r#ref,
                &envelope.runtime_instance_id,
                "tree_exited",
            )
            .unwrap();
            record_process_tree_exit(
                &connection,
                &dispatch.job.r#ref,
                &envelope.runtime_instance_id,
                "tree_exited",
            )
            .unwrap();
            let rows: (i64, i64) = connection
                .query_row(
                    "SELECT (SELECT count(*) FROM process_tree_exits WHERE job_id = ?1 AND attempt = ?2),
                            (SELECT count(*) FROM notifications WHERE claim_id = ?3 AND kind = 'next_step_changed')",
                    rusqlite::params![
                        dispatch.job.r#ref.job.as_ref(),
                        dispatch.job.r#ref.attempt,
                        facts.claim.id.as_ref()
                    ],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert_eq!(rows.0, 1);
        }
        load_claim_facts_with_runtime(
            &connection,
            &facts.claim.id,
            &envelope.runtime_instance_id,
            20,
        )
        .unwrap()
    }

    let without_exit = load(false);
    let with_exit = load(true);
    let intent = WorktreeIntent {
        id: WorktreeId("worktree-exit-proof@1".into()),
        job: thala_domain::job::JobRef {
            job: "worktree-exit-proof".into(),
            attempt: 1,
        },
        claim: without_exit.claim.id.clone(),
        path: "/tmp/worktree-exit-proof".into(),
        branch: None,
        temp_ref: None,
    };
    let record = thala_domain::worktree::WorktreeRecord {
        intent,
        events: Vec::new(),
    }
    .apply(thala_domain::ids::Seq(1), WorktreeEvent::Intended)
    .unwrap()
    .apply(thala_domain::ids::Seq(2), WorktreeEvent::Created)
    .unwrap();
    let base = thala_domain::worktree::worktree_condition(&without_exit, &record);
    let exited = thala_domain::worktree::worktree_condition_with_exit(&with_exit, &record);
    assert!(!base.process_exited);
    assert!(exited.process_exited);
    assert_eq!(
        (
            exited.terminal_collected,
            exited.output_preserved,
            exited.not_referenced
        ),
        (
            base.terminal_collected,
            base.output_preserved,
            base.not_referenced
        )
    );
}
