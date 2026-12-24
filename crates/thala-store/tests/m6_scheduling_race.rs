//! M6 b0race：啟用策略的檔案資料庫上，兩條連線的排程競爭（設計 §12.5、§8.6）。
//!
//! 每個情境都跑三種排程：左邊先提交、右邊先提交、兩邊以 Barrier 同時出發。前兩種各自斷言唯一結果，
//! 保證兩個分支每次都執行到；第三種斷言結果必定是這兩者之一。每輪結束共用 [`verify`] 檢查帳務不變式。
//! 夾具每個情境只建一次，關閉連線後以 `std::fs::copy` 為每一輪複製一份。
mod common;

use std::path::{Path, PathBuf};
use std::sync::Barrier;

use common::m3::dispatch_record;
use rusqlite::Connection;
use thala_domain::authorization::AgentModel;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{BudgetId, NonEmptyString, Seq};
use thala_domain::job::{JobIsolation, JobRef};
use thala_domain::persona::Persona;
use thala_domain::resource::SubscriptionAvailability;
use thala_domain::scheduling::{
    ConcurrencyRuleRecord, ProfileNameKind, SchedulingEventOutcome, SchedulingPolicyRecord,
};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_store::connection::open_path;
use thala_store::write::{
    self, DispatchOutcome, DispatchPreparationRecord, DispatchRecord, DispatchReportRecord,
    ReselectOutcome,
};
use thala_testkit::builders::{builder_model, write_claim_facts_fixture, ClaimFactsBuilder};

const NOW: u64 = 1_700_000_000;
/// 每個情境同時出發的輪數。
const ROUNDS: usize = 6;
const POOL: &[(u32, u32)] = &[(20_001, 20_001)];

fn codex() -> AgentModel {
    builder_model()
}

fn codex_other() -> AgentModel {
    AgentModel {
        harness: "codex".into(),
        model: "gpt-6.1-terra".into(),
    }
}

fn claude() -> AgentModel {
    AgentModel {
        harness: "claude".into(),
        model: "claude-sonnet-5-5".into(),
    }
}

// ---- 夾具 ----

/// 策略與額度的組合：每訂閱格數、剩餘額度與守門線。
#[derive(Clone, Copy)]
struct Spec {
    slots: u32,
    remaining: u8,
    guard: u8,
    /// 在啟用第一版策略後，先以 codex 預留 claim A 的舊 job。
    old: bool,
    /// 預留舊 job 後再啟用第二版策略（舊 job 因此成為可重選的 Ready）。
    switch: bool,
}

/// 「最後一格」：剩餘 90%，每訂閱只有 1 格。
const LAST_SLOT: Spec = Spec {
    slots: 1,
    remaining: 90,
    guard: 85,
    old: false,
    switch: false,
};
/// 「最後額度」：剩餘 21%、守門線 85（剩餘需 ≥ 15）、每個 job 預留 5%、3 格。
const LAST_QUOTA: Spec = Spec {
    slots: 3,
    remaining: 21,
    guard: 85,
    old: false,
    switch: false,
};
const PLENTY: Spec = Spec {
    slots: 3,
    remaining: 90,
    guard: 85,
    old: false,
    switch: false,
};

impl Spec {
    fn reserved(self) -> Self {
        Self { old: true, ..self }
    }
    fn switched(self) -> Self {
        Self {
            old: true,
            switch: true,
            ..self
        }
    }
}

fn policy(revision: &str, spec: Spec) -> SchedulingPolicyRecord {
    let mut policy =
        SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    policy.revision = revision.into();
    for subscription in ["claude", "codex"] {
        let entry = policy.subscriptions.get_mut(subscription).unwrap();
        entry.max_used_pct = Some(spec.guard);
        entry.concurrency_rules = vec![ConcurrencyRuleRecord {
            remaining_gte_pct: Some(0),
            expires_within_secs: None,
            slots: spec.slots,
        }];
    }
    policy
}

