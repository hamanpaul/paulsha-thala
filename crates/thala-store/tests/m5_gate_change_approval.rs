//! gate 變更核准經 store 寫入後可讀回，重送同一回答不再新增 decision。

use thala_domain::decision::{decision_for_answer, AnswerRecord, Decision, DecisionKind};
use thala_domain::ids::{DecisionId, GateId, Seq};
use thala_domain::next_step::Question;
use thala_store::connection::open_in_memory;
use thala_store::facts::load_claim_facts;
use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

#[test]
fn gate_change_approval_round_trips_and_is_not_duplicated() {
    let seed = ClaimFactsBuilder::development_m2()
        .accepted_candidate("gate-change-store-tree", "T0")
        .build();
    let connection = open_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &seed).unwrap();
    let question = Question::ApproveGateChange {
        gate: GateId::from("unit"),
        candidate: facts.candidates[0].id.clone(),
    };
    let kind = decision_for_answer(&question, &AnswerRecord::Approve, &facts).unwrap();
    let decision = Decision {
        id: DecisionId::from("gate-change-approve"),
        claim: Some(facts.claim.id.clone()),
        kind: kind.clone(),
        seq: Seq(facts.observed_seq.0 + 1),
    };
    thala_store::write::insert_decision(&connection, &decision).unwrap();

    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert!(loaded
        .decisions
        .iter()
        .any(|value| value.id == decision.id && value.kind == kind));
    assert!(matches!(kind, DecisionKind::BlockedResolved { .. }));
    // 重送同一回答：不再產生 decision，store 內只有一筆。
    assert!(decision_for_answer(&question, &AnswerRecord::Approve, &loaded).is_err());
    let count = loaded
        .decisions
        .iter()
        .filter(|value| matches!(&value.kind, DecisionKind::BlockedResolved { .. }))
        .count();
    assert_eq!(count, 1);
}
