//! M6 b0freezewire：預留後的 Ready job 在有啟用策略時凍結選模；策略啟用或授權修訂才重選。
//! 以 derive_next_step 加 reconcile_pending_ready 驅動；A 為已預留的模型，B 為另一個授權模型。
use std::collections::BTreeSet;
use thala_domain::agent::{
    DiscoveryRecord, HarnessKind, LoginState, SkillSupport, UnavailableReasonKind,
};
use thala_domain::authorization::AgentModel;
use thala_domain::budget::{
    ledger_apply, Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units,
};
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{
    BudgetId, JobId, LedgerEntryId, NonEmptyString, ReservationId, Seq, StageId,
};
use thala_domain::job::{
    reconcile_pending_ready, stage_dispatch_holds, Job, JobRef, JobState, PendingReadyOutcome,
    Shell,
};
use thala_domain::next_step::{derive_next_step, Derivation, NextAction, ReadyJob};
use thala_domain::ports::DeterministicFallback;
use thala_domain::resource::SubscriptionAvailability;
use thala_domain::scheduling::{
    ProfileNameKind, SchedulingActivationRecord, SchedulingPolicyRecord,
    SchedulingPolicyVersionRecord, SchedulingSelectionFacts,
};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_testkit::builders::{facts_git_for_test, ClaimFactsBuilder};

const ACTIVATED: u64 = 1;

fn claude() -> AgentModel {
    AgentModel {
        harness: "claude".into(),
        model: "claude-sonnet-5-5".into(),
    }
}

fn codex() -> AgentModel {
    AgentModel {
        harness: "codex".into(),
        model: "gpt-6.1-terra".into(),
    }
}

fn actions_of(facts: &ClaimFacts) -> Vec<NextAction> {
    match derive_next_step(facts, &facts_git_for_test(facts), &DeterministicFallback) {
        Derivation::Continue(step) => step.actions().to_vec(),
        Derivation::Close(closure) => panic!("claim unexpectedly closed: {closure:?}"),
    }
}

fn ready_of(actions: &[NextAction]) -> Option<ReadyJob> {
    actions.iter().find_map(|action| match action {
        NextAction::ReadyJob(ready) => Some(ready.clone()),
        _ => None,
    })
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

fn observation(model: &AgentModel, weekly: u8) -> SubscriptionAvailability {
    SubscriptionAvailability {
        subscription: model.harness.clone(),
        agent_model: model.clone(),
        weekly_remaining_pct: Some(weekly),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: None,
        five_hour_reset_unix: None,
        observed_unix: Some(100),
        valid_until_unix: None,
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
    }
}

/// 沒有任何 job、有啟用策略的基底 facts；兩個模型都健康、容量充足。
fn base(with_policy: bool) -> ClaimFacts {
    let mut facts = ClaimFactsBuilder::development_m3().build();
    facts.authorization.allowed_agent_models = vec![claude(), codex()];
    facts.authorization.max_concurrent_jobs_global = 4;
    facts.authorization.max_concurrent_jobs_per_subscription = 2;
    facts.resources.running_jobs_global = 0;
    facts.resources.running_jobs_per_subscription.clear();
    facts.resources.workspace_capacity = 8;
    facts.resources.api_budget_remaining = Units(100);
    facts
        .budgets
        .retain(|budget| budget.scope != BudgetScope::Claim);
    facts.budgets.push(
        Budget::new(
            BudgetId::from("frozen-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(10),
        )
        .unwrap(),
    );
    facts.resources.subscriptions = vec![observation(&claude(), 80), observation(&codex(), 80)];
    facts.scheduling = with_policy.then(|| scheduling(ACTIVATED));
    facts
}

fn sub_mut<'a>(facts: &'a mut ClaimFacts, model: &AgentModel) -> &'a mut SubscriptionAvailability {
    facts
        .resources
        .subscriptions
        .iter_mut()
        .find(|s| s.agent_model == *model)
        .unwrap()
}

