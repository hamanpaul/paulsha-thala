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

/// 兩條 machine gate 都有已接受證據且實作路徑被動到；只核准 unit，經 store 寫入並重新載入
/// facts 後，推導仍只詢問 conventions，並擋住後續（不形成 ship candidate）。
#[test]
fn single_gate_approval_survives_store_round_trip_in_derivation() {
    use std::collections::BTreeSet;
    use thala_domain::evidence::EvidenceProducer;
    use thala_domain::ids::{AcceptanceCriterionId, EvidenceId};
    use thala_domain::next_step::{derive_next_step, Derivation, GitOperationIntent, NextAction};
    use thala_domain::ports::DeterministicFallback;
    use thala_testkit::builders::facts_git_for_test;

    let mut seed = ClaimFactsBuilder::development_m2()
        .accepted_candidate("gate-change-two-gates", "T0")
        .build();
    let source = seed.candidates[0].id.clone();
    let unit_surfaces = seed
        .gates
        .iter()
        .find(|gate| gate.id == GateId::from("unit"))
        .unwrap()
        .evidence_surfaces
        .clone();
    for gate in seed.gates.iter_mut() {
        if gate.id == GateId::from("unit") {
            gate.implementation_paths = BTreeSet::from(["src/gate.rs".to_owned()]);
        } else if gate.id == GateId::from("conventions") {
            gate.evidence_surfaces = unit_surfaces.clone();
        }
    }
    let conventions = seed
        .gates
        .iter()
        .find(|gate| gate.id == GateId::from("conventions"))
        .unwrap()
        .identity();
    let mut extra = seed
        .evidence
        .iter()
        .find(|e| e.criteria.contains(&AcceptanceCriterionId::from("AC-1")))
        .unwrap()
        .clone();
    extra.id = EvidenceId::from("ev-conventions-1");
    extra.criteria = BTreeSet::from([AcceptanceCriterionId::from("AC-4")]);
    extra.producer = EvidenceProducer::Gate {
        identity: conventions,
    };
    seed.evidence.push(extra);
    seed.candidate_touched_paths.insert(
        source.clone(),
        BTreeSet::from(["src/gate.rs".to_owned(), "scripts/gates.sh".to_owned()]),
    );

    let connection = open_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &seed).unwrap();
    let asked = |facts: &thala_domain::facts::ClaimFacts| {
        let git = facts_git_for_test(facts);
        let Derivation::Continue(step) = derive_next_step(facts, &git, &DeterministicFallback)
        else {
            panic!("推導應繼續");
        };
        let gates: BTreeSet<GateId> = step
            .actions()
            .iter()
            .filter_map(|action| match action {
                NextAction::AskMainAgent(Question::ApproveGateChange { gate, .. }) => {
                    Some(gate.clone())
                }
                _ => None,
            })
            .collect();
        let advanced = step.actions().iter().any(|action| {
            matches!(
                action,
                NextAction::GitOperation(GitOperationIntent::FormShipCandidate { .. })
            )
        });
        (gates, advanced)
    };
    let (before, advanced) = asked(&facts);
    assert_eq!(
        before,
        BTreeSet::from([GateId::from("unit"), GateId::from("conventions")])
    );
    assert!(!advanced);

    let question = Question::ApproveGateChange {
        gate: GateId::from("unit"),
        candidate: source,
    };
    let kind = decision_for_answer(&question, &AnswerRecord::Approve, &facts).unwrap();
    let decision = Decision {
        id: DecisionId::from("gate-change-approve-unit"),
        claim: Some(facts.claim.id.clone()),
        kind,
        seq: Seq(facts.observed_seq.0 + 1),
    };
    thala_store::write::insert_decision(&connection, &decision).unwrap();
    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    let (after, advanced) = asked(&loaded);
    assert_eq!(after, BTreeSet::from([GateId::from("conventions")]));
    assert!(!advanced);
}
