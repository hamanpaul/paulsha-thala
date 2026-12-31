//! R44: plan review derives entirely from collected planner results and evidence.
//! No mutable workflow position or additional persistence format.
use super::*;
use crate::job::{Job, JobResult};

fn planner_output<'a>(
    facts: &'a ClaimFacts,
) -> impl FnMut(&JobResult) -> Option<(Plan, &'a Job, Seq)> {
    let mut find_job = job_lookup(&facts.jobs, facts.pending_results.len());
    move |result| {
        let JobOutcome::Completed { payload } = &result.outcome else {
            return None;
        };
        let job = find_job(&result.binding.job)?;
        if job.persona != Persona::Planner
            || !matches!(job.state, JobState::Terminal { collected: true })
            || !matches!(
                crate::agent::harvest_acceptance(job, result),
                crate::job::ResultAcceptance::Applied
            )
        {
            return None;
        }
        let plan = Plan::deserialize(payload).ok()?;
        (plan.claim == facts.claim.id && plan.claim == job.claim).then_some((
            plan,
            job,
            result.result_seq,
        ))
    }
}

fn outputs(facts: &ClaimFacts) -> impl Iterator<Item = (Plan, &Job, Seq)> {
    facts
        .pending_results
        .iter()
        .filter_map(planner_output(facts))
}

pub fn planner_outputs(facts: &ClaimFacts) -> Vec<(Plan, &Job, Seq)> {
    outputs(facts).collect()
}