/// 在 facts 內加入 `model` 的 current Ready job 與其 Reserve（序號在 observed_seq 之後）。
fn with_ready(facts: &mut ClaimFacts, template: &ReadyJob, model: &AgentModel) -> JobRef {
    let job_ref = JobRef {
        job: JobId::from("frozen-ready"),
        attempt: template.attempt,
    };
    let reservation = ReservationId::from("frozen-reservation");
    facts.jobs.push(Job {
        r#ref: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: template.stage.clone(),
        persona: template.persona,
        agent_model: model.clone(),
        shell: Shell::Bash,
        stage_contract_digest: template.stage_contract_digest,
        input: template.input.clone(),
        reservation: reservation.clone(),
        generation: 0,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: true,
    });
    let budget = facts
        .budgets
        .iter()
        .find(|b| b.scope == BudgetScope::Claim)
        .unwrap()
        .clone();
    for (offset, kind) in [(1, LedgerKind::Estimate), (2, LedgerKind::Reserve)] {
        let entry = LedgerEntry {
            id: LedgerEntryId::from(format!("frozen-ledger-{offset}")),
            budget: budget.id.clone(),
            reservation: reservation.clone(),
            kind,
            amount: template.estimated_units,
            job: None,
            settlement_key: None,
            seq: Seq(facts.observed_seq.0 + offset),
        };
        ledger_apply(&budget, &facts.ledger, &entry).unwrap();
        facts.ledger.push(entry);
    }
    job_ref
}

/// 同時推導並對帳；neutral 以實際推導代替（容量中和不影響這些情境）。
fn reconcile(facts: &ClaimFacts) -> (Vec<NextAction>, PendingReadyOutcome) {
    let actions = actions_of(facts);
    let outcome = reconcile_pending_ready(facts, &actions, &actions);
    (actions, outcome)
}

/// 取得（沒有 job 時）基底推導會選的模型與 ReadyJob。
fn baseline(facts: &ClaimFacts) -> ReadyJob {
    ready_of(&actions_of(facts)).expect("基底應推導出 ReadyJob")
}

struct Setup {
    facts: ClaimFacts,
    job: JobRef,
    /// 沒有 job 時基底選中的模型（B）。
    preferred: AgentModel,
    /// 已預留的模型（A）。
    held: AgentModel,
}

/// A 已預留；基底（無 job）偏向 B。`mutate` 在建立 job 之前調整環境，
/// 並回傳是否預期基底仍選中 B（為 false 表示該情境只驗證沿用 A）。
fn setup_rotated(mutate: impl Fn(&mut ClaimFacts, &AgentModel)) -> Setup {
    let healthy = base(true);
    let template = baseline(&healthy);
    let preferred = template.agent_model.clone();
    let held = if preferred == claude() {
        codex()
    } else {
        claude()
    };
    let mut facts = healthy;
    mutate(&mut facts, &held);
    // 沒有 job 時，輪替／縮格後的基底不會選 A，證明沒有凍結就會改選。
    let unfrozen = ready_of(&actions_of(&facts));
    assert_ne!(
        unfrozen.as_ref().map(|r| &r.agent_model),
        Some(&held),
        "沒有凍結時不應選 A"
    );
    let job = with_ready(&mut facts, &template, &held);
    Setup {
        facts,
        job,
        preferred,
        held,
    }
}

fn assert_kept(setup: &Setup) {
    let (actions, outcome) = reconcile(&setup.facts);
    assert_eq!(outcome.keep_pending, vec![setup.job.clone()]);
    assert!(outcome.supersede.is_empty(), "{outcome:?}");
    assert!(outcome.dispatch.is_empty(), "{outcome:?}");
    let ready = ready_of(&actions).expect("凍結的 stage 仍產生 ReadyJob");
    assert_eq!(ready.agent_model, setup.held);
    assert_ne!(setup.held, setup.preferred);
}

#[test]
fn rotation_towards_b_keeps_a() {
    let setup = setup_rotated(|_, _| {});
    assert_kept(&setup);
}

#[test]
fn shrunk_subscription_slots_keep_a() {
    // A 原本 2 格，另一個 claim 占 1 格；策略把 A 縮為 1 格後 A 看起來滿格。
    let setup = setup_rotated(|facts, held| {
        facts
            .resources
            .running_jobs_per_subscription
            .insert(held.harness.clone(), 1);
        facts.resources.policy_slot_caps = vec![(held.clone(), 1)];
        facts.resources.running_jobs_global = 1;
    });
    assert_kept(&setup);
}

#[test]
fn quota_below_guard_line_or_reserve_floor_keeps_a() {
    // 預留 5% 後，剩餘 10% 觸及這裡設定的守門線，剩餘 7% 則低於共用下限。
    for weekly in [15, 12] {
        let setup = setup_rotated(|facts, held| {
            let scheduling = facts.scheduling.as_mut().unwrap();
            scheduling
                .policy
                .subscriptions
                .get_mut(&held.harness)
                .unwrap()
                .max_used_pct = Some(90);
            scheduling.policy_digest = scheduling.policy.digest();
            sub_mut(facts, held).weekly_remaining_pct = Some(weekly);
        });
        assert_kept(&setup);
    }
}

