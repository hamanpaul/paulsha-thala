//! 退回後的 builder 沿用原模型（goal (1)～(4)）：被退回的是 candidate，產生它的 job 已完成。
//!
//! 五種退回情境：單元 gate 失敗、審查退回、整合 gate 失敗、衝突解法被 AC-2 審查退回、
//! 衝突解法被沒有對應驗收的審查退回；每個測試依情境與是否啟用策略交叉執行。
//! 原模型 M1（claude-sonnet-5-5）在授權順序與剩餘額度都排在另一個模型 O（codex gpt-6.1-terra）之後。
use std::collections::{BTreeMap, BTreeSet};
use thala_domain::agent::{
    DiscoveryRecord, HarnessKind, LoginState, SkillSupport, UnavailableReasonKind,
};
use thala_domain::authorization::{AgentModel, ApiFallback, IndependenceRequirement};
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};
use thala_domain::candidate::{
    AcceptanceRecord, Candidate, CandidateChecks, CandidateIdentity, CandidateOrigin, Lineage,
    Surface,
};
use thala_domain::evidence::{
    Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict, Provenance,
};
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{
    AcceptanceCriterionId, BudgetId, ClaimId, CommitId, EvidenceId, JobId, LedgerEntryId,
    NonEmptyString, ReservationId, Seq, StageId, TreeId, WorkDiffId,
};
use thala_domain::job::{
    capacity_neutral_facts, reconcile_pending_ready, FailureClass, Job, JobOutcome, JobRef,
    JobResult, JobResultBinding, JobState, RuntimeEnvelope, Shell,
};
use thala_domain::next_step::{
    derive_next_step, BlockedReason, Derivation, NextAction, NextStep, ProduceReason, Producer,
    ReadyJob, WaitingCondition,
};
use thala_domain::persona::Persona;
use thala_domain::plan::StageInput;
use thala_domain::scheduling::{
    ProfileNameKind, SchedulingActivationRecord, SchedulingPolicyRecord,
    SchedulingPolicyVersionRecord, SchedulingSelectionFacts, SelectionReasonKind as Kind,
};
use thala_domain::ship_candidate::{
    ConflictHunk, ConflictInfo, MergeStrategy, ShipCandidate, TargetTip,
};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_testkit::builders::{facts_git_for_test, reviewer_model, ClaimFactsBuilder};

fn model(harness: &str, name: &str) -> AgentModel {
    AgentModel {
        harness: harness.into(),
        model: name.into(),
    }
}

/// 原模型：產生被退回 candidate 的模型。
fn m1() -> AgentModel {
    model("claude", "claude-sonnet-5-5")
}

/// 授權順序與剩餘額度都排在前面的另一個模型。
fn other() -> AgentModel {
    model("codex", "gpt-6.1-terra")
}

fn pi_model() -> AgentModel {
    model("pi", "claude-sonnet-5-5")
}

fn build_stage() -> StageId {
    StageId::from("build")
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

// ---- 情境 ----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Scn {
    Unit,
    Review,
    Integration,
    ConflictAc2,
    ConflictOpenReview,
}

const ALL: [Scn; 5] = [
    Scn::Unit,
    Scn::Review,
    Scn::Integration,
    Scn::ConflictAc2,
    Scn::ConflictOpenReview,
];

impl Scn {
    fn conflict(self) -> bool {
        matches!(self, Scn::ConflictAc2 | Scn::ConflictOpenReview)
    }
    /// 原 job：產生被退回 candidate 的 builder job（衝突解法是解衝突的 job）。
    fn origin(self) -> JobRef {
        if self.conflict() {
            JobRef {
                job: JobId::from("job-build-2"),
                attempt: 2,
            }
        } else {
            JobRef {
                job: JobId::from("job-build-1"),
                attempt: 1,
            }
        }
    }
}

