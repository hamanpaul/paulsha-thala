//! b0reassignplan／b0reassignself：改派與沿用模型的選模，涵蓋九種情境。
//!
//! 情境：現有的 build、review、plan review，加上沒有 plan、plan 過期、plan 審查退回後的 planner、
//! 整合失敗後的 builder、衝突解決的 builder、衝突解法的 reviewer。每個測試依情境與是否啟用策略交叉執行。
use std::collections::{BTreeMap, BTreeSet};
use thala_domain::authorization::{AgentModel, ApiFallback, IndependenceRequirement};
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};
use thala_domain::candidate::{Candidate, CandidateIdentity, CandidateOrigin, Lineage, Surface};
use thala_domain::evidence::{
    Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict, Provenance,
};
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{
    AcceptanceCriterionId, BudgetId, CommitId, EvidenceId, JobId, LedgerEntryId, NonEmptyString,
    ReservationId, Seq, StageId, TreeId, WorkDiffId,
};
use thala_domain::job::{
    capacity_neutral_facts, reconcile_pending_ready, FailureClass, InputManifest, Job, JobOutcome,
    JobRef, JobResult, JobResultBinding, JobState, RuntimeEnvelope, Shell,
};
use thala_domain::next_step::{
    derive_next_step, AuthorizedProducer, BlockedReason, Derivation, NextAction, ProduceReason,
    Producer, ReadyJob, WaitingCondition,
};
use thala_domain::persona::Persona;
use thala_domain::scheduling::{
    ProfileNameKind, SchedulingActivationRecord, SchedulingPolicyRecord,
    SchedulingPolicyVersionRecord, SchedulingSelectionFacts,
};
use thala_domain::ship_candidate::{
    ConflictHunk, ConflictInfo, MergeStrategy, ShipCandidate, TargetTip,
};
use thala_testkit::builders::{facts_git_for_test, reviewer_model, ClaimFactsBuilder};

fn model(harness: &str, name: &str) -> AgentModel {
    AgentModel {
        harness: harness.into(),
        model: name.into(),
    }
}

fn setup() -> ClaimFacts {
    let mut facts = ClaimFactsBuilder::new("selection-order").build();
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
    facts.scheduling = Some(SchedulingSelectionFacts::new(activation, supported, vec![]));
    facts
}

// ---- 情境 ----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Scn {
    Build,
    Review,
    PlanReview,
    NoPlan,
    StalePlan,
    PlanRejected,
    IntegrationRepair,
    ConflictBuild,
    ConflictReview,
}

const ALL: [Scn; 9] = [
    Scn::Build,
    Scn::Review,
    Scn::PlanReview,
    Scn::NoPlan,
    Scn::StalePlan,
    Scn::PlanRejected,
    Scn::IntegrationRepair,
    Scn::ConflictBuild,
    Scn::ConflictReview,
];

/// producer 的原因固定、不經 stage_reason_for_facts 的情境。
const FIXED_REASON: [Scn; 5] = [
    Scn::NoPlan,
    Scn::StalePlan,
    Scn::IntegrationRepair,
    Scn::ConflictBuild,
    Scn::ConflictReview,
];

impl Scn {
    fn planner(self) -> bool {
        matches!(self, Scn::NoPlan | Scn::StalePlan | Scn::PlanRejected)
    }
    fn persona(self) -> Persona {
        match self {
            Scn::Build | Scn::IntegrationRepair | Scn::ConflictBuild => Persona::Builder,
            Scn::NoPlan | Scn::StalePlan | Scn::PlanRejected => Persona::Planner,
            Scn::Review | Scn::PlanReview | Scn::ConflictReview => Persona::Reviewer,
        }
    }
    fn retry_limit(self) -> u32 {
        // 被退回的 plan 也占一次上限。
        if self == Scn::PlanRejected {
            4
        } else {
            3
        }
    }
    /// 失敗的模型與另一個能接的模型（策略中只有 sol、opus 能當 planner）。
    fn models(self) -> (AgentModel, AgentModel) {
        if self.planner() {
            (
                model("codex", "gpt-6.1-sol"),
                model("claude", "claude-opus-5-5"),
            )
        } else {
            (
                model("claude", "claude-sonnet-5-5"),
                model("codex", "gpt-6.1-terra"),
            )
        }
    }
}

fn planner_model() -> AgentModel {
    model("codex", "gpt-6.1-sol")
}

fn empty_input(skill_list_digest: thala_domain::digest::Digest) -> InputManifest {
    InputManifest {
        skill_list_digest,
        required_skill_digests: BTreeSet::new(),
        seed_inputs: BTreeMap::new(),
        candidate_input: None,
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: None,
        child_inputs: BTreeMap::new(),
    }
}

fn envelope(facts: &ClaimFacts, nonce: &str, pid: u64) -> RuntimeEnvelope {
    RuntimeEnvelope {
        runtime_instance_id: facts.current_runtime_instance_id.clone(),
        pid,
        process_start_time: 10,
        process_group_id: pid,
        nonce: nonce.into(),
    }
}

