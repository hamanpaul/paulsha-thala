//! M7 多 repo 第 4 步。兩條連線同時向同一份 SQLite 派工，重開後核對兩邊看到的預留與釋放。
mod common;

use std::path::Path;
use std::sync::Barrier;

use common::m3::{dispatch_record, pi_provider_mapping};
use thala_domain::authorization::{AgentModel, ApiFallback};
use thala_domain::budget::{api_budget_id, balance, Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::ids::{BudgetId, RepoId, Seq};
use thala_domain::persona::Persona;
use thala_domain::resource::SubscriptionAvailability;
use thala_domain::ship_candidate::TargetTip;
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_store::connection::{open_path, Connection, StoreError};
use thala_store::facts;
use thala_store::write::{
    self, DispatchOutcome, DispatchPreparationRecord, DispatchRecord, DispatchRefusalKind,
    DispatchReportRecord,
};
use thala_testkit::builders::{
    builder_model, reviewer_model, write_claim_facts_fixture, ClaimFactsBuilder,
};

const NOW: u64 = 1_700_000_000;
const PROFILE: &str = "shared";

fn install(
    conn: &Connection,
    name: &str,
    model: AgentModel,
    global: u32,
    slots: u32,
) -> DispatchRecord {
    let mut facts = ClaimFactsBuilder::new(name).build();
    facts.claim.repo = RepoId::from(format!("org/{name}"));
    facts.authorization.allowed_agent_models = vec![model.clone()];
    facts.authorization.max_concurrent_jobs_global = global;
    facts.authorization.max_concurrent_jobs_per_subscription = slots;
    if model.harness == "pi" {
        facts.authorization.api_fallback = ApiFallback::AllowedAfterSubscriptions;
    }
    let tip = TargetTip {
        repo: facts.claim.repo.clone(),
        branch: facts.claim.target_branch.clone(),
        commit: facts.merge_queue.current_tip.clone(),
    };
    let kind = SnapshotKind::GitTargetTip;
    facts.snapshots.insert(
        kind,
        Snapshot::new(kind, facts.observed_seq, SnapshotBody::GitTargetTip(tip)).unwrap(),
    );
    // 兩次觀測的技能清單內容相同，使用不同序號以免重複寫入相同 snapshot。
    if name == "beta" {
        let skill = facts.snapshots.get_mut(&SnapshotKind::SkillList).unwrap();
        *skill = Snapshot::new(
            skill.kind,
            Seq(skill.observed_seq.0 + 1),
            skill.body.clone(),
        )
        .unwrap();
    }
    let budget = Budget::new(
        BudgetId::from(format!("budget-{name}")),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(10),
    )
    .unwrap();
    facts.budgets.push(budget.clone());
    write_claim_facts_fixture(conn, &facts).unwrap();
    let mut record = dispatch_record(&facts, &budget, &format!("job-{name}"), 1);
    record.job.agent_model = model;
    record
}

fn dispatch(
    conn: &Connection,
    record: &DispatchRecord,
) -> Result<DispatchReportRecord, StoreError> {
    let api = record.job.agent_model.harness == "pi";
    write::dispatch_job_prepared(
        conn,
        record,
        2,
        NOW,
        api.then_some(PROFILE),
        api.then_some(Units(10)),
        None,
        &[(Persona::Builder, 5)].into(),
        None,
        21_600,
        None,
        &pi_provider_mapping(&record.job.agent_model),
        &DispatchPreparationRecord {
            policy_activated_seq: None,
            authorization_latest_seq: None,
        },
    )
}

fn contend(path: &Path, records: &[DispatchRecord; 2]) -> [DispatchReportRecord; 2] {
    // 先開完兩條連線，避免開啟時失敗令同伴卡在同步點。
    let pairs = records
        .each_ref()
        .map(|record| (open_path(path).unwrap(), record));
    let start = &Barrier::new(2);
    std::thread::scope(|scope| {
        let threads = pairs.map(|(conn, record)| {
            scope.spawn(move || {
                start.wait();
                dispatch(&conn, record).unwrap()
            })
        });
        threads.map(|thread| thread.join().unwrap())
    })
}

fn check_claim(conn: &Connection, record: &DispatchRecord, reserved: u64) {
    let loaded = facts::load_claim_facts(conn, &record.job.claim).unwrap();
    let budget = loaded
        .budgets
        .iter()
        .find(|b| b.id == record.reserve.budget)
        .unwrap();
    let amounts = balance(budget, &loaded.ledger);
    assert_eq!(amounts.reserved, Units(reserved));
    assert_eq!(amounts.remaining, Units(10 - reserved));
}

fn check_audit(conn: &Connection, reserved: u64, released: u64) {
    let audit = facts::load_reservation_audit(conn, NOW).unwrap();
    assert!(!audit.is_empty());
    for row in audit {
        assert_eq!(
            (row.reserved_total, row.released_total),
            (reserved, released),
            "{row:?}"
        );
        assert!(
            row.budgets_over_limit.is_empty()
                && row.double_settled.is_empty()
                && row.orphan_reservations.is_empty(),
            "{row:?}"
        );
    }
}

fn last_reservation(
    expected: DispatchReportRecord,
    setup: impl FnOnce(&Connection) -> [DispatchRecord; 2],
) {
    let root = tempfile::tempdir().unwrap();
    let path = &root.path().join("shared.sqlite");
    let records = setup(&open_path(path).unwrap());
    let reports = contend(path, &records);
    let won = reports
        .iter()
        .position(|r| r.outcome == DispatchOutcome::Dispatched)
        .unwrap_or_else(|| panic!("{reports:?}"));
    assert_eq!(reports[1 - won], expected);
    let winner = &records[won];
    let loser = &records[1 - won];
    let api = winner.job.agent_model.harness == "pi";

    {
        let conn = open_path(path).unwrap();
        assert_eq!(
            dispatch(&conn, winner).unwrap().outcome,
            DispatchOutcome::AlreadyDispatched
        );
        assert_eq!(dispatch(&conn, loser).unwrap(), expected);
        assert_eq!(
            facts::load_slot_usage(&conn).unwrap().pending_ready_global,
            1
        );
        check_claim(&conn, winner, 10);
        check_claim(&conn, loser, 0);
        check_audit(&conn, 10, 0);
        let other = facts::load_claim_facts(&conn, &loser.job.claim).unwrap();
        assert!(other.jobs.is_empty());
        if api {
            assert_eq!(
                facts::load_api_budget_remaining_by_profile(&conn).unwrap()[PROFILE],
                Units(0)
            );
        } else {
            let reservations = other.resources.subscription_reservations;
            assert_eq!(reservations.len(), 1);
            assert_eq!(reservations[0].job, winner.job.r#ref);
            assert_eq!(reservations[0].quota_pct, 5);
            assert!(reservations[0].released_seq.is_none());
        }
        write::supersede_ready_job(&conn, &winner.job.r#ref, NOW).unwrap();
    }

    let conn = open_path(path).unwrap();
    write::supersede_ready_job(&conn, &winner.job.r#ref, NOW).unwrap();
    assert_eq!(
        facts::load_slot_usage(&conn).unwrap().pending_ready_global,
        0
    );
    check_audit(&conn, 10, 10);
    if api {
        assert_eq!(
            facts::load_api_budget_remaining_by_profile(&conn).unwrap()[PROFILE],
            Units(10)
        );
    }
    assert_eq!(
        dispatch(&conn, loser).unwrap().outcome,
        DispatchOutcome::Dispatched
    );
    check_claim(&conn, winner, 0);
    check_claim(&conn, loser, 10);
    assert_eq!(
        facts::load_slot_usage(&conn).unwrap().pending_ready_global,
        1
    );
}

fn capacity(reason: DispatchRefusalKind) -> DispatchReportRecord {
    DispatchReportRecord {
        outcome: DispatchOutcome::CapacityFull,
        refusal: Some(reason),
    }
}

#[test]
fn global_agent_limit_spans_repos_even_with_different_subscriptions() {
    last_reservation(capacity(DispatchRefusalKind::GlobalFull), |conn| {
        [
            install(conn, "alpha", builder_model(), 1, 2),
            install(conn, "beta", reviewer_model(), 1, 2),
        ]
    });
}

#[test]
fn last_slot_is_shared_across_repos_on_one_subscription() {
    last_reservation(
        capacity(DispatchRefusalKind::SubscriptionSlotsFull),
        |conn| ["alpha", "beta"].map(|name| install(conn, name, builder_model(), 2, 1)),
    );
}

#[test]
fn two_repos_cannot_spend_the_last_weekly_quota_twice() {
    last_reservation(capacity(DispatchRefusalKind::QuotaRefused), |conn| {
        let mut other = builder_model();
        other.model = "other".into();
        let records = [
            install(conn, "alpha", builder_model(), 2, 2),
            install(conn, "beta", other, 2, 2),
        ];
        // 同訂閱的兩個模型共用一次觀測。15% 只容許一次 5% 的預留，留下 10%。
        let quota = SubscriptionAvailability {
            subscription: builder_model().harness,
            agent_model: builder_model(),
            weekly_remaining_pct: Some(15),
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: None,
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: Some(NOW + 3600),
            five_hour_reset_unix: None,
            observed_unix: Some(NOW),
            valid_until_unix: None,
            weekly_observed_unix: Some(NOW),
            five_hour_observed_unix: None,
        };
        write::insert_snapshot(
            conn,
            &Snapshot::new(SnapshotKind::Quota, Seq(NOW), SnapshotBody::Quota(quota)).unwrap(),
        )
        .unwrap();
        records
    });
}

#[test]
fn api_profile_budget_is_reserved_once_for_both_repos() {
    let exhausted = DispatchReportRecord {
        outcome: DispatchOutcome::BudgetExhausted,
        refusal: None,
    };
    last_reservation(exhausted, |conn| {
        let records = ["alpha", "beta"].map(|name| {
            let model = AgentModel {
                harness: "pi".into(),
                model: "synthetic".into(),
            };
            install(conn, name, model, 2, 2)
        });
        let api = Budget::new(
            api_budget_id(PROFILE, 1),
            BudgetScope::Api,
            BudgetOwner::Api {
                provider: format!("pi:{PROFILE}"),
            },
            Units(10),
        )
        .unwrap();
        write::insert_budget(conn, &api).unwrap();
        records
    });
}

#[test]
fn each_repo_must_use_its_own_claim_budget_even_if_the_other_has_credit() {
    let root = tempfile::tempdir().unwrap();
    let path = &root.path().join("shared.sqlite");
    let conn = open_path(path).unwrap();
    let records = ["alpha", "beta"].map(|name| install(&conn, name, builder_model(), 2, 2));
    let mut invalid = records[0].clone();
    invalid.estimate.amount = Units(11);
    invalid.reserve.amount = Units(11);
    assert_eq!(
        dispatch(&conn, &invalid).unwrap().outcome,
        DispatchOutcome::BudgetExhausted
    );
    let mut borrowed = records[0].clone();
    borrowed.estimate.budget = records[1].estimate.budget.clone();
    borrowed.reserve.budget = records[1].reserve.budget.clone();
    assert!(matches!(
        dispatch(&conn, &borrowed),
        Err(StoreError::InvalidData(_))
    ));
    assert!(facts::load_reservation_audit(&conn, NOW)
        .unwrap()
        .is_empty());
    drop(conn);

    for report in contend(path, &records) {
        assert_eq!(report.outcome, DispatchOutcome::Dispatched);
    }
    let conn = open_path(path).unwrap();
    for record in &records {
        assert_eq!(
            dispatch(&conn, record).unwrap().outcome,
            DispatchOutcome::AlreadyDispatched
        );
        check_claim(&conn, record, 10);
    }
    assert_eq!(
        facts::load_slot_usage(&conn).unwrap().pending_ready_global,
        2
    );
    check_audit(&conn, 20, 0);
    write::supersede_ready_job(&conn, &records[0].job.r#ref, NOW).unwrap();
    check_claim(&conn, &records[0], 0);
    check_claim(&conn, &records[1], 10);
    check_audit(&conn, 20, 10);
}
