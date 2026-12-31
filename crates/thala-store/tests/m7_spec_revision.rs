//! 修訂 spec 的採納路徑（#189）：新版 spec 隨第一個以它為準的 plan 生效，之後回到建置。
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::decision::DecisionKind;
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{BudgetId, ClaimId, DecisionId, ReservationId, StageId};
use thala_domain::job::{JobRef, JobState, RuntimeEnvelope};
use thala_domain::next_step::{derive_next_step, Derivation, NextAction, NextStep};
use thala_domain::plan::Plan;
use thala_domain::ports::DeterministicFallback;
use thala_domain::spec::Spec;
use thala_store::connection::Connection;
use thala_store::facts::load_claim_facts;
use thala_store::write::{adopt_plan_with_review, insert_plan, insert_spec_revision};
use thala_testkit::builders::{facts_git_for_test, write_claim_facts_fixture, ClaimFactsBuilder};

fn site() -> (Connection, ClaimId) {
    let mut facts = ClaimFactsBuilder::new("spec-revision")
        .accepted_candidate("tree-spec-revision", "T0")
        .build();
    facts.budgets.push(
        Budget::new(
            BudgetId::from("spec-revision-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(50),
        )
        .unwrap(),
    );
    let db = thala_store::connection::open_in_memory().unwrap();
    write_claim_facts_fixture(&db, &facts).unwrap();
    (db, facts.claim.id)
}

fn derive(facts: &ClaimFacts) -> NextStep {
    match derive_next_step(facts, &facts_git_for_test(facts), &DeterministicFallback) {
        Derivation::Continue(step) => step,
        Derivation::Close(closure) => panic!("claim 不應結案：{closure:?}"),
    }
}

fn ready_stages(step: &NextStep) -> Vec<&str> {
    step.actions()
        .iter()
        .filter_map(|action| match action {
            NextAction::ReadyJob(job) => Some(job.stage.as_ref()),
            _ => None,
        })
        .collect()
}

fn revise(db: &Connection, facts: &ClaimFacts, version: u32) -> Spec {
    let mut spec = facts.spec.clone();
    spec.version = version;
    spec.scope.push_str("（已依裁定修訂）");
    assert!(insert_spec_revision(db, &spec).unwrap());
    spec
}

fn adopt(db: &Connection, facts: &ClaimFacts, spec: &Spec) -> Plan {
    let mut plan = facts.plan.clone().unwrap();
    plan.revision += 1;
    plan.spec_version = spec.version;
    insert_plan(db, &plan).unwrap();
    let decision = DecisionId::from(format!("adopt-{}", plan.revision));
    // 收取可能重跑，重播不得再寫一次。
    for _ in 0..2 {
        adopt_plan_with_review(
            db,
            &plan,
            &decision,
            None,
            facts.authorization.version,
            &|_| true,
        )
        .unwrap();
    }
    plan
}

fn adopted_specs(facts: &ClaimFacts) -> Vec<u32> {
    facts
        .decisions
        .iter()
        .filter_map(|decision| match &decision.kind {
            DecisionKind::SpecAdopted { spec, .. } => Some(spec.version),
            _ => None,
        })
        .collect()
}

#[test]
fn revised_spec_returns_to_build_after_one_new_plan() {
    let (db, claim) = site();
    let before = load_claim_facts(&db, &claim).unwrap();
    let spec = revise(&db, &before, 2);

    let stale = load_claim_facts(&db, &claim).unwrap();
    assert_eq!(stale.claim.spec.version, 1, "採納前仍以舊版驗收");
    assert_eq!(ready_stages(&derive(&stale)), [StageId::PLANNING]);

    let plan = adopt(&db, &stale, &spec);
    let current = load_claim_facts(&db, &claim).unwrap();
    assert_eq!(current.claim.spec.version, 2);
    assert_eq!(current.spec, spec);
    assert_eq!(current.latest_spec, None);
    assert_eq!(current.plan.as_ref(), Some(&plan));
    assert_eq!(adopted_specs(&current), [2]);

    let step = derive(&current);
    assert!(
        step.trace.definitions.ok,
        "{:?}",
        step.trace.definitions.problems
    );
    assert_eq!(ready_stages(&step), ["build"]);
    // 舊 candidate 與它的 evidence 留作歷史，不能用來滿足新版。
    assert_eq!(current.candidates, before.candidates);
    assert_eq!(step.trace.reconciled.current_source, None);
}

/// 已派出、還在執行的 job。
fn launch(db: &Connection, facts: &ClaimFacts, stage: &str, name: &str) -> JobRef {
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|value| value.id.as_ref() == stage)
        .unwrap();
    let runtime = RuntimeEnvelope {
        runtime_instance_id: format!("runtime-{name}"),
        pid: 1,
        process_start_time: 1,
        process_group_id: 1,
        nonce: name.into(),
    };
    let mut job = facts.jobs[0].clone();
    job.r#ref.job = name.into();
    job.stage = stage.id.clone();
    job.persona = stage.persona;
    job.stage_contract_digest = stage.contract_digest();
    job.input.candidate_input = Some(facts.candidates[0].id.clone());
    job.reservation = ReservationId::from(format!("reservation-{name}"));
    job.state = JobState::Launched(runtime.clone());
    job.last_runtime_envelope = Some(runtime);
    job.current = true;
    thala_store::write::insert_job(db, &job).unwrap();
    job.r#ref
}

