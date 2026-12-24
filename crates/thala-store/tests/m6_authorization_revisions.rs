//! M6 b0authexpc：授權版本來源（authorization_revisions）的載入與取消判定。
use thala_domain::agent::cancel_targets;
use thala_domain::authorization::{
    AgentModel, AuthorizationExpiryRecord, AuthorizationRestoreKind,
};
use thala_domain::budget::{LedgerEntry, LedgerKind, Units};
use thala_domain::facts::{AuthorizationRevisionSourceKind as Source, ClaimFacts};
use thala_domain::ids::{BudgetId, JobId, LedgerEntryId, ReservationId, Seq, StageId};
use thala_domain::job::{CancelReason, InputManifest, Job, JobIsolation, JobRef, JobState, Shell};
use thala_store::connection::open_in_memory;
use thala_store::facts::load_claim_facts;
use thala_store::write::{insert_authorization_version, restore_expired_authorization};
use thala_testkit::builders::{
    write_claim_facts_fixture, write_expiring_authorization_fixture, ClaimFactsBuilder,
};

fn model(name: &str) -> AgentModel {
    AgentModel {
        harness: "codex".into(),
        model: name.into(),
    }
}

/// 把一個執行中的 B job 與預留序號 `reserved` 放進載入的 facts。
fn with_running_b(mut facts: ClaimFacts, reserved: u64) -> ClaimFacts {
    use thala_domain::digest::Digest;
    use thala_domain::job::RuntimeEnvelope;
    let reservation = ReservationId::from("res-b");
    facts.ledger = vec![LedgerEntry {
        id: LedgerEntryId::from("r1"),
        budget: BudgetId::from("b"),
        reservation: reservation.clone(),
        kind: LedgerKind::Reserve,
        amount: Units(1),
        job: None,
        settlement_key: None,
        seq: Seq(reserved),
    }];
    facts.jobs = vec![Job {
        r#ref: JobRef {
            job: JobId::from("job-b"),
            attempt: 1,
        },
        claim: facts.claim.id.clone(),
        stage: StageId::from("build"),
        persona: thala_domain::persona::Persona::Builder,
        agent_model: model("b"),
        shell: Shell::Bash,
        stage_contract_digest: Digest([2; 32]),
        input: InputManifest {
            skill_list_digest: Digest([1; 32]),
            required_skill_digests: Default::default(),
            seed_inputs: Default::default(),
            candidate_input: None,
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
            child_inputs: Default::default(),
        },
        reservation,
        generation: 0,
        state: JobState::Launched(RuntimeEnvelope {
            runtime_instance_id: "r".into(),
            pid: 2,
            process_start_time: 3,
            process_group_id: 2,
            nonce: "n".into(),
        }),
        last_runtime_envelope: None,
        current: true,
    }];
    facts
}

fn cancels(facts: &ClaimFacts) -> bool {
    !cancel_targets(
        facts,
        CancelReason::AuthorizationTightened,
        JobIsolation::UidSeparated,
    )
    .is_empty()
}

fn created_seq(connection: &rusqlite::Connection, claim: &str, version: u32) -> u64 {
    connection
        .query_row(
            "SELECT created_seq FROM authorization WHERE claim_id = ?1 AND version = ?2",
            rusqlite::params![claim, version],
            |row| row.get(0),
        )
        .unwrap()
}

#[test]
fn restore_marks_sources_and_later_identical_revision_cancels() {
    let connection = open_in_memory().unwrap();
    let facts = ClaimFactsBuilder::new("revisions").build();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    let id = facts.claim.id.clone();
    // v1 {A}，v2 暫時 {A,B}（到期後還原 v1），B 在 v2 之後預留。
    let mut base = facts.authorization.clone();
    base.allowed_agent_models = vec![model("a")];
    base.cancel_running_on_tighten = true;
    base.version = 2;
    insert_authorization_version(&connection, &id, 2, &base).unwrap();
    let mut temporary = base.clone();
    temporary.version = 3;
    temporary.allowed_agent_models = vec![model("a"), model("b")];
    temporary.expiry = Some(AuthorizationExpiryRecord {
        expires_at_unix: 42,
        restore: AuthorizationRestoreKind::Version(2),
    });
    write_expiring_authorization_fixture(&connection, &id, &temporary).unwrap();
    let reserved = created_seq(&connection, id.as_ref(), 3);

    // 還原前：清單為空，JSON 沒有這個欄位。
    let before = load_claim_facts(&connection, &id).unwrap();
    assert!(before.authorization_revisions.is_empty());
    assert!(!serde_json::to_string(&before)
        .unwrap()
        .contains("authorization_revisions"));

    restore_expired_authorization(&connection, &id, 3, 42).unwrap();
    let after = load_claim_facts(&connection, &id).unwrap();
    let sources = after
        .authorization_revisions
        .iter()
        .map(|record| (record.authorization.version, record.source))
        .collect::<Vec<_>>();
    assert_eq!(
        sources,
        vec![
            (1, Source::Explicit),
            (2, Source::Explicit),
            (3, Source::Explicit),
            (4, Source::Automatic)
        ]
    );
    assert!(!cancels(&with_running_b(after, reserved)));

    // owner 以相同內容寫入下一版：明確撤銷。
    let mut same = base.clone();
    same.version = 5;
    insert_authorization_version(&connection, &id, 5, &same).unwrap();
    let revised = load_claim_facts(&connection, &id).unwrap();
    assert_eq!(
        revised.authorization_revisions.last().unwrap().source,
        Source::Explicit
    );
    assert!(cancels(&with_running_b(revised, reserved)));
}

#[test]
fn restore_after_revocation_does_not_lift_it() {
    let connection = open_in_memory().unwrap();
    let facts = ClaimFactsBuilder::new("revoked-first").build();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    let id = facts.claim.id.clone();
    let mut a = facts.authorization.clone();
    a.allowed_agent_models = vec![model("a")];
    a.cancel_running_on_tighten = true;
    a.version = 2;
    insert_authorization_version(&connection, &id, 2, &a).unwrap();
    let mut ab = a.clone();
    ab.version = 3;
    ab.allowed_agent_models = vec![model("a"), model("b")];
    insert_authorization_version(&connection, &id, 3, &ab).unwrap();
    let reserved = created_seq(&connection, id.as_ref(), 3);
    // 預留之後：明確撤銷 B，再寫暫時授權（只記略過或還原都不得解除撤銷）。
    let mut revoke = a.clone();
    revoke.version = 4;
    insert_authorization_version(&connection, &id, 4, &revoke).unwrap();
    let mut temporary = a.clone();
    temporary.version = 5;
    temporary.allowed_agent_models = vec![model("a"), model("c")];
    temporary.expiry = Some(AuthorizationExpiryRecord {
        expires_at_unix: 42,
        restore: AuthorizationRestoreKind::Version(4),
    });
    write_expiring_authorization_fixture(&connection, &id, &temporary).unwrap();
    restore_expired_authorization(&connection, &id, 5, 42).unwrap();
    let facts = load_claim_facts(&connection, &id).unwrap();
    assert!(!facts.authorization_revisions.is_empty());
    assert!(cancels(&with_running_b(facts, reserved)));
}
