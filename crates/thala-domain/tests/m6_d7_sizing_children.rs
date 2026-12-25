//! D7：拆分判定與回答必須綁定目前的 plan。
use std::collections::{BTreeMap, BTreeSet};
use thala_domain::budget::Units;
use thala_domain::child_claim::ChildClaimAllowanceRecord;
use thala_domain::decision::{
    decision_for_answer, AnswerError, AnswerRecord, Decision, DecisionKind,
};
use thala_domain::digest::Digest;
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{ChildName, Seq};
use thala_domain::job::{
    InputManifest, Job, JobOutcome, JobRef, JobResult, JobResultBinding, JobState, RuntimeEnvelope,
    Shell,
};
use thala_domain::next_step::{
    plan_review::{
        sizing_blocks_adoption, sizing_child_gap, sizing_needs_answer, sizing_resolution,
        SizingChildGapKind,
    },
    Question,
};
use thala_domain::persona::Persona;
use thala_domain::plan::{AcceptanceProducer, Plan};
use thala_domain::workflow::Workflow;
use thala_testkit::builders::ClaimFactsBuilder;

fn fixture() -> (ClaimFacts, Plan) {
    let mut facts = ClaimFactsBuilder::new("parent").build();
    facts.decisions.clear();
    facts.latest_authorization = None;
    facts.authorization.child_claim_allowance = Some(ChildClaimAllowanceRecord {
        allowed_children: BTreeSet::new(),
        budget_units_per_child: Units(1),
        total_budget_units: Units(1),
        max_children: 1,
    });
    facts.workflow =
        serde_json::from_str(include_str!("fixtures/workflow/classify_children.json")).unwrap();
    facts.workflow.children.truncate(1);
    let child_workflow: Workflow = serde_json::from_str(include_str!(
        "fixtures/workflow/multi_producer_integrate.json"
    ))
    .unwrap();
    facts.workflow.children[0].workflow = child_workflow.identity();
    let mut plan = facts.plan.take().unwrap();
    plan.planning_risk.sizing_not_green = true;
    plan.acceptance_mapping.clear();
    (facts, plan)
}
fn resolve(facts: &mut ClaimFacts, plan: &Plan) {
    facts.decisions.push(Decision {
        id: "resolved".into(),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::BlockedResolved {
            reason_resolved: sizing_resolution(plan),
        },
        seq: Seq(1),
    });
}
fn output(facts: &mut ClaimFacts, plan: &Plan) {
    let model = facts
        .authorization
        .allowed_agent_models
        .first()
        .unwrap()
        .clone();
    let job = Job {
        r#ref: JobRef {
            job: "planner".into(),
            attempt: 1,
        },
        claim: facts.claim.id.clone(),
        stage: "planning".into(),
        persona: Persona::Planner,
        agent_model: model.clone(),
        shell: Shell::Bash,
        stage_contract_digest: Digest::of(&"planner"),
        input: InputManifest {
            skill_list_digest: plan.skill_list_digest,
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input: None,
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
            child_inputs: BTreeMap::new(),
        },
        reservation: "reservation".into(),
        generation: 0,
        state: JobState::Terminal { collected: true },
        last_runtime_envelope: Some(RuntimeEnvelope {
            runtime_instance_id: "runtime".into(),
            pid: 42,
            process_start_time: 1,
            process_group_id: 42,
            nonce: "nonce".into(),
        }),
        current: true,
    };
    facts.pending_results.clear();
    facts.jobs.clear();
    facts.pending_results.push(JobResult {
        binding: JobResultBinding {
            job: job.r#ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            runtime_instance_id: "runtime".into(),
            resolved_agent_model: model,
            actual_build: None,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::to_value(plan).unwrap(),
        },
        used_skills: vec![],
        result_seq: Seq(1),
        terminal_exit: Some(0),
    });
    facts.jobs.push(job);
}
#[test]
fn declaration_and_reference_rules() {
    let (mut facts, mut plan) = fixture();
    assert_eq!(
        sizing_child_gap(&facts, &plan),
        Some(SizingChildGapKind::PlanOmitsReference)
    );
    assert!(!sizing_needs_answer(&facts, &plan));
    assert!(sizing_blocks_adoption(&facts, &plan));
    plan.acceptance_mapping.insert(
        "AC-1".into(),
        AcceptanceProducer::ChildClaim(ChildName::from("other")),
    );
    assert_eq!(
        sizing_child_gap(&facts, &plan),
        Some(SizingChildGapKind::PlanOmitsReference)
    );
    facts
        .authorization
        .child_claim_allowance
        .as_mut()
        .unwrap()
        .allowed_children
        .insert("child_a".into());
    assert_eq!(
        sizing_child_gap(&facts, &plan),
        Some(SizingChildGapKind::PlanOmitsReference)
    );
    plan.acceptance_mapping.insert(
        "AC-1".into(),
        AcceptanceProducer::ChildClaim(ChildName::from("child_a")),
    );
    assert_eq!(sizing_child_gap(&facts, &plan), None);
    assert!(!sizing_blocks_adoption(&facts, &plan));
    plan.acceptance_mapping.clear();
    facts.decisions.push(Decision {
        id: "adopted".into(),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::PlanAdopted {
            plan: plan.id.clone(),
            revision: plan.revision,
            plan_review: None,
        },
        seq: Seq(1),
    });
    assert_eq!(sizing_child_gap(&facts, &plan), None);
    plan.revision += 1;
    assert_eq!(
        sizing_child_gap(&facts, &plan),
        Some(SizingChildGapKind::PlanOmitsReference)
    );
    plan.revision -= 1;
    facts.decisions.clear();
    plan.planning_risk.sizing_not_green = false;
    assert_eq!(sizing_child_gap(&facts, &plan), None);
    assert!(!sizing_blocks_adoption(&facts, &plan));
    plan.planning_risk.sizing_not_green = true;
    let auth = facts.authorization.clone();
    facts.authorization.child_claim_allowance = None;
    assert_eq!(sizing_child_gap(&facts, &plan), None);
    facts.latest_authorization = Some(auth.clone());
    assert_eq!(
        sizing_child_gap(&facts, &plan),
        Some(SizingChildGapKind::PlanOmitsReference)
    );
    facts.authorization = auth;
    facts
        .latest_authorization
        .as_mut()
        .unwrap()
        .child_claim_allowance = None;
    assert_eq!(sizing_child_gap(&facts, &plan), None);
}
#[test]
fn missing_declarations_and_answers() {
    let (mut facts, mut plan) = fixture();
    facts.workflow.children[0].name = "bad/name".into();
    assert_eq!(
        sizing_child_gap(&facts, &plan),
        Some(SizingChildGapKind::NoUsableDeclaration)
    );
    let shipped: Workflow =
        serde_json::from_str(include_str!("fixtures/workflow/satisfy_until_done.json")).unwrap();
    facts.workflow.children[0].name = "child_a".into();
    facts.workflow.children[0].workflow = shipped.identity();
    assert_eq!(
        sizing_child_gap(&facts, &plan),
        Some(SizingChildGapKind::NoUsableDeclaration)
    );
    facts.workflow.children.clear();
    assert_eq!(
        sizing_child_gap(&facts, &plan),
        Some(SizingChildGapKind::NoUsableDeclaration)
    );
    assert!(sizing_needs_answer(&facts, &plan));
    assert!(sizing_blocks_adoption(&facts, &plan));
    output(&mut facts, &plan);
    let question = Question::SplitPlan {
        plan: plan.id.clone(),
        revision: plan.revision,
        digest: Digest::of(&plan),
    };
    assert_eq!(
        decision_for_answer(&question, &AnswerRecord::Approve, &facts),
        Ok(DecisionKind::BlockedResolved {
            reason_resolved: sizing_resolution(&plan)
        })
    );
    let bad = Question::SplitPlan {
        plan: plan.id.clone(),
        revision: plan.revision,
        digest: Digest::of(&"wrong"),
    };
    assert_eq!(
        decision_for_answer(&bad, &AnswerRecord::Approve, &facts),
        Err(AnswerError::AnswerNotApplicable)
    );
    resolve(&mut facts, &plan);
    assert!(!sizing_needs_answer(&facts, &plan));
    assert!(!sizing_blocks_adoption(&facts, &plan));
    plan.revision += 1;
    assert!(sizing_needs_answer(&facts, &plan));
    facts.authorization.child_claim_allowance = None;
    resolve(&mut facts, &plan);
    assert!(!sizing_needs_answer(&facts, &plan));
    plan.revision += 1;
    assert!(sizing_needs_answer(&facts, &plan));
    let (mut facts, plan) = fixture();
    output(&mut facts, &plan);
    let question = Question::SplitPlan {
        plan: plan.id.clone(),
        revision: plan.revision,
        digest: Digest::of(&plan),
    };
    assert_eq!(
        decision_for_answer(&question, &AnswerRecord::Approve, &facts),
        Err(AnswerError::AnswerNotApplicable)
    );
}
