//! M6 b0authexpc：授權到期還原後，取消判定依預留時凍結的版本與明確修訂決定。
use std::collections::BTreeSet;
use thala_domain::agent::{cancel_targets, launch_recheck_for, launching_frozen_revision};
use thala_domain::authorization::{
    AgentModel, Authorization, AuthorizationExpiryRecord, AuthorizationRestoreKind,
};
use thala_domain::budget::{LedgerEntry, LedgerKind, Units};
use thala_domain::digest::Digest;
use thala_domain::facts::{
    AuthorizationRevisionRecord, AuthorizationRevisionSourceKind as Source, ClaimFacts,
};
use thala_domain::ids::{BudgetId, JobId, LedgerEntryId, ReservationId, Seq, StageId};
use thala_domain::job::{
    CancelReason, InputManifest, Job, JobIsolation, JobRef, JobState, RuntimeEnvelope, Shell,
};
use thala_domain::persona::Persona;
use thala_testkit::builders::ClaimFactsBuilder;

const RESERVED: u64 = 10;

fn model(name: &str) -> AgentModel {
    AgentModel {
        harness: "codex".into(),
        model: name.into(),
    }
}

fn running_job(name: &str, m: AgentModel) -> Job {
    Job {
        r#ref: JobRef {
            job: JobId::from(name),
            attempt: 1,
        },
        claim: "cancel".into(),
        stage: StageId::from("build"),
        persona: Persona::Builder,
        agent_model: m,
        shell: Shell::Bash,
        stage_contract_digest: Digest([2; 32]),
        input: InputManifest {
            skill_list_digest: Digest([1; 32]),
            required_skill_digests: BTreeSet::new(),
            seed_inputs: Default::default(),
            candidate_input: None,
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
            child_inputs: Default::default(),
        },
        reservation: ReservationId::from("res-job"),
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
    }
}

fn auth(models: &[&str], cancel: bool, same_uid: bool) -> Authorization {
    let mut a = ClaimFactsBuilder::new("cancel").build().authorization;
    a.allowed_agent_models = models.iter().map(|m| model(m)).collect();
    a.cancel_running_on_tighten = cancel;
    a.same_uid_opt_in = same_uid;
    a
}

fn rev(seq: u64, source: Source, models: &[&str]) -> AuthorizationRevisionRecord {
    AuthorizationRevisionRecord {
        seq: Seq(seq),
        source,
        authorization: auth(models, true, true),
    }
}

fn facts_with(
    latest: Authorization,
    revisions: Vec<AuthorizationRevisionRecord>,
    reserve: bool,
) -> ClaimFacts {
    let job = running_job("b", model("b"));
    let mut facts = ClaimFactsBuilder::new("cancel").build();
    facts.latest_authorization = Some(latest);
    facts.authorization_revisions = revisions;
    facts.ledger = if reserve {
        vec![LedgerEntry {
            id: LedgerEntryId::from("r1"),
            budget: BudgetId::from("b"),
            reservation: job.reservation.clone(),
            kind: LedgerKind::Reserve,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(RESERVED),
        }]
    } else {
        Vec::new()
    };
    facts.jobs = vec![job];
    facts
}

fn cancels(facts: &ClaimFacts, iso: JobIsolation) -> bool {
    !cancel_targets(facts, CancelReason::AuthorizationTightened, iso).is_empty()
}

fn cancelled(latest: &[&str], revisions: Vec<AuthorizationRevisionRecord>) -> bool {
    let facts = facts_with(auth(latest, true, true), revisions, true);
    cancels(&facts, JobIsolation::UidSeparated)
}

#[test]
fn restore_alone_does_not_cancel() {
    // {A} → {A,B} 時預留 → 還原 {A}
    assert!(!cancelled(
        &["a"],
        vec![
            rev(5, Source::Explicit, &["a"]),
            rev(8, Source::Explicit, &["a", "b"]),
            rev(20, Source::Automatic, &["a"]),
        ]
    ));
}

#[test]
fn two_temporary_authorizations_keep_middle_one() {
    assert!(!cancelled(
        &["a"],
        vec![
            rev(5, Source::Explicit, &["a"]),
            rev(8, Source::Explicit, &["a", "b"]),
            rev(20, Source::Automatic, &["a"]),
            rev(30, Source::Explicit, &["a", "b"]),
            rev(40, Source::Automatic, &["a"]),
            rev(50, Source::Automatic, &["a"]),
        ]
    ));
}

