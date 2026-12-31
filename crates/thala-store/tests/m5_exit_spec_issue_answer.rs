//! M5 出關整合修正包 P1（B-06，issue #41）：reviewer 把 finding 判成 spec_issue 時，
//! `ApproveSpecChange` 可以用 `Disposition` 回答。回答經 store 的 answer request 寫成既有的
//! `FindingDispositionOverride`，Core 重新推導後依新的 disposition 前進（repair → 派 builder）。

mod common;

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
    let record = AnswerRecord::Disposition { disposition };
    answer_record(connection, claim, question, record)
}

fn answer_record(
    connection: &Connection,
    claim: &ClaimId,
    question: &Question,
    answer: AnswerRecord,
) -> String {
    let step = derive(connection, claim);
    let request = AnswerRequest {
        claim: claim.clone(),
        question: question.clone(),
        answer,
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

fn dismissed_review() -> (Connection, ClaimId, EvidenceId) {
    use thala_domain::ids::NonEmptyString;

    let mut facts = ClaimFactsBuilder::new("dismissed")
        .accepted_candidate("tree-dismissed", "T0")
        .build();
    let claim = facts.claim.id.clone();
    facts.budgets.push(
        Budget::new(
            BudgetId::from("dismissed-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(claim.clone()),
            Units(50),
        )
        .unwrap(),
    );
    let review = facts
        .evidence
        .iter_mut()
        .find(|e| matches!(e.producer, EvidenceProducer::Reviewer { .. }))
        .unwrap();
    let evidence = review.id.clone();
    let dismissed = FindingDisposition::Dismissed {
        reason: NonEmptyString::new("交主 agent 確認").unwrap(),
    };
    review.verdict = EvidenceVerdict::Fail {
        findings: [FIRST, SECOND]
            .map(|id| Finding {
                id: id.into(),
                disposition: dismissed.clone(),
            })
            .into(),
    };
    let db = thala_store::connection::open_in_memory().unwrap();
    write_claim_facts_fixture(&db, &facts).unwrap();
    (db, claim, evidence)
}

#[test]
fn m7_dismissed_answers_advance_once_per_finding_then_request_one_review() {
    let (db, claim, evidence) = dismissed_review();
    for finding in [FIRST, SECOND] {
        let question = Question::FindingDisposition {
            evidence: evidence.clone(),
            finding: finding.into(),
        };
        assert_eq!(
            derive(&db, &claim).actions(),
            &[NextAction::AskMainAgent(question.clone())]
        );
        let keep = FindingDisposition::Dismissed {
            reason: thala_domain::ids::NonEmptyString::new(&format!("已確認：{finding}")).unwrap(),
        };
        assert_eq!(answer(&db, &claim, &question, keep), "applied");
    }
    let step = derive(&db, &claim);
    let [NextAction::ReadyJob(ready)] = step.actions() else {
        panic!("所有處置確認後應只派一個 reviewer job：{step:#?}");
    };
    assert_eq!(ready.stage, StageId::from("review"));

    // 讓這個 job 實際進入 Launched，下一輪只能等待它，不能再問或重派。
    use thala_domain::job::{JobIsolation, RuntimeEnvelope};
    use thala_domain::next_step::WaitingCondition;
    use thala_store::write::{begin_launch, dispatch_job, launch_job, DispatchOutcome};
    let facts = thala_store::facts::load_claim_facts(&db, &claim).unwrap();
    let mut record =
        common::m3::dispatch_record(&facts, &facts.budgets[0], "re-review", ready.attempt);
    record.job.stage = ready.stage.clone();
    record.job.persona = ready.persona;
    record.job.agent_model = ready.agent_model.clone();
    record.job.stage_contract_digest = ready.stage_contract_digest;
    record.job.input = ready.input.clone();
    assert_eq!(
        dispatch_job(&db, &record, 8, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
    let job = &record.job.r#ref;
    assert!(begin_launch(&db, job, JobIsolation::UidSeparated).unwrap());
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "review-instance".into(),
        pid: 101,
        process_start_time: 102,
        process_group_id: 101,
        nonce: "review-nonce".into(),
    };
    launch_job(&db, job, &envelope, 11).unwrap();
    assert_eq!(
        derive(&db, &claim).actions(),
        &[NextAction::Waiting(WaitingCondition::RunningJob(
            job.clone()
        ))]
    );
}

#[test]
fn m7_all_dismissed_asks_for_disposition_until_the_main_agent_selects_repair() {
    let (db, claim, evidence) = dismissed_review();
    let question = Question::FindingDisposition {
        evidence: evidence.clone(),
        finding: FIRST.into(),
    };
    let asked = derive(&db, &claim);
    assert_eq!(
        asked.actions(),
        &[NextAction::AskMainAgent(question.clone())]
    );
    assert!(overridden_findings(&db, &claim, &evidence).is_empty());

    // 主 agent 明確選擇修復後，另一項仍為 dismissed，應照常派 builder。
    assert_eq!(
        answer(&db, &claim, &question, FindingDisposition::Repair),
        "applied"
    );
    assert_eq!(overridden_findings(&db, &claim, &evidence), [FIRST]);
    assert!(matches!(
        derive(&db, &claim).actions(),
        [NextAction::ReadyJob(job)] if job.stage == StageId::from("build")
    ));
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

/// 附說明的裁定（#189）與一般處置有相同效果，說明原樣留在 decision。
#[test]
fn m7_ruling_with_a_note_advances_like_a_plain_disposition() {
    use thala_domain::ids::NonEmptyString;

    let (db, claim, evidence) = dismissed_review();
    let note = NonEmptyString::new("依 AC-2 原文處理，不改公開介面").unwrap();
    let question = Question::FindingDisposition {
        evidence,
        finding: FIRST.into(),
    };
    let record = AnswerRecord::Ruling {
        disposition: FindingDisposition::Repair,
        note: note.clone(),
    };
    assert_eq!(answer_record(&db, &claim, &question, record), "applied");
    let facts = thala_store::facts::load_claim_facts(&db, &claim).unwrap();
    let [ruling] = thala_domain::next_step::main_agent_rulings(&facts)[..] else {
        panic!("{:?}", facts.decisions);
    };
    assert_eq!((ruling.finding.as_str(), &ruling.note), (FIRST, &note));
    let step = derive(&db, &claim);
    assert!(
        step.actions().iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(job) if job.stage == StageId::from("build")
        )),
        "{step:#?}"
    );
}

/// 主 agent 附上的內容不能被默默捨棄。
#[test]
fn m7_answer_rejects_fields_it_would_drop() {
    for (text, field) in [
        (
            r#"{"disposition":{"disposition":"repair","reason":"改 A"}}"#,
            "reason",
        ),
        (
            r#"{"ruling":{"disposition":"repair","note":"改 A","by":"x"}}"#,
            "by",
        ),
        (r#"{"ruling":{"disposition":"repair"}}"#, "note"),
        (
            r#"{"disposition":{"disposition":{"dismissed":{"reason":"略過","note":"x"}}}}"#,
            r#""note":"x""#,
        ),
        (r#"{"reject":{"reason":"不做","note":"x"}}"#, "note"),
    ] {
        let error = serde_json::from_str::<AnswerRecord>(text).unwrap_err();
        assert!(error.to_string().contains(field), "{text}: {error}");
    }
    assert!(serde_json::from_str::<AnswerRecord>(
        r#"{"ruling":{"disposition":"repair","note":" "}}"#
    )
    .is_err());
    // 既有寫法照舊。
    for text in [
        r#"{"disposition":{"disposition":"repair"}}"#,
        r#"{"disposition":{"disposition":{"dismissed":{"reason":"略過"}}}}"#,
        r#""approve""#,
    ] {
        let record = serde_json::from_str::<AnswerRecord>(text).unwrap();
        assert_eq!(serde_json::to_string(&record).unwrap(), text);
    }
}