/// 已收取、有結果的 job（結果的 build 必須符合該 job 的輸入，才能視為模型失敗）。
fn push_result_job(
    facts: &mut ClaimFacts,
    ready: &ReadyJob,
    name: &str,
    attempt: u32,
    agent_model: &AgentModel,
    outcome: JobOutcome,
) -> JobRef {
    let job_ref = JobRef {
        job: JobId::from(name),
        attempt,
    };
    let env = envelope(facts, name, 100 + u64::from(attempt));
    facts.jobs.push(Job {
        r#ref: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: ready.stage.clone(),
        persona: ready.persona,
        agent_model: agent_model.clone(),
        shell: Shell::Bash,
        stage_contract_digest: ready.stage_contract_digest,
        input: ready.input.clone(),
        reservation: ReservationId::from(format!("{name}-reservation")),
        generation: 1,
        state: JobState::Terminal { collected: true },
        last_runtime_envelope: Some(env.clone()),
        current: true,
    });
    facts.pending_results.push(JobResult {
        binding: JobResultBinding {
            job: job_ref.clone(),
            stage_contract_digest: ready.stage_contract_digest,
            input_manifest_digest: ready.input.digest(),
            runtime_instance_id: env.runtime_instance_id,
            resolved_agent_model: agent_model.clone(),
            actual_build: ready.input.expected_build,
        },
        outcome,
        used_skills: Vec::new(),
        result_seq: Seq(facts.observed_seq.0 + 1 + facts.pending_results.len() as u64),
        terminal_exit: None,
    });
    job_ref
}

fn subscription(
    agent_model: AgentModel,
    remaining: u8,
) -> thala_domain::resource::SubscriptionAvailability {
    thala_domain::resource::SubscriptionAvailability {
        subscription: agent_model.harness.clone(),
        agent_model,
        weekly_remaining_pct: Some(remaining),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: None,
        five_hour_reset_unix: None,
        observed_unix: None,
        valid_until_unix: None,
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
    }
}

fn step_of(facts: &ClaimFacts) -> thala_domain::next_step::NextStep {
    match derive_next_step(
        facts,
        &facts_git_for_test(facts),
        &thala_domain::ports::DeterministicFallback,
    ) {
        Derivation::Continue(step) => step,
        _ => panic!("claim closed"),
    }
}

fn actions(facts: &ClaimFacts) -> Vec<NextAction> {
    step_of(facts).actions().to_vec()
}

fn ready_of(actions: &[NextAction], persona: Persona) -> Option<ReadyJob> {
    actions.iter().find_map(|a| match a {
        NextAction::ReadyJob(r) if r.persona == persona => Some(r.clone()),
        _ => None,
    })
}

