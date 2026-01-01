//! M6 b0freeze：以實際派工寫入的 ledger 驗證 Ready 預留後策略切換判定。
mod common;

use common::m3::{dispatch_record, seeded_m3};
use rusqlite::Connection;
use thala_domain::ids::{NonEmptyString, Seq};
use thala_domain::job::{ready_reselect_reason, Job, ReadyReselectReason};
use thala_domain::scheduling::{
    ProfileNameKind, SchedulingEventOutcome, SchedulingPolicyRecord, SchedulingSelectionFacts,
};
use thala_store::facts::{load_active_scheduling_policy, load_claim_facts};
use thala_store::write::{self, DispatchOutcome};

fn activate(conn: &Connection, revision: &str, expected: Option<Seq>, now: u64) -> Seq {
    let mut policy =
        SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    policy.revision = revision.into();
    write::record_scheduling_policy_version(conn, &policy, now).unwrap();
    match write::activate_scheduling_policy(
        conn,
        revision,
        ProfileNameKind::Fast,
        expected,
        &NonEmptyString::new("測試").unwrap(),
        now,
    )
    .unwrap()
    {
        SchedulingEventOutcome::Inserted(seq) => seq,
        other => panic!("預期寫入新啟用事件：{other:?}"),
    }
}

/// 與 core_loop 相同：載入 facts 後以最近啟用的策略填入 scheduling。
fn reason(
    conn: &Connection,
    claim: &thala_domain::ids::ClaimId,
    job: &Job,
) -> Option<ReadyReselectReason> {
    let mut facts = load_claim_facts(conn, claim).unwrap();
    facts.scheduling = load_active_scheduling_policy(conn)
        .unwrap()
        .map(|activation| SchedulingSelectionFacts::new(activation, vec![], vec![]));
    ready_reselect_reason(&facts, job)
}

#[test]
fn policy_activated_before_dispatch_is_none() {
    let (conn, facts, budget) = seeded_m3(2);
    activate(&conn, "before", None, 1);
    let record = dispatch_record(&facts, &budget, "freeze-before", 1);
    assert_eq!(
        write::dispatch_job(&conn, &record, 8, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
    assert_eq!(reason(&conn, &facts.claim.id, &record.job), None);
}

#[test]
fn policy_activated_after_dispatch_is_reported() {
    let (conn, facts, budget) = seeded_m3(2);
    let first = activate(&conn, "before", None, 1);
    let record = dispatch_record(&facts, &budget, "freeze-after", 1);
    assert_eq!(
        write::dispatch_job(&conn, &record, 8, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
    assert_eq!(reason(&conn, &facts.claim.id, &record.job), None);
    let second = activate(&conn, "after", Some(first), 20);
    assert_eq!(
        reason(&conn, &facts.claim.id, &record.job),
        Some(ReadyReselectReason::PolicyActivated {
            activated_seq: second
        })
    );
}