#[test]
fn explicit_without_cancel_flag_then_restore_does_not_cancel() {
    let mut revisions = vec![
        rev(5, Source::Explicit, &["a"]),
        rev(8, Source::Explicit, &["a", "b"]),
        rev(20, Source::Automatic, &["a"]),
    ];
    revisions.push(AuthorizationRevisionRecord {
        seq: Seq(30),
        source: Source::Explicit,
        authorization: auth(&["a"], false, true),
    });
    revisions.push(rev(40, Source::Automatic, &["a"]));
    assert!(!cancelled(&["a"], revisions));
}

#[test]
fn latest_containing_model_never_cancels() {
    assert!(!cancelled(
        &["a", "b"],
        vec![
            rev(5, Source::Explicit, &["a"]),
            rev(8, Source::Explicit, &["a", "b"]),
            rev(30, Source::Explicit, &["a", "b"]),
        ]
    ));
}

#[test]
fn explicit_revision_after_restore_cancels_even_after_next_restore() {
    for explicit in [&["a"][..], &["a", "c"][..]] {
        let mut revisions = vec![
            rev(5, Source::Explicit, &["a"]),
            rev(8, Source::Explicit, &["a", "b"]),
            rev(20, Source::Automatic, &["a"]),
            rev(30, Source::Explicit, explicit),
        ];
        assert!(cancelled(&["a"], revisions.clone()));
        revisions.push(rev(40, Source::Explicit, &["a", "b"]));
        revisions.push(rev(50, Source::Automatic, &["a"]));
        // 最近一次明確修訂為 40 的暫時版本，仍含 B；撤銷在之前，凍結基準以最大者為準。
        assert!(!cancelled(&["a"], revisions));
    }
}

#[test]
fn later_restore_after_explicit_revocation_still_cancels() {
    let revisions = vec![
        rev(5, Source::Explicit, &["a"]),
        rev(8, Source::Explicit, &["a", "b"]),
        rev(20, Source::Automatic, &["a"]),
        rev(30, Source::Explicit, &["a"]),
        rev(40, Source::Automatic, &["a"]),
    ];
    assert!(cancelled(&["a"], revisions));
}

#[test]
fn revocation_before_restore_cancels() {
    // B 在 {A,B} 預留 → 明確 {A}（12）→ 暫時 {A,C}（15）→ 還原 {A}
    let revisions = vec![
        rev(5, Source::Explicit, &["a"]),
        rev(8, Source::Explicit, &["a", "b"]),
        rev(12, Source::Explicit, &["a"]),
        rev(15, Source::Explicit, &["a", "c"]),
        rev(20, Source::Automatic, &["a"]),
    ];
    assert!(cancelled(&["a"], revisions));
}

#[test]
fn frozen_version_without_model_cancels() {
    let revisions = vec![
        rev(5, Source::Explicit, &["a"]),
        rev(20, Source::Automatic, &["a"]),
    ];
    assert!(cancelled(&["a"], revisions));
}

#[test]
fn explicit_revocation_without_cancel_flag_does_not_cancel() {
    let mut latest = auth(&["a"], false, true);
    latest.cancel_running_on_tighten = false;
    let revisions = vec![
        rev(5, Source::Explicit, &["a"]),
        rev(8, Source::Explicit, &["a", "b"]),
        rev(20, Source::Automatic, &["a"]),
        AuthorizationRevisionRecord {
            seq: Seq(30),
            source: Source::Explicit,
            authorization: latest.clone(),
        },
    ];
    let facts = facts_with(latest, revisions, true);
    assert!(!cancels(&facts, JobIsolation::UidSeparated));
}

#[test]
fn empty_list_or_missing_reservation_looks_at_latest_only() {
    let facts = facts_with(auth(&["a"], true, true), Vec::new(), true);
    assert!(cancels(&facts, JobIsolation::UidSeparated));
    let revisions = vec![
        rev(5, Source::Explicit, &["a", "b"]),
        rev(20, Source::Automatic, &["a"]),
    ];
    let facts = facts_with(auth(&["a"], true, true), revisions, false);
    assert!(cancels(&facts, JobIsolation::UidSeparated));
}

#[test]
fn parent_revision_decides_for_child() {
    let base = |parent: &[&str]| {
        vec![
            rev(5, Source::Explicit, &["a"]),
            rev(8, Source::Explicit, &["a", "b"]),
            rev(20, Source::Automatic, &["a"]),
            rev(25, Source::Parent, parent),
        ]
    };
    assert!(!cancelled(&["a"], base(&["a", "b"])));
    assert!(cancelled(&["a"], base(&["a"])));
    // 本 claim 還原後已明確撤銷 B，後來含 B 的 Parent 版本不抵銷。
    let mut revoked = base(&["a", "b"]);
    revoked.push(rev(22, Source::Explicit, &["a"]));
    revoked.sort_by_key(|r| r.seq);
    // 明確撤銷（22）早於 Parent（25）：Parent 含 B → 乙不要求取消，但甲要求 → 取消。
    assert!(cancelled(&["a"], revoked));
}

