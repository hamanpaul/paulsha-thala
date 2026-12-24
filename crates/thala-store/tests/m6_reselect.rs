//! M6 b0resel：Ready 預留後策略切換，同一交易釋放舊預留並派出後繼（或只釋放並等待）。
mod common;

use common::m3::{dispatch_record, seeded_m3};
use rusqlite::Connection;
use std::sync::{Arc, Barrier};
use thala_domain::budget::{Budget, Units};
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{NonEmptyString, Seq};
use thala_domain::job::{JobIsolation, JobRef};
use thala_domain::persona::Persona;
use thala_domain::resource::{ConcurrencyLimitRecord, SubscriptionAvailability};
use thala_domain::scheduling::{
    ProfileNameKind, SchedulingEventKind, SchedulingEventOutcome, SchedulingPolicyRecord,
};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_store::connection::open_path;
use thala_store::write::{
    self, DispatchOutcome, DispatchPreparationRecord, DispatchRecord, DispatchRefusalKind,
    ReselectOutcome,
};
use thala_testkit::builders::{builder_model, write_claim_facts_fixture};

const NOW: u64 = 1_700_000_000;
const NONE: DispatchPreparationRecord = DispatchPreparationRecord {
    policy_activated_seq: None,
    authorization_latest_seq: None,
};

fn policy(revision: &str) -> SchedulingPolicyRecord {
    let mut policy =
        SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    policy.revision = revision.into();
    policy.subscriptions.get_mut("codex").unwrap().max_used_pct = Some(90);
    policy
}

fn activate(conn: &Connection, revision: &str, previous: Option<Seq>, at: u64) -> Seq {
    let policy = policy(revision);
    write::record_scheduling_policy_version(conn, &policy, at).unwrap();
    match write::activate_scheduling_policy(
        conn,
        revision,
        ProfileNameKind::Fast,
        previous,
        &NonEmptyString::new("測試").unwrap(),
        at + 1,
    )
    .unwrap()
    {
        SchedulingEventOutcome::Inserted(seq) => seq,
        other => panic!("未寫入啟用事件：{other:?}"),
    }
}

fn observe(conn: &Connection, remaining: u8) {
    observe_at(conn, remaining, NOW);
}

fn observe_at(conn: &Connection, remaining: u8, at: u64) {
    let quota = SubscriptionAvailability {
        subscription: "codex".into(),
        agent_model: builder_model(),
        weekly_remaining_pct: Some(remaining),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: Some(NOW + 1_000_000),
        five_hour_reset_unix: None,
        observed_unix: Some(at),
        valid_until_unix: None,
        weekly_observed_unix: Some(at),
        five_hour_observed_unix: None,
    };
    write::insert_snapshot(
        conn,
        &Snapshot::new(SnapshotKind::Quota, Seq(at), SnapshotBody::Quota(quota)).unwrap(),
    )
    .unwrap();
}

fn pct() -> std::collections::BTreeMap<Persona, u8> {
    [(Persona::Builder, 5)].into_iter().collect()
}

fn trace() -> thala_domain::resource::FallbackTrace {
    thala_domain::resource::FallbackTrace {
        candidates: vec![],
        excluded: vec![],
        reason: None,
        skipped: vec![],
        selected: Some(builder_model()),
        entered_api: false,
        api_budget_remaining: None,
        api_estimate: None,
        refusal: None,
        tier: None,
        quota_gate_notes: vec![],
        scheduling: None,
    }
}

fn dispatch(
    conn: &Connection,
    record: &DispatchRecord,
    configured: Option<&ConcurrencyLimitRecord>,
    preparation: &DispatchPreparationRecord,
) -> write::DispatchReportRecord {
    write::dispatch_job_prepared(
        conn,
        record,
        8,
        NOW,
        None,
        None,
        Some(&trace()),
        &pct(),
        None,
        21_600,
        configured,
        &Default::default(),
        preparation,
    )
    .unwrap()
}

fn reselect_result(
    conn: &Connection,
    old: &JobRef,
    successor: Option<&DispatchRecord>,
    configured: Option<&ConcurrencyLimitRecord>,
    preparation: &DispatchPreparationRecord,
) -> Result<ReselectOutcome, thala_store::connection::StoreError> {
    write::reselect_ready_job(
        conn,
        old,
        successor,
        8,
        NOW + 10,
        None,
        None,
        Some(&trace()),
        &pct(),
        None,
        21_600,
        configured,
        &Default::default(),
        preparation,
    )
}

