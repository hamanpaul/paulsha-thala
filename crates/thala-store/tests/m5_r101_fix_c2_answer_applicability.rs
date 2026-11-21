//! R101-C2（F9 後續）：持久化的 `answer_requests` 不得把 `RetryExhausted`／`AdversarialReviewExhausted`
//! 的 `ResolveBlocked` Approve 寫成 `BlockedResolved`。升級前已排入的 request 以既有的
//! `answer_not_applicable` 結清，不新增 decision。其他 BlockedReason 的行為不變。

use thala_domain::decision::{AnswerRecord, AnswerRequest, DecisionKind, DecisionOrigin};
use thala_domain::evidence::{EvidenceProducer, EvidenceVerdict, Finding, FindingDisposition};
use thala_domain::facts::ClaimFacts;
use thala_domain::next_step::{
    derive_next_step, BlockedReason, Derivation, NextAction, NextStep, Question,
};
use thala_domain::ports::DeterministicFallback;
use thala_store::connection::Connection;
use thala_store::write::{apply_answer_request, request_answer};
use thala_testkit::builders::{facts_git_for_test, write_claim_facts_fixture, ClaimFactsBuilder};

fn exhausted_facts() -> (ClaimFacts, NextStep) {
    let mut facts = ClaimFactsBuilder::new("claim-r101-c2")
        .accepted_candidate("tree-r101-c2", "T0")
        .build();
    let unit = facts
        .evidence
        .iter_mut()
        .find(|evidence| matches!(evidence.producer, EvidenceProducer::Gate { .. }))
        .expect("fixture has unit gate evidence");
    unit.verdict = EvidenceVerdict::Fail {
        findings: vec![Finding {
            id: "unit failed".into(),
            disposition: FindingDisposition::Repair,
        }],
    };
    facts.authorization.retry_limit = 0;
    facts.blocked_deadline_passed = true;
    let git = facts_git_for_test(&facts);
    let Derivation::Continue(step) = derive_next_step(&facts, &git, &DeterministicFallback) else {
        panic!("claim must stay open");
    };
    (facts, step)
}

fn enqueue_and_apply(
    connection: &Connection,
    facts: &ClaimFacts,
    step: &NextStep,
    question: Question,
) -> (String, bool) {
    let request = AnswerRequest {
        claim: facts.claim.id.clone(),
        question,
        answer: AnswerRecord::Approve,
        origin: DecisionOrigin::MainAgentCli,
    };
    // 直接寫入 answer_requests，模擬升級前（投影尚未省略此問題時）留下的 pending request。
    let id = request_answer(connection, &request).unwrap();
    apply_answer_request(connection, &id, step).unwrap();
    let (outcome, processed): (Option<String>, bool) = connection
        .query_row(
            "SELECT outcome, processed_seq IS NOT NULL FROM answer_requests WHERE request_id = ?1",
            [&id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    (outcome.unwrap_or_default(), processed)
}

fn blocked_resolved_count(connection: &Connection, facts: &ClaimFacts) -> usize {
    thala_store::facts::load_decisions(connection, &facts.claim.id)
        .unwrap()
        .into_iter()
        .filter(|decision| matches!(decision.kind, DecisionKind::BlockedResolved { .. }))
        .count()
}

#[test]
fn m5_r101_c2_pending_retry_exhausted_approve_settles_without_blocked_resolved() {
    let (facts, step) = exhausted_facts();
    let question = step
        .actions()
        .iter()
        .find_map(|action| match action {
            NextAction::AskMainAgent(
                q @ Question::ResolveBlocked(BlockedReason::RetryExhausted(_)),
            ) => Some(q.clone()),
            _ => None,
        })
        .expect("derivation keeps the RetryExhausted ask (NextStep unchanged)");
    let connection = thala_store::connection::open_in_memory().unwrap();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    let before = thala_store::facts::load_decisions(&connection, &facts.claim.id)
        .unwrap()
        .len();

    let (outcome, settled) = enqueue_and_apply(&connection, &facts, &step, question);

    assert_eq!(outcome, "answer_not_applicable");
    assert!(settled, "request must be settled");
    assert_eq!(blocked_resolved_count(&connection, &facts), 0);
    let after = thala_store::facts::load_decisions(&connection, &facts.claim.id)
        .unwrap()
        .len();
    assert_eq!(before, after, "no decision may be added");
}
