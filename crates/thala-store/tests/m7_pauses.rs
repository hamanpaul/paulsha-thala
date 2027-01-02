//! 暫停的交易邊界與升級。每個案例僅使用隔離的 SQLite。
mod common;

use thala_store::{facts, migrate};

#[test]
fn upgrade_keeps_closed_claims_and_rejects_older_readers_and_writers() {
    use rusqlite::Connection;
    use thala_domain::release::SchemaRangeRecord;
    use thala_store::connection::{open_checked, StoreError};

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("state.sqlite");
    let mut db = Connection::open(&path).unwrap();
    migrate::migrate_with(&mut db, &migrate::MIGRATIONS[..7], Some(&|tx| {
        tx.execute_batch(common::BASE_SEED)?;
        tx.execute("UPDATE claims SET closure_kind='reject', closure_json='{\"reason\":\"test\"}', closure_seq=6 WHERE claim_id='claim-2'", [])?;
        Ok(())
    })).unwrap();
    let old = SchemaRangeRecord {
        readable_min: 5,
        readable_max: 7,
        writable_min: 5,
        writable_max: 7,
        migrates_to: None,
    };
    drop(open_checked(&path, &old, true).unwrap());
    migrate::migrate(&mut db).unwrap();
    let latest = migrate::MIGRATIONS.last().unwrap().0;
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0))
            .unwrap(),
        latest
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM pauses", [], |r| r.get::<_, u64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        db.query_row(
            "SELECT closure_seq FROM claims WHERE claim_id='claim-2'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        6
    );
    assert!(facts::witness_check(&db).unwrap().is_empty());
    assert!(facts::mutation_audit_findings(&db).unwrap().is_empty());
    for write in [false, true] {
        assert!(matches!(
            open_checked(&path, &old, write),
            Err(StoreError::SchemaNewerThanBinary { db, max_known: 7 }) if db == latest
        ));
    }
}

use common::m3::{dispatch_record, seeded_m3};
use thala_domain::ids::{ClaimId, Seq};
use thala_domain::job::JobIsolation;
use thala_domain::merge_queue::MergeQueueEvent;
use thala_domain::projection::{PauseKey, PauseRequestKind, PauseStateKind};
use thala_store::merge_queue;
use thala_store::write::{self, pauses::*, DispatchOutcome};

#[test]
fn overlapping_pauses_are_idempotent_and_cannot_resume_a_newer_pause() {
    let (db, f, _) = seeded_m3(2);
    let claim = PauseKey::Claim(f.claim.id.clone());
    let repo = PauseKey::Repo(f.claim.repo.clone());
    for reason in [" ", "換\n行", &"字".repeat(257)] {
        assert!(pause(&db, &claim, "cli", reason).is_err());
    }
    assert!(pause(
        &db,
        &PauseKey::Claim(ClaimId::from("missing")),
        "cli",
        "檢查"
    )
    .is_err());
    let first = pause(&db, &claim, "cli", "最初原因").unwrap();
    assert!(first.changed);
    assert_eq!(first.active[0].state, PauseStateKind::Queued);
    assert!(!is_paused(&db, &f.claim.id).unwrap());
    let seq = first.active[0].opened_seq;
    let changes = || {
        db.query_row("SELECT total_changes()", [], |r| r.get::<_, u64>(0))
            .unwrap()
    };
    let writes = changes();
    let again = pause(&db, &claim, "other", "不同原因").unwrap();
    assert!(!again.changed);
    assert_eq!(again.active, first.active);
    assert_eq!(writes, changes());
    assert_eq!(pause(&db, &repo, "cli", "維護").unwrap().active.len(), 2);
    apply_queued(&db).unwrap();
    assert!(active(&db, None)
        .unwrap()
        .iter()
        .all(|p| p.state == PauseStateKind::Paused));
    let still = resume(&db, &claim, "cli", None).unwrap();
    assert!(still.changed);
    assert_eq!(still.active.len(), 3);
    assert_eq!(still.active[2].action, PauseRequestKind::Resume);
    assert_eq!(still.active[2].state, PauseStateKind::Queued);
    let writes = changes();
    assert!(!resume(&db, &claim, "cli", Some(seq)).unwrap().changed);
    assert_eq!(writes, changes());
    pause(&db, &claim, "cli", "第二次").unwrap();
    assert!(resume(&db, &claim, "cli", Some(seq)).is_err());
    resume(&db, &repo, "cli", None).unwrap();
    apply_queued(&db).unwrap();
    let remaining = active(&db, None).unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].scope, claim);
    assert_eq!(remaining[0].reason.as_deref(), Some("第二次"));
    let applied: Vec<i64> = db
        .prepare("SELECT applied_seq FROM pauses ORDER BY opened_seq")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(applied.len(), 5);
    assert!(applied.windows(2).all(|pair| pair[0] < pair[1]));
    assert!(is_paused(&db, &f.claim.id).unwrap());
    write::cancel_claim(&db, &f.claim.id, "撤回", 42, 0).unwrap();
    assert!(active(&db, None).unwrap().is_empty());
    assert!(pause(&db, &claim, "cli", "已撤回").is_err());
    assert!(facts::witness_check(&db).unwrap().is_empty());
    assert!(facts::mutation_audit_findings(&db).unwrap().is_empty());
    assert!(db.execute("DELETE FROM pauses", []).is_err());
    assert!(db
        .execute("UPDATE pauses SET applied_seq=9999", [])
        .is_err());
}