/// 修訂前派出、採納後才結束的 job 依舊版執行，結果不能算成新版的 candidate 或 evidence。
#[test]
fn jobs_dispatched_for_the_old_spec_are_no_longer_current_after_adoption() {
    let (db, claim) = site();
    let before = load_claim_facts(&db, &claim).unwrap();
    let job = launch(&db, &before, "review", "old-spec-review");
    let current = |facts: &ClaimFacts| {
        let found = facts.jobs.iter().find(|value| value.r#ref == job);
        found.unwrap().current
    };

    let spec = revise(&db, &before, 2);
    let stale = load_claim_facts(&db, &claim).unwrap();
    assert!(current(&stale));
    adopt(&db, &stale, &spec);
    assert!(!current(&load_claim_facts(&db, &claim).unwrap()));
}

/// 已排定、還沒啟動的舊 job 在修訂後的第一次推導就會撤掉，不會等到採納後才以舊輸入啟動。
#[test]
fn reserved_job_for_the_old_spec_is_dropped_before_planning_starts() {
    let (db, claim) = site();
    let before = load_claim_facts(&db, &claim).unwrap();
    let mut job = before.jobs[0].clone();
    job.r#ref.job = "reserved-old-build".into();
    job.reservation = ReservationId::from("reserved-old-build");
    job.state = JobState::Ready;
    job.current = true;
    thala_store::write::insert_job(&db, &job).unwrap();
    revise(&db, &before, 2);

    let facts = load_claim_facts(&db, &claim).unwrap();
    let step = derive(&facts);
    assert_eq!(ready_stages(&step), [StageId::PLANNING]);
    let outcome =
        thala_domain::job::reconcile_pending_ready(&facts, step.actions(), step.actions());
    assert_eq!(outcome.supersede, [job.r#ref]);
}

/// 較舊的版本寫入後不會生效，必須拒絕，不能默默收下。
#[test]
fn older_spec_revision_is_refused_and_not_stored() {
    let (db, claim) = site();
    let before = load_claim_facts(&db, &claim).unwrap();
    revise(&db, &before, 3);
    for version in [2, 3] {
        let mut spec = before.spec.clone();
        spec.version = version;
        spec.scope.push_str("（較晚送出的舊版本）");
        assert!(!insert_spec_revision(&db, &spec).unwrap());
    }
    let versions: String = db
        .query_row(
            "SELECT group_concat(version) FROM (SELECT version FROM specs WHERE spec_id = ?1 ORDER BY version)",
            [before.spec.id.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(versions, "1,3");
}

#[test]
fn spec_revised_again_while_planning_needs_a_plan_for_the_newest_version() {
    let (db, claim) = site();
    let before = load_claim_facts(&db, &claim).unwrap();
    let second = revise(&db, &before, 2);
    let third = revise(&db, &before, 3);

    // 以第 2 版為準的 plan 較晚才採納，仍要依第 3 版重新規劃。
    adopt(&db, &load_claim_facts(&db, &claim).unwrap(), &second);
    let facts = load_claim_facts(&db, &claim).unwrap();
    assert_eq!(facts.claim.spec.version, 2);
    assert_eq!(ready_stages(&derive(&facts)), [StageId::PLANNING]);

    adopt(&db, &facts, &third);
    let facts = load_claim_facts(&db, &claim).unwrap();
    assert_eq!(adopted_specs(&facts), [2, 3]);
    assert_eq!(ready_stages(&derive(&facts)), ["build"]);
}

#[test]
fn risky_plan_for_a_revised_spec_is_reviewed_before_adoption() {
    use std::collections::BTreeSet;
    use thala_domain::ids::Seq;
    use thala_domain::job::{JobOutcome, JobResult, JobResultBinding};
    use thala_domain::persona::Persona;

    let (db, claim) = site();
    let before = load_claim_facts(&db, &claim).unwrap();
    let spec = revise(&db, &before, 2);
    let mut facts = load_claim_facts(&db, &claim).unwrap();
    facts.authorization.require_plan_review_on_risk = true;
    let mut plan = facts.plan.clone().unwrap();
    plan.revision += 1;
    plan.spec_version = spec.version;
    plan.planning_risk.planner_uncertainty = true;
    let mut job = facts.jobs[0].clone();
    job.r#ref.job = "planner-for-revised-spec".into();
    job.stage = StageId::from(StageId::PLANNING);
    job.persona = Persona::Planner;
    job.state = JobState::Terminal { collected: true };
    job.last_runtime_envelope = Some(RuntimeEnvelope {
        runtime_instance_id: "runtime".into(),
        pid: 1,
        process_start_time: 1,
        process_group_id: 1,
        nonce: "nonce".into(),
    });
    facts.pending_results.push(JobResult {
        binding: JobResultBinding {
            job: job.r#ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            runtime_instance_id: "runtime".into(),
            resolved_agent_model: job.agent_model.clone(),
            actual_build: job.input.expected_build,
        },
        result_seq: Seq(facts.observed_seq.0),
        outcome: JobOutcome::Completed {
            payload: serde_json::to_value(&plan).unwrap(),
        },
        terminal_exit: Some(0),
        used_skills: Vec::new(),
    });
    facts.jobs.push(job);

    let stages: BTreeSet<_> = derive(&facts)
        .trace
        .producers
        .iter()
        .filter_map(|producer| match producer {
            thala_domain::next_step::Producer::Stage { stage, .. } => Some(stage.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        stages,
        BTreeSet::from([thala_domain::next_step::plan_review::review_stage(&plan).id]),
        "高風險 plan 應先送審，而不是再規劃一次"
    );
}

/// 修訂 spec 後，builder 可能再次產出與舊 candidate 相同的內容。相同內容不會重複建立 candidate，
/// 所以沿用舊的那一個，依新版重新審查，否則這張 claim 只能一直重試（#118）。
#[test]
fn same_content_after_a_spec_revision_reuses_the_older_candidate() {
    use thala_domain::evidence::{EvidenceProducer, EvidenceVerdict};
    use thala_domain::ids::{CommitId, Seq};
    use thala_domain::next_step::{candidate_serves_spec, same_content_reason};

    let (db, claim) = site();
    let before = load_claim_facts(&db, &claim).unwrap();
    let old = before.candidates[0].clone();
    let produced = |job: &JobRef, name: &str| {
        let facts = load_claim_facts(&db, &claim).unwrap();
        thala_store::write::insert_decision(
            &db,
            &thala_domain::decision::Decision {
                id: DecisionId::from(name),
                claim: Some(claim.clone()),
                kind: DecisionKind::CandidateNotRetained {
                    commit: CommitId::from(name),
                    job: job.clone(),
                    reason: same_content_reason(&old.id),
                },
                seq: Seq(facts.observed_seq.0 + 1),
            },
        )
        .unwrap();
    };
    // 依舊版派出的 builder，不論在採納前或採納後收取，都不代表內容符合新版。
    let early = launch(&db, &before, "build", "old-spec-build");
    let late = launch(&db, &before, "build", "old-spec-late-build");
    produced(&early, "before-adoption");
    let spec = revise(&db, &before, 2);
    adopt(&db, &load_claim_facts(&db, &claim).unwrap(), &spec);
    produced(&late, "after-adoption");
    let facts = load_claim_facts(&db, &claim).unwrap();
    assert!(!candidate_serves_spec(&facts, &old));
    assert_eq!(derive(&facts).trace.reconciled.current_source, None);

    let rebuilt = launch(&db, &before, "build", "new-spec-build");
    produced(&rebuilt, "after-revision");
    let facts = load_claim_facts(&db, &claim).unwrap();
    assert!(candidate_serves_spec(&facts, &old));
    let step = derive(&facts);
    assert_eq!(step.trace.reconciled.current_source.as_ref(), Some(&old.id));
    // 依舊版通過的 gate 與審查不能沿用。
    assert!(facts.evidence.iter().any(|item| matches!(
        item.producer,
        EvidenceProducer::Reviewer { .. }
    ) && item.verdict == EvidenceVerdict::Pass));
    assert_eq!(ready_stages(&step), ["unit-gate", "review"]);
}