/// 授權順序 [O, M1]、剩餘額度 80／40、獨立性 None、重試上限 9、有 claim budget。
fn configure(facts: &mut ClaimFacts, policy: bool) {
    facts.authorization.independence = IndependenceRequirement::None;
    facts.authorization.retry_limit = 9;
    facts.authorization.allowed_agent_models = vec![other(), m1()];
    facts.resources.subscriptions = vec![subscription(other(), 80), subscription(m1(), 40)];
    facts.budgets.push(
        Budget::new(
            BudgetId::from("budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
    );
    facts.scheduling = policy.then(policy_selection);
}

fn checks() -> CandidateChecks {
    CandidateChecks {
        commit_exists: true,
        lineage_ok: true,
        within_allowed_scope: true,
        branch_rules_ok: true,
        terminal_collected: true,
    }
}

fn set_verdict(facts: &mut ClaimFacts, criterion: &str, pass: bool) {
    let id = AcceptanceCriterionId::from(criterion);
    for evidence in facts
        .evidence
        .iter_mut()
        .filter(|e| e.criteria.contains(&id))
    {
        evidence.verdict = if pass {
            EvidenceVerdict::Pass
        } else {
            EvidenceVerdict::Fail {
                findings: Vec::new(),
            }
        };
    }
}

struct Case {
    facts: ClaimFacts,
}

fn fixture(scn: Scn, policy: bool) -> Case {
    let mut facts = ClaimFactsBuilder::new("repair-keep")
        .accepted_candidate("tree", "T0")
        .build();
    configure(&mut facts, policy);
    // 原 candidate 的 builder job：衝突情境由 codex 產生，其他情境由 M1 產生。
    let first = facts
        .jobs
        .iter_mut()
        .find(|j| j.r#ref.job == JobId::from("job-build-1"))
        .unwrap();
    first.agent_model = if scn.conflict() { other() } else { m1() };
    match scn {
        Scn::Unit => set_verdict(&mut facts, "AC-1", false),
        Scn::Review => set_verdict(&mut facts, "AC-2", false),
        Scn::Integration => add_integration_failure(&mut facts),
        Scn::ConflictAc2 | Scn::ConflictOpenReview => add_conflict_resolution(&mut facts, scn),
    }
    Case { facts }
}

fn gate_fail_evidence(
    facts: &ClaimFacts,
    id: &str,
    subject: EvidenceSubject,
    criteria: &[&str],
    producer: EvidenceProducer,
    surfaces: BTreeMap<Surface, thala_domain::digest::Digest>,
) -> Evidence {
    Evidence {
        id: EvidenceId::from(id),
        claim: facts.claim.id.clone(),
        subject,
        producer,
        criteria: criteria
            .iter()
            .map(|c| AcceptanceCriterionId::from(*c))
            .collect(),
        required_surfaces: surfaces,
        verdict: EvidenceVerdict::Fail {
            findings: Vec::new(),
        },
        origin: JobRef {
            job: JobId::from(format!("{id}-job")),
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
    }
}

fn ship_for(facts: &ClaimFacts, source: &Candidate, conflict: bool) -> ShipCandidate {
    ShipCandidate::new(
        facts.claim.id.clone(),
        source.id.clone(),
        TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: CommitId::from("T0"),
        },
        MergeStrategy::MergeCommit,
        TreeId::from("result-tree"),
        conflict.then(|| ConflictInfo {
            hunks: vec![ConflictHunk {
                file: "src/lib.rs".into(),
                start: 1,
                end: 4,
            }],
        }),
        Seq(facts.observed_seq.0 + 1),
    )
}

fn add_integration_failure(facts: &mut ClaimFacts) {
    let source = facts.candidates[0].clone();
    let ship = ship_for(facts, &source, false);
    let gate = facts
        .gates
        .iter()
        .find(|gate| gate.evidence_surfaces.contains(&Surface::IntegrationTree))
        .expect("fixture has an integration gate");
    let surfaces = ship.surfaces(&source, facts.spec.content_digest()).surfaces;
    let evidence = gate_fail_evidence(
        facts,
        "integration-failure",
        EvidenceSubject::ShipCandidate(ship.id.clone()),
        &["AC-3"],
        EvidenceProducer::Gate {
            identity: gate.identity(),
        },
        surfaces,
    );
    facts
        .evidence_seq
        .insert(evidence.id.clone(), Seq(facts.observed_seq.0 + 50));
    facts.evidence.push(evidence);
    facts.ship_candidates.push(ship);
}

/// 衝突解法：build attempt 2 由 M1 產生的 ConflictResolution candidate，有自己的 AC-1、AC-2 Pass，
/// 之後有一筆較新的 reviewer Fail（AC-2，或沒有對應驗收）。
fn add_conflict_resolution(facts: &mut ClaimFacts, scn: Scn) {
    let source = facts.candidates[0].clone();
    let ship = ship_for(facts, &source, true);
    let origin = scn.origin();
    let mut job = facts
        .jobs
        .iter()
        .find(|j| j.r#ref.job == JobId::from("job-build-1"))
        .unwrap()
        .clone();
    job.r#ref = origin.clone();
    job.agent_model = m1();
    job.reservation = ReservationId::from("reservation-build-2");
    facts.jobs.push(job);
    let resolution = Candidate::new(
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
        Some(
            AcceptanceRecord::new(Some(origin), None, Seq(facts.observed_seq.0), checks()).unwrap(),
        ),
    );
    let surfaces = resolution.surfaces(facts.spec.content_digest()).surfaces;
    let pass: Vec<Evidence> = facts
        .evidence
        .iter()
        .filter(|e| e.subject == EvidenceSubject::Candidate(source.id.clone()))
        .cloned()
        .collect();
    for (index, mut evidence) in pass.into_iter().enumerate() {
        evidence.id = EvidenceId::from(format!("resolution-pass-{index}"));
        evidence.subject = EvidenceSubject::Candidate(resolution.id.clone());
        evidence.required_surfaces = surfaces.clone();
        facts.evidence_seq.insert(
            evidence.id.clone(),
            Seq(facts.observed_seq.0 + 10 + index as u64),
        );
        facts.evidence.push(evidence);
    }
    let criteria: &[&str] = if scn == Scn::ConflictAc2 {
        &["AC-2"]
    } else {
        &[]
    };
    let fail = gate_fail_evidence(
        facts,
        "resolution-fail",
        EvidenceSubject::Candidate(resolution.id.clone()),
        criteria,
        EvidenceProducer::Reviewer { round: 2 },
        surfaces,
    );
    facts
        .evidence_seq
        .insert(fail.id.clone(), Seq(facts.observed_seq.0 + 50));
    facts.evidence.push(fail);
    facts.candidates.push(resolution);
    facts.ship_candidates.push(ship);
}

// ---- 推導與預留 ----

fn step_of(facts: &ClaimFacts) -> NextStep {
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

fn build_readies(facts: &ClaimFacts) -> Vec<ReadyJob> {
    actions(facts)
        .into_iter()
        .filter_map(|a| match a {
            NextAction::ReadyJob(r) if r.stage == build_stage() => Some(r),
            _ => None,
        })
        .collect()
}

/// 該 stage 有 ReadyJob 且綁定都相同（AC-1、AC-2 同時失敗會各產生一個相同的），回傳它。
fn only_ready(facts: &ClaimFacts, ctx: &str) -> ReadyJob {
    let readies = build_readies(facts);
    assert!(!readies.is_empty(), "{ctx}: {:?}", actions(facts));
    assert!(
        readies.iter().all(|r| *r == readies[0]),
        "{ctx}: {readies:?}"
    );
    readies[0].clone()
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
    let env = RuntimeEnvelope {
        runtime_instance_id: facts.current_runtime_instance_id.clone(),
        pid: 200 + u64::from(job_ref.attempt),
        process_start_time: 10,
        process_group_id: 200 + u64::from(job_ref.attempt),
        nonce: job_ref.job.as_ref().to_owned(),
    };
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

/// 「保留」：keep_pending 恰為該 job，supersede 與 dispatch 都是空的。
fn assert_kept(facts: &ClaimFacts, job: &JobRef, ctx: &str) {
    let outcome = reconcile_pending_ready(
        facts,
        &actions(facts),
        &actions(&capacity_neutral_facts(facts)),
    );
    assert_eq!(outcome.keep_pending, vec![job.clone()], "{ctx}");
    assert!(
        outcome.supersede.is_empty(),
        "{ctx}: {:?}",
        outcome.supersede
    );
    assert!(outcome.dispatch.is_empty(), "{ctx}: {:?}", outcome.dispatch);
}

/// 預留與 launch pending 前後各檢查一次保留。
fn assert_kept_both(facts: &mut ClaimFacts, job: &JobRef, ctx: &str) {
    assert_kept(facts, job, &format!("{ctx} 預留後"));
    facts.launch_pending_jobs.insert(job.clone());
    assert_kept(facts, job, &format!("{ctx} launch pending"));
    facts.launch_pending_jobs.remove(job);
}

fn next_attempt(facts: &ClaimFacts) -> u32 {
    facts
        .jobs
        .iter()
        .filter(|j| j.stage == build_stage())
        .map(|j| j.r#ref.attempt)
        .max()
        .unwrap()
        + 1
}

fn trace_reason(facts: &ClaimFacts) -> Option<ProduceReason> {
    step_of(facts)
        .selection_traces
        .get(&build_stage())
        .and_then(|t| t.reason.clone())
}

fn excluded_models(facts: &ClaimFacts) -> Vec<AgentModel> {
    step_of(facts)
        .selection_traces
        .get(&build_stage())
        .map(|t| t.excluded.iter().map(|(m, _)| m.clone()).collect())
        .unwrap_or_default()
}

fn scheduling_kinds(facts: &ClaimFacts, model: &AgentModel) -> Vec<Kind> {
    step_of(facts)
        .selection_traces
        .get(&build_stage())
        .and_then(|t| t.scheduling.as_ref())
        .map(|s| {
            s.reasons
                .iter()
                .filter(|r| r.agent_model.as_ref() == Some(model))
                .map(|r| r.kind)
                .collect()
        })
        .unwrap_or_default()
}

/// 沒有 candidate 的第一次 build 會選 O。
fn assert_first_build_picks_other(policy: bool) {
    let mut facts = ClaimFactsBuilder::new("repair-first").build();
    configure(&mut facts, policy);
    assert_eq!(only_ready(&facts, "第一次 build").agent_model, other());
}

fn ctx(scn: Scn, policy: bool) -> String {
    format!("{scn:?} policy={policy}")
}

// ---- (a) 下一個 attempt 是原模型，預留後保留 ----

#[test]
fn repair_reuses_the_producing_model_and_is_kept() {
    for policy in [false, true] {
        assert_first_build_picks_other(policy);
        for scn in ALL {
            let ctx = ctx(scn, policy);
            let mut c = fixture(scn, policy);
            assert_eq!(
                trace_reason(&c.facts),
                Some(ProduceReason::SemanticRepair {
                    failed_attempt: scn.origin()
                }),
                "{ctx}"
            );
            // producer 的原因與輸入：整合 gate 仍是 IntegrationRepair；衝突解法的審查退回走衝突流程。
            let producers = step_of(&c.facts).trace.producers;
            let (input, reason) = match scn {
                Scn::Unit | Scn::Review | Scn::ConflictAc2 => (
                    StageInput::CurrentCandidate,
                    ProduceReason::SemanticRepair {
                        failed_attempt: scn.origin(),
                    },
                ),
                Scn::ConflictOpenReview => (
                    StageInput::ShipCandidate,
                    ProduceReason::SemanticRepair {
                        failed_attempt: scn.origin(),
                    },
                ),
                Scn::Integration => (
                    StageInput::ShipCandidate,
                    ProduceReason::IntegrationRepair {
                        evidence: EvidenceId::from("integration-failure"),
                    },
                ),
            };
            assert!(
                producers.iter().any(
                    |p| matches!(p, Producer::Stage { stage, input: i, reason: r }
                    if *stage == build_stage() && *i == input && *r == reason)
                ),
                "{ctx}: {producers:?}"
            );
            assert!(excluded_models(&c.facts).contains(&other()), "{ctx}");
            if policy {
                assert!(
                    scheduling_kinds(&c.facts, &other()).contains(&Kind::SemanticRepairKeepsModel),
                    "{ctx}"
                );
            }
            let ready = only_ready(&c.facts, &ctx);
            assert_eq!(ready.agent_model, m1(), "{ctx}");
            assert_eq!(ready.attempt, next_attempt(&c.facts), "{ctx}");
            let job = reserve(&mut c.facts, &ready, "keep");
            assert_kept_both(&mut c.facts, &job, &ctx);
        }
    }
}

#[test]
fn unit_and_review_failing_together_dispatch_one_original_model_job() {
    for policy in [false, true] {
        let mut c = fixture(Scn::Unit, policy);
        set_verdict(&mut c.facts, "AC-2", false);
        let ctx = ctx(Scn::Unit, policy);
        let ready = only_ready(&c.facts, &ctx);
        assert_eq!(ready.agent_model, m1(), "{ctx}");
        let outcome = reconcile_pending_ready(
            &c.facts,
            &actions(&c.facts),
            &actions(&capacity_neutral_facts(&c.facts)),
        );
        assert_eq!(outcome.dispatch, vec![ready.clone()], "{ctx}");
        let job = reserve(&mut c.facts, &ready, "both");
        assert_kept_both(&mut c.facts, &job, &ctx);
    }
}

// ---- (b) 重做的 job 失敗 ----

fn ready_kept(c: &mut Case, expected: &AgentModel, tag: &str, ctx: &str) -> (ReadyJob, JobRef) {
    let ready = only_ready(&c.facts, ctx);
    assert_eq!(&ready.agent_model, expected, "{ctx}");
    assert_eq!(ready.attempt, next_attempt(&c.facts), "{ctx}");
    let job = reserve(&mut c.facts, &ready, tag);
    assert_kept_both(&mut c.facts, &job, ctx);
    (ready, job)
}

#[test]
fn redo_failures_keep_reassign_or_continue_the_reassigned_model() {
    for policy in [false, true] {
        for scn in ALL {
            let ctx = ctx(scn, policy);
            let base = fixture(scn, policy);
            let mut first = Case {
                facts: base.facts.clone(),
            };
            let (_, redo) = ready_kept(&mut first, &m1(), "redo", &ctx);
            // Timeout：仍是原模型並保留。
            let mut timeout = Case {
                facts: first.facts.clone(),
            };
            fail_reserved(&mut timeout.facts, &redo, FailureClass::Timeout);
            assert_eq!(
                trace_reason(&timeout.facts),
                Some(ProduceReason::SemanticRepair {
                    failed_attempt: scn.origin()
                }),
                "{ctx} Timeout"
            );
            ready_kept(
                &mut timeout,
                &m1(),
                "after-timeout",
                &format!("{ctx} Timeout"),
            );
            // ModelUnavailable、Capacity：改派並保留；改派後 Unknown 沿用改派的模型。
            for failure in [FailureClass::ModelUnavailable, FailureClass::Capacity] {
                let ctx = format!("{ctx} {failure:?}");
                let mut reassigned = Case {
                    facts: first.facts.clone(),
                };
                fail_reserved(&mut reassigned.facts, &redo, failure);
                assert_eq!(
                    trace_reason(&reassigned.facts),
                    Some(ProduceReason::Reassign),
                    "{ctx}"
                );
                let (_, moved) = ready_kept(&mut reassigned, &other(), "moved", &ctx);
                fail_reserved(&mut reassigned.facts, &moved, FailureClass::Unknown);
                assert_eq!(
                    trace_reason(&reassigned.facts),
                    Some(ProduceReason::SemanticRepair {
                        failed_attempt: moved.clone()
                    }),
                    "{ctx} Unknown"
                );
                ready_kept(&mut reassigned, &other(), "after-unknown", &ctx);
            }
        }
    }
}

// ---- (c) 原模型滿格或限流：等待，不改派 ----

fn assert_waiting_without_ready(facts: &ClaimFacts, expected_rate_limit: bool, ctx: &str) {
    let actions = actions(facts);
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, NextAction::ReadyJob(r) if r.persona == Persona::Builder)),
        "{ctx}: {actions:?}"
    );
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, NextAction::Blocked { .. })),
        "{ctx}: {actions:?}"
    );
    let waiting = actions.iter().any(|a| match a {
        NextAction::Waiting(WaitingCondition::RateLimitRetryAfter { .. }) => expected_rate_limit,
        NextAction::Waiting(WaitingCondition::AgentCapacity) => !expected_rate_limit,
        _ => false,
    });
    assert!(waiting, "{ctx}: {actions:?}");
}

fn make_full(facts: &mut ClaimFacts) {
    facts
        .resources
        .running_jobs_per_subscription
        .insert("claude".into(), 9);
}

fn make_rate_limited(facts: &mut ClaimFacts) {
    for s in &mut facts.resources.subscriptions {
        if s.agent_model == m1() {
            s.rate_limited_retry_after_secs = Some(60);
        }
    }
}

#[test]
fn full_or_rate_limited_original_model_waits_instead_of_reassigning() {
    for policy in [false, true] {
        for scn in ALL {
            for rate_limit in [false, true] {
                let ctx = format!("{} rate_limit={rate_limit}", ctx(scn, policy));
                let apply = |facts: &mut ClaimFacts| {
                    if rate_limit {
                        make_rate_limited(facts)
                    } else {
                        make_full(facts)
                    }
                };
                let mut c = fixture(scn, policy);
                apply(&mut c.facts);
                assert_waiting_without_ready(&c.facts, rate_limit, &ctx);
                // 先預留、後來才滿格或限流：同一個 job 仍在 keep_pending。
                let mut c = fixture(scn, policy);
                let (_, job) = ready_kept(&mut c, &m1(), "before-full", &ctx);
                apply(&mut c.facts);
                assert_kept_both(&mut c.facts, &job, &ctx);
            }
        }
    }
}

// ---- (d) 原模型不能用：改派，預留後保留 ----

struct Unusable {
    name: &'static str,
    /// 只在啟用策略時才不能用。
    policy_only: bool,
    apply: fn(&mut ClaimFacts),
    /// 啟用策略時，選模紀錄應有的對應原因。
    kind: Kind,
}

fn m1_subscription(
    facts: &mut ClaimFacts,
) -> &mut thala_domain::resource::SubscriptionAvailability {
    facts
        .resources
        .subscriptions
        .iter_mut()
        .find(|s| s.agent_model == m1())
        .unwrap()
}

fn owner_disable(facts: &mut ClaimFacts) {
    facts.snapshots.insert(
        SnapshotKind::AgentCapability,
        Snapshot::new(
            SnapshotKind::AgentCapability,
            Seq(10),
            SnapshotBody::AgentCapability {
                available: vec![],
                discovered: vec![DiscoveryRecord {
                    harness: HarnessKind::Claude,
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
}

fn unusable_cases() -> Vec<Unusable> {
    vec![
        Unusable {
            name: "週額度過低",
            policy_only: false,
            apply: |f| m1_subscription(f).weekly_remaining_pct = Some(5),
            kind: Kind::WeeklyQuotaLow,
        },
        Unusable {
            name: "週額度用盡",
            policy_only: false,
            apply: |f| m1_subscription(f).weekly_remaining_pct = Some(0),
            kind: Kind::WeeklyQuotaLow,
        },
        Unusable {
            name: "限流且額度用盡",
            policy_only: false,
            apply: |f| {
                let s = m1_subscription(f);
                s.weekly_remaining_pct = Some(0);
                s.rate_limited_retry_after_secs = Some(60);
            },
            kind: Kind::WeeklyQuotaLow,
        },
        Unusable {
            name: "預留下限",
            policy_only: false,
            apply: |f| m1_subscription(f).weekly_remaining_pct = Some(12),
            kind: Kind::ReserveFloorRefused,
        },
        Unusable {
            name: "5 小時用盡",
            policy_only: false,
            apply: |f| m1_subscription(f).five_hour_exhausted = true,
            kind: Kind::FiveHourExhausted,
        },
        Unusable {
            name: "登入失效",
            policy_only: false,
            apply: |f| m1_subscription(f).credential_ok = false,
            kind: Kind::SubscriptionDoctorUnavailable,
        },
        Unusable {
            name: "owner 停用",
            policy_only: false,
            apply: owner_disable,
            kind: Kind::OwnerDisabled,
        },
        Unusable {
            name: "授權移除",
            policy_only: false,
            apply: |f| f.authorization.allowed_agent_models = vec![other()],
            kind: Kind::NotAuthorized,
        },
        Unusable {
            name: "守門線",
            policy_only: true,
            apply: |f| {
                // 以明確設定的守門線驗證改派，不依賴範例策略的 claude 上限。
                let scheduling = f.scheduling.as_mut().unwrap();
                scheduling
                    .policy
                    .subscriptions
                    .get_mut("claude")
                    .unwrap()
                    .max_used_pct = Some(90);
                scheduling.policy_digest = scheduling.policy.digest();
                m1_subscription(f).weekly_remaining_pct = Some(15);
            },
            kind: Kind::GuardLineReached,
        },
        Unusable {
            name: "策略不給 builder 角色",
            policy_only: true,
            apply: |f| {
                for entry in &mut f.scheduling.as_mut().unwrap().policy.models {
                    if entry.agent_model == m1() {
                        entry.personas.retain(|p| *p != Persona::Builder);
                    }
                }
            },
            kind: Kind::RoleMismatch,
        },
        Unusable {
            name: "停派",
            policy_only: true,
            apply: |f| {
                f.scheduling
                    .as_mut()
                    .unwrap()
                    .dispatch_disabled_harnesses
                    .push("claude".into())
            },
            kind: Kind::DispatchDisabled,
        },
        Unusable {
            name: "adapter 不支援",
            policy_only: true,
            apply: |f| {
                f.scheduling
                    .as_mut()
                    .unwrap()
                    .adapter_supported
                    .retain(|m| *m != m1())
            },
            kind: Kind::AdapterUnsupported,
        },
    ]
}

/// 原模型恢復：授權、額度、能力 snapshot、策略都回到可用，而且恢復後排在授權與剩餘額度的最前面。
fn recover(facts: &mut ClaimFacts, pristine_scheduling: &Option<SchedulingSelectionFacts>) {
    facts.authorization.allowed_agent_models = vec![m1(), other()];
    facts.resources.subscriptions = vec![subscription(m1(), 90), subscription(other(), 80)];
    facts.snapshots.remove(&SnapshotKind::AgentCapability);
    facts.scheduling = pristine_scheduling.clone();
}

#[test]
fn unusable_original_model_reassigns_and_the_reserved_job_is_kept() {
    for policy in [false, true] {
        for scn in ALL {
            for case in unusable_cases() {
                if case.policy_only && !policy {
                    continue;
                }
                let ctx = format!("{} {}", ctx(scn, policy), case.name);
                let mut c = fixture(scn, policy);
                let pristine = c.facts.scheduling.clone();
                (case.apply)(&mut c.facts);
                assert_eq!(
                    trace_reason(&c.facts),
                    Some(ProduceReason::Reassign),
                    "{ctx}"
                );
                let step = step_of(&c.facts);
                let trace = step.selection_traces.get(&build_stage()).unwrap();
                assert!(trace.excluded.iter().any(|(m, _)| *m == m1()), "{ctx}");
                if policy {
                    assert!(
                        scheduling_kinds(&c.facts, &m1()).contains(&case.kind),
                        "{ctx}"
                    );
                }
                let (_, job) = ready_kept(&mut c, &other(), "moved", &ctx);
                // 原模型恢復（而且排在前面）：仍沿用已預留的改派 job，原因仍是 Reassign。
                let mut recovered = Case {
                    facts: c.facts.clone(),
                };
                recover(&mut recovered.facts, &pristine);
                assert_eq!(
                    trace_reason(&recovered.facts),
                    Some(ProduceReason::Reassign),
                    "{ctx}"
                );
                assert_kept_both(&mut recovered.facts, &job, &format!("{ctx} 恢復後"));
                // 改派的 job 逾時而原模型仍不能用：再派的仍是改派的模型。
                let mut timeout = Case {
                    facts: c.facts.clone(),
                };
                fail_reserved(&mut timeout.facts, &job, FailureClass::Timeout);
                ready_kept(
                    &mut timeout,
                    &other(),
                    "after-timeout",
                    &format!("{ctx} 逾時"),
                );
                // 改派的 job 沒有啟動就失去 current、原模型已恢復：回到原模型。
                let mut lost = recovered;
                lost.facts
                    .jobs
                    .iter_mut()
                    .find(|j| j.r#ref == job)
                    .unwrap()
                    .current = false;
                assert_eq!(
                    only_ready(&lost.facts, &ctx).agent_model,
                    m1(),
                    "{ctx} 失去 current"
                );
            }
        }
    }
}

// ---- (e) 改派並預留後原模型恢復，再啟用或切換策略 ----

#[test]
fn policy_change_after_reassign_replaces_the_job_with_one_original_model_job() {
    for start_policy in [false, true] {
        for scn in ALL {
            let ctx = format!("{} 起始策略={start_policy}", ctx(scn, start_policy));
            let mut c = fixture(scn, start_policy);
            let pristine = c.facts.scheduling.clone();
            m1_subscription(&mut c.facts).weekly_remaining_pct = Some(0);
            let (_, job) = ready_kept(&mut c, &other(), "moved", &ctx);
            recover(&mut c.facts, &pristine);
            assert_kept(&c.facts, &job, &ctx);
            // 啟用（或切換）策略：預留後的啟用序號較新。
            let mut activation = policy_selection();
            activation.activated_seq = Seq(c.facts.observed_seq.0 + 100);
            c.facts.scheduling = Some(activation);
            let outcome = reconcile_pending_ready(
                &c.facts,
                &actions(&c.facts),
                &actions(&capacity_neutral_facts(&c.facts)),
            );
            assert_eq!(outcome.supersede, vec![job.clone()], "{ctx}");
            assert_eq!(outcome.dispatch.len(), 1, "{ctx}");
            assert_eq!(outcome.dispatch[0].agent_model, m1(), "{ctx}");
        }
    }
}

#[test]
fn only_the_original_model_authorized_waits_for_recovery_without_it_being_reassigned() {
    for policy in [false, true] {
        for scn in ALL {
            let ctx = ctx(scn, policy);
            let mut c = fixture(scn, policy);
            let pristine = c.facts.scheduling.clone();
            c.facts.authorization.allowed_agent_models = vec![m1()];
            c.facts.resources.subscriptions = vec![subscription(m1(), 0)];
            let actions = actions(&c.facts);
            assert!(
                actions.iter().any(|a| matches!(
                    a,
                    NextAction::Blocked {
                        reason: BlockedReason::NoEligibleAgentModel
                    }
                )),
                "{ctx}: {actions:?}"
            );
            assert!(build_readies(&c.facts).is_empty(), "{ctx}");
            c.facts.resources.subscriptions = vec![subscription(m1(), 90)];
            c.facts.scheduling = pristine;
            assert_eq!(only_ready(&c.facts, &ctx).agent_model, m1(), "{ctx}");
        }
    }
}

fn allow_pi(facts: &mut ClaimFacts, budget: u64) {
    facts.authorization.api_fallback = ApiFallback::AllowedAfterSubscriptions;
    facts.resources.api_budget_remaining = Units(budget);
    facts.resources.provider_of_model.insert(
        pi_model(),
        thala_domain::measurement::ProviderClassKind::Unclassified,
    );
}

#[test]
fn original_pi_model_is_kept_with_api_budget_and_reassigned_without() {
    for policy in [false, true] {
        for scn in [Scn::Unit, Scn::Review, Scn::Integration] {
            let ctx = ctx(scn, policy);
            let mut c = fixture(scn, policy);
            c.facts.authorization.allowed_agent_models = vec![other(), pi_model()];
            c.facts.resources.subscriptions = vec![subscription(other(), 80)];
            c.facts
                .jobs
                .iter_mut()
                .find(|j| j.r#ref == scn.origin())
                .unwrap()
                .agent_model = pi_model();
            allow_pi(&mut c.facts, 100);
            let ready = only_ready(&c.facts, &ctx);
            assert_eq!(ready.agent_model, pi_model(), "{ctx} 有預算");
            let job = reserve(&mut c.facts, &ready, "pi");
            assert_kept_both(&mut c.facts, &job, &ctx);
            let mut zero = fixture(scn, policy);
            zero.facts.authorization.allowed_agent_models = vec![other(), pi_model()];
            zero.facts.resources.subscriptions = vec![subscription(other(), 80)];
            zero.facts
                .jobs
                .iter_mut()
                .find(|j| j.r#ref == scn.origin())
                .unwrap()
                .agent_model = pi_model();
            allow_pi(&mut zero.facts, 0);
            assert_eq!(
                trace_reason(&zero.facts),
                Some(ProduceReason::Reassign),
                "{ctx}"
            );
            assert_eq!(
                only_ready(&zero.facts, &ctx).agent_model,
                other(),
                "{ctx} 預算 0"
            );
        }
    }
}

// ---- (f) 沒有原 job：仍照一般選模 ----

#[test]
fn conflict_without_resolution_and_child_output_use_ordinary_selection() {
    for policy in [false, true] {
        // 還沒有解法的衝突。
        let mut facts = ClaimFactsBuilder::new("repair-keep")
            .accepted_candidate("tree", "T0")
            .build();
        configure(&mut facts, policy);
        facts
            .jobs
            .iter_mut()
            .find(|j| j.r#ref.job == JobId::from("job-build-1"))
            .unwrap()
            .agent_model = m1();
        let source = facts.candidates[0].clone();
        let ship = ship_for(&facts, &source, true);
        facts.ship_candidates.push(ship);
        let ctx = format!("未解的衝突 policy={policy}");
        assert_eq!(trace_reason(&facts), Some(ProduceReason::Initial), "{ctx}");
        assert_eq!(only_ready(&facts, &ctx).agent_model, other(), "{ctx}");
        // 子 claim 產生的 candidate 被退回。
        let mut child = fixture(Scn::Unit, policy).facts;
        child.candidates[0].lineage.origin = CandidateOrigin::ChildOutput(ClaimId::from("child"));
        child.candidates[0].accepted.as_mut().unwrap().by_job = None;
        let ctx = format!("子 claim policy={policy}");
        assert_eq!(trace_reason(&child), Some(ProduceReason::Initial), "{ctx}");
        assert_eq!(only_ready(&child, &ctx).agent_model, other(), "{ctx}");
    }
}

// ---- (f) 改派後已預留的 job，自己的額度掉到預留下限以下 ----

#[test]
fn reserved_replacement_is_kept_when_its_own_quota_drops_below_the_floor() {
    for scn in ALL {
        let ctx = format!("{} 預留下限以下", ctx(scn, true));
        let mut c = fixture(scn, true);
        let pristine = c.facts.scheduling.clone();
        m1_subscription(&mut c.facts).weekly_remaining_pct = Some(0);
        assert_eq!(
            trace_reason(&c.facts),
            Some(ProduceReason::Reassign),
            "{ctx}"
        );
        let (_, job) = ready_kept(&mut c, &other(), "moved", &ctx);
        recover(&mut c.facts, &pristine);
        for s in &mut c.facts.resources.subscriptions {
            if s.agent_model == other() {
                s.weekly_remaining_pct = Some(12);
            }
        }
        assert_kept_both(&mut c.facts, &job, &format!("{ctx} 原模型恢復後"));
    }
}
