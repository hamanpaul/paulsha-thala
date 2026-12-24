//! M6 b0neutral：builder 選模要求「較高 tier 的 reviewer 仍有額度」時，不計入本 claim 在同一個 stage
//! 已預留、尚未啟動的 job 自己的預留；其他 claim、同 claim 其他 stage 與執行中 job 的預留照舊計入。
//! 「保留」：以實際推導與 capacity_neutral_facts 推導的動作呼叫 reconcile_pending_ready，
//! keep_pending 恰為該 job，supersede 與 dispatch 都是空的。
use proptest::prelude::*;
use thala_domain::authorization::{AgentModel, IndependenceRequirement};
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};
use thala_domain::capability::{
    CapabilityEvidenceKind, CapabilityTierKind, CapabilityTierSetRecord, ModelCapabilityRecord,
    ReviewerTierRuleKind,
};
use thala_domain::evidence::EvidenceVerdict;
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{
    AcceptanceCriterionId, BudgetId, JobId, LedgerEntryId, NonEmptyString, ReservationId, Seq,
    StageId,
};
use thala_domain::job::{
    capacity_neutral_facts, reconcile_pending_ready, Job, JobRef, JobState, PendingReadyOutcome,
    Shell,
};
use thala_domain::next_step::{
    derive_next_step, BlockedReason, Derivation, NextAction, NextStep, ReadyJob,
};
use thala_domain::persona::Persona;
use thala_domain::resource::{SubscriptionAvailability, SubscriptionReservationRecord};
use thala_domain::scheduling::{
    ProfileNameKind, SchedulingActivationRecord, SchedulingPolicyRecord,
    SchedulingPolicyVersionRecord, SchedulingSelectionFacts,
};
use thala_testkit::builders::{facts_git_for_test, ClaimFactsBuilder};

fn model(harness: &str, name: &str) -> AgentModel {
    AgentModel {
        harness: harness.into(),
        model: name.into(),
    }
}

fn terra() -> AgentModel {
    model("codex", "gpt-6.1-terra")
}

fn sol() -> AgentModel {
    model("codex", "gpt-6.1-sol")
}

fn haiku() -> AgentModel {
    model("claude", "claude-haiku-5-5")
}

fn neon() -> AgentModel {
    model("agy", "gemini-4-neon-high")
}

fn tiers() -> CapabilityTierSetRecord {
    let entry = |agent_model, tier| ModelCapabilityRecord {
        agent_model,
        tier,
        evidence_source: CapabilityEvidenceKind::OwnerAssignment,
        evidence_revision: "headroom".into(),
    };
    CapabilityTierSetRecord {
        revision: "headroom".into(),
        entries: vec![
            entry(terra(), CapabilityTierKind::Tier2),
            entry(sol(), CapabilityTierKind::Tier3),
            entry(haiku(), CapabilityTierKind::Tier1),
            entry(neon(), CapabilityTierKind::Tier2),
        ],
    }
}

fn policy_selection() -> SchedulingSelectionFacts {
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
        activated_seq: Seq(2),
        previous_activated_seq: None,
        reason: NonEmptyString::new("測試").unwrap(),
    };
    SchedulingSelectionFacts::new(activation, supported, vec![])
}

