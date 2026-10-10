mod common;

use common::seeded;
use thala_domain::ids::WorktreeId;
use thala_store::write::record_worktree_cleanup_failed;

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
    let rows: (i64, i64, String, String) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM worktree_cleanup_failures),
                    (SELECT count(*) FROM worktree_events WHERE worktree_id = 'wt-cleanup' AND kind = 'cleanup_failed'),
                    (SELECT reason FROM worktree_cleanup_failures WHERE worktree_id = 'wt-cleanup'),
                    (SELECT kind FROM notifications ORDER BY notification_seq DESC LIMIT 1)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(
        rows,
        (
            1,
            0,
            "remove returned busy".into(),
            "worktree_cleanup_failed".into()
        )
    );
}