fn reselect(
    conn: &Connection,
    old: &JobRef,
    successor: Option<&DispatchRecord>,
    configured: Option<&ConcurrencyLimitRecord>,
    preparation: &DispatchPreparationRecord,
) -> ReselectOutcome {
    reselect_result(conn, old, successor, configured, preparation).unwrap()
}

fn prep(active: Seq) -> DispatchPreparationRecord {
    DispatchPreparationRecord {
        policy_activated_seq: Some(active),
        authorization_latest_seq: None,
    }
}

/// jobs、帳本、預留、事件、launch pending 的完整內容，用來證明「不變」。
fn dump(conn: &Connection) -> Vec<String> {
    [
        "SELECT group_concat(job_id||'/'||attempt||'/'||is_current||'/'||ifnull(launch_pending_seq,'-'), ';') FROM (SELECT * FROM jobs ORDER BY job_id, attempt)",
        "SELECT group_concat(entry_id||'/'||kind||'/'||amount, ';') FROM (SELECT * FROM budget_ledger ORDER BY seq)",
        "SELECT group_concat(job_id||'/'||attempt||'/'||quota_pct||'/'||ifnull(released_seq,'-'), ';') FROM (SELECT * FROM subscription_reservations ORDER BY reserved_seq)",
        "SELECT group_concat(kind||'/'||ifnull(job_id,'-')||'/'||ifnull(successor_job_id,'-'), ';') FROM (SELECT * FROM scheduling_events ORDER BY recorded_seq)",
    ]
    .map(|sql| {
        conn.query_row(sql, [], |row| row.get::<_, Option<String>>(0))
            .unwrap()
            .unwrap_or_default()
    })
    .to_vec()
}

fn count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

fn open_reservations(conn: &Connection, job: &str) -> i64 {
    count(
        conn,
        &format!(
            "SELECT count(*) FROM subscription_reservations WHERE job_id = '{job}' AND released_seq IS NULL"
        ),
    )
}

fn is_current(conn: &Connection, job: &str) -> i64 {
    count(
        conn,
        &format!("SELECT is_current FROM jobs WHERE job_id = '{job}'"),
    )
}

fn events(conn: &Connection, kind: &str) -> i64 {
    count(
        conn,
        &format!("SELECT count(*) FROM scheduling_events WHERE kind = '{kind}'"),
    )
}

/// 舊 job 在沒有啟用策略時派工，其後啟用策略；回傳（連線、facts、budget、舊紀錄、啟用序號）。
fn reserved_then_policy_switched(
    max_jobs: u32,
    remaining: u8,
) -> (Connection, ClaimFacts, Budget, DispatchRecord, Seq) {
    let (conn, facts, budget) = seeded_m3(max_jobs);
    observe(&conn, remaining);
    let old = dispatch_record(&facts, &budget, "old", 1);
    assert_eq!(
        dispatch(&conn, &old, None, &NONE).outcome,
        DispatchOutcome::Dispatched
    );
    let active = activate(&conn, "switched", None, 100);
    (conn, facts, budget, old, active)
}

