//! R44: plan review derives entirely from collected planner results and evidence.
//! No mutable workflow position or additional persistence format.
use super::*;
use crate::job::Job;

pub fn planner_outputs(facts: &ClaimFacts) -> Vec<(Plan, &Job, Seq)> {
    facts
        .pending_results
        .iter()
        .filter_map(|result| {
            let job = facts
                .jobs
                .iter()
                .find(|job| job.r#ref == result.binding.job)?;
            if job.persona != Persona::Planner
                || !matches!(job.state, JobState::Terminal { collected: true })
                || !matches!(
                    crate::agent::harvest_acceptance(job, result),
                    crate::job::ResultAcceptance::Applied
                )
            {
                return None;
            }
            let JobOutcome::Completed { payload } = &result.outcome else {
                return None;
            };
            let plan: Plan = serde_json::from_value(payload.clone()).ok()?;
            (plan.claim == facts.claim.id && plan.claim == job.claim).then_some((
                plan,
                job,
                result.result_seq,
            ))
        })
        .collect()
}

pub fn latest_output(facts: &ClaimFacts) -> Option<(Plan, &Job)> {
    planner_outputs(facts)
        .into_iter()
        .max_by_key(|(_, job, seq)| (*seq, job.r#ref.clone()))
        .map(|(plan, job, _)| (plan, job))
}

pub fn subject(plan: &Plan) -> EvidenceSubject {
    EvidenceSubject::Plan {
        plan: plan.id.clone(),
        revision: plan.revision,
    }
}

pub fn sizing_resolution(plan: &Plan) -> String {
    format!("sizing:{}@{}:{}", plan.id, plan.revision, Digest::of(plan))
}

pub fn sizing_needs_answer(facts: &ClaimFacts, plan: &Plan) -> bool {
    let auth = facts
        .latest_authorization
        .as_ref()
        .unwrap_or(&facts.authorization);
    plan.planning_risk.sizing_not_green
        && auth.child_claim_allowance.is_none()
        && !facts.decisions.iter().any(|decision| {
            decision.claim.as_ref() == Some(&facts.claim.id)
                && matches!(&decision.kind, DecisionKind::BlockedResolved { reason_resolved } if reason_resolved == &sizing_resolution(plan))
        })
}

fn seed(plan: &Plan) -> BTreeMap<String, Digest> {
    BTreeMap::from([(
        format!("plan:{}@{}", plan.id, plan.revision),
        Digest::of(plan),
    )])
}

pub fn review_stage(plan: &Plan) -> Stage {
    Stage {
        id: StageId::from(format!("plan-review-{}", Digest::of(plan))),
        persona: Persona::Reviewer,
        inputs: vec![StageInput::Spec],
        outputs: vec![StageOutput::Review],
        required_skill_digests: BTreeSet::new(),
        required_skill_names: BTreeSet::new(),
    }
}

pub fn plan_for_stage<'a>(facts: &'a ClaimFacts, id: &StageId) -> Option<(Plan, &'a Job)> {
    planner_outputs(facts)
        .into_iter()
        .find(|(plan, _, _)| review_stage(plan).id == *id)
        .map(|(plan, job, _)| (plan, job))
}

pub fn plan_for_job(facts: &ClaimFacts, job: &Job) -> Option<Plan> {
    let (plan, _) = plan_for_stage(facts, &job.stage)?;
    (job.persona == Persona::Reviewer
        && job.stage_contract_digest == review_stage(&plan).contract_digest()
        && job.input.seed_inputs == seed(&plan)
        && job.input.candidate_input.is_none()
        && job.input.ship_candidate_input.is_none())
    .then_some(plan)
}

pub fn independent(facts: &ClaimFacts, planner: &AgentModel, reviewer: &AgentModel) -> bool {
    // Plan review always excludes its planner, including independence=None.
    if reviewer == planner {
        return false;
    }
    let auth = facts
        .latest_authorization
        .as_ref()
        .unwrap_or(&facts.authorization);
    match auth.independence {
        IndependenceRequirement::None | IndependenceRequirement::DifferentAgentModel => true,
        IndependenceRequirement::DifferentHarness => reviewer.harness != planner.harness,
    }
}

pub fn latest_review<'a>(facts: &'a ClaimFacts, plan: &Plan) -> Option<&'a Evidence> {
    let planner = planner_outputs(facts)
        .into_iter()
        .find(|(output, _, _)| output == plan)
        .map(|(_, job, _)| job);
    facts
        .evidence
        .iter()
        .filter(|e| {
            e.accepted
                && e.claim == plan.claim
                && e.subject == subject(plan)
                && matches!(e.producer, EvidenceProducer::Reviewer { .. })
                && e.provenance.persona == Persona::Reviewer
                && planner.map_or(true, |planner| {
                    independent(facts, &planner.agent_model, &e.provenance.agent_model)
                })
        })
        .max_by_key(|e| {
            (
                facts.evidence_seq.get(&e.id).copied().unwrap_or(Seq(0)),
                &e.id,
            )
        })
}

