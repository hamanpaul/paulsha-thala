//! 兩個 repo 的 main 共用一份 SQLite。alpha 在寫入合併意圖後中斷，beta 仍可完成兩次合併。
use std::time::Duration;

use thala_domain::candidate::{Candidate, CandidateOrigin, Lineage};
use thala_domain::git_operation::{
    reconcile_merge, ExpectedResult, GitOperation, GitOperationKind, MergeReconciliation,
    OutcomeUnknown,
};
use thala_domain::ids::{ClaimId, CommitId, OperationId, Seq};
use thala_domain::merge_queue::{
    queue_event_after_merge, MergeQueueEntry, MergeQueueEvent, MergeQueueKey,
};
use thala_domain::ports::{GitHistoryPort, GitOperationPort};
use thala_domain::ship_candidate::{MergeStrategy, ShipCandidate, ShipRefRecord, TargetTip};
use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
use thala_git::fixture::RepoFixture;
use thala_store::connection::{open_path, Connection, StoreError};
use thala_store::{facts, merge_queue, write};
use thala_testkit::builders::ClaimFactsBuilder;

struct Repo {
    git: RepoFixture,
    key: MergeQueueKey,
}

impl Repo {
    fn new(db: &Connection, name: &str) -> Self {
        let git = RepoFixture::init(false);
        git.commit_file("repo.txt", name.as_bytes(), name);
        let repo = Self {
            git,
            key: merge_queue::key_for(name.into(), "main".into()),
        };
        repo.observe_tip(db);
        repo
    }

    fn tip(&self) -> TargetTip {
        TargetTip {
            repo: self.key.repo.clone(),
            branch: self.key.branch.clone(),
            commit: self
                .git
                .cli
                .resolve_ref("refs/heads/main")
                .unwrap()
                .unwrap(),
        }
    }

    fn observe_tip(&self, db: &Connection) {
        write::insert_snapshot_if_changed(
            db,
            SnapshotKind::GitTargetTip,
            SnapshotBody::GitTargetTip(self.tip()),
            1,
        )
        .unwrap();
    }

    fn ready(&self, db: &Connection, name: &str) -> MergeQueueEntry {
        let mut seed = ClaimFactsBuilder::new(name).build();
        seed.claim.repo = self.key.repo.clone();
        write::insert_spec(db, &seed.spec).unwrap();
        write::insert_workflow(db, &seed.workflow).unwrap();
        write::insert_claim_with_authorization_for_fixture(
            db,
            &seed.claim,
            &seed.authorization,
            None,
        )
        .unwrap();
        let event = MergeQueueEvent::ClaimReady {
            claim: seed.claim.id.clone(),
            seq: Seq(0),
        };
        let (queue, applied) = merge_queue::apply_event(db, &self.key, &event).unwrap();
        assert!(applied);
        let entry = queue.entries.last().unwrap();
        assert_eq!(entry.claim, seed.claim.id);
        entry.clone()
    }

    fn check_pair(&self, db: &Connection, first: &MergeQueueEntry, second: &MergeQueueEntry) {
        let view = |entry: &MergeQueueEntry| {
            facts::load_claim_facts(db, &entry.claim)
                .unwrap()
                .merge_queue
        };
        assert!(view(first).is_head);
        let tail = view(second);
        assert_eq!(tail.position, Some(1));
        assert_eq!(tail.ahead.as_slice(), std::slice::from_ref(&first.claim));
        assert_eq!(tail.current_tip, self.tip().commit);
        let skipped = MergeQueueEvent::HeadMerged {
            claim: second.claim.clone(),
            ready_seq: second.ready_seq,
        };
        assert!(matches!(
            merge_queue::apply_event(db, &self.key, &skipped),
            Err(StoreError::MergeQueueHeadMismatch { actual_head: Some((id, seq)), .. })
                if id == first.claim.as_ref() && seq == first.ready_seq.0
        ));
    }