fn observation(agent_model: AgentModel, weekly: u8) -> SubscriptionAvailability {
    SubscriptionAvailability {
        subscription: agent_model.harness.clone(),
        agent_model,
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

#[derive(Clone, Copy, Debug)]
struct Scn {
    policy: bool,
    fix: bool,
    second_set: bool,
    weekly: u8,
    other_claim_pct: u8,
    builder_pct: u8,
    reviewer_pct: u8,
}

impl Scn {
    fn new(policy: bool, fix: bool, second_set: bool, weekly: u8, other_claim_pct: u8) -> Self {
        Scn {
            policy,
            fix,
            second_set,
            weekly,
            other_claim_pct,
            builder_pct: 5,
            reviewer_pct: 3,
        }
    }
}

fn build_stage() -> StageId {
    StageId::from("build")
}

fn facts_for(scn: Scn) -> ClaimFacts {
    let mut facts = if scn.fix {
        ClaimFactsBuilder::new("headroom")
            .accepted_candidate("tree", "T0")
            .build()
    } else {
        ClaimFactsBuilder::development_m3().build()
    };
    facts.authorization.independence = IndependenceRequirement::None;
    facts.authorization.retry_limit = 9;
    facts.authorization.max_concurrent_jobs_global = 8;
    facts.authorization.max_concurrent_jobs_per_subscription = 4;
    facts.resources.running_jobs_global = 0;
    facts.resources.running_jobs_per_subscription.clear();
    facts.resources.workspace_capacity = 8;
    facts.resources.reviewer_tier_rule = ReviewerTierRuleKind::ReviewerAboveBuilder;
    facts.resources.capability_tiers = Some(tiers());
    facts
        .resources
        .reservation_quota_pct
        .insert(Persona::Builder, scn.builder_pct);
    facts
        .resources
        .reservation_quota_pct
        .insert(Persona::Reviewer, scn.reviewer_pct);
    facts.authorization.allowed_agent_models = vec![terra(), sol()];
    facts.resources.subscriptions = vec![
        observation(terra(), scn.weekly),
        observation(sol(), scn.weekly),
    ];
    if scn.second_set {
        facts
            .authorization
            .allowed_agent_models
            .extend([haiku(), neon()]);
        facts
            .resources
            .subscriptions
            .extend([observation(haiku(), 80), observation(neon(), 15)]);
    }
    facts
        .budgets
        .retain(|budget| budget.scope != BudgetScope::Claim);
    facts.budgets.push(
        Budget::new(
            BudgetId::from("headroom-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
    );
    if scn.fix {
        facts
            .jobs
            .iter_mut()
            .find(|j| j.r#ref.job == JobId::from("job-build-1"))
            .unwrap()
            .agent_model = terra();
        let id = AcceptanceCriterionId::from("AC-1");
        for evidence in facts
            .evidence
            .iter_mut()
            .filter(|e| e.criteria.contains(&id))
        {
            evidence.verdict = EvidenceVerdict::Fail {
                findings: Vec::new(),
            };
        }
    }
    facts.scheduling = scn.policy.then(policy_selection);
    if scn.other_claim_pct > 0 {
        add_other_claim_reservation(&mut facts, scn.other_claim_pct);
    }
    facts
}

fn add_other_claim_reservation(facts: &mut ClaimFacts, pct: u8) {
    facts
        .resources
        .subscription_reservations
        .push(SubscriptionReservationRecord {
            subscription: "codex".into(),
            job: JobRef {
                job: JobId::from("other-claim-job"),
                attempt: 1,
            },
            slot: true,
            quota_pct: pct,
            reserved_seq: Seq(1),
            released_seq: None,
        });
}

fn step_of(facts: &ClaimFacts) -> NextStep {
    match derive_next_step(
        facts,
        &facts_git_for_test(facts),
        &thala_domain::ports::DeterministicFallback,
    ) {
        Derivation::Continue(step) => step,
        Derivation::Close(closure) => panic!("claim unexpectedly closed: {closure:?}"),
    }
}

fn actions(facts: &ClaimFacts) -> Vec<NextAction> {
    step_of(facts).actions().to_vec()
}

/// 推導動作的比較形式：預留一個 job 會讓下一個 attempt 序號加一，所以 ReadyJob 只比 stage 與模型。
fn shape(facts: &ClaimFacts) -> Vec<String> {
    actions(facts)
        .into_iter()
        .map(|a| match a {
            NextAction::ReadyJob(r) => format!("ready {} {:?}", r.stage, r.agent_model),
            other => format!("{other:?}"),
        })
        .collect()
}

fn build_ready(facts: &ClaimFacts) -> Option<ReadyJob> {
    actions(facts).into_iter().find_map(|a| match a {
        NextAction::ReadyJob(r) if r.stage == build_stage() => Some(r),
        _ => None,
    })
}

/// 預留（Ready、current）build job：寫入 job、帳與訂閱預留。
fn reserve(facts: &mut ClaimFacts, ready: &ReadyJob, pct: u8) -> JobRef {
    let job_ref = JobRef {
        job: JobId::from("reserved-build"),
        attempt: ready.attempt,
    };
    let reservation = ReservationId::from("reservation-build");
    let base = facts.observed_seq.0 + 5 + 10 * facts.jobs.len() as u64;
    facts.jobs.push(Job {
        r#ref: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: ready.stage.clone(),
        persona: ready.persona,
        agent_model: ready.agent_model.clone(),
        shell: Shell::Bash,
        stage_contract_digest: ready.stage_contract_digest,
        input: ready.input.clone(),
        reservation: reservation.clone(),
        generation: 1,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: true,
    });
    let budget = facts
        .budgets
        .iter()
        .find(|b| b.scope == BudgetScope::Claim)
        .unwrap()
        .id
        .clone();
    for (offset, kind) in [(1, LedgerKind::Estimate), (2, LedgerKind::Reserve)] {
        facts.ledger.push(LedgerEntry {
            id: LedgerEntryId::from(format!("entry-build-{offset}")),
            budget: budget.clone(),
            reservation: reservation.clone(),
            kind,
            amount: ready.estimated_units,
            job: None,
            settlement_key: None,
            seq: Seq(base + offset),
        });
    }
    facts
        .resources
        .subscription_reservations
        .push(SubscriptionReservationRecord {
            subscription: ready.agent_model.harness.clone(),
            job: job_ref.clone(),
            slot: true,
            quota_pct: pct,
            reserved_seq: Seq(base + 2),
            released_seq: None,
        });
    job_ref
}

fn reconcile(facts: &ClaimFacts) -> PendingReadyOutcome {
    reconcile_pending_ready(
        facts,
        &actions(facts),
        &actions(&capacity_neutral_facts(facts)),
    )
}

fn assert_kept(facts: &ClaimFacts, job: &JobRef, ctx: &str) {
    let outcome = reconcile(facts);
    assert_eq!(outcome.keep_pending, vec![job.clone()], "{ctx}");
    assert!(
        outcome.supersede.is_empty(),
        "{ctx}: {:?}",
        outcome.supersede
    );
    assert!(outcome.dispatch.is_empty(), "{ctx}: {:?}", outcome.dispatch);
}

fn assert_kept_both(facts: &mut ClaimFacts, job: &JobRef, ctx: &str) {
    assert_kept(facts, job, &format!("{ctx} 預留後"));
    facts.launch_pending_jobs.insert(job.clone());
    assert_kept(facts, job, &format!("{ctx} launch pending"));
    facts.launch_pending_jobs.remove(job);
}

fn excluded_for_reviewer(facts: &ClaimFacts, who: &AgentModel) -> bool {
    step_of(facts)
        .selection_traces
        .get(&build_stage())
        .map(|t| {
            t.excluded
                .iter()
                .any(|(m, reason)| m == who && reason.contains("reviewer"))
        })
        .unwrap_or(false)
}

#[test]
fn reserved_builder_is_not_replaced_because_of_its_own_reservation() {
    let weekly_cases = |policy: bool| -> [(u8, u8); 4] {
        if policy {
            [(16, 0), (18, 0), (21, 5), (23, 5)]
        } else {
            [(15, 0), (17, 0), (20, 5), (21, 5)]
        }
    };
    for policy in [false, true] {
        for fix in [false, true] {
            for second_set in [false, true] {
                for (weekly, other) in weekly_cases(policy) {
                    let scn = Scn::new(policy, fix, second_set, weekly, other);
                    let ctx = format!("{scn:?}");
                    let mut facts = facts_for(scn);
                    let ready = build_ready(&facts).unwrap_or_else(|| panic!("{ctx}: 無 ReadyJob"));
                    assert_eq!(ready.agent_model, terra(), "{ctx}: 沒有預留時派 terra");
                    let job = reserve(&mut facts, &ready, scn.builder_pct);
                    assert_kept_both(&mut facts, &job, &ctx);
                    assert!(
                        !excluded_for_reviewer(&facts, &terra()),
                        "{ctx}: terra 不應因缺少 reviewer 被排除"
                    );
                }
            }
        }
    }
}

#[test]
fn other_reservations_still_count_against_the_reviewer_headroom() {
    for policy in [false, true] {
        let mut scn = Scn::new(policy, false, false, 22, 0);
        scn.reviewer_pct = 8;
        let ctx = format!("{scn:?}");
        // 另一張 claim 先預留 5%：不派 builder。
        let mut blocked = facts_for(Scn {
            other_claim_pct: 5,
            ..scn
        });
        assert!(build_ready(&blocked).is_none(), "{ctx}");
        assert!(
            actions(&blocked).iter().any(|a| matches!(
                a,
                NextAction::Blocked {
                    reason: BlockedReason::NoEligibleAgentModel
                }
            )),
            "{ctx}: {:?}",
            actions(&blocked)
        );
        assert!(excluded_for_reviewer(&blocked, &terra()), "{ctx}");
        blocked.launch_pending_jobs.clear();
        // builder 先預留：保留；之後另一張 claim 再預留 5%：被取代且沒有新的派工。
        let mut facts = facts_for(scn);
        let ready = build_ready(&facts).unwrap_or_else(|| panic!("{ctx}: 無 ReadyJob"));
        assert_eq!(ready.agent_model, terra(), "{ctx}");
        let job = reserve(&mut facts, &ready, scn.builder_pct);
        assert_kept_both(&mut facts, &job, &ctx);
        add_other_claim_reservation(&mut facts, 5);
        let outcome = reconcile(&facts);
        assert_eq!(outcome.supersede, vec![job.clone()], "{ctx}: {outcome:?}");
        assert!(outcome.keep_pending.is_empty(), "{ctx}: {outcome:?}");
        assert!(outcome.dispatch.is_empty(), "{ctx}: {outcome:?}");
    }
}

proptest! {
    #[test]
    fn own_reservation_does_not_change_the_derivation(
        policy in any::<bool>(),
        fix in any::<bool>(),
        second_set in any::<bool>(),
        weekly in 10u8..=40,
        other in 0u8..=10,
        builder_pct in 0u8..=10,
        reviewer_pct in 0u8..=10,
    ) {
        let scn = Scn { policy, fix, second_set, weekly, other_claim_pct: other, builder_pct, reviewer_pct };
        let mut facts = facts_for(scn);
        let picked = build_ready(&facts);
        prop_assume!(picked.as_ref().is_some_and(|r| r.agent_model == terra()));
        let ready = picked.unwrap();
        let before = shape(&facts);
        let job = reserve(&mut facts, &ready, builder_pct);
        prop_assert_eq!(&shape(&facts), &before);
        prop_assert_eq!(reconcile(&facts).keep_pending, vec![job]);
    }
}