pub(super) fn producers(facts: &ClaimFacts, reconciled: &Reconciled) -> Option<Vec<Producer>> {
    let (plan, planner) = latest_output(facts)?;
    if plan.spec_version == facts.spec.version
        && plan.workflow == facts.workflow.identity()
        && sizing_needs_answer(facts, &plan)
    {
        return Some(vec![Producer::Ask(Question::SplitPlan {
            plan: plan.id.clone(),
            revision: plan.revision,
            digest: Digest::of(&plan),
        })]);
    }
    if !plan.planning_risk.is_high() || !facts.authorization.require_plan_review_on_risk
        || plan.spec_version != facts.spec.version || plan.workflow != facts.workflow.identity()
        || facts.decisions.iter().any(|d| matches!(&d.kind, DecisionKind::PlanAdopted { plan: id, revision, .. } if id == &plan.id && *revision == plan.revision))
    { return None; }
    let failed = latest_review(facts, &plan)
        .is_some_and(|e| matches!(e.verdict, EvidenceVerdict::Fail { .. }));
    if failed {
        // Semantic failure returns to the same planner. Count rejected planner attempts from evidence,
        // not from a mutable counter, and stop at the existing authorization retry limit.
        let failures = planner_outputs(facts)
            .iter()
            .filter(|(output, job, _)| {
                job.stage == planner.stage
                    && latest_review(facts, output)
                        .is_some_and(|e| matches!(e.verdict, EvidenceVerdict::Fail { .. }))
            })
            .map(|(_, job, _)| job.r#ref.clone())
            .collect::<BTreeSet<_>>()
            .len();
        let retries = reconciled
            .retry_counts
            .get(&planner.stage)
            .copied()
            .unwrap_or(0) as usize;
        if failures.saturating_add(retries) >= facts.authorization.retry_limit as usize {
            return Some(vec![Producer::Ask(Question::ResolveBlocked(
                BlockedReason::RetryExhausted(planner.stage.clone()),
            ))]);
        }
        let reason = if reconciled.running_current.iter().any(|r| {
            facts
                .jobs
                .iter()
                .any(|j| j.r#ref == *r && j.stage == planner.stage)
        }) {
            ProduceReason::AlreadyRunning
        } else {
            ProduceReason::SemanticRepair {
                failed_attempt: planner.r#ref.clone(),
            }
        };
        return Some(vec![Producer::Stage {
            stage: planner.stage.clone(),
            input: StageInput::Spec,
            reason,
        }]);
    }
    let stage = review_stage(&plan);
    Some(vec![Producer::Stage {
        reason: stage_reason_for_facts(facts, reconciled, &stage.id),
        stage: stage.id,
        input: StageInput::Spec,
    }])
}

pub(super) fn stage_seeds(facts: &ClaimFacts, stage: &StageId) -> Option<BTreeMap<String, Digest>> {
    plan_for_stage(facts, stage).map(|(plan, _)| seed(&plan))
}

// Preserve the original lookup for every existing stage; only overlay the new reviewer.
pub(super) fn stage_definition(facts: &ClaimFacts, id: &StageId) -> Option<Stage> {
    plan_for_stage(facts, id)
        .map(|(plan, _)| review_stage(&plan))
        .or_else(|| {
            facts
                .plan
                .as_ref()
                .and_then(|plan| plan.stages.iter().find(|stage| &stage.id == id))
                .cloned()
        })
}
