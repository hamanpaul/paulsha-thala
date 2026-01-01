//! M6 b0freeze-a：Ready job 預留後策略啟用／授權修訂的序號判定。
use std::collections::BTreeSet;
use thala_domain::authorization::AgentModel;
use thala_domain::budget::{LedgerEntry, LedgerKind, Units};
use thala_domain::digest::Digest;
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{
    BudgetId, JobId, LedgerEntryId, NonEmptyString, ReservationId, Seq, StageId,
};
use thala_domain::job::{
    ready_reselect_reason, InputManifest, Job, JobRef, JobState, ReadyReselectReason, Shell,
};
use thala_domain::persona::Persona;
use thala_domain::resource::{SubscriptionAvailability, SubscriptionReservationRecord};
use thala_domain::scheduling::{
    candidate_order_facts, order_candidates, policy_eligibility, ProfileNameKind,
    SchedulingActivationRecord, SchedulingPolicyRecord, SchedulingPolicyVersionRecord,
    SchedulingSelectionFacts,
};
use thala_testkit::builders::ClaimFactsBuilder;

const RESERVED: u64 = 10;

fn jref(name: &str) -> JobRef {
    JobRef {
        job: JobId::from(name),
        attempt: 1,
    }
}

fn job(name: &str, model: AgentModel) -> Job {
    Job {
        r#ref: jref(name),
        claim: "freeze".into(),
        stage: StageId::from("build"),
        persona: Persona::Builder,
        agent_model: model,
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
        reservation: ReservationId::from(format!("res-{name}")),
        generation: 0,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: true,
    }
}

fn codex() -> AgentModel {
    AgentModel {
        harness: "codex".into(),
        model: "m".into(),
    }
}

fn pi() -> AgentModel {
    AgentModel {
        harness: "pi".into(),
        model: "api".into(),
    }
}

/// store 寫入的 Reserve 條目 job 一律為 None，以 reservation 對應 job。
fn reserve(reservation: &str, seq: u64, id: &str) -> LedgerEntry {
    LedgerEntry {
        id: LedgerEntryId::from(id),
        budget: BudgetId::from("b"),
        reservation: ReservationId::from(reservation),
        kind: LedgerKind::Reserve,
        amount: Units(1),
        job: None,
        settlement_key: None,
        seq: Seq(seq),
    }
}

fn scheduling(activated: u64) -> SchedulingSelectionFacts {
    let policy =
        SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    let supported = policy
        .models
        .iter()
        .map(|m| m.agent_model.clone())
        .collect();
    let activation = SchedulingActivationRecord {
        version: SchedulingPolicyVersionRecord {
            revision: policy.revision.clone(),
            policy_digest: policy.digest(),
            schema_version: policy.schema_version,
            policy,
            recorded_unix: 1,
            recorded_seq: Seq(1),
        },
        profile: ProfileNameKind::Balanced,
        activated_seq: Seq(activated),
        previous_activated_seq: None,
        reason: NonEmptyString::new("測試").unwrap(),
    };
    SchedulingSelectionFacts::new(activation, supported, vec![])
}

/// facts 內含該 job 與其 Reserve（序號 RESERVED），無策略、無授權修訂。
fn setup(j: &Job) -> ClaimFacts {
    let mut facts = ClaimFactsBuilder::new("freeze").build();
    facts.jobs = vec![j.clone()];
    facts.ledger = vec![reserve(j.reservation.0.as_str(), RESERVED, "r1")];
    facts.scheduling = None;
    facts.authorization_latest_seq = None;
    facts.launch_pending_jobs.clear();
    facts
}

fn reason(facts: &ClaimFacts, j: &Job) -> Option<ReadyReselectReason> {
    ready_reselect_reason(facts, j)
}

#[test]
fn policy_activated_after_reserve() {
    let j = job("a", codex());
    let mut facts = setup(&j);
    facts.scheduling = Some(scheduling(RESERVED + 1));
    assert_eq!(
        reason(&facts, &j),
        Some(ReadyReselectReason::PolicyActivated {
            activated_seq: Seq(RESERVED + 1)
        })
    );
}

#[test]
fn policy_before_or_equal_reserve_is_unchanged() {
    let j = job("a", codex());
    let mut facts = setup(&j);
    facts.scheduling = Some(scheduling(RESERVED - 1));
    assert_eq!(reason(&facts, &j), None);
    facts.scheduling = Some(scheduling(RESERVED));
    assert_eq!(reason(&facts, &j), None);
}