#[test]
fn rate_limited_a_keeps_a() {
    let setup =
        setup_rotated(|facts, held| sub_mut(facts, held).rate_limited_retry_after_secs = Some(60));
    assert_kept(&setup);
}

#[test]
fn global_full_keeps_a() {
    let setup = setup_rotated(|facts, _| {
        facts.resources.running_jobs_global = 4;
    });
    // 全域滿格時基底推導不會是 B 的 ReadyJob，但 A 仍持有預留而不被取代。
    let (actions, outcome) = reconcile(&setup.facts);
    assert_eq!(outcome.keep_pending, vec![setup.job.clone()]);
    assert!(outcome.supersede.is_empty() && outcome.dispatch.is_empty());
    assert_eq!(ready_of(&actions).unwrap().agent_model, setup.held);
}

fn setup_same_binding() -> Setup {
    // A 就是基底偏好的模型，策略／授權切換後仍選中 A。
    let healthy = base(true);
    let template = baseline(&healthy);
    let held = template.agent_model.clone();
    let mut facts = healthy;
    let job = with_ready(&mut facts, &template, &held);
    Setup {
        facts,
        job,
        preferred: held.clone(),
        held,
    }
}

fn assert_reselected_same_model(setup: &Setup) {
    let (_, outcome) = reconcile(&setup.facts);
    assert_eq!(outcome.supersede, vec![setup.job.clone()]);
    assert!(outcome.keep_pending.is_empty());
    assert_eq!(outcome.dispatch.len(), 1);
    assert_eq!(outcome.dispatch[0].agent_model, setup.held);
}

#[test]
fn policy_reactivated_after_reserve_supersedes_same_binding() {
    let mut setup = setup_same_binding();
    // 凍結時沿用 A、不取代。
    assert_eq!(
        reconcile(&setup.facts).1.keep_pending,
        vec![setup.job.clone()]
    );
    let reserved = setup.facts.observed_seq.0 + 2;
    setup.facts.scheduling = Some(scheduling(reserved + 1));
    assert_reselected_same_model(&setup);
}

#[test]
fn authorization_revised_after_reserve_supersedes_same_binding() {
    let mut setup = setup_same_binding();
    let reserved = setup.facts.observed_seq.0 + 2;
    setup.facts.authorization_latest_version = 2;
    setup.facts.authorization_latest_seq = Some(Seq(reserved + 1));
    assert_reselected_same_model(&setup);
}

fn assert_reselected_to_b(setup: &Setup) {
    let (_, outcome) = reconcile(&setup.facts);
    assert_eq!(outcome.supersede, vec![setup.job.clone()], "{outcome:?}");
    assert!(outcome.keep_pending.is_empty());
    assert_eq!(outcome.dispatch.len(), 1);
    assert_ne!(outcome.dispatch[0].agent_model, setup.held);
}

#[test]
fn login_invalid_five_hour_exhausted_or_owner_disabled_reselects_b() {
    type Case = Box<dyn Fn(&mut ClaimFacts, &AgentModel)>;
    let cases: Vec<Case> = vec![
        Box::new(|facts, held| sub_mut(facts, held).credential_ok = false),
        Box::new(|facts, held| sub_mut(facts, held).five_hour_exhausted = true),
        Box::new(|facts, held| {
            let harness = if held.harness == "claude" {
                HarnessKind::Claude
            } else {
                HarnessKind::Codex
            };
            facts.snapshots.insert(
                SnapshotKind::AgentCapability,
                Snapshot::new(
                    SnapshotKind::AgentCapability,
                    Seq(10),
                    SnapshotBody::AgentCapability {
                        available: vec![],
                        discovered: vec![DiscoveryRecord {
                            harness,
                            cli_present: false,
                            version: None,
                            available_models: vec![],
                            login: LoginState::Unknown,
                            quota_readable: false,
                            skill_support: SkillSupport::Unknown,
                            signals: BTreeSet::new(),
                            observed_unix: 10,
                            login_failure_valid_until_unix: None,
                            unavailable_reason: Some(UnavailableReasonKind::OwnerDisabled),
                        }],
                    },
                )
                .unwrap(),
            );
        }),
    ];
    for case in cases {
        // 先以健康環境建立模板與 job，再套用故障；基底（沒有 job）不選 A 的前提另行成立。
        let healthy = base(true);
        let template = baseline(&healthy);
        let held = template.agent_model.clone();
        let mut facts = healthy;
        let job = with_ready(&mut facts, &template, &held);
        case(&mut facts, &held);
        let setup = Setup {
            facts,
            job,
            preferred: held.clone(),
            held,
        };
        assert_reselected_to_b(&setup);
    }
}

