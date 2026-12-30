//! M6 b0authexpc：授權版本來源（authorization_revisions）的載入與取消判定。
use thala_domain::agent::cancel_targets;
use thala_domain::authorization::Authorization;
use thala_domain::authorization::{
    AgentModel, AuthorizationExpiryRecord, AuthorizationRestoreKind,
};
use thala_domain::facts::{AuthorizationRevisionSourceKind as Source, ClaimFacts};
use thala_domain::job::{CancelReason, JobIsolation, RuntimeEnvelope};
use thala_store::facts::load_claim_facts;
use thala_store::write::{
    begin_launch, dispatch_job, insert_authorization_version, launch_job,
    restore_expired_authorization, AuthorizationRestoreOutcome,
};
use thala_testkit::builders::{builder_model, write_expiring_authorization_fixture};

mod common;
use common::m3::{dispatch_record, seeded_m3};

fn model(name: &str) -> AgentModel {
    AgentModel {
        harness: "codex".into(),
        model: name.into(),
    }
}

fn explicit(base: &Authorization, version: u32, models: Vec<AgentModel>) -> Authorization {
    let mut authorization = base.clone();
    authorization.version = version;
    authorization.allowed_agent_models = models;
    authorization.cancel_running_on_tighten = true;
    authorization.expiry = None;
    authorization
}

// begin_launch 使用系統時鐘，期限放在很遠的未來。
const EXPIRES_AT: u64 = 4_000_000_000;

fn temporary(
    base: &Authorization,
    version: u32,
    models: Vec<AgentModel>,
    restore: u32,
) -> Authorization {
    let mut authorization = explicit(base, version, models);
    authorization.expiry = Some(AuthorizationExpiryRecord {
        expires_at_unix: EXPIRES_AT,
        restore: AuthorizationRestoreKind::Version(restore),
    });
    authorization
}