#[test]
fn pause_releases_ready_and_queue_position_without_spending_a_retry() {
    let (db, f, budget) = seeded_m3(2);
    let id = &f.claim.id;
    let repo = PauseKey::Repo(f.claim.repo.clone());
    let key = merge_queue::key_for(f.claim.repo.clone(), f.claim.target_branch.clone());
    let queue = || {
        let (q, _) = merge_queue::apply_event(
            &db,
            &key,
            &MergeQueueEvent::ClaimReady {
                claim: id.clone(),
                seq: Seq(0),
            },
        )
        .unwrap();
        q.entries
    };
    let first = queue()[0].ready_seq;
    let job = dispatch_record(&f, &budget, "paused", 1);
    write::dispatch_job(&db, &job, 8, 10).unwrap();
    pause(&db, &repo, "cli", "先確認").unwrap();
    resume(&db, &repo, "cli", None).unwrap();
    apply_queued(&db).unwrap();
    assert!(active(&db, None).unwrap().is_empty());
    assert_eq!(queue()[0].ready_seq, first);
    assert!(facts::load_claim_facts(&db, id).unwrap().jobs[0].current);
    pause(&db, &repo, "cli", "確認").unwrap();
    assert!(facts::load_claim_facts(&db, id).unwrap().jobs[0].current);
    apply_queued(&db).unwrap();
    assert!(!write::begin_launch(&db, &job.job.r#ref, JobIsolation::UidSeparated).unwrap());
    let after = facts::load_claim_facts(&db, id).unwrap();
    assert!(!after.jobs[0].current);
    assert_eq!(after.jobs[0].state, thala_domain::job::JobState::Ready);
    assert_eq!(after.resources.subscription_reservations.len(), 1);
    assert!(after.resources.subscription_reservations[0]
        .released_seq
        .is_some());
    assert_eq!(
        facts::load_ledger(&db, id).unwrap().last().unwrap().kind,
        thala_domain::budget::LedgerKind::Release
    );
    let next = dispatch_record(&f, &budget, "resumed", 2);
    assert!(after.merge_queue.position.is_none());
    resume(&db, &repo, "cli", None).unwrap();
    assert!(is_paused(&db, id).unwrap());
    apply_queued(&db).unwrap();
    assert!(!is_paused(&db, id).unwrap());
    assert!(queue()[0].ready_seq > first);
    assert_eq!(
        write::dispatch_job(&db, &next, 8, 12).unwrap(),
        DispatchOutcome::Dispatched
    );
}

#[test]
fn launch_committed_first_remains_reserved_until_confirmed_not_started() {
    let (db, f, budget) = seeded_m3(2);
    let job = dispatch_record(&f, &budget, "starting", 1);
    let reference = &job.job.r#ref;
    write::dispatch_job(&db, &job, 8, 10).unwrap();
    assert!(write::begin_launch(&db, reference, JobIsolation::UidSeparated).unwrap());
    let scope = PauseKey::Claim(f.claim.id.clone());
    let receipt = pause(&db, &scope, "cli", "等待").unwrap();
    assert_eq!(
        receipt.active[0].pending.jobs,
        std::slice::from_ref(reference)
    );
    apply_queued(&db).unwrap();
    assert_eq!(active(&db, None).unwrap()[0].state, PauseStateKind::Waiting);
    let running = facts::load_claim_facts(&db, &f.claim.id).unwrap();
    assert_eq!(running.resources.subscription_reservations.len(), 1);
    assert!(running.resources.subscription_reservations[0]
        .released_seq
        .is_none());
    write::clear_launch_pending(&db, reference).unwrap();
    assert!(
        !write::begin_launch(&db, reference, JobIsolation::UidSeparated).unwrap(),
        "確認程序未啟動後，不得重啟暫停範圍的 job"
    );
    assert!(pending(&db, &scope).unwrap().jobs.is_empty());
    let current = facts::load_claim_facts(&db, &f.claim.id).unwrap();
    assert!(!current.jobs[0].current);
    assert!(current.resources.subscription_reservations[0]
        .released_seq
        .is_some());
}

#[test]
fn resume_leaves_drain_intact_and_release_switch_refuses_both_mutations() {
    use thala_domain::release::DispatchGateReason::{Drain, ReleaseSwitch};
    let (db, f, budget) = seeded_m3(2);
    let repo = PauseKey::Repo(f.claim.repo.clone());
    let gate = |kind, open| write::set_dispatch_gate(&db, kind, "operator", "維護", open).unwrap();
    gate(Drain, true);
    pause(&db, &repo, "cli", "檢查").unwrap();
    gate(ReleaseSwitch, true);
    apply_queued(&db).unwrap();
    assert!(!is_paused(&db, &f.claim.id).unwrap());
    assert!(matches!(
        resume(&db, &repo, "cli", None),
        Err(thala_store::connection::StoreError::ReleaseSwitchInProgress)
    ));
    assert!(matches!(
        pause(&db, &PauseKey::Claim(f.claim.id.clone()), "cli", "檢查"),
        Err(thala_store::connection::StoreError::ReleaseSwitchInProgress)
    ));
    gate(ReleaseSwitch, false);
    apply_queued(&db).unwrap();
    assert!(is_paused(&db, &f.claim.id).unwrap());
    resume(&db, &repo, "cli", None).unwrap();
    apply_queued(&db).unwrap();
    let job = dispatch_record(&f, &budget, "after-resume", 1);
    assert_eq!(
        write::dispatch_job(&db, &job, 8, 20).unwrap(),
        DispatchOutcome::CapacityFull
    );
    gate(Drain, false);
    assert_eq!(
        write::dispatch_job(&db, &job, 8, 21).unwrap(),
        DispatchOutcome::Dispatched
    );
}