#[test]
fn changed_input_still_supersedes_a() {
    let mut setup = setup_rotated(|_, _| {});
    setup.facts.jobs[0].input.skill_list_digest = thala_domain::digest::Digest([9; 32]);
    let (_, outcome) = reconcile(&setup.facts);
    assert_eq!(outcome.supersede, vec![setup.job.clone()]);
    assert!(outcome.keep_pending.is_empty());
    assert_eq!(outcome.dispatch.len(), 1);
    // 凍結仍固定在 A（輸入照常計算，只是與預留不同）。
    assert_eq!(outcome.dispatch[0].agent_model, setup.held);
}

#[test]
fn launch_pending_is_not_superseded_and_keeps_stage_hold() {
    let mut setup = setup_same_binding();
    let reserved = setup.facts.observed_seq.0 + 2;
    setup.facts.scheduling = Some(scheduling(reserved + 1));
    setup.facts.launch_pending_jobs.insert(setup.job.clone());
    let stage: StageId = setup.facts.jobs[0].stage.clone();
    assert!(stage_dispatch_holds(&setup.facts).contains_key(&stage));
    let (_, outcome) = reconcile(&setup.facts);
    assert_eq!(outcome.keep_pending, vec![setup.job.clone()]);
    assert!(outcome.supersede.is_empty());
    assert!(outcome.dispatch.is_empty());
}

#[test]
fn launch_pending_keeps_binding_when_rotation_prefers_another_model() {
    let mut setup = setup_rotated(|_, _| {});
    setup.facts.launch_pending_jobs.insert(setup.job.clone());
    let (_, outcome) = reconcile(&setup.facts);
    assert_eq!(outcome.keep_pending, vec![setup.job]);
    assert!(outcome.supersede.is_empty());
    assert!(outcome.dispatch.is_empty());
}

#[test]
fn launch_pending_keeps_binding_after_policy_removes_model() {
    let mut setup = setup_rotated(|_, _| {});
    setup.facts.launch_pending_jobs.insert(setup.job.clone());
    let policy = setup.facts.scheduling.as_mut().unwrap();
    policy.activated_seq = Seq(setup.facts.observed_seq.0 + 3);
    policy
        .policy
        .models
        .retain(|model| model.agent_model != setup.held);
    let (_, outcome) = reconcile(&setup.facts);
    assert_eq!(outcome.keep_pending, vec![setup.job]);
    assert!(outcome.supersede.is_empty());
    assert!(outcome.dispatch.is_empty());
}

#[test]
fn launch_pending_keeps_binding_when_new_policy_still_lists_model() {
    let mut setup = setup_rotated(|_, _| {});
    setup.facts.launch_pending_jobs.insert(setup.job.clone());
    setup.facts.scheduling.as_mut().unwrap().activated_seq = Seq(setup.facts.observed_seq.0 + 3);
    let (_, outcome) = reconcile(&setup.facts);
    assert_eq!(outcome.keep_pending, vec![setup.job]);
    assert!(outcome.supersede.is_empty());
    assert!(outcome.dispatch.is_empty());
}

#[test]
fn launch_pending_keeps_binding_when_builder_minimum_rises() {
    use thala_domain::capability::CapabilityTierKind;
    let mut setup = setup_rotated(|_, _| {});
    setup.facts.launch_pending_jobs.insert(setup.job.clone());
    let policy = setup.facts.scheduling.as_mut().unwrap();
    policy.activated_seq = Seq(setup.facts.observed_seq.0 + 3);
    policy.policy.role_min_tier.builder = CapabilityTierKind::Tier3;
    let (_, outcome) = reconcile(&setup.facts);
    assert_eq!(outcome.keep_pending, vec![setup.job]);
    assert!(outcome.supersede.is_empty());
    assert!(outcome.dispatch.is_empty());
}