/// 沒有失敗時的基礎事實：只含該情境需要的 plan、candidate、evidence，尚未設定授權模型與策略。
fn scenario_base(scn: Scn) -> ClaimFacts {
    let builder = ClaimFactsBuilder::new("reassign-fixed");
    let mut facts = match scn {
        Scn::Review | Scn::IntegrationRepair | Scn::ConflictBuild | Scn::ConflictReview => {
            builder.accepted_candidate("tree", "T0").build()
        }
        _ => builder.build(),
    };
    if matches!(scn, Scn::Build | Scn::Review) {
        facts
            .evidence
            .retain(|e| !e.criteria.contains(&AcceptanceCriterionId::from("AC-2")));
    }
    facts.authorization.independence = IndependenceRequirement::None;
    facts.authorization.retry_limit = scn.retry_limit();
    facts.budgets.push(
        Budget::new(
            BudgetId::from("budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
    );
    match scn {
        Scn::NoPlan => {
            facts.plan = None;
            facts.decisions.clear();
        }
        Scn::StalePlan => facts.plan.as_mut().unwrap().spec_version += 1,
        Scn::PlanReview | Scn::PlanRejected => add_planner_output(&mut facts, scn),
        Scn::IntegrationRepair | Scn::ConflictBuild | Scn::ConflictReview => {
            add_ship_candidate(&mut facts, scn)
        }
        Scn::Build | Scn::Review => {}
    }
    facts
}

/// 已收取的 planner 輸出是高風險 plan；PlanRejected 另有 reviewer 的 Fail。
fn add_planner_output(facts: &mut ClaimFacts, scn: Scn) {
    let mut plan = facts.plan.take().unwrap();
    plan.planning_risk.crosses_repo_or_domain = true;
    facts.authorization.require_plan_review_on_risk = true;
    facts.decisions.clear();
    let stage = thala_domain::next_step::stage_for_ready_job(facts, &StageId::from("planning"))
        .expect("planner stage");
    let ready = ReadyJob {
        stage: stage.id.clone(),
        persona: stage.persona,
        attempt: 1,
        agent_model: planner_model(),
        input: empty_input(plan.skill_list_digest),
        stage_contract_digest: stage.contract_digest(),
        estimated_units: Units(1),
    };
    push_result_job(
        facts,
        &ready,
        "planner-output",
        1,
        &planner_model(),
        JobOutcome::Completed {
            payload: serde_json::to_value(&plan).unwrap(),
        },
    );
    if scn == Scn::PlanRejected {
        let id = EvidenceId::from("plan-reject");
        facts.evidence.push(Evidence {
            id: id.clone(),
            claim: facts.claim.id.clone(),
            subject: thala_domain::next_step::plan_review::subject(&plan),
            producer: EvidenceProducer::Reviewer { round: 1 },
            criteria: BTreeSet::new(),
            required_surfaces: BTreeMap::new(),
            verdict: EvidenceVerdict::Fail {
                findings: Vec::new(),
            },
            origin: JobRef {
                job: JobId::from("plan-reviewer"),
                attempt: 1,
            },
            provenance: Provenance {
                agent_model: reviewer_model(),
                persona: Persona::Reviewer,
                workflow_kind: facts.workflow.kind,
                candidate_origin: None,
            },
            freshness: None,
            accepted: true,
        });
        facts
            .evidence_seq
            .insert(id, Seq(facts.observed_seq.0 + 50));
    }
}

/// 整合失敗（IntegrationRepair）或衝突（ConflictBuild、ConflictReview）的 ship candidate。
fn add_ship_candidate(facts: &mut ClaimFacts, scn: Scn) {
    let source = facts.candidates[0].clone();
    let conflict = (scn != Scn::IntegrationRepair).then(|| ConflictInfo {
        hunks: vec![ConflictHunk {
            file: "src/lib.rs".into(),
            start: 1,
            end: 4,
        }],
    });
    let ship = ShipCandidate::new(
        facts.claim.id.clone(),
        source.id.clone(),
        TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: CommitId::from("T0"),
        },
        MergeStrategy::MergeCommit,
        TreeId::from("result-tree"),
        conflict,
        Seq(facts.observed_seq.0 + 1),
    );
    if scn == Scn::IntegrationRepair {
        let gate = facts
            .gates
            .iter()
            .find(|gate| gate.evidence_surfaces.contains(&Surface::IntegrationTree))
            .expect("fixture has an integration gate");
        let surfaces = ship.surfaces(&source, facts.spec.content_digest()).surfaces;
        let id = EvidenceId::from("integration-failure");
        facts.evidence.push(Evidence {
            id: id.clone(),
            claim: facts.claim.id.clone(),
            subject: EvidenceSubject::ShipCandidate(ship.id.clone()),
            producer: EvidenceProducer::Gate {
                identity: gate.identity(),
            },
            criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-3")]),
            required_surfaces: surfaces,
            verdict: EvidenceVerdict::Fail {
                findings: Vec::new(),
            },
            origin: JobRef {
                job: JobId::from("integration-job"),
                attempt: 1,
            },
            provenance: Provenance {
                agent_model: reviewer_model(),
                persona: Persona::Reviewer,
                workflow_kind: facts.workflow.kind,
                candidate_origin: None,
            },
            freshness: None,
            accepted: true,
        });
        facts
            .evidence_seq
            .insert(id, Seq(facts.observed_seq.0 + 50));
    }
    if scn == Scn::ConflictReview {
        facts.candidates.push(Candidate::new(
            facts.claim.id.clone(),
            CandidateIdentity::Git {
                tree: TreeId::from("resolution-tree"),
                base: CommitId::from("T0"),
                work_diff: WorkDiffId::from("resolution-diff"),
            },
            facts.spec.version,
            Lineage {
                parent: Some(source.id.clone()),
                origin: CandidateOrigin::ConflictResolution {
                    from: source.id.clone(),
                    ship_candidate: ship.id.clone(),
                },
            },
            None,
        ));
    }
    facts.ship_candidates.push(ship);
}

// ---- 夾具：授權模型、策略、額度與失敗 ----

/// 一個情境的事實與沒有失敗時該 stage 的 ReadyJob（attempt 與輸入以它為準）。
struct Case {
    facts: ClaimFacts,
    probe: ReadyJob,
}

impl Case {
    fn stage(&self) -> StageId {
        self.probe.stage.clone()
    }
    /// 失敗 attempt 的下一個 attempt。
    fn next_attempt(&self) -> u32 {
        self.probe.attempt + 1
    }
}

fn default_allowed(scn: Scn) -> Vec<AgentModel> {
    let (previous, other) = scn.models();
    let mut allowed = vec![other, previous];
    if scn == Scn::PlanReview {
        allowed.push(planner_model());
    }
    allowed
}

fn set_allowed(facts: &mut ClaimFacts, allowed: &[AgentModel], quotas: &[(AgentModel, u8)]) {
    facts.authorization.allowed_agent_models = allowed.to_vec();
    facts.resources.subscriptions.clear();
    for agent_model in allowed {
        if agent_model.harness == "pi" {
            continue;
        }
        let remaining = quotas
            .iter()
            .find(|(m, _)| m == agent_model)
            .map_or(80, |(_, q)| *q);
        facts
            .resources
            .subscriptions
            .push(subscription(agent_model.clone(), remaining));
    }
}

/// 建立情境。`failure` 為 None 時沒有失敗的 attempt；否則 `previous` 以該類別失敗。
fn case(
    scn: Scn,
    policy: bool,
    allowed: &[AgentModel],
    quotas: &[(AgentModel, u8)],
    failure: Option<FailureClass>,
) -> Case {
    let (previous, _) = scn.models();
    let mut facts = scenario_base(scn);
    let mut probe_facts = facts.clone();
    set_allowed(&mut probe_facts, std::slice::from_ref(&previous), &[]);
    let probe = ready_of(&actions(&probe_facts), scn.persona())
        .unwrap_or_else(|| panic!("{scn:?}: 沒有 ReadyJob: {:?}", actions(&probe_facts)));
    set_allowed(&mut facts, allowed, quotas);
    facts.scheduling = if policy { setup().scheduling } else { None };
    if let Some(failure) = failure {
        push_result_job(
            &mut facts,
            &probe,
            "failed",
            probe.attempt,
            &previous,
            JobOutcome::Failed(failure),
        );
    }
    Case { facts, probe }
}

fn seq_after(facts: &ClaimFacts) -> u64 {
    facts.observed_seq.0 + 5 + 10 * facts.jobs.len() as u64
}

/// 預留（Ready、current）一個 job，並寫入預留的帳。
fn reserve(facts: &mut ClaimFacts, ready: &ReadyJob, tag: &str) -> JobRef {
    let job_ref = JobRef {
        job: JobId::from(format!("reserved-{tag}")),
        attempt: ready.attempt,
    };
    let reservation = ReservationId::from(format!("reservation-{tag}"));
    let base = seq_after(facts);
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
    for (offset, kind) in [(1, LedgerKind::Estimate), (2, LedgerKind::Reserve)] {
        facts.ledger.push(LedgerEntry {
            id: LedgerEntryId::from(format!("entry-{tag}-{offset}")),
            budget: facts.budgets.last().unwrap().id.clone(),
            reservation: reservation.clone(),
            kind,
            amount: ready.estimated_units,
            job: None,
            settlement_key: None,
            seq: Seq(base + offset),
        });
    }
    job_ref
}

/// 已預留的 job 啟動後以 `failure` 失敗並已收取。
fn fail_reserved(facts: &mut ClaimFacts, job_ref: &JobRef, failure: FailureClass) {
    let result_seq = Seq(seq_after(facts));
    let env = envelope(
        facts,
        job_ref.job.as_ref(),
        200 + u64::from(job_ref.attempt),
    );
    let job = facts
        .jobs
        .iter_mut()
        .find(|j| j.r#ref == *job_ref)
        .expect("預留的 job");
    job.state = JobState::Terminal { collected: true };
    job.last_runtime_envelope = Some(env.clone());
    let result = JobResult {
        binding: JobResultBinding {
            job: job_ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            runtime_instance_id: env.runtime_instance_id,
            resolved_agent_model: job.agent_model.clone(),
            actual_build: job.input.expected_build,
        },
        outcome: JobOutcome::Failed(failure),
        used_skills: Vec::new(),
        result_seq,
        terminal_exit: None,
    };
    facts.pending_results.push(result);
}

fn stage_ready(facts: &ClaimFacts, stage: &StageId) -> Option<ReadyJob> {
    actions(facts).into_iter().find_map(|a| match a {
        NextAction::ReadyJob(r) if r.stage == *stage => Some(r),
        _ => None,
    })
}

fn stage_blocked(actions: &[NextAction], reason: &BlockedReason) -> bool {
    actions
        .iter()
        .any(|a| matches!(a, NextAction::Blocked { reason: r } if r == reason))
}

/// 「保留」：keep_pending 恰為該 job，supersede 與 dispatch 都是空的。
fn assert_kept(facts: &ClaimFacts, job: &JobRef) {
    let outcome = reconcile_pending_ready(
        facts,
        &actions(facts),
        &actions(&capacity_neutral_facts(facts)),
    );
    assert_eq!(outcome.keep_pending, vec![job.clone()]);
    assert!(outcome.supersede.is_empty(), "{:?}", outcome.supersede);
    assert!(outcome.dispatch.is_empty(), "{:?}", outcome.dispatch);
}

/// 取得該 stage 的 ReadyJob（attempt 為失敗後的下一次），預留並確認保留。
fn ready_and_kept(c: &mut Case, expected: &AgentModel, tag: &str, ctx: &str) -> (ReadyJob, JobRef) {
    let stage = c.stage();
    let ready = stage_ready(&c.facts, &stage)
        .unwrap_or_else(|| panic!("{ctx}: 沒有 ReadyJob: {:?}", actions(&c.facts)));
    assert_eq!(&ready.agent_model, expected, "{ctx}");
    let job = reserve(&mut c.facts, &ready, tag);
    assert_kept(&c.facts, &job);
    (ready, job)
}

fn retry_count(facts: &ClaimFacts, stage: &StageId) -> Option<u32> {
    step_of(facts)
        .trace
        .reconciled
        .retry_counts
        .get(stage)
        .copied()
}

fn pi_model() -> AgentModel {
    model("pi", "claude-sonnet-5-5")
}

fn allow_pi(facts: &mut ClaimFacts) {
    facts.authorization.api_fallback = ApiFallback::AllowedAfterSubscriptions;
    facts.resources.api_budget_remaining = Units(100);
    facts.resources.provider_of_model.insert(
        pi_model(),
        thala_domain::measurement::ProviderClassKind::Unclassified,
    );
}

// ---- (a) 基礎設施失敗後改派、計一次並保留 ----

fn check_reassign(scn: Scn, failure: FailureClass, policy: bool, quota: u8, pi: bool) {
    let ctx = format!("{scn:?} {failure:?} policy={policy} quota={quota} pi={pi}");
    let (previous, _) = scn.models();
    let allowed = if pi {
        vec![previous.clone(), pi_model()]
    } else {
        default_allowed(scn)
    };
    let quotas = [(previous.clone(), quota)];
    let before = retry_count(
        &case(scn, policy, &allowed, &[], None).facts,
        &scn_stage(scn),
    )
    .unwrap_or(0);
    let mut c = case(scn, policy, &allowed, &quotas, Some(failure));
    if pi {
        allow_pi(&mut c.facts);
    }
    let stage = c.stage();
    let step = step_of(&c.facts);
    let trace = step.selection_traces.get(&stage).unwrap();
    assert_eq!(trace.reason, Some(ProduceReason::Reassign), "{ctx}");
    let excluded: Vec<_> = trace
        .excluded
        .iter()
        .filter(|(_, reason)| reason == "Reassign：排除前次模型")
        .map(|(agent, _)| agent)
        .collect();
    assert_eq!(excluded, vec![&previous], "{ctx}");
    if policy {
        let reasons: Vec<_> = trace
            .scheduling
            .as_ref()
            .unwrap()
            .reasons
            .iter()
            .filter(|r| {
                r.kind == thala_domain::scheduling::SelectionReasonKind::ReassignExcludesPrevious
            })
            .map(|r| r.agent_model.as_ref().unwrap())
            .collect();
        assert_eq!(reasons, vec![&previous], "{ctx}");
    }
    assert_eq!(
        step.trace
            .reconciled
            .retry_counts
            .get(&stage)
            .copied()
            .unwrap_or(0),
        before + 1,
        "{ctx}: 只計一次"
    );
    let initial = ready_of(step.actions(), scn.persona()).expect("改派 ready");
    assert_eq!(initial.attempt, c.next_attempt(), "{ctx}");
    assert_ne!(initial.agent_model, previous, "{ctx}");
    if pi {
        assert_eq!(initial.agent_model, pi_model(), "{ctx}");
    }
    let job_ref = reserve(&mut c.facts, &initial, "r1");
    assert_kept(&c.facts, &job_ref);
    if pi {
        return;
    }
    // 改派模型的語意失敗應繼續沿用該模型，並指向該次失敗。
    for semantic in [FailureClass::Unknown, FailureClass::OutputInvalid] {
        let mut repaired = c.facts.clone();
        fail_reserved(&mut repaired, &job_ref, semantic);
        let step = step_of(&repaired);
        assert_eq!(
            step.trace
                .reconciled
                .retry_counts
                .get(&stage)
                .copied()
                .unwrap_or(0),
            before + 2,
            "{ctx}"
        );
        let trace = step.selection_traces.get(&stage).unwrap();
        assert_eq!(
            trace.reason,
            Some(ProduceReason::SemanticRepair {
                failed_attempt: job_ref.clone()
            }),
            "{ctx}"
        );
        if !FIXED_REASON.contains(&scn) && scn != Scn::PlanRejected {
            assert!(step.trace.producers.iter().any(|p| matches!(p, Producer::Stage { stage: s, reason: ProduceReason::SemanticRepair { failed_attempt }, .. } if *s == stage && *failed_attempt == job_ref)), "{ctx}");
        }
        let ready = ready_of(step.actions(), scn.persona())
            .unwrap_or_else(|| panic!("{ctx}: 語意修復 ready: {:?}", step.actions()));
        assert_eq!(ready.attempt, c.next_attempt() + 1, "{ctx}");
        assert_eq!(ready.agent_model, initial.agent_model, "{ctx}");
        let repair = reserve(&mut repaired, &ready, "semantic");
        assert_kept(&repaired, &repair);
    }
    // 預留後啟用新的策略應取代舊綁定，但不能改回失敗模型。
    let mut changed = c.facts.clone();
    changed.scheduling = setup().scheduling;
    changed.scheduling.as_mut().unwrap().activated_seq = Seq(c.facts.observed_seq.0 + 100);
    let outcome = reconcile_pending_ready(
        &changed,
        &actions(&changed),
        &actions(&capacity_neutral_facts(&changed)),
    );
    assert_eq!(outcome.supersede, vec![job_ref.clone()], "{ctx}");
    assert_eq!(outcome.dispatch.len(), 1, "{ctx}");
    assert_eq!(outcome.dispatch[0].attempt, c.next_attempt() + 1, "{ctx}");
    assert_eq!(
        outcome.dispatch[0].agent_model, initial.agent_model,
        "{ctx}"
    );
    for launch_pending in [false, true] {
        if launch_pending {
            c.facts.launch_pending_jobs.insert(job_ref.clone());
        }
        assert_kept(&c.facts, &job_ref);
    }
    // 尚未啟動的預留連續失效時，改派仍須以有結果的失敗 job 為依據。
    for extra in 1..=2 {
        let step = step_of(&c.facts);
        assert_eq!(
            step.trace
                .reconciled
                .retry_counts
                .get(&stage)
                .copied()
                .unwrap_or(0),
            before + 1,
            "{ctx}"
        );
        c.facts.jobs.last_mut().unwrap().current = false;
        let ready = stage_ready(&c.facts, &stage).expect("再次預留改派 job");
        assert_eq!(ready.attempt, c.next_attempt() + extra, "{ctx}");
        assert_eq!(ready.agent_model, initial.agent_model, "{ctx}");
        let next = reserve(&mut c.facts, &ready, &format!("again-{extra}"));
        assert_kept(&c.facts, &next);
    }
}

/// 情境的 stage id（沒有失敗時的 ReadyJob 所屬）。
fn scn_stage(scn: Scn) -> StageId {
    case(scn, false, &default_allowed(scn), &[], None).stage()
}

#[test]
fn reassign_keeps_model_after_reservation() {
    for failure in [
        FailureClass::ModelUnavailable,
        FailureClass::ModelMismatch,
        FailureClass::WeeklyQuotaLow,
        FailureClass::WeeklyQuotaExhausted,
        FailureClass::Capacity,
    ] {
        for policy in [false, true] {
            for quota in [0, 80] {
                for scn in ALL {
                    check_reassign(scn, failure, policy, quota, false);
                }
            }
        }
    }
}

#[test]
fn quota_recovery_reuses_the_only_available_model_and_keeps_its_reservation() {
    for failure in [
        FailureClass::WeeklyQuotaLow,
        FailureClass::WeeklyQuotaExhausted,
    ] {
        let scn = Scn::Build;
        let (first, second) = scn.models();
        let allowed = default_allowed(scn);
        let mut c = case(scn, true, &allowed, &[(first.clone(), 0)], Some(failure));
        let stage = c.stage();
        let (_, job) = ready_and_kept(&mut c, &second, "second", "第一個模型額度不足");
        fail_reserved(&mut c.facts, &job, failure);
        set_allowed(
            &mut c.facts,
            &allowed,
            &[(first.clone(), 0), (second.clone(), 0)],
        );
        assert!(stage_ready(&c.facts, &stage).is_none());

        // 第二個模型先恢復，即使它是最近一次失敗的模型也可接回工作。
        set_allowed(&mut c.facts, &allowed, &[(first, 0)]);
        let step = step_of(&c.facts);
        let trace = &step.selection_traces[&stage];
        assert_eq!(trace.reason, Some(ProduceReason::Reassign));
        assert!(!trace.excluded.iter().any(|(model, _)| model == &second));
        let (_, recovered) = ready_and_kept(&mut c, &second, "recovered", "第二個模型先恢復");
        assert_eq!(retry_count(&c.facts, &stage), Some(2));
        set_allowed(&mut c.facts, &allowed, &[]);
        assert_kept(&c.facts, &recovered);
    }
}

#[test]
fn non_quota_failures_stay_excluded_while_the_other_model_is_exhausted() {
    for failure in [
        FailureClass::ModelUnavailable,
        FailureClass::ModelMismatch,
        FailureClass::Capacity,
    ] {
        let scn = Scn::Build;
        let (_, other) = scn.models();
        let c = case(
            scn,
            true,
            &default_allowed(scn),
            &[(other, 0)],
            Some(failure),
        );
        assert!(stage_ready(&c.facts, &c.stage()).is_none(), "{failure:?}");
    }
}

#[test]
fn quota_recovery_does_not_wait_for_a_full_api_provider() {
    use thala_domain::measurement::ProviderClassKind;
    use thala_domain::resource::ConcurrencyLimitRecord;
    use thala_domain::trial::ProviderKind;

    let scn = Scn::Build;
    let (recovered, _) = scn.models();
    let mut c = case(
        scn,
        true,
        &[recovered.clone(), pi_model()],
        &[(recovered.clone(), 80)],
        Some(FailureClass::WeeklyQuotaExhausted),
    );
    allow_pi(&mut c.facts);
    let provider = ProviderKind::OpenAi;
    let resources = &mut c.facts.resources;
    resources
        .provider_of_model
        .insert(pi_model(), ProviderClassKind::Classified(provider));
    resources.concurrency_limits = Some(ConcurrencyLimitRecord {
        global: 4,
        default_per_subscription: 2,
        per_subscription: BTreeMap::new(),
        per_provider: BTreeMap::from([(provider, 1)]),
    });
    resources.running_jobs_per_provider.insert(provider, 1);
    let (_, job) = ready_and_kept(&mut c, &recovered, "api-full", "API provider 滿格");
    c.facts.resources.running_jobs_per_provider.clear();
    assert_kept(&c.facts, &job);
}

#[test]
fn quota_recovery_preserves_an_authorized_api_alternative() {
    check_reassign(
        Scn::Build,
        FailureClass::WeeklyQuotaExhausted,
        true,
        80,
        true,
    );
}

#[test]
fn subscription_failure_reassigns_to_pi() {
    for scn in ALL {
        for policy in [false, true] {
            // 策略沒有給 pi 的模型 planner 角色。
            if scn.planner() && policy {
                continue;
            }
            check_reassign(scn, FailureClass::ModelUnavailable, policy, 80, true);
        }
    }
}

#[test]
fn repeated_unavailable_and_capacity_exhaust_retry_limit() {
    for failure in [FailureClass::ModelUnavailable, FailureClass::Capacity] {
        for scn in ALL {
            for policy in [false, true] {
                let ctx = format!("{scn:?} {failure:?} policy={policy}");
                let (previous, other) = scn.models();
                let mut c = case(scn, policy, &default_allowed(scn), &[], Some(failure));
                let stage = c.stage();
                // A 失敗 → B → A，之後達到上限。
                for step in 1..=2u32 {
                    let expected = if step == 1 { &other } else { &previous };
                    let (ready, job) =
                        ready_and_kept(&mut c, expected, &format!("rep{step}"), &ctx);
                    assert_eq!(ready.attempt, c.probe.attempt + step, "{ctx}");
                    fail_reserved(&mut c.facts, &job, failure);
                }
                let result = actions(&c.facts);
                assert!(
                    stage_blocked(&result, &BlockedReason::RetryExhausted(stage.clone())),
                    "{ctx}: {result:?}"
                );
                assert!(stage_ready(&c.facts, &stage).is_none(), "{ctx}");
            }
        }
    }
}

// ---- (b) producer 的原因與輸入不變 ----

/// 該 stage 的 producer 與 AuthorizedProducer 的 (stage, input, reason, input_manifest)；
/// attempt 與模型由選模決定，不在比較範圍。
type StageProducers = (
    Vec<(StageId, thala_domain::plan::StageInput, ProduceReason)>,
    Vec<(ProduceReason, InputManifest)>,
);

fn stage_producers(step: &thala_domain::next_step::NextStep, stage: &StageId) -> StageProducers {
    (
        step.trace
            .producers
            .iter()
            .filter_map(|p| match p {
                Producer::Stage {
                    stage: s,
                    input,
                    reason,
                } if s == stage => Some((s.clone(), input.clone(), reason.clone())),
                _ => None,
            })
            .collect(),
        step.trace
            .authorized
            .iter()
            .filter_map(|p| match p {
                AuthorizedProducer::Stage {
                    stage: s,
                    reason,
                    input_manifest,
                    ..
                } if s == stage => Some((reason.clone(), input_manifest.clone())),
                _ => None,
            })
            .collect(),
    )
}

#[test]
fn fixed_reason_producer_and_input_are_unchanged_by_failure() {
    for scn in FIXED_REASON {
        for policy in [false, true] {
            let all = default_allowed(scn);
            let base = case(scn, policy, &all, &[], None);
            let stage = base.stage();
            let base_step = step_of(&base.facts);
            let (base_producers, base_authorized) = stage_producers(&base_step, &stage);
            assert!(!base_producers.is_empty(), "{scn:?}: {base_producers:?}");
            assert!(!base_authorized.is_empty(), "{scn:?}");
            let base_ready = ready_of(base_step.actions(), scn.persona()).unwrap();
            for failure in [
                FailureClass::ModelUnavailable,
                FailureClass::Unknown,
                FailureClass::WeeklyQuotaExhausted,
                FailureClass::Capacity,
            ] {
                let ctx = format!("{scn:?} {failure:?} policy={policy}");
                let failed = case(scn, policy, &all, &[], Some(failure));
                let step = step_of(&failed.facts);
                let (producers, authorized) = stage_producers(&step, &stage);
                assert_eq!(producers, base_producers, "{ctx}");
                assert_eq!(authorized, base_authorized, "{ctx}");
                let ready = ready_of(step.actions(), scn.persona())
                    .unwrap_or_else(|| panic!("{ctx}: {:?}", step.actions()));
                assert_eq!(ready.input, base_ready.input, "{ctx}");
            }
        }
    }
}

// ---- (c) 語意失敗沿用原模型 ----

#[test]
fn semantic_failure_keeps_model_even_when_another_ranks_first() {
    for scn in ALL {
        for policy in [false, true] {
            let (previous, other) = scn.models();
            let allowed = default_allowed(scn);
            // 沒有策略時另一個模型排在授權清單前面；有策略時降低原模型的剩餘額度。
            let quotas = if policy {
                vec![(previous.clone(), 40), (other.clone(), 100)]
            } else {
                vec![]
            };
            if scn != Scn::PlanRejected {
                let baseline = case(scn, policy, &allowed, &quotas, None);
                let ready = stage_ready(&baseline.facts, &baseline.stage()).unwrap();
                assert_eq!(ready.agent_model, other, "{scn:?} policy={policy} 基準");
            }
            for failure in [FailureClass::Unknown, FailureClass::OutputInvalid] {
                let ctx = format!("{scn:?} {failure:?} policy={policy}");
                let mut c = case(scn, policy, &allowed, &quotas, Some(failure));
                let (ready, _) = ready_and_kept(&mut c, &previous, "semantic", &ctx);
                assert_eq!(ready.attempt, c.next_attempt(), "{ctx}");
            }
            // 原模型額度為 0：不換模型，停在 NoEligibleAgentModel；恢復後再派原模型。
            let ctx = format!("{scn:?} policy={policy} 額度 0");
            let zero = [(previous.clone(), 0), (other.clone(), 100)];
            let mut c = case(scn, policy, &allowed, &zero, Some(FailureClass::Unknown));
            let stage = c.stage();
            let result = actions(&c.facts);
            assert!(
                stage_blocked(&result, &BlockedReason::NoEligibleAgentModel),
                "{ctx}: {result:?}"
            );
            assert!(stage_ready(&c.facts, &stage).is_none(), "{ctx}");
            set_allowed(&mut c.facts, &allowed, &quotas);
            ready_and_kept(&mut c, &previous, "restored", &ctx);
        }
    }
}

// ---- (d) 授權只剩失敗的模型 ----

#[test]
fn only_failed_model_waits_for_quota_then_reuses_it_until_limit() {
    for scn in ALL {
        for policy in [false, true] {
            let ctx = format!("{scn:?} policy={policy}");
            let (previous, _) = scn.models();
            // plan review 另保留 planner 的模型（不能審查自己的 plan）。
            let allowed = if scn == Scn::PlanReview {
                vec![previous.clone(), planner_model()]
            } else {
                vec![previous.clone()]
            };
            let mut c = case(
                scn,
                policy,
                &allowed,
                &[(previous.clone(), 0)],
                Some(FailureClass::WeeklyQuotaExhausted),
            );
            let stage = c.stage();
            let result = actions(&c.facts);
            assert!(
                stage_blocked(&result, &BlockedReason::NoEligibleAgentModel),
                "{ctx}: {result:?}"
            );
            assert!(stage_ready(&c.facts, &stage).is_none(), "{ctx}");
            set_allowed(&mut c.facts, &allowed, &[]);
            let (ready, job) = ready_and_kept(&mut c, &previous, "d1", &ctx);
            assert_eq!(ready.attempt, c.next_attempt(), "{ctx}");
            fail_reserved(&mut c.facts, &job, FailureClass::ModelUnavailable);
            let (ready, job) = ready_and_kept(&mut c, &previous, "d2", &ctx);
            assert_eq!(ready.attempt, c.next_attempt() + 1, "{ctx}");
            fail_reserved(&mut c.facts, &job, FailureClass::Capacity);
            let result = actions(&c.facts);
            assert!(
                stage_blocked(&result, &BlockedReason::RetryExhausted(stage.clone())),
                "{ctx}: {result:?}"
            );
        }
    }
}

// ---- (e) 另一個授權模型不能接時沿用原模型 ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cannot {
    /// review 時它就是 builder 用的模型（獨立性 DifferentAgentModel）。
    SameAsBuilder,
    PiWithoutBudget,
    PiForbidden,
    OwnerDisabled,
    /// 策略沒有給它 planner 角色。
    NoPlannerRole,
    DispatchDisabled,
}

fn owner_disable(facts: &mut ClaimFacts, harness: &str, available: Vec<AgentModel>) {
    use thala_domain::agent::{
        DiscoveryRecord, HarnessKind, LoginState, SkillSupport, UnavailableReasonKind,
    };
    use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
    let harness = match harness {
        "codex" => HarnessKind::Codex,
        "claude" => HarnessKind::Claude,
        other => panic!("測試不涵蓋 {other}"),
    };
    let discovery = DiscoveryRecord {
        harness,
        cli_present: false,
        version: None,
        available_models: Vec::new(),
        login: LoginState::Unknown,
        quota_readable: false,
        skill_support: SkillSupport::Unknown,
        signals: BTreeSet::new(),
        observed_unix: 10,
        login_failure_valid_until_unix: None,
        unavailable_reason: Some(UnavailableReasonKind::OwnerDisabled),
    };
    facts.snapshots.insert(
        SnapshotKind::AgentCapability,
        Snapshot::new(
            SnapshotKind::AgentCapability,
            Seq(10),
            SnapshotBody::AgentCapability {
                available,
                discovered: vec![discovery],
            },
        )
        .expect("agent capability snapshot is valid"),
    );
}

/// 回傳 None 表示該情境不適用。
fn cannot_case(scn: Scn, policy: bool, cannot: Cannot, failure: FailureClass) -> Option<Case> {
    let (previous, other) = scn.models();
    match cannot {
        Cannot::SameAsBuilder if !matches!(scn, Scn::Review | Scn::ConflictReview) => return None,
        Cannot::NoPlannerRole if !(scn.planner() && policy) => return None,
        Cannot::DispatchDisabled if !policy => return None,
        _ => {}
    }
    let allowed = match cannot {
        Cannot::SameAsBuilder => vec![previous.clone(), thala_testkit::builders::builder_model()],
        Cannot::PiWithoutBudget | Cannot::PiForbidden => vec![previous.clone(), pi_model()],
        Cannot::NoPlannerRole => vec![previous.clone(), model("claude", "claude-sonnet-5-5")],
        Cannot::OwnerDisabled | Cannot::DispatchDisabled => vec![previous.clone(), other.clone()],
    };
    let mut c = case(scn, policy, &allowed, &[], Some(failure));
    match cannot {
        Cannot::SameAsBuilder => {
            c.facts.authorization.independence = IndependenceRequirement::DifferentAgentModel
        }
        Cannot::PiWithoutBudget => {
            allow_pi(&mut c.facts);
            c.facts.resources.api_budget_remaining = Units(0);
        }
        Cannot::PiForbidden => {
            allow_pi(&mut c.facts);
            c.facts.authorization.api_fallback = ApiFallback::Forbidden;
        }
        Cannot::OwnerDisabled => owner_disable(&mut c.facts, &other.harness, allowed.clone()),
        Cannot::DispatchDisabled => c
            .facts
            .scheduling
            .as_mut()
            .unwrap()
            .dispatch_disabled_harnesses
            .push(other.harness.clone()),
        Cannot::NoPlannerRole => {}
    }
    Some(c)
}

#[test]
fn other_model_cannot_take_keeps_original_after_failure() {
    let mut covered = BTreeSet::new();
    for scn in ALL {
        for policy in [false, true] {
            for cannot in [
                Cannot::SameAsBuilder,
                Cannot::PiWithoutBudget,
                Cannot::PiForbidden,
                Cannot::OwnerDisabled,
                Cannot::NoPlannerRole,
                Cannot::DispatchDisabled,
            ] {
                for failure in [FailureClass::ModelUnavailable, FailureClass::Capacity] {
                    let Some(mut c) = cannot_case(scn, policy, cannot, failure) else {
                        continue;
                    };
                    covered.insert((cannot as u8, policy));
                    let ctx = format!("{scn:?} {cannot:?} {failure:?} policy={policy}");
                    let (previous, _) = scn.models();
                    let (ready, _) = ready_and_kept(&mut c, &previous, "cannot", &ctx);
                    assert_eq!(ready.attempt, c.next_attempt(), "{ctx}");
                }
            }
        }
    }
    // 有、沒有策略都要測：前四種各有兩邊，後兩種只在有策略時成立。
    for cannot in [
        Cannot::SameAsBuilder,
        Cannot::PiWithoutBudget,
        Cannot::PiForbidden,
        Cannot::OwnerDisabled,
    ] {
        assert!(covered.contains(&(cannot as u8, false)), "{cannot:?}");
        assert!(covered.contains(&(cannot as u8, true)), "{cannot:?}");
    }
    assert!(covered.contains(&(Cannot::NoPlannerRole as u8, true)));
    assert!(covered.contains(&(Cannot::DispatchDisabled as u8, true)));
}

// ---- (f) Capacity 失敗而其他 harness 都滿格 ----

#[test]
fn capacity_waits_while_other_subscriptions_are_full_then_reassigns() {
    for scn in ALL {
        for policy in [false, true] {
            let ctx = format!("{scn:?} policy={policy}");
            let (_, other) = scn.models();
            let mut c = case(
                scn,
                policy,
                &default_allowed(scn),
                &[],
                Some(FailureClass::Capacity),
            );
            let stage = c.stage();
            c.facts
                .resources
                .running_jobs_per_subscription
                .insert(other.harness.clone(), 10);
            let result = actions(&c.facts);
            assert!(stage_ready(&c.facts, &stage).is_none(), "{ctx}: {result:?}");
            assert!(
                result
                    .iter()
                    .any(|a| matches!(a, NextAction::Waiting(WaitingCondition::AgentCapacity))),
                "{ctx}: {result:?}"
            );
            c.facts.resources.running_jobs_per_subscription.clear();
            let (ready, _) = ready_and_kept(&mut c, &other, "freed", &ctx);
            assert_eq!(ready.attempt, c.next_attempt(), "{ctx}");
        }
    }
}