#[test]
fn authorization_revised_after_reserve() {
    let j = job("a", codex());
    let mut facts = setup(&j);
    facts.authorization_latest_version = 7;
    facts.authorization_latest_seq = Some(Seq(RESERVED + 2));
    assert_eq!(
        reason(&facts, &j),
        Some(ReadyReselectReason::AuthorizationRevised {
            version: 7,
            seq: Seq(RESERVED + 2)
        })
    );
    facts.authorization_latest_seq = Some(Seq(RESERVED));
    assert_eq!(reason(&facts, &j), None);
}

#[test]
fn both_changed_prefers_authorization() {
    let j = job("a", codex());
    let mut facts = setup(&j);
    facts.scheduling = Some(scheduling(RESERVED + 1));
    facts.authorization_latest_version = 3;
    facts.authorization_latest_seq = Some(Seq(RESERVED + 1));
    assert!(matches!(
        reason(&facts, &j),
        Some(ReadyReselectReason::AuthorizationRevised { version: 3, .. })
    ));
}

#[test]
fn no_policy_no_revision_is_none() {
    let j = job("a", codex());
    assert_eq!(reason(&setup(&j), &j), None);
}

#[test]
fn non_eligible_jobs_are_none() {
    let j = job("a", codex());
    let mut facts = setup(&j);
    facts.scheduling = Some(scheduling(RESERVED + 1));
    facts.authorization_latest_seq = Some(Seq(RESERVED + 1));
    assert!(reason(&facts, &j).is_some());

    let mut pending = facts.clone();
    pending.launch_pending_jobs.insert(j.r#ref.clone());
    assert_eq!(reason(&pending, &j), None);

    let mut not_current = j.clone();
    not_current.current = false;
    assert_eq!(reason(&facts, &not_current), None);

    let mut terminal = j.clone();
    terminal.state = JobState::Terminal { collected: true };
    assert_eq!(reason(&facts, &terminal), None);

    let gate = job("a", AgentModel::local_gate());
    assert_eq!(reason(&facts, &gate), None);

    let mut no_reserve = facts.clone();
    no_reserve.ledger.clear();
    assert_eq!(reason(&no_reserve, &j), None);
    let mut other_kind = facts.clone();
    other_kind.ledger[0].kind = LedgerKind::Bind;
    assert_eq!(reason(&other_kind, &j), None);
}

#[test]
fn launched_is_none() {
    let mut j = job("a", codex());
    j.state = JobState::Launched(thala_domain::job::RuntimeEnvelope {
        runtime_instance_id: "r".into(),
        pid: 2,
        process_start_time: 3,
        process_group_id: 2,
        nonce: "n".into(),
    });
    let mut facts = setup(&j);
    facts.scheduling = Some(scheduling(RESERVED + 1));
    assert_eq!(reason(&facts, &j), None);
}

#[test]
fn unrelated_facts_do_not_change_result() {
    let j = job("a", codex());
    let mut facts = setup(&j);
    facts.scheduling = Some(scheduling(RESERVED + 1));
    let expected = reason(&facts, &j);
    assert!(expected.is_some());

    // 其他 claim／job 的預留（序號較大）
    facts.ledger.push(reserve("res-other", RESERVED + 50, "r2"));
    assert_eq!(reason(&facts, &j), expected);
    // observed_seq 改變
    facts.observed_seq = Seq(9999);
    assert_eq!(reason(&facts, &j), expected);
    // 並行格數
    facts.authorization.max_concurrent_jobs_global += 5;
    facts.authorization.max_concurrent_jobs_per_subscription += 5;
    assert_eq!(reason(&facts, &j), expected);
    // 額度觀測更新（非空觀測，改變剩餘額度與重置時間）
    facts.resources.subscriptions = vec![availability(80)];
    facts.resources.subscription_reservations = vec![sub_reservation("other", 3)];
    assert_eq!(reason(&facts, &j), expected);
    facts.resources.subscriptions = vec![availability(5)];
    assert_eq!(reason(&facts, &j), expected);
    // 輪替位置（其他 claim 的訂閱預留序號改變）
    facts.resources.subscription_reservations = vec![sub_reservation("other", RESERVED + 80)];
    assert_eq!(reason(&facts, &j), expected);

    // 沒有策略／授權切換時，上述輸入單獨不會造成重選
    facts.scheduling = None;
    assert_eq!(reason(&facts, &j), None);
    facts.resources.subscriptions = vec![availability(80)];
    facts.resources.subscription_reservations = vec![sub_reservation("other", 3)];
    facts.observed_seq = Seq(1);
    assert_eq!(reason(&facts, &j), None);
}

fn availability(remaining: u8) -> SubscriptionAvailability {
    SubscriptionAvailability {
        subscription: "sub-a".into(),
        agent_model: sonnet(),
        weekly_remaining_pct: Some(remaining),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: Some(1000 + u64::from(remaining)),
        five_hour_reset_unix: None,
        observed_unix: Some(u64::from(remaining)),
        valid_until_unix: None,
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
    }
}

fn sub_reservation(name: &str, seq: u64) -> SubscriptionReservationRecord {
    SubscriptionReservationRecord {
        subscription: "sub-a".into(),
        job: jref(name),
        slot: true,
        quota_pct: 10,
        reserved_seq: Seq(seq),
        released_seq: None,
    }
}

fn sonnet() -> AgentModel {
    AgentModel {
        harness: "claude".into(),
        model: "claude-sonnet-5-5".into(),
    }
}

/// 目前策略仍會選中同一模型，預留後啟用仍必須回報原因（不可因綁定相同而略過）。
#[test]
fn policy_activated_even_when_policy_still_selects_same_model() {
    let j = job("a", sonnet());
    let mut facts = setup(&j);
    facts.resources.subscriptions = vec![availability(80)];
    let selection = scheduling(RESERVED + 1);
    // 證明：策略對此 builder 模型合格，且排序後首選就是同一模型。
    policy_eligibility(&selection, Persona::Builder, &j.agent_model).expect("策略仍接受該模型");
    facts.scheduling = Some(selection);
    let stage = thala_domain::plan::Stage {
        id: j.stage.clone(),
        persona: Persona::Builder,
        inputs: vec![],
        outputs: vec![],
        required_skill_digests: BTreeSet::new(),
        required_skill_names: BTreeSet::new(),
    };
    let order = candidate_order_facts(&facts, &stage, Persona::Builder, &j.agent_model).unwrap();
    let ordered = order_candidates(
        facts.scheduling.as_ref().unwrap(),
        Persona::Builder,
        &[order],
    );
    assert_eq!(ordered[0].agent_model, j.agent_model);
    assert_eq!(
        reason(&facts, &j),
        Some(ReadyReselectReason::PolicyActivated {
            activated_seq: Seq(RESERVED + 1)
        })
    );
}

#[test]
fn api_job_without_subscription_reserve_is_decidable() {
    let j = job("api", pi());
    let mut facts = setup(&j);
    facts.scheduling = Some(scheduling(RESERVED + 1));
    assert!(matches!(
        reason(&facts, &j),
        Some(ReadyReselectReason::PolicyActivated { .. })
    ));
}

#[test]
fn enum_serde_round_trip() {
    let cases = [
        (
            ReadyReselectReason::PolicyActivated {
                activated_seq: Seq(5),
            },
            r#"{"policy_activated":{"activated_seq":5}}"#,
        ),
        (
            ReadyReselectReason::AuthorizationRevised {
                version: 2,
                seq: Seq(6),
            },
            r#"{"authorization_revised":{"version":2,"seq":6}}"#,
        ),
    ];
    for (value, text) in cases {
        assert_eq!(serde_json::to_string(&value).unwrap(), text);
        assert_eq!(
            serde_json::from_str::<ReadyReselectReason>(text).unwrap(),
            value
        );
    }
}

/// 只有 Bind 條目帶 job，Reserve 條目 job 為 None 時仍以 reservation 判定。
#[test]
fn only_bind_entry_carries_job_still_decidable() {
    let j = job("a", codex());
    let mut facts = setup(&j);
    let mut bind = reserve("res-unrelated", RESERVED + 100, "b1");
    bind.kind = LedgerKind::Bind;
    bind.job = Some(j.r#ref.clone());
    facts.ledger.push(bind);
    assert!(facts.ledger[0].job.is_none());
    facts.scheduling = Some(scheduling(RESERVED + 1));
    assert!(matches!(
        reason(&facts, &j),
        Some(ReadyReselectReason::PolicyActivated { .. })
    ));
}

/// 同一 reservation 多筆 Reserve 時取最大序號。
#[test]
fn latest_reserve_seq_wins() {
    let j = job("a", codex());
    let mut facts = setup(&j);
    facts
        .ledger
        .push(reserve(j.reservation.0.as_str(), RESERVED + 10, "r9"));
    facts.scheduling = Some(scheduling(RESERVED + 5));
    assert_eq!(reason(&facts, &j), None);
}
