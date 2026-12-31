//! 重試用完後由主 agent 決定下一步（#36、#60）。

use std::collections::BTreeMap;

use thala_domain::authorization::AgentModel;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::decision::{
    decision_for_answer, AnswerError, AnswerRecord, Decision, DecisionKind,
};
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{
    AcceptanceCriterionId, BudgetId, DecisionId, JobId, ReservationId, Seq, StageId,
};
use thala_domain::job::{
    FailureClass, InputManifest, Job, JobOutcome, JobRef, JobResult, JobResultBinding, JobState,
    RuntimeEnvelope, Shell,
};
use thala_domain::merge_queue::MergeQueueEvent;
use thala_domain::next_step::{
    derive_next_step, retry_models, BlockedReason, Derivation, NextAction, NextStep, Question,
};
use thala_domain::ports::DeterministicFallback;
use thala_domain::retry::RetryAnswerRecord;
use thala_testkit::builders::{facts_git_for_test, ClaimFactsBuilder};

const STAGE: &str = "review";

/// 只差 review 的 claim。重試上限 1，且授權名單另有一個符合資格的 reviewer。
fn fixture() -> (ClaimFacts, AgentModel, AgentModel) {
    let mut facts = ClaimFactsBuilder::scenario_a();
    facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-2"))
    });
    facts.budgets.push(
        Budget::new(
            BudgetId::from("retry-pending"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
    );
    facts.authorization.retry_limit = 1;
    let first = thala_testkit::builders::reviewer_model();
    let second = AgentModel {
        harness: first.harness.clone(),
        model: "another-reviewer".into(),
    };
    facts
        .authorization
        .allowed_agent_models
        .push(second.clone());
    facts.blocked_deadline_passed = false;
    (facts, first, second)
}

fn fail(facts: &mut ClaimFacts, model: &AgentModel, class: FailureClass) {
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from(STAGE))
        .unwrap()
        .clone();
    let input = InputManifest {
        skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
        required_skill_digests: stage.required_skill_digests.clone(),
        seed_inputs: BTreeMap::new(),
        candidate_input: Some(facts.candidates[0].id.clone()),
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: None,
        child_inputs: BTreeMap::new(),
    };
    for job in &mut facts.jobs {
        if job.stage == stage.id {
            job.current = false;
        }
    }
    let attempt = 1 + facts
        .jobs
        .iter()
        .filter(|job| job.stage == stage.id)
        .map(|job| job.r#ref.attempt)
        .max()
        .unwrap_or(0);
    let job_ref = JobRef {
        job: JobId::from(format!("retry-pending-{attempt}")),
        attempt,
    };
    let envelope = RuntimeEnvelope {
        runtime_instance_id: facts.current_runtime_instance_id.clone(),
        pid: 1,
        process_start_time: 1,
        process_group_id: 1,
        nonce: "retry-pending".into(),
    };
    facts.observed_seq = Seq(facts.observed_seq.0 + 1);
    facts.pending_results.push(JobResult {
        binding: JobResultBinding {
            job: job_ref.clone(),
            stage_contract_digest: stage.contract_digest(),
            input_manifest_digest: input.digest(),
            runtime_instance_id: envelope.runtime_instance_id.clone(),
            resolved_agent_model: model.clone(),
            actual_build: None,
        },
        outcome: JobOutcome::Failed(class),
        used_skills: Vec::new(),
        result_seq: facts.observed_seq,
        terminal_exit: Some(1),
    });
    facts.jobs.push(Job {
        r#ref: job_ref,
        claim: facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona: stage.persona,
        agent_model: model.clone(),
        shell: Shell::Bash,
        stage_contract_digest: stage.contract_digest(),
        input,
        reservation: ReservationId::from(format!("retry-pending-{attempt}")),
        generation: 1,
        state: JobState::Terminal { collected: false },
        last_runtime_envelope: Some(envelope),
        current: true,
    });
}

fn step(facts: &ClaimFacts) -> NextStep {
    let Derivation::Continue(step) =
        derive_next_step(facts, &facts_git_for_test(facts), &DeterministicFallback)
    else {
        panic!("claim 已結案")
    };
    step
}

fn question(facts: &ClaimFacts) -> Option<Question> {
    step(facts)
        .actions()
        .iter()
        .find_map(|action| match action {
            NextAction::AskMainAgent(
                question @ Question::ResolveBlocked(BlockedReason::RetryExhausted(_)),
            ) => Some(question.clone()),
            _ => None,
        })
}

fn ready_model(facts: &ClaimFacts) -> Option<AgentModel> {
    step(facts)
        .actions()
        .iter()
        .find_map(|action| match action {
            NextAction::ReadyJob(job) if job.stage == StageId::from(STAGE) => {
                Some(job.agent_model.clone())
            }
            _ => None,
        })
}

fn retry(additional: u32, agent_model: Option<&AgentModel>) -> AnswerRecord {
    AnswerRecord::Retry(RetryAnswerRecord {
        additional,
        agent_model: agent_model.cloned(),
    })
}

fn record(facts: &mut ClaimFacts, kind: DecisionKind) {
    facts.observed_seq = Seq(facts.observed_seq.0 + 1);
    facts.decisions.push(Decision {
        id: DecisionId::from(format!("retry-pending-{}", facts.observed_seq.0)),
        claim: Some(facts.claim.id.clone()),
        kind,
        seq: facts.observed_seq,
    });
}

fn answer(facts: &mut ClaimFacts, answer: &AnswerRecord) {
    let open = question(facts).expect("應在等待決定");
    let kind = decision_for_answer(&open, answer, facts).unwrap();
    record(facts, kind);
}

#[test]
fn exhausted_retries_ask_at_once_and_more_attempts_resume_the_same_model() {
    let (mut facts, first, _) = fixture();
    assert_eq!(ready_model(&facts), Some(first.clone()));
    fail(&mut facts, &first, FailureClass::Timeout);
    // 不必等受阻期限，也不派工。
    assert!(question(&facts).is_some());
    assert_eq!(ready_model(&facts), None);

    answer(&mut facts, &retry(2, None));
    for _ in 0..2 {
        assert!(question(&facts).is_none());
        assert_eq!(ready_model(&facts), Some(first.clone()));
        fail(&mut facts, &first, FailureClass::Timeout);
    }
    // 再次用完就再次等待決定。
    assert!(question(&facts).is_some());
    answer(&mut facts, &retry(1, None));
    assert_eq!(ready_model(&facts), Some(first));
}

#[test]
fn another_authorized_model_takes_over_every_kind_of_failure() {
    for class in [
        FailureClass::Timeout,
        FailureClass::OutputInvalid,
        FailureClass::ModelUnavailable,
    ] {
        let (mut facts, first, second) = fixture();
        fail(&mut facts, &first, class);
        assert_eq!(
            retry_models(&facts, &StageId::from(STAGE)),
            vec![second.clone()],
            "{class:?}"
        );
        answer(&mut facts, &retry(2, Some(&second)));
        assert_eq!(ready_model(&facts), Some(second.clone()), "{class:?}");
        // 之後的修復也留在新模型，不會換回去。
        fail(&mut facts, &second, class);
        assert_eq!(ready_model(&facts), Some(second.clone()), "{class:?}");
        fail(&mut facts, &second, class);
        // 換過一次之後，仍可換回原模型。
        assert_eq!(
            retry_models(&facts, &StageId::from(STAGE)),
            vec![first.clone()]
        );
        answer(&mut facts, &retry(1, Some(&first)));
        assert_eq!(ready_model(&facts), Some(first), "{class:?}");
    }
}

#[test]
fn invalid_choices_are_refused_with_the_reason() {
    let (mut facts, first, _) = fixture();
    fail(&mut facts, &first, FailureClass::Timeout);
    let open = question(&facts).unwrap();
    for additional in [0, 21] {
        assert_eq!(
            decision_for_answer(&open, &retry(additional, None), &facts),
            Err(AnswerError::RetryCountOutOfRange)
        );
    }
    let outsider = AgentModel {
        harness: first.harness.clone(),
        model: "not-authorized".into(),
    };
    for model in [&outsider, &first] {
        assert_eq!(
            decision_for_answer(&open, &retry(1, Some(model)), &facts),
            Err(AnswerError::ModelNotAllowed)
        );
    }
    assert_eq!(
        decision_for_answer(&open, &AnswerRecord::Approve, &facts),
        Err(AnswerError::AnswerNotApplicable)
    );
}

#[test]
fn a_repeated_answer_does_not_stack() {
    let (mut facts, first, _) = fixture();
    fail(&mut facts, &first, FailureClass::Timeout);
    let open = question(&facts).unwrap();
    let kind = decision_for_answer(&open, &retry(1, None), &facts).unwrap();
    record(&mut facts, kind.clone());
    // 第二個相同回答送達時已在繼續，不再增加次數。
    assert_eq!(
        decision_for_answer(&open, &retry(1, None), &facts),
        Err(AnswerError::AnswerNotApplicable)
    );
    record(&mut facts, kind);
    fail(&mut facts, &first, FailureClass::Timeout);
    assert!(question(&facts).is_some());
}

#[test]
fn a_model_removed_from_the_authorization_is_no_longer_required() {
    let (mut facts, first, second) = fixture();
    fail(&mut facts, &first, FailureClass::Timeout);
    answer(&mut facts, &retry(2, Some(&second)));
    facts
        .authorization
        .allowed_agent_models
        .retain(|model| model != &second);
    assert_eq!(ready_model(&facts), Some(first));
}

#[test]
fn waiting_for_a_decision_gives_up_the_merge_position() {
    let (mut facts, first, _) = fixture();
    facts.merge_queue.position = Some(0);
    facts.merge_queue.is_head = true;
    let left = Some(MergeQueueEvent::ClaimNotReady(facts.claim.id.clone()));
    fail(&mut facts, &first, FailureClass::Timeout);
    assert_eq!(step(&facts).trace.queue_event, left);
    answer(&mut facts, &retry(1, None));
    assert_ne!(step(&facts).trace.queue_event, left);
}

#[test]
fn more_attempts_without_a_model_stay_on_the_chosen_one() {
    let (mut facts, first, second) = fixture();
    fail(&mut facts, &first, FailureClass::Timeout);
    answer(&mut facts, &retry(1, Some(&second)));
    fail(&mut facts, &second, FailureClass::Timeout);
    answer(&mut facts, &retry(2, None));
    assert_eq!(ready_model(&facts), Some(second.clone()));
    fail(&mut facts, &second, FailureClass::OutputInvalid);
    assert_eq!(ready_model(&facts), Some(second));
}

#[test]
fn a_misspelled_field_is_refused_instead_of_keeping_the_model() {
    let parse = |json: &str| serde_json::from_str::<AnswerRecord>(json);
    assert_eq!(
        parse(r#"{"retry":{"additional":2}}"#).unwrap(),
        retry(2, None)
    );
    assert!(parse(r#"{"retry":{"additional":2,"model":{"harness":"a","model":"b"}}}"#).is_err());
    assert!(parse(r#"{"retry":{}}"#).is_err());
}
