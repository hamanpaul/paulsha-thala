//! M5 出關整合修正包 P1（B-06，issue #41）：reviewer 把 finding 判成 spec_issue 時，
//! `ApproveSpecChange` 可以用 `Disposition` 回答。回答經 store 的 answer request 寫成既有的
//! `FindingDispositionOverride`，Core 重新推導後依新的 disposition 前進（repair → 派 builder）。

use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::decision::{AnswerRecord, AnswerRequest, DecisionKind, DecisionOrigin};
use thala_domain::evidence::{EvidenceProducer, EvidenceVerdict, Finding, FindingDisposition};
use thala_domain::ids::{BudgetId, ClaimId, EvidenceId, StageId};
use thala_domain::next_step::{derive_next_step, Derivation, NextAction, NextStep, Question};
use thala_domain::ports::DeterministicFallback;
use thala_store::connection::Connection;
use thala_store::write::{apply_answer_request, request_answer};
use thala_testkit::builders::{facts_git_for_test, write_claim_facts_fixture, ClaimFactsBuilder};

const FIRST: &str = "AC-2 的敘述與既有程式規則牴觸";
const SECOND: &str = "AC-2 沒有定義空輸入時的行為";

fn derive(connection: &Connection, claim: &ClaimId) -> NextStep {
    let facts = thala_store::facts::load_claim_facts(connection, claim).unwrap();
    let git = facts_git_for_test(&facts);
    match derive_next_step(&facts, &git, &DeterministicFallback) {
        Derivation::Continue(step) => step,
        Derivation::Close(closure) => panic!("claim must stay open, closed with {closure:?}"),
    }
}

fn answer(
    connection: &Connection,
    claim: &ClaimId,
    question: &Question,
    disposition: FindingDisposition,
) -> String {
    let step = derive(connection, claim);
    let request = AnswerRequest {
        claim: claim.clone(),
        question: question.clone(),
        answer: AnswerRecord::Disposition { disposition },
        origin: DecisionOrigin::MainAgentCli,
    };
    let id = request_answer(connection, &request).unwrap();
    apply_answer_request(connection, &id, &step).unwrap();
    connection
        .query_row(
            "SELECT outcome FROM answer_requests WHERE request_id = ?1",
            [&id],
            |row| row.get(0),
        )
        .unwrap()
}

fn overridden_findings(
    connection: &Connection,
    claim: &ClaimId,
    evidence: &EvidenceId,
) -> Vec<String> {
    thala_store::facts::load_decisions(connection, claim)
        .unwrap()
        .into_iter()
        .filter_map(|decision| match decision.kind {
            DecisionKind::FindingDispositionOverride {
                evidence: overridden,
                finding,
                disposition: FindingDisposition::Repair,
            } if &overridden == evidence => Some(finding),
            _ => None,
        })
        .collect()
}

#[test]
fn m5_exit_b06_spec_issue_answered_with_repair_dispatches_builder() {
    let mut facts = ClaimFactsBuilder::new("claim-exit-b06")
        .accepted_candidate("tree-claim-exit-b06", "T0")
        .build();
    facts.budgets.push(
        Budget::new(
            BudgetId::from("budget-claim-exit-b06"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(50),
        )
        .unwrap(),
    );
    let review = facts
        .evidence
        .iter_mut()
        .find(|evidence| matches!(evidence.producer, EvidenceProducer::Reviewer { .. }))
        .expect("fixture has review evidence");
    review.verdict = EvidenceVerdict::Fail {
        findings: vec![
            Finding {
                id: FIRST.into(),
                disposition: FindingDisposition::SpecIssue,
            },
            Finding {
                id: SECOND.into(),
                disposition: FindingDisposition::SpecIssue,
            },
        ],
    };
    let evidence = review.id.clone();
    let claim = facts.claim.id.clone();
    let connection = thala_store::connection::open_in_memory().unwrap();
    write_claim_facts_fixture(&connection, &facts).unwrap();

    let question = Question::ApproveSpecChange {
        evidence: evidence.clone(),
    };
    let asked = derive(&connection, &claim);
    assert!(
        asked
            .actions()
            .contains(&NextAction::AskMainAgent(question.clone())),
        "a spec_issue finding asks ApproveSpecChange: {asked:#?}"
    );

    // 回答 spec_issue 本身不改變任何事，不寫 decision。
    assert_eq!(
        answer(
            &connection,
            &claim,
            &question,
            FindingDisposition::SpecIssue
        ),
        "answer_not_applicable"
    );
    assert!(overridden_findings(&connection, &claim, &evidence).is_empty());

    // 每次回答覆寫目前仍為 spec_issue 的第一筆 finding；第二筆仍在，問題保持開啟。
    assert_eq!(
        answer(&connection, &claim, &question, FindingDisposition::Repair),
        "applied"
    );
    assert_eq!(
        overridden_findings(&connection, &claim, &evidence),
        vec![FIRST.to_owned()]
    );
    let still_asked = derive(&connection, &claim);
    assert!(
        still_asked
            .actions()
            .contains(&NextAction::AskMainAgent(question.clone())),
        "the second spec_issue finding keeps the question open: {still_asked:#?}"
    );

    assert_eq!(
        answer(&connection, &claim, &question, FindingDisposition::Repair),
        "applied"
    );
    assert_eq!(
        overridden_findings(&connection, &claim, &evidence),
        vec![FIRST.to_owned(), SECOND.to_owned()]
    );

    // 全部改判 repair 之後，Core 把 candidate 交回 builder。
    let repaired = derive(&connection, &claim);
    assert!(
        !repaired.actions().iter().any(|action| matches!(
            action,
            NextAction::AskMainAgent(Question::ApproveSpecChange { .. })
        )),
        "{repaired:#?}"
    );
    assert!(
        repaired.actions().iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(job) if job.stage == StageId::from("build")
        )),
        "a repair disposition dispatches the builder: {repaired:#?}"
    );
}