pub fn latest_output(facts: &ClaimFacts) -> Option<(Plan, &Job)> {
    let mut read = planner_output(facts);
    let mut latest: Option<(Plan, &Job, Seq)> = None;
    // 同鍵取最後一筆。只有已通過綁定及 plan 驗證的輸出，才可以排除較舊的結果。
    for result in facts.pending_results.iter().rev() {
        if latest.as_ref().is_some_and(|(_, job, seq)| {
            (*seq, &job.r#ref) >= (result.result_seq, &result.binding.job)
        }) {
            continue;
        }
        if let Some(output) = read(result) {
            latest = Some(output);
        }
    }
    latest.map(|(plan, job, _)| (plan, job))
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizingChildGapKind {
    PlanOmitsReference,
    NoUsableDeclaration,
}

/// 先排除未標記 sizing、有效授權沒有 allowance、或同 id／revision 已採納的 plan。
/// 只從 workflow.children 判斷可用宣告，allowed_children 即使為空也不影響。
/// 僅 acceptance_mapping 的 ChildClaim 引用可用宣告時回 None；其他情況依有無可用宣告回傳缺口。
pub fn sizing_child_gap(facts: &ClaimFacts, plan: &Plan) -> Option<SizingChildGapKind> {
    let auth = facts
        .latest_authorization
        .as_ref()
        .unwrap_or(&facts.authorization);
    if !plan.planning_risk.sizing_not_green
        || auth.child_claim_allowance.is_none()
        || facts.decisions.iter().any(|decision| matches!(&decision.kind, DecisionKind::PlanAdopted { plan: id, revision, .. } if id == &plan.id && *revision == plan.revision))
    {
        return None;
    }
    let mut usable = false;
    for child in &facts.workflow.children {
        if crate::child_claim::child_claim_id(&facts.claim.id, &child.name).is_none()
            || crate::measurement::is_satisfy_until_done(&child.workflow)
        {
            continue;
        }
        usable = true;
        if plan.acceptance_mapping.values().any(|producer| matches!(producer, AcceptanceProducer::ChildClaim(name) if name == &child.name)) {
            return None;
        }
    }
    Some(if usable {
        SizingChildGapKind::PlanOmitsReference
    } else {
        SizingChildGapKind::NoUsableDeclaration
    })
}

pub fn sizing_needs_answer(facts: &ClaimFacts, plan: &Plan) -> bool {
    let auth = facts
        .latest_authorization
        .as_ref()
        .unwrap_or(&facts.authorization);
    plan.planning_risk.sizing_not_green
        && (auth.child_claim_allowance.is_none()
            || sizing_child_gap(facts, plan) == Some(SizingChildGapKind::NoUsableDeclaration))
        && !facts.decisions.iter().any(|decision| {
            decision.claim.as_ref() == Some(&facts.claim.id)
                && matches!(&decision.kind, DecisionKind::BlockedResolved { reason_resolved } if reason_resolved == &sizing_resolution(plan))
        })
}

pub fn sizing_blocks_adoption(facts: &ClaimFacts, plan: &Plan) -> bool {
    sizing_needs_answer(facts, plan)
        || sizing_child_gap(facts, plan) == Some(SizingChildGapKind::PlanOmitsReference)
}

fn seed(plan: &Plan) -> BTreeMap<String, Digest> {
    BTreeMap::from([(
        format!("plan:{}@{}", plan.id, plan.revision),
        Digest::of(plan),
    )])
}

const REVIEW_STAGE_PREFIX: &str = "plan-review-";

fn review_stage_id(plan: &Plan) -> StageId {
    StageId::from(format!("{REVIEW_STAGE_PREFIX}{}", Digest::of(plan)))
}

pub fn review_stage(plan: &Plan) -> Stage {
    Stage {
        id: review_stage_id(plan),
        persona: Persona::Reviewer,
        inputs: vec![StageInput::Spec],
        outputs: vec![StageOutput::Review],
        required_skill_digests: BTreeSet::new(),
        required_skill_names: BTreeSet::new(),
    }
}

pub fn plan_for_stage<'a>(facts: &'a ClaimFacts, id: &StageId) -> Option<(Plan, &'a Job)> {
    if !id.as_ref().starts_with(REVIEW_STAGE_PREFIX) {
        return None;
    }
    outputs(facts)
        .find(|(plan, _, _)| review_stage_id(plan) == *id)
        .map(|(plan, job, _)| (plan, job))
}

pub fn plan_for_job(facts: &ClaimFacts, job: &Job) -> Option<Plan> {
    if job.persona != Persona::Reviewer
        || job.input.candidate_input.is_some()
        || job.input.ship_candidate_input.is_some()
    {
        return None;
    }
    let (plan, _) = plan_for_stage(facts, &job.stage)?;
    (job.stage_contract_digest == review_stage(&plan).contract_digest()
        && job.input.seed_inputs == seed(&plan))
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
    if facts.evidence.is_empty() {
        return None;
    }
    let planner = outputs(facts)
        .find(|(output, _, _)| output == plan)
        .map(|(_, job, _)| job);
    review_for_planner(facts, plan, planner)
}

fn review_for_planner<'a>(
    facts: &'a ClaimFacts,
    plan: &Plan,
    planner: Option<&Job>,
) -> Option<&'a Evidence> {
    facts
        .evidence
        .iter()
        .filter(|e| {
            e.accepted
                && e.claim == plan.claim
                && matches!(&e.subject, EvidenceSubject::Plan { plan: id, revision } if id == &plan.id && *revision == plan.revision)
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
    // 修訂 spec 後，新版 plan 在採納前就要能送審或請主 agent 決定，所以對照最新版 spec。
    if plan.spec_version == facts.spec_latest_version
        && plan.workflow == facts.workflow.identity()
        && sizing_needs_answer(facts, &plan)
    {
        return Some(vec![Producer::Ask(Question::SplitPlan {
            plan: plan.id.clone(),
            revision: plan.revision,
            digest: Digest::of(&plan),
        })]);
    }
    if plan.spec_version == facts.spec_latest_version
        && plan.workflow == facts.workflow.identity()
        && sizing_child_gap(facts, &plan) == Some(SizingChildGapKind::PlanOmitsReference)
    {
        return Some(repair(facts, reconciled, planner));
    }
    if !plan.planning_risk.is_high()
        || !facts.authorization.require_plan_review_on_risk
        || plan.spec_version != facts.spec_latest_version
        || plan.workflow != facts.workflow.identity()
    {
        return None;
    }
    // 修訂授權前的免審 decision 可能尚未完成採納。
    let adopted = if facts.latest_authorization.is_some() && facts.plan.as_ref() == Some(&plan) {
        facts.plan_adoption_authorization.is_some()
    } else {
        facts.decisions.iter().any(|d| matches!(&d.kind, DecisionKind::PlanAdopted { plan: id, revision, .. } if id == &plan.id && *revision == plan.revision))
    };
    if adopted {
        return None;
    }
    let failed = latest_review(facts, &plan)
        .is_some_and(|e| matches!(e.verdict, EvidenceVerdict::Fail { .. }));
    if failed {
        return Some(repair(facts, reconciled, planner));
    }
    let stage = review_stage(&plan);
    Some(vec![Producer::Stage {
        reason: stage_reason_for_facts(facts, reconciled, &stage.id),
        stage: stage.id,
        input: StageInput::Spec,
    }])
}

/// 該規劃 stage 交付後未通過審查或無法引用子 claim 的次數。
pub(crate) fn failed_outputs(facts: &ClaimFacts, stage: &StageId) -> u32 {
    let outputs = planner_outputs(facts);
    outputs
        .iter()
        .filter(|(_, job, _)| &job.stage == stage)
        .filter(|(output, _, _)| {
            // 與 latest_review 相同，獨立性以最先交付相同 plan 的 job 判定，包含其他 stage。
            let first = outputs
                .iter()
                .find(|(plan, _, _)| plan == output)
                .map(|(_, job, _)| *job);
            review_for_planner(facts, output, first)
                .is_some_and(|e| matches!(e.verdict, EvidenceVerdict::Fail { .. }))
                || sizing_child_gap(facts, output) == Some(SizingChildGapKind::PlanOmitsReference)
        })
        .map(|(_, job, _)| &job.r#ref)
        .collect::<BTreeSet<_>>()
        .len() as u32
}

fn repair(facts: &ClaimFacts, reconciled: &Reconciled, planner: &Job) -> Vec<Producer> {
    let retries = reconciled
        .retry_counts
        .get(&planner.stage)
        .copied()
        .unwrap_or(0);
    if failed_outputs(facts, &planner.stage).saturating_add(retries)
        >= crate::retry::limit(facts, &planner.stage)
    {
        return vec![Producer::Ask(Question::ResolveBlocked(
            BlockedReason::RetryExhausted(planner.stage.clone()),
        ))];
    }
    let reason = if stage_running_current(facts, reconciled, &planner.stage) {
        ProduceReason::AlreadyRunning
    } else {
        ProduceReason::SemanticRepair {
            failed_attempt: planner.r#ref.clone(),
        }
    };
    vec![Producer::Stage {
        stage: planner.stage.clone(),
        input: StageInput::Spec,
        reason,
    }]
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::JobId;
    use crate::job::{JobResult, JobResultBinding, RuntimeEnvelope};

    #[test]
    fn latest_valid_plan_preserves_ties_and_first_planner_independence() {
        let mut facts: ClaimFacts = serde_json::from_value(
            serde_json::to_value(thala_testkit::builders::ClaimFactsBuilder::scenario_a()).unwrap(),
        )
        .unwrap();
        let plan = facts.plan.as_ref().unwrap().clone();
        let mut first = facts.jobs[0].clone();
        first.persona = Persona::Planner;
        first.r#ref.job = JobId::from("a");
        first.last_runtime_envelope = Some(RuntimeEnvelope {
            runtime_instance_id: "runtime".into(),
            pid: 1,
            process_start_time: 1,
            process_group_id: 1,
            nonce: "nonce".into(),
        });
        let mut last = first.clone();
        last.r#ref.job = JobId::from("b");
        last.agent_model.model = "second".into();
        last.stage = StageId::from("another-stage");
        let result = |job: &Job, plan: &Plan| JobResult {
            binding: JobResultBinding {
                job: job.r#ref.clone(),
                stage_contract_digest: job.stage_contract_digest,
                input_manifest_digest: job.input.digest(),
                runtime_instance_id: "runtime".into(),
                resolved_agent_model: job.agent_model.clone(),
                actual_build: job.input.expected_build,
            },
            result_seq: Seq(3),
            outcome: JobOutcome::Completed {
                payload: serde_json::to_value(plan).unwrap(),
            },
            terminal_exit: Some(0),
            used_skills: Vec::new(),
        };
        let mut duplicate = last.clone();
        duplicate.current = false;
        facts.jobs = vec![first.clone(), last.clone(), duplicate];
        let mut newer = plan.clone();
        newer.revision += 1;
        let mut invalid = result(&last, &newer);
        invalid.binding.runtime_instance_id.clear();
        invalid.result_seq = Seq(4);
        facts.pending_results = vec![
            result(&last, &plan),
            result(&last, &newer),
            result(&first, &plan),
            invalid,
        ];
        // 同序號時先比較 job，同一 job 的同一次嘗試取輸入中的最後一筆。無效結果不能遮住有效結果。
        assert_eq!(latest_output(&facts), Some((newer, &last)));
        assert_eq!(planner_outputs(&facts).len(), 3);

        facts.pending_results = vec![result(&first, &plan), result(&last, &plan)];
        facts.authorization.retry_limit = 1;
        facts.latest_authorization = None;
        let mut review = facts.evidence[0].clone();
        review.accepted = true;
        review.subject = subject(&plan);
        review.producer = EvidenceProducer::Reviewer { round: 1 };
        review.provenance.persona = Persona::Reviewer;
        review.provenance.agent_model = first.agent_model.clone();
        review.verdict = EvidenceVerdict::Fail {
            findings: Vec::new(),
        };
        facts.evidence = vec![review];
        // 同一份 plan 在不同 stage 出現，仍以最早交付的 planner 檢查審查獨立性。
        assert_eq!(
            plan_for_stage(&facts, &review_stage(&plan).id),
            Some((plan.clone(), &first))
        );
        assert!(latest_review(&facts, &plan).is_none());
        let repair_step = |facts: &ClaimFacts| repair(facts, &reconcile_from_facts(facts), &last);
        assert!(matches!(&repair_step(&facts)[..], [Producer::Stage { .. }]));
        facts.pending_results.reverse();
        assert_eq!(latest_review(&facts, &plan), facts.evidence.first());
        let exhausted = Question::ResolveBlocked(BlockedReason::RetryExhausted(last.stage.clone()));
        assert_eq!(repair_step(&facts), vec![Producer::Ask(exhausted.clone())]);
        // 未通過審查的 plan 也計入已用次數，再給次數後即可重新規劃。
        assert_eq!(crate::retry::used(&facts, &last.stage), 1);
        let answer = crate::decision::AnswerRecord::Retry(crate::retry::RetryAnswerRecord {
            additional: 1,
            agent_model: None,
        });
        let kind = crate::decision::decision_for_answer(&exhausted, &answer, &facts).unwrap();
        facts.decisions.push(crate::decision::Decision {
            id: "retry".into(),
            claim: Some(facts.claim.id.clone()),
            kind,
            seq: facts.observed_seq,
        });
        assert_eq!(crate::retry::limit(&facts, &last.stage), 2);
        assert!(matches!(&repair_step(&facts)[..], [Producer::Stage { .. }]));
    }
}