#[test]
fn launch_pending_keeps_binding_when_reviewer_headroom_disappears() {
    use thala_domain::capability::{
        CapabilityEvidenceKind, CapabilityTierKind as Tier, CapabilityTierSetRecord,
        ModelCapabilityRecord, ReviewerTierRuleKind,
    };
    for remove_reviewer in [true, false] {
        let mut setup = setup_rotated(|_, _| {});
        let reviewer = AgentModel {
            harness: "claude".into(),
            model: "claude-opus-5-5".into(),
        };
        setup
            .facts
            .authorization
            .allowed_agent_models
            .push(reviewer.clone());
        setup
            .facts
            .resources
            .subscriptions
            .push(observation(&reviewer, 100));
        setup.facts.resources.reviewer_tier_rule = ReviewerTierRuleKind::ReviewerAboveBuilder;
        setup.facts.resources.capability_tiers = Some(CapabilityTierSetRecord {
            revision: "test".into(),
            entries: [
                (claude(), Tier::Tier2),
                (codex(), Tier::Tier2),
                (reviewer.clone(), Tier::Tier3),
            ]
            .into_iter()
            .map(|(agent_model, tier)| ModelCapabilityRecord {
                agent_model,
                tier,
                evidence_source: CapabilityEvidenceKind::OwnerAssignment,
                evidence_revision: "test".into(),
            })
            .collect(),
        });
        setup.facts.launch_pending_jobs.insert(setup.job.clone());
        if remove_reviewer {
            let policy = setup.facts.scheduling.as_mut().unwrap();
            policy.activated_seq = Seq(setup.facts.observed_seq.0 + 3);
            policy
                .policy
                .models
                .retain(|model| model.agent_model != reviewer);
        } else {
            sub_mut(&mut setup.facts, &reviewer).weekly_remaining_pct = Some(15);
        }
        let mut unfrozen = setup.facts.clone();
        unfrozen.jobs.clear();
        unfrozen.launch_pending_jobs.clear();
        assert_ne!(
            ready_of(&actions_of(&unfrozen)).map(|ready| ready.agent_model),
            Some(setup.held.clone())
        );
        let (_, outcome) = reconcile(&setup.facts);
        assert_eq!(outcome.keep_pending, vec![setup.job]);
        assert!(outcome.supersede.is_empty());
        assert!(outcome.dispatch.is_empty());
    }
}

#[test]
fn launch_pending_login_failure_still_supersedes() {
    let mut setup = setup_rotated(|_, _| {});
    setup.facts.launch_pending_jobs.insert(setup.job.clone());
    sub_mut(&mut setup.facts, &setup.held).credential_ok = false;
    let (_, outcome) = reconcile(&setup.facts);
    assert_eq!(outcome.supersede, vec![setup.job]);
    assert!(outcome.dispatch.is_empty());
}

#[test]
fn without_policy_rotation_and_revision_behave_as_before() {
    let healthy = base(false);
    let template = baseline(&healthy);
    let preferred = template.agent_model.clone();
    let other = if preferred == claude() {
        codex()
    } else {
        claude()
    };

    // 已預留的模型與推導不同：沒有策略就沒有凍結，照舊取代。
    let mut rotated = healthy.clone();
    let job = with_ready(&mut rotated, &template, &other);
    let (_, outcome) = reconcile(&rotated);
    assert_eq!(outcome.supersede, vec![job.clone()]);
    assert_eq!(outcome.dispatch.len(), 1);
    assert_eq!(outcome.dispatch[0].agent_model, preferred);

    // 授權修訂不會讓綁定相同的 Ready 被取代。
    let mut revised = healthy;
    let job = with_ready(&mut revised, &template, &preferred);
    let reserved = revised.observed_seq.0 + 2;
    revised.authorization_latest_version = 2;
    revised.authorization_latest_seq = Some(Seq(reserved + 1));
    let (_, outcome) = reconcile(&revised);
    assert_eq!(outcome.keep_pending, vec![job]);
    assert!(outcome.supersede.is_empty() && outcome.dispatch.is_empty());
}

/// pi 預留後 pi 被停派：不再凍結，回到原選模流程（對帳取代，不 keep_pending）。
#[test]
fn pi_reserved_then_dispatch_disabled_is_not_frozen() {
    let pi = AgentModel {
        harness: "pi".to_string(),
        model: "claude-sonnet-5-5".to_string(),
    };
    let mut healthy = base(true);
    healthy.authorization.allowed_agent_models.push(pi.clone());
    healthy.authorization.api_fallback =
        thala_domain::authorization::ApiFallback::AllowedAfterSubscriptions;
    let template = baseline(&healthy);
    let mut facts = healthy;
    let job = with_ready(&mut facts, &template, &pi);
    let (_, outcome) = reconcile(&facts);
    assert_eq!(
        outcome.keep_pending,
        vec![job.clone()],
        "未停派時凍結 pi：{outcome:?}"
    );
    facts
        .scheduling
        .as_mut()
        .unwrap()
        .dispatch_disabled_harnesses
        .push("pi".to_string());
    let (actions, outcome) = reconcile(&facts);
    assert!(outcome.keep_pending.is_empty(), "{outcome:?}");
    assert_ne!(
        ready_of(&actions).map(|r| r.agent_model),
        Some(pi),
        "停派的 pi 不得沿用"
    );
}