    // 在獨立的 HEAD 製作變更。直到 merge CAS 成功前，main 必須保持原值。
    fn prepare(&mut self, db: &Connection, claim: &ClaimId) -> GitOperation {
        let target = self.tip();
        let git = &mut self.git;
        git.cli
            .run_with_timeout(
                ["checkout", "--detach", "-f", target.commit.as_ref()],
                Duration::from_secs(10),
            )
            .unwrap();
        let source = git.commit_file(
            &format!("{claim}.txt"),
            claim.as_ref().as_bytes(),
            claim.as_ref(),
        );
        let candidate = Candidate::new(
            claim.clone(),
            git.cli
                .candidate_identity_of(claim, &source, &target.commit)
                .unwrap(),
            1,
            Lineage {
                parent: None,
                origin: CandidateOrigin::Imported,
            },
            None,
        );
        write::insert_candidate(db, &candidate).unwrap();
        let tree = git
            .cli
            .form_ship_candidate_preview(&source, &target.commit)
            .unwrap()
            .unwrap();
        let seq = Seq(facts::load_claim_facts(db, claim).unwrap().observed_seq.0 + 1);
        let ship = ShipCandidate::new(
            claim.clone(),
            candidate.id.clone(),
            target.clone(),
            MergeStrategy::MergeCommit,
            tree.clone(),
            None,
            seq,
        );
        let form = GitOperation {
            id: OperationId::from(format!("form-{claim}")),
            claim: claim.clone(),
            kind: GitOperationKind::FormShipCandidate,
            expected_source: Some(source),
            expected_target: Some(target),
            strategy: Some(ship.strategy),
            expected_result: Some(ExpectedResult::ResultTree(tree)),
            ship_candidate: Some(ship.id.clone()),
            candidate: Some(candidate.id),
            child_candidate: None,
            requested_seq: seq,
            result: None,
        };
        write::insert_git_operation(db, &form).unwrap();
        let result = git.cli.execute(&form).unwrap();
        write::record_git_operation_result_with_ship_candidate_and_ref(
            db,
            &form.id,
            &result,
            &ship,
            &ShipRefRecord {
                ship_candidate: ship.id.clone(),
                claim: claim.clone(),
                reference: format!("refs/thala/ship/{claim}/{}", ship.id),
                created_seq: seq,
                recycled_seq: None,
            },
        )
        .unwrap();
        let merge = GitOperation {
            id: OperationId::from(format!("merge-{claim}")),
            kind: GitOperationKind::Merge,
            requested_seq: Seq(seq.0 + 1),
            candidate: None,
            ..form
        };
        write::insert_git_operation(db, &merge).unwrap();
        merge
    }

    fn merge(&mut self, db: &Connection, head: &MergeQueueEntry, pause: bool) -> Option<CommitId> {
        let loaded = facts::load_claim_facts(db, &head.claim).unwrap();
        assert!(loaded.merge_queue.is_head);
        let operation = loaded
            .git_operations
            .into_iter()
            .find(|op| op.kind == GitOperationKind::Merge)
            .unwrap_or_else(|| self.prepare(db, &head.claim));
        let intent = facts::load_merge_intent(db, &operation.id).unwrap();
        let result =
            self.git
                .cli
                .execute_merge_with_intent(&operation, intent.as_ref(), |planned| {
                    write::record_merge_intent(db, planned).unwrap();
                    if pause {
                        Err(OutcomeUnknown)
                    } else {
                        Ok(())
                    }
                });
        if pause {
            assert!(result.is_err());
            assert!(facts::load_merge_intent(db, &operation.id)
                .unwrap()
                .is_some());
        } else {
            write::record_git_operation_result(db, &operation.id, &result.unwrap()).unwrap();
        }
        let loaded = facts::load_claim_facts(db, &head.claim).unwrap();
        let merge = loaded
            .git_operations
            .iter()
            .find(|op| op.id == operation.id)
            .unwrap();
        let reconciliation = reconcile_merge(merge, &loaded.ship_candidates[0], &self.git.cli);
        let event = queue_event_after_merge(
            &loaded.merge_queue,
            &head.claim,
            head.ready_seq,
            &reconciliation,
        );
        if pause {
            assert_eq!(reconciliation, MergeReconciliation::Pending);
            assert!(event.is_none());
            return None;
        }
        let MergeReconciliation::Done { merge_commit } = reconciliation else {
            panic!("無法由 main 的歷史確認合併 {reconciliation:?}");
        };
        assert_eq!(self.tip().commit, merge_commit);
        assert_eq!(
            self.git.cli.parents(&merge_commit).unwrap()[0],
            loaded.merge_queue.current_tip
        );
        assert!(
            merge_queue::apply_event(db, &self.key, &event.unwrap())
                .unwrap()
                .1
        );
        self.observe_tip(db);
        Some(merge_commit)
    }
}

#[test]
fn interleaved_queues_on_main_advance_independently_while_one_merge_is_pending() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("queues.sqlite");
    let db = open_path(&path).unwrap();
    let mut alpha = Repo::new(&db, "org/alpha");
    let mut beta = Repo::new(&db, "org/beta");
    let original = alpha.tip();
    // 名稱刻意與 ready_seq 反向排列。
    let a1 = alpha.ready(&db, "alpha-z");
    let b1 = beta.ready(&db, "beta-z");
    let a2 = alpha.ready(&db, "alpha-a");
    let b2 = beta.ready(&db, "beta-a");
    assert!(
        a1.ready_seq < b1.ready_seq && b1.ready_seq < a2.ready_seq && a2.ready_seq < b2.ready_seq
    );
    alpha.check_pair(&db, &a1, &a2);
    beta.check_pair(&db, &b1, &b2);
    assert!(alpha.merge(&db, &a1, true).is_none());
    assert_eq!(alpha.tip(), original);
    drop(db);

    let db = open_path(&path).unwrap();
    beta.merge(&db, &b1, false).unwrap();
    beta.merge(&db, &b2, false).unwrap();
    let beta_done = beta.tip();
    assert_eq!(alpha.tip(), original);
    alpha.check_pair(&db, &a1, &a2);
    alpha.merge(&db, &a1, false).unwrap();
    alpha.merge(&db, &a2, false).unwrap();
    assert_eq!(beta.tip(), beta_done);
    let tx = db.unchecked_transaction().unwrap();
    for repo in [alpha, beta] {
        assert!(merge_queue::load(&tx, &repo.key)
            .unwrap()
            .entries
            .is_empty());
    }
}