/// 實際派工（Reserve 條目）、begin_launch、launch_job，回傳 job 的 ref。
fn dispatch_and_launch(
    connection: &rusqlite::Connection,
    facts: &ClaimFacts,
    budget: &thala_domain::budget::Budget,
    name: &str,
) {
    let record = dispatch_record(facts, budget, name, 1);
    dispatch_job(connection, &record, 8, 10).unwrap();
    assert!(begin_launch(connection, &record.job.r#ref, JobIsolation::UidSeparated).unwrap());
    let envelope = RuntimeEnvelope {
        runtime_instance_id: format!("runtime-{name}"),
        pid: 301,
        process_start_time: 302,
        process_group_id: 303,
        nonce: format!("nonce-{name}"),
    };
    launch_job(connection, &record.job.r#ref, &envelope, 12).unwrap();
}

fn cancels(facts: &ClaimFacts) -> bool {
    assert!(facts.jobs.iter().any(|job| job.current));
    !cancel_targets(
        facts,
        CancelReason::AuthorizationTightened,
        JobIsolation::UidSeparated,
    )
    .is_empty()
}

fn sources(facts: &ClaimFacts) -> Vec<(u32, Source)> {
    facts
        .authorization_revisions
        .iter()
        .map(|record| (record.authorization.version, record.source))
        .collect()
}

#[test]
fn restore_marks_sources_and_later_identical_revision_cancels() {
    let (connection, facts, budget) = seeded_m3(2);
    let id = facts.claim.id.clone();
    let b = builder_model();
    // v2 不含 B；v3 暫時加入 B（到期還原 v2）；B 在 v3 之後派工、啟動。
    let v2 = explicit(&facts.authorization, 2, vec![model("a")]);
    insert_authorization_version(&connection, &id, 2, &v2).unwrap();
    let v3 = temporary(&v2, 3, vec![model("a"), b.clone()], 2);
    write_expiring_authorization_fixture(&connection, &id, &v3).unwrap();
    dispatch_and_launch(&connection, &facts, &budget, "revisions-b");

    // 還原前：清單為空，JSON 沒有這個欄位。
    let before = load_claim_facts(&connection, &id).unwrap();
    assert!(before.authorization_revisions.is_empty());
    assert!(!serde_json::to_string(&before)
        .unwrap()
        .contains("authorization_revisions"));

    assert_eq!(
        restore_expired_authorization(&connection, &id, 3, EXPIRES_AT).unwrap(),
        AuthorizationRestoreOutcome::Restored(4)
    );
    let after = load_claim_facts(&connection, &id).unwrap();
    assert_eq!(
        sources(&after),
        vec![
            (1, Source::Explicit),
            (2, Source::Explicit),
            (3, Source::Explicit),
            (4, Source::Automatic)
        ]
    );
    assert!(!cancels(&after));

    // owner 以相同內容寫入下一版：明確撤銷。
    let same = explicit(&v2, 5, vec![model("a")]);
    insert_authorization_version(&connection, &id, 5, &same).unwrap();
    let revised = load_claim_facts(&connection, &id).unwrap();
    assert_eq!(
        revised.authorization_revisions.last().unwrap().source,
        Source::Explicit
    );
    assert!(cancels(&revised));
}

#[test]
fn skipped_expiry_keeps_list_empty_and_later_restore_does_not_lift_revocation() {
    let (connection, facts, budget) = seeded_m3(2);
    let id = facts.claim.id.clone();
    let b = builder_model();
    // v2 暫時版本仍含 B；B 在 v2 之後預留並啟動。
    let v2 = temporary(&facts.authorization, 2, vec![model("a"), b.clone()], 1);
    write_expiring_authorization_fixture(&connection, &id, &v2).unwrap();
    dispatch_and_launch(&connection, &facts, &budget, "revoked-b");
    // 預留之後 owner 明確撤銷 B（v3）；v2 到期時最新版本已不是它，只記略過。
    let v3 = explicit(&facts.authorization, 3, vec![model("a")]);
    insert_authorization_version(&connection, &id, 3, &v3).unwrap();
    assert_eq!(
        restore_expired_authorization(&connection, &id, 2, EXPIRES_AT).unwrap(),
        AuthorizationRestoreOutcome::Skipped(3)
    );
    let skipped = load_claim_facts(&connection, &id).unwrap();
    assert!(skipped.authorization_revisions.is_empty());
    assert!(cancels(&skipped));

    // 之後再有不含 B 的暫時授權並還原：Automatic 版本不得解除撤銷。
    let v4 = temporary(&v3, 4, vec![model("a"), model("c")], 3);
    write_expiring_authorization_fixture(&connection, &id, &v4).unwrap();
    assert_eq!(
        restore_expired_authorization(&connection, &id, 4, EXPIRES_AT).unwrap(),
        AuthorizationRestoreOutcome::Restored(5)
    );
    let restored = load_claim_facts(&connection, &id).unwrap();
    assert_eq!(
        restored.authorization_revisions.last().unwrap().source,
        Source::Automatic
    );
    assert!(cancels(&restored));
}

#[test]
fn revisions_require_a_matching_version_and_stop_before_later_broken_json() {
    let (conn, facts, _) = seeded_m3(2);
    let id = &facts.claim.id;
    conn.execute(
        "INSERT INTO scheduling_events(kind, input_digest, reason, claim_id, detail_json, recorded_unix, recorded_seq)
         VALUES ('authorization_restored', ?1, 'restore', ?2, '{}', 0, 1)",
        rusqlite::params!["a".repeat(64), id.as_ref()],
    )
    .unwrap();
    let change = |name: &str, content: &str| {
        conn.execute(
            "INSERT INTO decisions(decision_id, claim_id, kind, content_json, created_seq)
             VALUES (?1, ?2, 'authorization_changed', ?3, 2)",
            rusqlite::params![name, id.as_ref(), content],
        )
        .unwrap();
    };
    let revisions = || thala_store::facts::load_authorization_revisions(&conn, id);

    // 還原事件和變更決定都沒有指定版本。
    change("no-version", "{}");
    let records = revisions().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].source, Source::Explicit);

    // 沿用 SQLite 將文字與整數版本比較的規則，第一個命中後就停止。
    change("match", r#"{"authorization_changed":{"version":"01"}}"#);
    let matched = revisions().unwrap();
    assert_eq!(matched[0].source, Source::Automatic);
    change("broken", "{");
    assert_eq!(revisions().unwrap(), matched);

    // 下一個版本沒有提早命中，仍須回報 JSON 損壞。
    let v2 = explicit(&facts.authorization, 2, vec![model("a")]);
    insert_authorization_version(&conn, id, 2, &v2).unwrap();
    assert!(revisions()
        .unwrap_err()
        .to_string()
        .contains("malformed JSON"));
}

#[test]
fn automatic_revision_after_expiry_does_not_request_dispatch() {
    let (conn, facts, _) = seeded_m3(2);
    let id = &facts.claim.id;
    let v2 = temporary(&facts.authorization, 2, vec![builder_model()], 1);
    write_expiring_authorization_fixture(&conn, id, &v2).unwrap();
    assert_eq!(
        restore_expired_authorization(&conn, id, 2, EXPIRES_AT).unwrap(),
        AuthorizationRestoreOutcome::Restored(3)
    );
    let restored = load_claim_facts(&conn, id).unwrap();
    assert!(restored.authorization_latest_automatic);
    let mut revised = restored.latest_authorization.unwrap();
    revised.version += 1;
    insert_authorization_version(&conn, id, revised.version, &revised).unwrap();
    assert!(
        !load_claim_facts(&conn, id)
            .unwrap()
            .authorization_latest_automatic
    );
}