#[test]
fn same_uid_opt_in_only_in_temporary() {
    let temp_true = |seq, src| AuthorizationRevisionRecord {
        seq: Seq(seq),
        source: src,
        authorization: auth(&["a", "b"], true, true),
    };
    let restored = |same_uid| AuthorizationRevisionRecord {
        seq: Seq(20),
        source: Source::Automatic,
        authorization: auth(&["a", "b"], true, same_uid),
    };
    let first = AuthorizationRevisionRecord {
        seq: Seq(5),
        source: Source::Explicit,
        authorization: auth(&["a", "b"], true, false),
    };
    // 暫時授權開啟 same_uid_opt_in，還原為假：不取消。
    let revisions = vec![
        first.clone(),
        temp_true(8, Source::Explicit),
        restored(false),
    ];
    let facts = facts_with(auth(&["a", "b"], true, false), revisions, true);
    assert!(!cancels(&facts, JobIsolation::SameUidOptIn));
    // 還原後再明確修訂為假。
    let revisions = vec![
        first,
        temp_true(8, Source::Explicit),
        restored(false),
        AuthorizationRevisionRecord {
            seq: Seq(30),
            source: Source::Explicit,
            authorization: auth(&["a", "b"], true, false),
        },
    ];
    let facts = facts_with(auth(&["a", "b"], true, false), revisions, true);
    assert!(cancels(&facts, JobIsolation::SameUidOptIn));
    assert!(!cancels(&facts, JobIsolation::UidSeparated));
}

#[test]
fn other_reasons_are_unchanged() {
    let mut facts = facts_with(
        auth(&["a"], true, true),
        vec![
            rev(5, Source::Explicit, &["a", "b"]),
            rev(20, Source::Automatic, &["a"]),
        ],
        true,
    );
    assert!(cancel_targets(&facts, CancelReason::Timeout, JobIsolation::UidSeparated).is_empty());
    assert!(cancel_targets(
        &facts,
        CancelReason::StaleAttempt,
        JobIsolation::UidSeparated
    )
    .is_empty());
    facts.jobs[0].current = false;
    assert_eq!(
        cancel_targets(
            &facts,
            CancelReason::StaleAttempt,
            JobIsolation::UidSeparated
        )
        .len(),
        1
    );
    assert!(cancel_targets(
        &facts,
        CancelReason::ClaimRejected,
        JobIsolation::UidSeparated
    )
    .is_empty());
}

// ---- b0authexpd：啟動中的 job 凍結版本與到期複查 ----

fn vrev(
    version: u32,
    seq: u64,
    source: Source,
    models: &[&str],
    same_uid: bool,
) -> AuthorizationRevisionRecord {
    let mut authorization = auth(models, true, same_uid);
    authorization.version = version;
    AuthorizationRevisionRecord {
        seq: Seq(seq),
        source,
        authorization,
    }
}

/// 預留與啟動的 job 用 B，launch pending；最新版本由最後一筆紀錄決定。
fn launching_facts(revisions: Vec<AuthorizationRevisionRecord>) -> ClaimFacts {
    let latest = revisions.last().map(|r| r.authorization.clone());
    let mut facts = facts_with(
        latest.clone().unwrap_or_else(|| auth(&["a"], true, true)),
        revisions,
        true,
    );
    facts.authorization_latest_version = latest.map_or(1, |a| a.version);
    facts.jobs[0].state = JobState::Ready;
    let job_ref = facts.jobs[0].r#ref.clone();
    facts.launch_pending_jobs.insert(job_ref);
    facts
}

fn frozen_version(facts: &ClaimFacts, iso: JobIsolation) -> Option<u32> {
    launching_frozen_revision(facts, &facts.jobs[0], iso).map(|r| r.authorization.version)
}

const UID: JobIsolation = JobIsolation::UidSeparated;

