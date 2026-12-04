//! ApproveGateChange＋Approve：以既有的 `BlockedResolved` 持久化帶綁定的核准（不改 schema）。

use thala_domain::decision::{decision_for_answer, AnswerError, AnswerRecord, DecisionKind};
use thala_domain::gate::gate_change_resolution;
use thala_domain::ids::{CandidateId, GateId, GateRevision, NonEmptyString};
use thala_domain::next_step::Question;
use thala_testkit::builders::ClaimFactsBuilder;

fn facts() -> thala_domain::facts::ClaimFacts {
    ClaimFactsBuilder::development_m2()
        .accepted_candidate("gate-change-tree", "T0")
        .build()
}

fn question(facts: &thala_domain::facts::ClaimFacts, gate: &str) -> Question {
    Question::ApproveGateChange {
        gate: GateId::from(gate),
        candidate: facts.candidates[0].id.clone(),
    }
}

fn resolved(kind: Result<DecisionKind, AnswerError>) -> String {
    match kind.expect("核准應被接受") {
        DecisionKind::BlockedResolved { reason_resolved } => reason_resolved,
        other => panic!("應為 BlockedResolved：{other:?}"),
    }
}

#[test]
fn approve_gate_change_binds_gate_pin_candidate_and_spec_version() {
    let facts = facts();
    let q = question(&facts, "unit");
    let text = resolved(decision_for_answer(&q, &AnswerRecord::Approve, &facts));
    let pin = facts
        .plan
        .as_ref()
        .unwrap()
        .gate_pins
        .iter()
        .find(|pin| pin.gate == GateId::from("unit"))
        .unwrap();
    assert_eq!(
        text,
        gate_change_resolution(
            &facts.claim.id,
            facts.spec.version,
            &facts.candidates[0].id,
            &GateId::from("unit"),
            &pin.identity()
        )
    );
    assert!(text.contains("unit"));
    assert!(text.contains(facts.candidates[0].id.as_ref()));
    assert!(text.contains(&pin.identity().0.to_string()));

    // 另一個 gate
    let other_gate = resolved(decision_for_answer(
        &question(&facts, "integration"),
        &AnswerRecord::Approve,
        &facts,
    ));
    assert_ne!(text, other_gate);

    // 另一個 candidate
    let mut other = facts.clone();
    let mut second = other.candidates[0].clone();
    second.id = CandidateId::from("another-candidate");
    other.candidates.push(second);
    let other_candidate = resolved(decision_for_answer(
        &Question::ApproveGateChange {
            gate: GateId::from("unit"),
            candidate: CandidateId::from("another-candidate"),
        },
        &AnswerRecord::Approve,
        &other,
    ));
    assert_ne!(text, other_candidate);

    // 另一個 spec 版本
    let mut bumped = facts.clone();
    bumped.spec.version += 1;
    assert_ne!(
        text,
        resolved(decision_for_answer(&q, &AnswerRecord::Approve, &bumped))
    );

    // 另一個 pin revision
    let mut repinned = facts.clone();
    for pin in &mut repinned.plan.as_mut().unwrap().gate_pins {
        pin.revision = GateRevision(pin.revision.0 + 1);
    }
    assert_ne!(
        text,
        resolved(decision_for_answer(&q, &AnswerRecord::Approve, &repinned))
    );
}

#[test]
fn approve_gate_change_is_idempotent_and_reject_unchanged() {
    let mut facts = facts();
    let q = question(&facts, "unit");
    let kind = decision_for_answer(&q, &AnswerRecord::Approve, &facts).unwrap();
    facts.decisions.push(thala_domain::decision::Decision {
        id: thala_domain::ids::DecisionId::from("gate-change-approved"),
        claim: Some(facts.claim.id.clone()),
        kind,
        seq: thala_domain::ids::Seq(facts.observed_seq.0 + 1),
    });
    assert_eq!(
        decision_for_answer(&q, &AnswerRecord::Approve, &facts),
        Err(AnswerError::AnswerNotApplicable)
    );
    let reason = NonEmptyString::new("不核准").unwrap();
    assert_eq!(
        decision_for_answer(
            &q,
            &AnswerRecord::Reject {
                reason: reason.clone()
            },
            &facts
        ),
        Ok(DecisionKind::Reject { reason })
    );
}

#[test]
fn approve_gate_change_rejects_unbound_or_other_questions() {
    let facts = facts();
    // gate 未 pin
    assert!(decision_for_answer(
        &question(&facts, "no-such-gate"),
        &AnswerRecord::Approve,
        &facts
    )
    .is_err());
    // candidate 不存在
    assert!(decision_for_answer(
        &Question::ApproveGateChange {
            gate: GateId::from("unit"),
            candidate: CandidateId::from("missing")
        },
        &AnswerRecord::Approve,
        &facts
    )
    .is_err());
    // 其他問題不產生此綁定
    assert!(decision_for_answer(
        &Question::SelectCandidate {
            considered: Default::default()
        },
        &AnswerRecord::Approve,
        &facts
    )
    .is_err());
}