#[test]
fn weekly_16_old_and_new_5_reselects_without_double_deduction() {
    let (conn, facts, budget, old, active) = reserved_then_policy_switched(5, 16);
    let new = dispatch_record(&facts, &budget, "new", 2);
    let outcome = reselect(&conn, &old.job.r#ref, Some(&new), None, &prep(active));
    assert_eq!(outcome, ReselectOutcome::Reselected(new.job.r#ref.clone()));
    assert_eq!(is_current(&conn, "old"), 0);
    assert_eq!(is_current(&conn, "new"), 1);
    assert_eq!(open_reservations(&conn, "old"), 0);
    assert_eq!(open_reservations(&conn, "new"), 1);
    assert!(
        thala_store::facts::load_job_selection_trace(&conn, &new.job.r#ref)
            .unwrap()
            .is_some()
    );
    let recorded = thala_store::facts::load_scheduling_events(&conn, None, Some(&facts.claim.id))
        .unwrap()
        .into_iter()
        .filter(|event| event.intent.kind == SchedulingEventKind::Reselected)
        .collect::<Vec<_>>();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].intent.job.as_ref(), Some(&old.job.r#ref));
    assert_eq!(recorded[0].intent.successor.as_ref(), Some(&new.job.r#ref));
    assert!(recorded[0].intent.policy_digest.is_some());
    assert!(recorded[0].intent.authorization_version.is_some());
    assert!(recorded[0]
        .intent
        .reason
        .as_str()
        .contains("policy_activated"));
}

#[test]
fn one_subscription_slot_released_by_old_job_is_usable_by_successor() {
    let (conn, facts, budget) = seeded_m3(5);
    let one = ConcurrencyLimitRecord {
        global: 5,
        default_per_subscription: 1,
        per_subscription: Default::default(),
        per_provider: Default::default(),
    };
    observe(&conn, 90);
    let old = dispatch_record(&facts, &budget, "old", 1);
    assert_eq!(
        dispatch(&conn, &old, Some(&one), &NONE).outcome,
        DispatchOutcome::Dispatched
    );
    let active = activate(&conn, "switched", None, 100);
    let new = dispatch_record(&facts, &budget, "new", 2);
    // 沒有釋放時，第二個預留會被格數拒絕。
    assert_eq!(
        dispatch(&conn, &new, Some(&one), &prep(active)).refusal,
        Some(DispatchRefusalKind::SubscriptionSlotsFull)
    );
    assert_eq!(
        reselect(&conn, &old.job.r#ref, Some(&new), Some(&one), &prep(active)),
        ReselectOutcome::Reselected(new.job.r#ref.clone())
    );
    assert_eq!(open_reservations(&conn, "new"), 1);
}

#[test]
fn without_successor_only_releases_and_records_waiting() {
    let (conn, _facts, _budget, old, active) = reserved_then_policy_switched(5, 90);
    let jobs_before = count(&conn, "SELECT count(*) FROM jobs");
    let outcome = reselect(&conn, &old.job.r#ref, None, None, &prep(active));
    assert_eq!(outcome, ReselectOutcome::Waiting(None));
    assert_eq!(is_current(&conn, "old"), 0);
    assert_eq!(open_reservations(&conn, "old"), 0);
    assert_eq!(count(&conn, "SELECT count(*) FROM jobs"), jobs_before);
    assert_eq!(events(&conn, "selection_waiting"), 1);
    assert_eq!(events(&conn, "reselected"), 0);
}

#[test]
fn successor_refused_by_quota_releases_and_records_reason() {
    // 剩餘 12%、保留線 10%：釋放舊預留後新預留 5% 仍超過門檻。
    let (conn, facts, budget, old, active) = reserved_then_policy_switched(5, 90);
    observe_at(&conn, 12, NOW + 5);
    let new = dispatch_record(&facts, &budget, "new", 2);
    let outcome = reselect(&conn, &old.job.r#ref, Some(&new), None, &prep(active));
    assert_eq!(
        outcome,
        ReselectOutcome::Waiting(Some(DispatchRefusalKind::QuotaRefused))
    );
    assert_eq!(is_current(&conn, "old"), 0);
    assert_eq!(open_reservations(&conn, "old"), 0);
    assert_eq!(
        count(&conn, "SELECT count(*) FROM jobs WHERE job_id = 'new'"),
        0
    );
    assert_eq!(events(&conn, "selection_waiting"), 1);
    let detail: String = conn
        .query_row(
            "SELECT detail_json FROM scheduling_events WHERE kind = 'selection_waiting'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(detail.contains("quota_refused"), "{detail}");
}

#[test]
fn successor_refused_by_global_capacity_releases_and_records_reason() {
    let (conn, facts, budget) = seeded_m3(5);
    let limit = |global| ConcurrencyLimitRecord {
        global,
        default_per_subscription: 5,
        per_subscription: Default::default(),
        per_provider: Default::default(),
    };
    observe(&conn, 90);
    let old = dispatch_record(&facts, &budget, "old", 1);
    assert_eq!(
        dispatch(&conn, &old, Some(&limit(2)), &NONE).outcome,
        DispatchOutcome::Dispatched
    );
    // 另一個 stage 的 job 佔住全域容量。
    let mut other = dispatch_record(&facts, &budget, "other", 1);
    other.job.stage = thala_domain::ids::StageId::from("planner");
    assert_eq!(
        dispatch(&conn, &other, Some(&limit(2)), &NONE).outcome,
        DispatchOutcome::Dispatched
    );
    let active = activate(&conn, "switched", None, 100);
    let new = dispatch_record(&facts, &budget, "new", 2);
    let outcome = reselect(
        &conn,
        &old.job.r#ref,
        Some(&new),
        Some(&limit(1)),
        &prep(active),
    );
    assert_eq!(
        outcome,
        ReselectOutcome::Waiting(Some(DispatchRefusalKind::GlobalFull))
    );
    assert_eq!(is_current(&conn, "old"), 0);
    assert_eq!(open_reservations(&conn, "old"), 0);
    assert_eq!(
        count(&conn, "SELECT count(*) FROM jobs WHERE job_id = 'new'"),
        0
    );
    assert_eq!(events(&conn, "selection_waiting"), 1);
    let detail: String = conn
        .query_row(
            "SELECT detail_json FROM scheduling_events WHERE kind = 'selection_waiting'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(detail.contains("global_full"), "{detail}");
    // 重送：同一等待結果，不重複記事件。
    let before = dump(&conn);
    assert_eq!(
        reselect(
            &conn,
            &old.job.r#ref,
            Some(&new),
            Some(&limit(1)),
            &prep(active)
        ),
        outcome
    );
    assert_eq!(dump(&conn), before);
    assert_eq!(events(&conn, "selection_waiting"), 1);
}

#[test]
fn successor_refused_by_budget_releases_without_job() {
    let (conn, facts, budget, old, active) = reserved_then_policy_switched(5, 90);
    let mut new = dispatch_record(&facts, &budget, "new", 2);
    new.estimate.amount = Units(1_000);
    new.reserve.amount = Units(1_000);
    let outcome = reselect(&conn, &old.job.r#ref, Some(&new), None, &prep(active));
    assert_eq!(outcome, ReselectOutcome::Waiting(None));
    assert_eq!(open_reservations(&conn, "old"), 0);
    assert_eq!(
        count(&conn, "SELECT count(*) FROM jobs WHERE job_id = 'new'"),
        0
    );
    let detail: String = conn
        .query_row(
            "SELECT detail_json FROM scheduling_events WHERE kind = 'selection_waiting'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(detail.contains("budget_exhausted"), "{detail}");
}

#[test]
fn stale_requests_write_nothing() {
    // launch pending
    let (conn, facts, budget, old, active) = reserved_then_policy_switched(5, 90);
    let new = dispatch_record(&facts, &budget, "new", 2);
    // 策略切換後無法取得啟動資格；改以舊啟動序號直接標記，模擬預留後已進入 launch pending。
    conn.execute(
        "UPDATE jobs SET launch_pending_seq = 1 WHERE job_id = 'old'",
        [],
    )
    .unwrap();
    let before = dump(&conn);
    assert_eq!(
        reselect(&conn, &old.job.r#ref, Some(&new), None, &prep(active)),
        ReselectOutcome::Stale
    );
    assert_eq!(dump(&conn), before);

    // 已不是 current Ready
    let (conn, facts, budget, old, active) = reserved_then_policy_switched(5, 90);
    let new = dispatch_record(&facts, &budget, "new", 2);
    write::supersede_ready_job(&conn, &old.job.r#ref, NOW).unwrap();
    let before = dump(&conn);
    assert_eq!(
        reselect(&conn, &old.job.r#ref, Some(&new), None, &prep(active)),
        ReselectOutcome::Stale
    );
    assert_eq!(dump(&conn), before);

    // 沒有重選原因：策略在派工之前已啟用
    let (conn, facts, budget) = seeded_m3(5);
    observe(&conn, 90);
    let active = activate(&conn, "early", None, 100);
    let old = dispatch_record(&facts, &budget, "old", 1);
    assert_eq!(
        dispatch(&conn, &old, None, &prep(active)).outcome,
        DispatchOutcome::Dispatched
    );
    let new = dispatch_record(&facts, &budget, "new", 2);
    let before = dump(&conn);
    assert_eq!(
        reselect(&conn, &old.job.r#ref, Some(&new), None, &prep(active)),
        ReselectOutcome::Stale
    );
    assert_eq!(dump(&conn), before);

    // 沒有啟用策略
    let (conn, facts, budget) = seeded_m3(5);
    let old = dispatch_record(&facts, &budget, "old", 1);
    assert_eq!(
        dispatch(&conn, &old, None, &NONE).outcome,
        DispatchOutcome::Dispatched
    );
    let before = dump(&conn);
    assert_eq!(
        reselect(&conn, &old.job.r#ref, None, None, &NONE),
        ReselectOutcome::Stale
    );
    assert_eq!(dump(&conn), before);

    // 準備序號過期
    let (conn, facts, budget, old, active) = reserved_then_policy_switched(5, 90);
    let new = dispatch_record(&facts, &budget, "new", 2);
    let second = activate(&conn, "second", Some(active), 200);
    assert!(second > active);
    let before = dump(&conn);
    assert_eq!(
        reselect(&conn, &old.job.r#ref, Some(&new), None, &prep(active)),
        ReselectOutcome::Stale
    );
    assert_eq!(dump(&conn), before);
}

#[test]
fn write_failure_while_dispatching_rolls_everything_back() {
    let (conn, facts, budget, old, active) = reserved_then_policy_switched(5, 90);
    let mut new = dispatch_record(&facts, &budget, "new", 2);
    // 後繼帳本不合法：Reserve 金額與 Estimate 不同，寫入 job 之後才失敗。
    new.reserve.amount = Units(11);
    let before = dump(&conn);
    assert!(reselect_result(&conn, &old.job.r#ref, Some(&new), None, &prep(active)).is_err());
    assert_eq!(dump(&conn), before);
    assert_eq!(is_current(&conn, "old"), 1);
    assert_eq!(open_reservations(&conn, "old"), 1);
}

#[test]
fn resend_returns_same_successor_without_new_rows() {
    let (conn, facts, budget, old, active) = reserved_then_policy_switched(5, 16);
    let new = dispatch_record(&facts, &budget, "new", 2);
    let first = reselect(&conn, &old.job.r#ref, Some(&new), None, &prep(active));
    let after_first = dump(&conn);
    let again = reselect(&conn, &old.job.r#ref, Some(&new), None, &prep(active));
    assert_eq!(first, again);
    // 重送時即使帶不同的後繼，也只回已記錄的結果。
    let other = dispatch_record(&facts, &budget, "other", 3);
    assert_eq!(
        reselect(&conn, &old.job.r#ref, Some(&other), None, &prep(active)),
        first
    );
    assert_eq!(dump(&conn), after_first);
}

#[test]
fn resend_of_waiting_returns_same_waiting() {
    let (conn, facts, budget, old, active) = reserved_then_policy_switched(5, 90);
    observe_at(&conn, 12, NOW + 5);
    let new = dispatch_record(&facts, &budget, "new", 2);
    let first = reselect(&conn, &old.job.r#ref, Some(&new), None, &prep(active));
    assert_eq!(
        first,
        ReselectOutcome::Waiting(Some(DispatchRefusalKind::QuotaRefused))
    );
    let after_first = dump(&conn);
    assert_eq!(
        reselect(&conn, &old.job.r#ref, Some(&new), None, &prep(active)),
        first
    );
    assert_eq!(
        reselect(&conn, &old.job.r#ref, None, None, &prep(active)),
        first
    );
    assert_eq!(dump(&conn), after_first);
}

#[test]
fn begin_launch_is_refused_after_policy_activated_and_writes_nothing() {
    let (conn, _facts, _budget, old, _active) = reserved_then_policy_switched(5, 90);
    let before = dump(&conn);
    assert!(!write::begin_launch(&conn, &old.job.r#ref, JobIsolation::UidSeparated).unwrap());
    assert!(!write::begin_launch_with_uid_pool(
        &conn,
        &old.job.r#ref,
        JobIsolation::UidSeparated,
        &[(20_001, 20_001)]
    )
    .unwrap());
    assert_eq!(dump(&conn), before);
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM jobs WHERE launch_pending_seq IS NOT NULL"
        ),
        0
    );
}

#[test]
fn without_active_policy_authorization_revision_does_not_block_launch() {
    let (conn, facts, budget) = seeded_m3(5);
    let old = dispatch_record(&facts, &budget, "old", 1);
    assert_eq!(
        dispatch(&conn, &old, None, &NONE).outcome,
        DispatchOutcome::Dispatched
    );
    let mut next = facts.authorization.clone();
    next.version += 1;
    write::insert_authorization_version(&conn, &facts.claim.id, next.version, &next).unwrap();
    assert!(write::begin_launch(&conn, &old.job.r#ref, JobIsolation::UidSeparated).unwrap());
}

#[test]
fn launch_and_reselect_race_has_exactly_one_winner() {
    for round in 0..4 {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let conn = open_path(&path).unwrap();
        let mut facts = thala_testkit::builders::ClaimFactsBuilder::development_m3().build();
        facts.authorization.max_concurrent_jobs_global = 5;
        facts.authorization.max_concurrent_jobs_per_subscription = 5;
        write_claim_facts_fixture(&conn, &facts).unwrap();
        let budget = Budget::new(
            thala_domain::ids::BudgetId::from("wp4-budget"),
            thala_domain::budget::BudgetScope::Claim,
            thala_domain::budget::BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .unwrap();
        write::insert_budget(&conn, &budget).unwrap();
        observe(&conn, 90);
        let old = dispatch_record(&facts, &budget, "old", 1);
        assert_eq!(
            dispatch(&conn, &old, None, &NONE).outcome,
            DispatchOutcome::Dispatched
        );
        // 策略切換後兩個連線同時出發；啟動先取得資格的情形由 reselect_before_launch_pending 覆蓋。
        let active = activate(&conn, "switched", None, 100);
        let new = dispatch_record(&facts, &budget, "new", 2);
        let barrier = Arc::new(Barrier::new(2));
        let launch = {
            let (path, barrier, job) = (path.clone(), barrier.clone(), old.job.r#ref.clone());
            std::thread::spawn(move || {
                let conn = open_path(&path).unwrap();
                barrier.wait();
                write::begin_launch(&conn, &job, JobIsolation::UidSeparated).unwrap()
            })
        };
        let reselected = {
            let (path, barrier, job, new) = (
                path.clone(),
                barrier.clone(),
                old.job.r#ref.clone(),
                new.clone(),
            );
            std::thread::spawn(move || {
                let conn = open_path(&path).unwrap();
                barrier.wait();
                reselect(&conn, &job, Some(&new), None, &prep(active))
            })
        };
        let launched = launch.join().unwrap();
        let outcome = reselected.join().unwrap();
        // 策略已切換，啟動交易的重查一律拒絕；重選必須成功且舊 job 不能啟動。
        assert!(!launched, "round {round}");
        assert_eq!(outcome, ReselectOutcome::Reselected(new.job.r#ref.clone()));
        assert_eq!(is_current(&conn, "old"), 0);
        assert!(!write::begin_launch(&conn, &old.job.r#ref, JobIsolation::UidSeparated).unwrap());
    }
}

#[test]
fn reselect_before_launch_pending_wins_over_late_marking() {
    // 啟動先取得資格（launch pending 已寫入）時，重選回 Stale 且預留仍在。
    let (conn, facts, budget) = seeded_m3(5);
    observe(&conn, 90);
    let old = dispatch_record(&facts, &budget, "old", 1);
    assert_eq!(
        dispatch(&conn, &old, None, &NONE).outcome,
        DispatchOutcome::Dispatched
    );
    assert!(write::begin_launch(&conn, &old.job.r#ref, JobIsolation::UidSeparated).unwrap());
    let active = activate(&conn, "switched", None, 100);
    let new = dispatch_record(&facts, &budget, "new", 2);
    assert_eq!(
        reselect(&conn, &old.job.r#ref, Some(&new), None, &prep(active)),
        ReselectOutcome::Stale
    );
    assert_eq!(is_current(&conn, "old"), 1);
    assert_eq!(open_reservations(&conn, "old"), 1);
}

// ---- 沒有後繼的重選也核對準備序號 ----

#[derive(Clone, Copy, Debug)]
enum Change {
    Policy,
    Authorization,
}

const CHANGES: [Change; 2] = [Change::Policy, Change::Authorization];

/// 變更前先保存要切換的策略版本；競爭中只啟用。
fn stage_change(conn: &Connection, change: Change) {
    if matches!(change, Change::Policy) {
        write::record_scheduling_policy_version(conn, &policy("second"), 300).unwrap();
    }
}

fn apply_change(conn: &Connection, facts: &ClaimFacts, change: Change, active: Seq) {
    match change {
        Change::Policy => {
            let outcome = write::activate_scheduling_policy(
                conn,
                "second",
                ProfileNameKind::Fast,
                Some(active),
                &NonEmptyString::new("測試").unwrap(),
                301,
            )
            .unwrap();
            assert!(matches!(outcome, SchedulingEventOutcome::Inserted(_)));
        }
        Change::Authorization => {
            let mut next = facts.authorization.clone();
            next.version += 1;
            write::insert_authorization_version(conn, &facts.claim.id, next.version, &next)
                .unwrap();
        }
    }
}

/// 變更後重新準備用的序號。
fn prep_now(conn: &Connection, facts: &ClaimFacts) -> DispatchPreparationRecord {
    DispatchPreparationRecord {
        policy_activated_seq: thala_store::facts::load_active_scheduling_policy(conn)
            .unwrap()
            .map(|active| active.activated_seq),
        authorization_latest_seq: thala_store::facts::load_claim_facts(conn, &facts.claim.id)
            .unwrap()
            .authorization_latest_seq,
    }
}

fn other_tables(conn: &Connection) -> Vec<i64> {
    [
        "SELECT count(*) FROM notifications",
        "SELECT ifnull(max(recorded_seq),0) FROM scheduling_events",
        "SELECT ifnull(max(seq),0) FROM budget_ledger",
    ]
    .map(|sql| count(conn, sql))
    .to_vec()
}

fn waiting_events(
    conn: &Connection,
    facts: &ClaimFacts,
) -> Vec<thala_domain::scheduling::SchedulingEventRecord> {
    thala_store::facts::load_scheduling_events(conn, None, Some(&facts.claim.id))
        .unwrap()
        .into_iter()
        .filter(|event| event.intent.kind == SchedulingEventKind::SelectionWaiting)
        .collect()
}

fn assert_consistent(conn: &Connection, context: &str) {
    assert!(
        thala_store::facts::witness_check(conn).unwrap().is_empty(),
        "{context}"
    );
    assert!(
        thala_store::facts::mutation_audit_findings(conn)
            .unwrap()
            .is_empty(),
        "{context}"
    );
}

#[test]
fn stale_preparation_without_successor_writes_nothing_then_reprepared_applies() {
    for change in CHANGES {
        // 沒有後繼
        let (conn, facts, budget, old, active) = reserved_then_policy_switched(5, 90);
        stage_change(&conn, change);
        let stale = prep(active);
        apply_change(&conn, &facts, change, active);
        let before = dump(&conn);
        let others = other_tables(&conn);
        let facts_seq_before = thala_store::facts::load_claim_facts(&conn, &facts.claim.id)
            .unwrap()
            .authorization_latest_seq;
        assert_eq!(
            reselect(&conn, &old.job.r#ref, None, None, &stale),
            ReselectOutcome::Stale,
            "{change:?}"
        );
        assert_eq!(dump(&conn), before, "{change:?}");
        assert_eq!(other_tables(&conn), others, "{change:?}");
        assert_eq!(
            thala_store::facts::load_claim_facts(&conn, &facts.claim.id)
                .unwrap()
                .authorization_latest_seq,
            facts_seq_before
        );
        assert_eq!(is_current(&conn, "old"), 1);
        assert_eq!(open_reservations(&conn, "old"), 1);
        assert_consistent(&conn, "stale");
        // 重新準備後沒有後繼：Waiting(None)，事件記變更後的值
        let fresh = prep_now(&conn, &facts);
        assert_eq!(
            reselect(&conn, &old.job.r#ref, None, None, &fresh),
            ReselectOutcome::Waiting(None)
        );
        let waiting = waiting_events(&conn, &facts);
        assert_eq!(waiting.len(), 1, "{change:?}");
        let latest = thala_store::facts::load_claim_facts(&conn, &facts.claim.id).unwrap();
        let digest = thala_store::facts::load_active_scheduling_policy(&conn)
            .unwrap()
            .unwrap()
            .version
            .policy_digest;
        assert_eq!(waiting[0].intent.policy_digest, Some(digest));
        assert_eq!(
            waiting[0].intent.authorization_version,
            Some(latest.authorization_latest_version)
        );
        assert_eq!(open_reservations(&conn, "old"), 0);
        let _ = budget;
    }
}

#[test]
fn stale_preparation_with_successor_is_reprepared_into_reselected() {
    for change in CHANGES {
        let (conn, facts, budget, old, active) = reserved_then_policy_switched(5, 90);
        stage_change(&conn, change);
        apply_change(&conn, &facts, change, active);
        let new = dispatch_record(&facts, &budget, "new", 2);
        let before = dump(&conn);
        assert_eq!(
            reselect(&conn, &old.job.r#ref, Some(&new), None, &prep(active)),
            ReselectOutcome::Stale
        );
        assert_eq!(dump(&conn), before, "{change:?}");
        let fresh = prep_now(&conn, &facts);
        assert_eq!(
            reselect(&conn, &old.job.r#ref, Some(&new), None, &fresh),
            ReselectOutcome::Reselected(new.job.r#ref.clone())
        );
        assert_eq!(events(&conn, "reselected"), 1, "{change:?}");
        assert_eq!(events(&conn, "selection_waiting"), 0, "{change:?}");
    }
}

#[test]
fn without_successor_after_policy_deactivated_is_stale_and_launch_still_allowed() {
    let (conn, _facts, _budget, old, active) = reserved_then_policy_switched(5, 90);
    let outcome = write::deactivate_scheduling_policy(
        &conn,
        active,
        &NonEmptyString::new("測試").unwrap(),
        400,
    )
    .unwrap();
    assert!(matches!(outcome, SchedulingEventOutcome::Inserted(_)));
    let before = dump(&conn);
    assert_eq!(
        reselect(&conn, &old.job.r#ref, None, None, &prep(active)),
        ReselectOutcome::Stale
    );
    assert_eq!(dump(&conn), before);
    assert!(write::begin_launch(&conn, &old.job.r#ref, JobIsolation::UidSeparated).unwrap());
}

#[derive(Clone, Copy, Debug)]
enum Schedule {
    ChangeFirst,
    ReselectFirst,
    Together,
}

#[test]
fn change_and_reselect_without_successor_race_is_serialized() {
    for change in CHANGES {
        for (round, schedule) in [
            Schedule::ChangeFirst,
            Schedule::ReselectFirst,
            Schedule::Together,
            Schedule::Together,
            Schedule::Together,
            Schedule::Together,
        ]
        .into_iter()
        .enumerate()
        {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("state.db");
            let conn = open_path(&path).unwrap();
            let mut facts = thala_testkit::builders::ClaimFactsBuilder::development_m3().build();
            facts.authorization.max_concurrent_jobs_global = 5;
            facts.authorization.max_concurrent_jobs_per_subscription = 5;
            write_claim_facts_fixture(&conn, &facts).unwrap();
            let budget = Budget::new(
                thala_domain::ids::BudgetId::from("wp4-budget"),
                thala_domain::budget::BudgetScope::Claim,
                thala_domain::budget::BudgetOwner::Claim(facts.claim.id.clone()),
                Units(100),
            )
            .unwrap();
            write::insert_budget(&conn, &budget).unwrap();
            observe(&conn, 90);
            let old = dispatch_record(&facts, &budget, "old", 1);
            assert_eq!(
                dispatch(&conn, &old, None, &NONE).outcome,
                DispatchOutcome::Dispatched
            );
            let active = activate(&conn, "switched", None, 100);
            stage_change(&conn, change);
            let before_digest = thala_store::facts::load_active_scheduling_policy(&conn)
                .unwrap()
                .unwrap()
                .version
                .policy_digest;
            let stale = prep(active);
            let context = format!("{change:?} {schedule:?} round {round}");

            let changer = {
                let (path, facts) = (path.clone(), facts.clone());
                move |barrier: Option<Arc<Barrier>>| {
                    let conn = open_path(&path).unwrap();
                    if let Some(barrier) = barrier {
                        barrier.wait();
                    }
                    apply_change(&conn, &facts, change, active);
                }
            };
            let reselector = {
                let (path, job) = (path.clone(), old.job.r#ref.clone());
                move |barrier: Option<Arc<Barrier>>| {
                    let conn = open_path(&path).unwrap();
                    if let Some(barrier) = barrier {
                        barrier.wait();
                    }
                    reselect(&conn, &job, None, None, &stale)
                }
            };
            let outcome = match schedule {
                Schedule::ChangeFirst => {
                    changer(None);
                    reselector(None)
                }
                Schedule::ReselectFirst => {
                    let outcome = reselector(None);
                    changer(None);
                    outcome
                }
                Schedule::Together => {
                    let barrier = Arc::new(Barrier::new(2));
                    let change_thread = {
                        let barrier = barrier.clone();
                        std::thread::spawn(move || changer(Some(barrier)))
                    };
                    let reselect_thread = {
                        let barrier = barrier.clone();
                        std::thread::spawn(move || reselector(Some(barrier)))
                    };
                    change_thread.join().unwrap();
                    reselect_thread.join().unwrap()
                }
            };
            let waiting = waiting_events(&conn, &facts);
            match outcome {
                ReselectOutcome::Waiting(None) => {
                    assert!(!matches!(schedule, Schedule::ChangeFirst), "{context}");
                    assert_eq!(open_reservations(&conn, "old"), 0, "{context}");
                    assert_eq!(waiting.len(), 1, "{context}");
                    // 事件記的是變更前的策略與授權版本
                    assert_eq!(
                        waiting[0].intent.policy_digest,
                        Some(before_digest.clone()),
                        "{context}"
                    );
                    assert_eq!(
                        waiting[0].intent.authorization_version,
                        Some(facts.authorization.version),
                        "{context}"
                    );
                }
                ReselectOutcome::Stale => {
                    assert!(!matches!(schedule, Schedule::ReselectFirst), "{context}");
                    assert_eq!(is_current(&conn, "old"), 1, "{context}");
                    assert_eq!(open_reservations(&conn, "old"), 1, "{context}");
                    assert!(waiting.is_empty(), "{context}");
                    let fresh = prep_now(&conn, &facts);
                    assert_eq!(
                        reselect(&conn, &old.job.r#ref, None, None, &fresh),
                        ReselectOutcome::Waiting(None),
                        "{context}"
                    );
                    let waiting = waiting_events(&conn, &facts);
                    assert_eq!(waiting.len(), 1, "{context}");
                    let latest =
                        thala_store::facts::load_claim_facts(&conn, &facts.claim.id).unwrap();
                    assert_eq!(
                        waiting[0].intent.authorization_version,
                        Some(latest.authorization_latest_version),
                        "{context}"
                    );
                    if matches!(change, Change::Policy) {
                        assert_ne!(waiting[0].intent.policy_digest, Some(before_digest));
                    }
                }
                other => panic!("{context}: 未預期的結果 {other:?}"),
            }
            assert_consistent(&conn, &context);
        }
    }
}
