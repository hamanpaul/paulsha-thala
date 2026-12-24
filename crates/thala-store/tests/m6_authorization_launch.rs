//! M6 b0authexpd：begin_launch 的授權到期與還原後模型名單檢查（沒有排程策略）。
use rusqlite::Connection;
use thala_domain::authorization::{
    AgentModel, Authorization, AuthorizationExpiryRecord, AuthorizationRestoreKind,
};
use thala_domain::ids::ClaimId;
use thala_domain::job::{JobIsolation, JobRef};
use thala_store::write::{
    begin_launch, begin_launch_with_uid_pool, dispatch_job, insert_authorization_version,
    restore_expired_authorization,
};
use thala_testkit::builders::{builder_model, write_expiring_authorization_fixture};

mod common;
use common::m3::{dispatch_record, seeded_m3};

/// begin_launch 使用系統時鐘：已到期用 42，未到期用很遠的未來。
const PAST: u64 = 42;
const FUTURE: u64 = 4_000_000_000;

fn other() -> AgentModel {
    AgentModel {
        harness: "codex".into(),
        model: "other-model".into(),
    }
}

fn explicit(base: &Authorization, version: u32, models: Vec<AgentModel>) -> Authorization {
    let mut authorization = base.clone();
    authorization.version = version;
    authorization.allowed_agent_models = models;
    authorization.expiry = None;
    authorization
}

fn temporary(
    base: &Authorization,
    version: u32,
    models: Vec<AgentModel>,
    restore: u32,
    expires_at_unix: u64,
) -> Authorization {
    let mut authorization = explicit(base, version, models);
    authorization.expiry = Some(AuthorizationExpiryRecord {
        expires_at_unix,
        restore: AuthorizationRestoreKind::Version(restore),
    });
    authorization
}

struct Fixture {
    connection: Connection,
    claim: ClaimId,
    job: JobRef,
}

/// v2 只含 other，v3 暫時加入 builder（到期後還原 v2）；Ready job 在 v3 之後預留。
fn fixture(local_gate: bool, expires_at_unix: u64, restored_models: Vec<AgentModel>) -> Fixture {
    let (connection, facts, budget) = seeded_m3(2);
    let claim = facts.claim.id.clone();
    let v2 = explicit(&facts.authorization, 2, restored_models.clone());
    insert_authorization_version(&connection, &claim, 2, &v2).unwrap();
    let mut with_builder = restored_models;
    with_builder.push(builder_model());
    let v3 = temporary(&v2, 3, with_builder, 2, expires_at_unix);
    write_expiring_authorization_fixture(&connection, &claim, &v3).unwrap();
    let mut record = dispatch_record(&facts, &budget, "launch-job", 1);
    if local_gate {
        record.job.agent_model = AgentModel::local_gate();
    }
    dispatch_job(&connection, &record, 8, 10).unwrap();
    let job = record.job.r#ref.clone();
    Fixture {
        connection,
        claim,
        job,
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Counts {
    pending: Option<i64>,
    leases: i64,
    notifications: i64,
    facts_seq: i64,
}

fn counts(f: &Fixture) -> Counts {
    let one = |sql: &str| -> i64 { f.connection.query_row(sql, [], |row| row.get(0)).unwrap() };
    Counts {
        pending: f
            .connection
            .query_row(
                "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![f.job.job.as_ref(), f.job.attempt],
                |row| row.get(0),
            )
            .unwrap(),
        leases: one("SELECT COUNT(*) FROM uid_leases"),
        notifications: one("SELECT COUNT(*) FROM notifications"),
        facts_seq: one("SELECT next FROM sequence WHERE name = 'facts'"),
    }
}

type Begin = fn(&Fixture) -> bool;

fn plain(f: &Fixture) -> bool {
    begin_launch(&f.connection, &f.job, JobIsolation::UidSeparated).unwrap()
}

fn pooled(f: &Fixture) -> bool {
    begin_launch_with_uid_pool(
        &f.connection,
        &f.job,
        JobIsolation::UidSeparated,
        &[(23001, 23001)],
    )
    .unwrap()
}

const BEGINS: [Begin; 2] = [plain, pooled];

#[test]
fn expired_unrestored_authorization_refuses_launch_without_writes() {
    for begin in BEGINS {
        for local_gate in [false, true] {
            let f = fixture(local_gate, PAST, vec![other()]);
            let before = counts(&f);
            assert!(!begin(&f), "local_gate={local_gate}");
            assert_eq!(counts(&f), before, "local_gate={local_gate}");
        }
    }
}

#[test]
fn unexpired_temporary_authorization_launches() {
    for begin in BEGINS {
        for local_gate in [false, true] {
            let f = fixture(local_gate, FUTURE, vec![other()]);
            assert!(begin(&f), "local_gate={local_gate}");
            assert!(counts(&f).pending.is_some());
        }
    }
}

#[test]
fn restored_authorization_is_checked_against_model_list() {
    for begin in BEGINS {
        // 還原後不含 builder：拒絕且沒有寫入。
        let f = fixture(false, PAST, vec![other()]);
        restore_expired_authorization(&f.connection, &f.claim, 3, PAST).unwrap();
        let before = counts(&f);
        assert!(!begin(&f));
        assert_eq!(counts(&f), before);

        // 還原後含 builder：可啟動。
        let f = fixture(false, PAST, vec![builder_model()]);
        restore_expired_authorization(&f.connection, &f.claim, 3, PAST).unwrap();
        assert!(begin(&f));
        assert!(counts(&f).pending.is_some());

        // local gate 不受名單限制。
        let f = fixture(true, PAST, vec![other()]);
        restore_expired_authorization(&f.connection, &f.claim, 3, PAST).unwrap();
        assert!(begin(&f));
        assert!(counts(&f).pending.is_some());
    }
}