fn reason() -> NonEmptyString {
    NonEmptyString::new("競爭測試").unwrap()
}

fn activate(conn: &Connection, revision: &str, previous: Option<Seq>, at: u64) -> Seq {
    match write::activate_scheduling_policy(
        conn,
        revision,
        ProfileNameKind::Fast,
        previous,
        &reason(),
        at,
    )
    .unwrap()
    {
        SchedulingEventOutcome::Inserted(seq) => seq,
        other => panic!("未寫入啟用事件：{other:?}"),
    }
}

/// 寫入該模型的額度觀測；序號取 sequence 表 facts 的 next，快照內容只跟剩餘額度有關。
fn observe(conn: &Connection, model: &AgentModel, remaining: u8) {
    let next: i64 = conn
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let quota = SubscriptionAvailability {
        subscription: model.harness.clone(),
        agent_model: model.clone(),
        weekly_remaining_pct: Some(remaining),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: Some(NOW + 1_000_000),
        five_hour_reset_unix: None,
        observed_unix: Some(NOW),
        valid_until_unix: None,
        weekly_observed_unix: Some(NOW),
        five_hour_observed_unix: None,
    };
    write::insert_snapshot(
        conn,
        &Snapshot::new(
            SnapshotKind::Quota,
            Seq(u64::try_from(next).unwrap()),
            SnapshotBody::Quota(quota),
        )
        .unwrap(),
    )
    .unwrap();
}

/// 一張可派工的 claim 與自己的 budget；snapshot 是全域事實，第二張換觀測序號避免 snapshot_id 碰撞。
fn install(conn: &Connection, name: &str) -> (ClaimFacts, Budget) {
    let mut facts = ClaimFactsBuilder::new(name).build();
    facts.authorization.max_concurrent_jobs_global = 5;
    facts.authorization.max_concurrent_jobs_per_subscription = 5;
    let budget = Budget::new(
        BudgetId::from(format!("{name}-budget")),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(10_000),
    )
    .unwrap();
    facts.budgets.push(budget.clone());
    let shared: i64 = conn
        .query_row("SELECT count(*) FROM snapshots", [], |row| row.get(0))
        .unwrap();
    if shared > 0 {
        for (offset, snapshot) in facts.snapshots.values_mut().enumerate() {
            *snapshot = Snapshot::new(
                snapshot.kind,
                Seq(snapshot.observed_seq.0 + 100 * shared as u64 + offset as u64),
                snapshot.body.clone(),
            )
            .unwrap();
        }
    }
    write_claim_facts_fixture(conn, &facts).unwrap();
    (facts, budget)
}

struct Claim {
    facts: ClaimFacts,
    budget: Budget,
}

impl Claim {
    fn record(&self, job: &str, attempt: u32, model: &AgentModel) -> DispatchRecord {
        let mut record = dispatch_record(&self.facts, &self.budget, job, attempt);
        record.job.agent_model = model.clone();
        record
    }
}

struct Template {
    _dir: tempfile::TempDir,
    path: PathBuf,
    a: Claim,
    b: Claim,
    first: Seq,
    old: DispatchRecord,
}

impl Template {
    fn new(spec: Spec) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("template.db");
        let conn = open_path(&path).unwrap();
        let (a_facts, a_budget) = install(&conn, "race-a");
        let (b_facts, b_budget) = install(&conn, "race-b");
        let a = Claim {
            facts: a_facts,
            budget: a_budget,
        };
        let b = Claim {
            facts: b_facts,
            budget: b_budget,
        };
        // 要切換的第二版策略在建立夾具時就保存，競爭中只呼叫 activate。
        write::record_scheduling_policy_version(&conn, &policy("v1", spec), 1).unwrap();
        write::record_scheduling_policy_version(&conn, &policy("v2", spec), 2).unwrap();
        for model in [codex(), codex_other(), claude()] {
            observe(&conn, &model, spec.remaining);
        }
        let first = activate(&conn, "v1", None, 3);
        let old = a.record("old", 1, &codex());
        if spec.old {
            let report = dispatch(&conn, &old, &prep_for(&conn, &a));
            assert_eq!(report.outcome, DispatchOutcome::Dispatched, "{report:?}");
        }
        if spec.switch {
            activate(&conn, "v2", Some(first), 10);
        }
        drop(conn);
        Self {
            _dir: dir,
            path,
            a,
            b,
            first,
            old,
        }
    }

    /// 每輪一份獨立的資料庫副本。
    fn fork(&self) -> Round {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        std::fs::copy(&self.path, &path).unwrap();
        Round { _dir: dir, path }
    }
}