#[test]
fn frozen_revision_is_the_reservation_version_after_restore() {
    let base = vec![
        vrev(1, 5, Source::Explicit, &["a"], true),
        vrev(2, 6, Source::Explicit, &["a"], true),
        vrev(3, 8, Source::Explicit, &["a", "b"], true),
    ];
    // 預留在 v3（序號 8 之後，RESERVED=10）→ 還原 v4。
    let mut revisions = base.clone();
    revisions.push(vrev(4, 20, Source::Automatic, &["a"], true));
    assert_eq!(
        frozen_version(&launching_facts(revisions.clone()), UID),
        Some(3)
    );
    // 其後再有一個 Automatic 版本，仍是 v3。
    revisions.push(vrev(5, 30, Source::Automatic, &["a"], true));
    assert_eq!(
        frozen_version(&launching_facts(revisions.clone()), UID),
        Some(3)
    );
    // 還原後明確修訂 {A}：不含 B → None，之後再還原仍是 None。
    revisions.push(vrev(6, 40, Source::Explicit, &["a"], true));
    assert_eq!(
        frozen_version(&launching_facts(revisions.clone()), UID),
        None
    );
    revisions.push(vrev(7, 50, Source::Automatic, &["a"], true));
    assert_eq!(frozen_version(&launching_facts(revisions), UID), None);
    // 預留後明確修訂仍含 B，再還原：回該明確版本。
    let mut revisions = base;
    revisions.push(vrev(4, 15, Source::Explicit, &["a", "b"], true));
    revisions.push(vrev(5, 20, Source::Automatic, &["a"], true));
    assert_eq!(frozen_version(&launching_facts(revisions), UID), Some(4));
}

#[test]
fn frozen_revision_follows_the_parent_revision_for_child_claims() {
    let with_b = vec![
        vrev(1, 5, Source::Explicit, &["a", "b"], true),
        vrev(2, 6, Source::Parent, &["a", "b"], true),
        vrev(3, 20, Source::Automatic, &["a"], true),
    ];
    assert_eq!(frozen_version(&launching_facts(with_b), UID), Some(1));
    let without_b = vec![
        vrev(1, 5, Source::Explicit, &["a", "b"], true),
        vrev(2, 6, Source::Parent, &["a"], true),
        vrev(3, 20, Source::Automatic, &["a"], true),
    ];
    assert_eq!(frozen_version(&launching_facts(without_b), UID), None);
}

#[test]
fn frozen_revision_checks_same_uid_opt_in_of_the_frozen_version() {
    let revisions = |frozen_opt_in: bool, restored_opt_in: bool| {
        vec![
            vrev(1, 5, Source::Explicit, &["a", "b"], frozen_opt_in),
            vrev(2, 20, Source::Automatic, &["a", "b"], restored_opt_in),
        ]
    };
    let same_uid = JobIsolation::SameUidOptIn;
    assert_eq!(
        frozen_version(&launching_facts(revisions(true, false)), same_uid),
        Some(1)
    );
    assert_eq!(
        frozen_version(&launching_facts(revisions(false, true)), same_uid),
        None
    );
}

#[test]
fn frozen_revision_is_none_without_launch_pending_or_basis() {
    let revisions = vec![
        vrev(1, 5, Source::Explicit, &["a", "b"], true),
        vrev(2, 20, Source::Automatic, &["a"], true),
    ];
    assert_eq!(
        frozen_version(&launching_facts(revisions.clone()), UID),
        Some(1)
    );

    let mut no_pending = launching_facts(revisions.clone());
    no_pending.launch_pending_jobs.clear();
    assert_eq!(frozen_version(&no_pending, UID), None);

    let mut not_current = launching_facts(revisions.clone());
    not_current.jobs[0].current = false;
    assert_eq!(frozen_version(&not_current, UID), None);

    let mut launched = launching_facts(revisions.clone());
    launched.jobs[0].state = running_job("b", model("b")).state;
    assert_eq!(frozen_version(&launched, UID), None);

    let mut empty = launching_facts(revisions.clone());
    empty.authorization_revisions.clear();
    assert_eq!(frozen_version(&empty, UID), None);

    let mut no_reserve = launching_facts(revisions);
    no_reserve.ledger.clear();
    assert_eq!(frozen_version(&no_reserve, UID), None);
}

#[test]
fn authorization_expiry_stops_launch_recheck() {
    const EXPIRES: u64 = 1_000;
    for restore in [
        AuthorizationRestoreKind::Version(1),
        AuthorizationRestoreKind::WithParent,
    ] {
        for gate in [false, true] {
            let mut latest = auth(&["b"], true, true);
            latest.version = 2;
            latest.expiry = Some(AuthorizationExpiryRecord {
                expires_at_unix: EXPIRES,
                restore,
            });
            let mut facts = facts_with(latest, Vec::new(), true);
            facts.jobs[0].state = JobState::Ready;
            if gate {
                facts.jobs[0].agent_model = AgentModel::local_gate();
            }
            let applies = |now| {
                launch_recheck_for(
                    &facts.jobs[0],
                    &facts,
                    true,
                    true,
                    thala_domain::agent::SkillSupport::Unknown,
                    UID,
                    true,
                    true,
                    now,
                )
                .authorization_applies
            };
            assert!(applies(EXPIRES - 1), "{restore:?} gate={gate}");
            assert!(!applies(EXPIRES), "{restore:?} gate={gate}");
        }
    }
}
