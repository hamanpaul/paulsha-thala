//! 修訂 spec 的採納路徑（#189）：新版 spec 隨第一個以它為準的 plan 生效，之後回到建置。
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::decision::DecisionKind;
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{BudgetId, ClaimId, DecisionId, StageId};
use thala_domain::next_step::{derive_next_step, Derivation, NextAction, NextStep};
use thala_domain::plan::Plan;
use thala_domain::ports::DeterministicFallback;
use thala_domain::spec::Spec;
use thala_store::connection::Connection;
use thala_store::facts::load_claim_facts;
use thala_store::write::{adopt_plan_with_review, insert_plan, insert_spec};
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
    insert_spec(db, &spec).unwrap();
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
    use thala_domain::job::{JobOutcome, JobResult, JobResultBinding, JobState, RuntimeEnvelope};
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