struct Round {
    _dir: tempfile::TempDir,
    path: PathBuf,
}

/// 目前啟用的策略序號與 claim 最新授權序號（競爭前在主執行緒取得）。
fn prep_for(conn: &Connection, claim: &Claim) -> DispatchPreparationRecord {
    DispatchPreparationRecord {
        policy_activated_seq: thala_store::facts::load_active_scheduling_policy(conn)
            .unwrap()
            .map(|activation| activation.activated_seq),
        authorization_latest_seq: thala_store::facts::load_claim_facts(conn, &claim.facts.claim.id)
            .unwrap()
            .authorization_latest_seq,
    }
}

fn pct() -> std::collections::BTreeMap<Persona, u8> {
    [(Persona::Builder, 5)].into_iter().collect()
}

fn trace(model: &AgentModel) -> thala_domain::resource::FallbackTrace {
    thala_domain::resource::FallbackTrace {
        candidates: vec![],
        excluded: vec![],
        reason: None,
        skipped: vec![],
        selected: Some(model.clone()),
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
    preparation: &DispatchPreparationRecord,
) -> DispatchReportRecord {
    write::dispatch_job_prepared(
        conn,
        record,
        8,
        NOW,
        None,
        None,
        Some(&trace(&record.job.agent_model)),
        &pct(),
        None,
        21_600,
        None,
        &Default::default(),
        preparation,
    )
    .unwrap()
}

fn reselect(
    conn: &Connection,
    old: &JobRef,
    successor: Option<&DispatchRecord>,
    preparation: &DispatchPreparationRecord,
) -> ReselectOutcome {
    write::reselect_ready_job(
        conn,
        old,
        successor,
        8,
        NOW + 10,
        None,
        None,
        successor
            .map(|record| trace(&record.job.agent_model))
            .as_ref(),
        &pct(),
        None,
        21_600,
        None,
        &Default::default(),
        preparation,
    )
    .unwrap()
}

#[derive(Clone, Copy)]
enum Launch {
    Plain,
    Pool,
}

fn launch(conn: &Connection, job: &JobRef, kind: Launch) -> bool {
    match kind {
        Launch::Plain => write::begin_launch(conn, job, JobIsolation::UidSeparated).unwrap(),
        Launch::Pool => {
            write::begin_launch_with_uid_pool(conn, job, JobIsolation::UidSeparated, POOL).unwrap()
        }
    }
}

fn outcome(outcome: &ReselectOutcome) -> String {
    match outcome {
        ReselectOutcome::Reselected(job) => format!("Reselected({}/{})", job.job, job.attempt),
        other => format!("{other:?}"),
    }
}

fn report(report: &DispatchReportRecord) -> String {
    format!("{:?}/{:?}", report.outcome, report.refusal)
}

// ---- 查詢與不變式 ----

fn strings(conn: &Connection, sql: &str) -> Vec<String> {
    let mut statement = conn.prepare(sql).unwrap();
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    rows
}

fn num(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

fn jobs(conn: &Connection) -> String {
    strings(
        conn,
        "SELECT job_id||'/'||attempt||'/'||is_current||'/'||CASE WHEN launch_pending_seq IS NULL THEN '-' ELSE 'P' END FROM jobs ORDER BY job_id, attempt",
    )
    .join(";")
}

/// jobs、帳本、訂閱預留、選模紀錄的列數；用來證明「不變」。
fn tables(conn: &Connection) -> [i64; 4] {
    [
        "jobs",
        "budget_ledger",
        "subscription_reservations",
        "job_selection_traces",
    ]
    .map(|table| num(conn, &format!("SELECT count(*) FROM {table}")))
}

/// 完整內容（含事件），用來證明重送不寫入任何列。
fn dump(conn: &Connection) -> Vec<String> {
    [
        "SELECT job_id||'/'||attempt||'/'||is_current||'/'||ifnull(launch_pending_seq,'-') FROM jobs ORDER BY 1",
        "SELECT entry_id||'/'||kind||'/'||amount FROM budget_ledger ORDER BY seq",
        "SELECT job_id||'/'||attempt||'/'||quota_pct||'/'||ifnull(released_seq,'-') FROM subscription_reservations ORDER BY reserved_seq",
        "SELECT kind||'/'||ifnull(job_id,'-')||'/'||ifnull(successor_job_id,'-') FROM scheduling_events ORDER BY recorded_seq",
    ]
    .iter()
    .map(|sql| strings(conn, sql).join(";"))
    .collect()
}

fn open_reservations(conn: &Connection, subscription: &str) -> i64 {
    num(
        conn,
        &format!(
            "SELECT count(*) FROM subscription_reservations WHERE subscription = '{subscription}' AND released_seq IS NULL"
        ),
    )
}

/// 與舊 job 相關的重選事件列數。
fn old_events(conn: &Connection) -> i64 {
    num(
        conn,
        "SELECT count(*) FROM scheduling_events WHERE job_id = 'old' AND kind IN ('reselected','selection_waiting')",
    )
}

/// 每輪共用的檢查（驗收 g）。
fn verify(conn: &Connection) {
    assert_eq!(
        strings(
            conn,
            "SELECT job_id||'/'||attempt FROM subscription_reservations WHERE released_seq IS NULL ORDER BY 1"
        ),
        strings(
            conn,
            "SELECT job_id||'/'||attempt FROM jobs WHERE is_current = 1 ORDER BY 1"
        ),
        "未釋放的訂閱預留必須恰好對應 current job"
    );
    let rows = {
        let mut statement = conn
            .prepare("SELECT job_id, attempt, reservation_id, is_current FROM jobs")
            .unwrap();
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        rows
    };
    for (job, attempt, reservation, current) in rows {
        let kind = |kind: &str| {
            num(
                conn,
                &format!(
                    "SELECT count(*) FROM budget_ledger WHERE reservation_id = '{reservation}' AND kind = '{kind}'"
                ),
            )
        };
        assert_eq!(kind("reserve"), 1, "{job}/{attempt} reserve");
        assert_eq!(kind("release"), 1 - current, "{job}/{attempt} release");
        assert_eq!(
            num(
                conn,
                &format!(
                    "SELECT count(*) FROM job_selection_traces WHERE job_id = '{job}' AND attempt = {attempt}"
                )
            ),
            1,
            "{job}/{attempt} 選模紀錄"
        );
    }
    assert_eq!(
        num(
            conn,
            "SELECT count(*) FROM budget_ledger WHERE reservation_id NOT IN (SELECT reservation_id FROM jobs)"
        ),
        0,
        "不得有不屬於任何 job 的帳本列"
    );
    assert!(thala_store::facts::witness_check(conn).unwrap().is_empty());
    assert!(thala_store::facts::mutation_audit_findings(conn)
        .unwrap()
        .is_empty());
}

// ---- 排程 ----

#[derive(Clone, Copy, Debug)]
enum Order {
    LeftFirst,
    RightFirst,
    Together,
}

/// 兩條各自的 `open_path` 連線在出發前開好；同時出發時兩邊在 Barrier 後才開始寫。
fn race<L: Send, R: Send>(
    order: Order,
    path: &Path,
    left: impl FnOnce(&Connection) -> L + Send,
    right: impl FnOnce(&Connection) -> R + Send,
) -> (L, R) {
    let left_conn = open_path(path).unwrap();
    let right_conn = open_path(path).unwrap();
    match order {
        Order::LeftFirst => {
            let l = left(&left_conn);
            (l, right(&right_conn))
        }
        Order::RightFirst => {
            let r = right(&right_conn);
            (left(&left_conn), r)
        }
        Order::Together => {
            let barrier = Barrier::new(2);
            let barrier = &barrier;
            std::thread::scope(|scope| {
                let l = scope.spawn(move || {
                    barrier.wait();
                    left(&left_conn)
                });
                let r = scope.spawn(move || {
                    barrier.wait();
                    right(&right_conn)
                });
                (l.join().unwrap(), r.join().unwrap())
            })
        }
    }
}

/// 兩種固定順序各自斷言唯一結果；同時出發至少 [`ROUNDS`] 輪，結果必為這兩者之一。
fn drive(left_first: &str, right_first: &str, run: impl Fn(Order) -> String) {
    assert_eq!(run(Order::LeftFirst), left_first, "左邊先提交");
    assert_eq!(run(Order::RightFirst), right_first, "右邊先提交");
    for round in 0..ROUNDS {
        let got = run(Order::Together);
        assert!(
            got == left_first || got == right_first,
            "第 {round} 輪結果不屬於任一先後：{got}"
        );
    }
}

// ---- (a) 兩張 claim 爭最後一格與最後額度 ----

fn contest(spec: Spec, left: &AgentModel, right: &AgentModel, refusal: Option<&str>) {
    let tpl = Template::new(spec);
    let run = |order| {
        let round = tpl.fork();
        let conn = open_path(&round.path).unwrap();
        let (left_prep, right_prep) = (prep_for(&conn, &tpl.a), prep_for(&conn, &tpl.b));
        let left_record = tpl.a.record("left", 1, left);
        let right_record = tpl.b.record("right", 1, right);
        let (l, r) = race(
            order,
            &round.path,
            |c| report(&dispatch(c, &left_record, &left_prep)),
            |c| report(&dispatch(c, &right_record, &right_prep)),
        );
        verify(&conn);
        format!("left={l} right={r} jobs={}", jobs(&conn))
    };
    let ok = "Dispatched/None";
    match refusal {
        Some(refusal) => {
            let full = format!("CapacityFull/Some({refusal})");
            drive(
                &format!("left={ok} right={full} jobs=left/1/1/-"),
                &format!("left={full} right={ok} jobs=right/1/1/-"),
                run,
            );
        }
        None => {
            let both = format!("left={ok} right={ok} jobs=left/1/1/-;right/1/1/-");
            drive(&both, &both, run);
        }
    }
}

#[test]
fn last_slot_same_model() {
    contest(LAST_SLOT, &codex(), &codex(), Some("SubscriptionSlotsFull"));
}

#[test]
fn last_slot_two_models_of_same_subscription() {
    contest(
        LAST_SLOT,
        &codex(),
        &codex_other(),
        Some("SubscriptionSlotsFull"),
    );
}

#[test]
fn last_slot_across_subscriptions_dispatches_both() {
    contest(LAST_SLOT, &codex(), &claude(), None);
}

#[test]
fn last_quota_same_model() {
    contest(LAST_QUOTA, &codex(), &codex(), Some("QuotaRefused"));
}

#[test]
fn last_quota_two_models_of_same_subscription() {
    contest(LAST_QUOTA, &codex(), &codex_other(), Some("QuotaRefused"));
}

#[test]
fn last_quota_across_subscriptions_dispatches_both() {
    contest(LAST_QUOTA, &codex(), &claude(), None);
}

// ---- (b) 準備後策略或授權變動 ----

#[derive(Clone, Copy)]
enum Change {
    Policy,
    Authorization,
}

fn prepared_dispatch_vs_change(change: Change) {
    let tpl = Template::new(PLENTY);
    let run = |order| {
        let round = tpl.fork();
        let conn = open_path(&round.path).unwrap();
        let prep = prep_for(&conn, &tpl.a);
        let first = tpl.a.record("first", 1, &codex());
        let second = tpl.a.record("second", 2, &codex());
        let mut next = tpl.a.facts.authorization.clone();
        next.version += 1;
        let (claim, before) = (tpl.a.facts.claim.id.clone(), tables(&conn));
        let (dispatched, ()) = race(
            order,
            &round.path,
            |c| dispatch(c, &first, &prep),
            |c| match change {
                Change::Policy => {
                    activate(c, "v2", Some(tpl.first), 10);
                }
                Change::Authorization => {
                    write::insert_authorization_version(c, &claim, next.version, &next).unwrap()
                }
            },
        );
        let fresh = prep_for(&conn, &tpl.a);
        let mut obs = format!("first={}", report(&dispatched));
        if dispatched.outcome == DispatchOutcome::Dispatched {
            let old_launch = launch(&conn, &first.job.r#ref, Launch::Plain);
            let reselected = reselect(&conn, &first.job.r#ref, Some(&second), &fresh);
            let new_launch = launch(&conn, &second.job.r#ref, Launch::Plain);
            obs += &format!(
                " old_launch={old_launch} reselect={} new_launch={new_launch}",
                outcome(&reselected)
            );
        } else {
            let unchanged = tables(&conn) == before;
            let again = dispatch(&conn, &first, &fresh);
            let new_launch = launch(&conn, &first.job.r#ref, Launch::Plain);
            obs += &format!(
                " unchanged={unchanged} again={} new_launch={new_launch}",
                report(&again)
            );
        }
        verify(&conn);
        format!("{obs} jobs={}", jobs(&conn))
    };
    drive(
        "first=Dispatched/None old_launch=false reselect=Reselected(second/2) new_launch=true jobs=first/1/0/-;second/2/1/P",
        "first=CapacityFull/Some(PreparationStale) unchanged=true again=Dispatched/None new_launch=true jobs=first/1/1/P",
        run,
    );
}

#[test]
fn prepared_dispatch_races_policy_activation() {
    prepared_dispatch_vs_change(Change::Policy);
}

#[test]
fn prepared_dispatch_races_authorization_revision() {
    prepared_dispatch_vs_change(Change::Authorization);
}

// ---- (c) 啟動與「啟用第二版再重選」 ----

fn launch_vs_reselect(kind: Launch) {
    let tpl = Template::new(PLENTY.reserved());
    let run = |order| {
        let round = tpl.fork();
        let conn = open_path(&round.path).unwrap();
        let prep = prep_for(&conn, &tpl.a);
        let old = tpl.old.job.r#ref.clone();
        let new = tpl.a.record("new", 2, &codex());
        let reason = reason();
        let (launched, (second, reselected)) = race(
            order,
            &round.path,
            |c| launch(c, &old, kind),
            |c| {
                let second = write::activate_scheduling_policy(
                    c,
                    "v2",
                    ProfileNameKind::Fast,
                    Some(tpl.first),
                    &reason,
                    10,
                )
                .unwrap();
                let SchedulingEventOutcome::Inserted(second) = second else {
                    panic!("未寫入啟用事件：{second:?}");
                };
                // 重選使用啟用後的序號；啟動若已取得資格，重選一律 Stale。
                let preparation = DispatchPreparationRecord {
                    policy_activated_seq: Some(second),
                    ..prep
                };
                (second, reselect(c, &old, Some(&new), &preparation))
            },
        );
        let pending: Option<i64> = conn
            .query_row(
                "SELECT launch_pending_seq FROM jobs WHERE job_id = 'old'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let mut obs = format!("launched={launched} reselect={}", outcome(&reselected));
        if launched {
            obs += &format!(
                " pending_before_second={} old_reservation_open={} successor_rows={}",
                pending.is_some_and(|seq| seq < second.0 as i64),
                num(
                    &conn,
                    "SELECT count(*) FROM subscription_reservations WHERE job_id = 'old' AND released_seq IS NULL"
                ),
                num(&conn, "SELECT count(*) FROM jobs WHERE job_id = 'new'"),
            );
        } else {
            let old_again = launch(&conn, &old, kind);
            let new_launch = launch(&conn, &new.job.r#ref, kind);
            obs += &format!(
                " old_pending={} old_launch_again={old_again} new_launch={new_launch}",
                pending.is_some()
            );
        }
        verify(&conn);
        let leases = num(&conn, "SELECT count(*) FROM uid_leases");
        format!("{obs} leases={leases} jobs={}", jobs(&conn))
    };
    let leases = i64::from(matches!(kind, Launch::Pool));
    drive(
        &format!("launched=true reselect=Stale pending_before_second=true old_reservation_open=1 successor_rows=0 leases={leases} jobs=old/1/1/P"),
        &format!("launched=false reselect=Reselected(new/2) old_pending=false old_launch_again=false new_launch=true leases={leases} jobs=new/2/1/P;old/1/0/-"),
        run,
    );
}

#[test]
fn begin_launch_races_policy_switch_and_reselect() {
    launch_vs_reselect(Launch::Plain);
}

#[test]
fn begin_launch_with_uid_pool_races_policy_switch_and_reselect() {
    launch_vs_reselect(Launch::Pool);
}

// ---- (d) 兩條連線重選同一舊 JobRef ----

fn reselect_same_old(
    spec: Spec,
    left_has: bool,
    right_has: bool,
    low_quota: bool,
    expect: [&str; 2],
) {
    let tpl = Template::new(spec.switched());
    let run = |order| {
        let round = tpl.fork();
        let conn = open_path(&round.path).unwrap();
        if low_quota {
            // 額度充足時先預留舊 job；競爭前才寫入 12% 的新觀測。
            observe(&conn, &codex(), 12);
        }
        let prep = prep_for(&conn, &tpl.a);
        let old = tpl.old.job.r#ref.clone();
        let left = tpl.a.record("new-l", 2, &codex());
        let right = tpl.a.record("new-r", 2, &codex());
        let (l, r) = race(
            order,
            &round.path,
            |c| reselect(c, &old, left_has.then_some(&left), &prep),
            |c| reselect(c, &old, right_has.then_some(&right), &prep),
        );
        verify(&conn);
        assert!(num(&conn, "SELECT count(*) FROM jobs WHERE job_id != 'old'") <= 1);
        format!(
            "left={} right={} events={} jobs={}",
            outcome(&l),
            outcome(&r),
            old_events(&conn),
            jobs(&conn)
        )
    };
    drive(expect[0], expect[1], run);
}

#[test]
fn reselect_same_old_with_different_successors() {
    reselect_same_old(
        PLENTY,
        true,
        true,
        false,
        [
            "left=Reselected(new-l/2) right=Reselected(new-l/2) events=1 jobs=new-l/2/1/-;old/1/0/-",
            "left=Reselected(new-r/2) right=Reselected(new-r/2) events=1 jobs=new-r/2/1/-;old/1/0/-",
        ],
    );
}

#[test]
fn reselect_same_old_with_and_without_successor() {
    reselect_same_old(
        PLENTY,
        true,
        false,
        false,
        [
            "left=Reselected(new-l/2) right=Reselected(new-l/2) events=1 jobs=new-l/2/1/-;old/1/0/-",
            "left=Waiting(None) right=Waiting(None) events=1 jobs=old/1/0/-",
        ],
    );
}

#[test]
fn reselect_same_old_with_both_successors_refused_by_quota() {
    let waiting = "left=Waiting(Some(QuotaRefused)) right=Waiting(Some(QuotaRefused)) events=1 jobs=old/1/0/-";
    reselect_same_old(PLENTY, true, true, true, [waiting, waiting]);
}

// ---- (e) 重選與另一張 claim 爭同一個訂閱格 ----

#[test]
fn reselect_keeps_slot_against_other_claim_dispatch() {
    let tpl = Template::new(LAST_SLOT.switched());
    let run = |order| {
        let round = tpl.fork();
        let conn = open_path(&round.path).unwrap();
        let (a_prep, b_prep) = (prep_for(&conn, &tpl.a), prep_for(&conn, &tpl.b));
        let old = tpl.old.job.r#ref.clone();
        let new = tpl.a.record("new", 2, &codex());
        let other = tpl.b.record("other", 1, &codex_other());
        let (reselected, refused) = race(
            order,
            &round.path,
            |c| reselect(c, &old, Some(&new), &a_prep),
            |c| report(&dispatch(c, &other, &b_prep)),
        );
        verify(&conn);
        assert_eq!(open_reservations(&conn, "codex"), 1);
        format!(
            "reselect={} other={refused} jobs={}",
            outcome(&reselected),
            jobs(&conn)
        )
    };
    let same = "reselect=Reselected(new/2) other=CapacityFull/Some(SubscriptionSlotsFull) jobs=new/2/1/-;old/1/0/-";
    drive(same, same, run);
}

// ---- (f) 後繼換到 claude，另一張 claim 同時派工 claude ----

fn successor_in_other_subscription(spec: Spec, refusal: &str) {
    let tpl = Template::new(spec.switched());
    let run = |order| {
        let round = tpl.fork();
        let conn = open_path(&round.path).unwrap();
        let (a_prep, b_prep) = (prep_for(&conn, &tpl.a), prep_for(&conn, &tpl.b));
        let old = tpl.old.job.r#ref.clone();
        let new = tpl.a.record("new", 2, &claude());
        let other = tpl.b.record("other", 1, &claude());
        let (reselected, other_report) = race(
            order,
            &round.path,
            |c| reselect(c, &old, Some(&new), &a_prep),
            |c| dispatch(c, &other, &b_prep),
        );
        assert_eq!(open_reservations(&conn, "claude"), 1);
        let mut obs = format!(
            "reselect={} other={}",
            outcome(&reselected),
            report(&other_report)
        );
        if matches!(reselected, ReselectOutcome::Waiting(_)) {
            // 舊預留已釋放、沒有後繼；同一請求重送得到相同結果且不寫入任何列。
            let before = dump(&conn);
            let again = reselect(&conn, &old, Some(&new), &a_prep);
            assert_eq!(again, reselected);
            assert_eq!(dump(&conn), before);
            assert_eq!(open_reservations(&conn, "codex"), 0);
            // 改用 codex 的新 job 派工成功。
            let fresh = tpl.a.record("fresh", 3, &codex());
            let dispatched = dispatch(&conn, &fresh, &a_prep);
            obs += &format!(" fresh={}", report(&dispatched));
        }
        verify(&conn);
        format!("{obs} jobs={}", jobs(&conn))
    };
    drive(
        &format!("reselect=Reselected(new/2) other=CapacityFull/Some({refusal}) jobs=new/2/1/-;old/1/0/-"),
        &format!("reselect=Waiting(Some({refusal})) other=Dispatched/None fresh=Dispatched/None jobs=fresh/3/1/-;old/1/0/-;other/1/1/-"),
        run,
    );
}

#[test]
fn successor_in_other_subscription_races_last_slot() {
    successor_in_other_subscription(LAST_SLOT, "SubscriptionSlotsFull");
}

#[test]
fn successor_in_other_subscription_races_last_quota() {
    successor_in_other_subscription(LAST_QUOTA, "QuotaRefused");
}
