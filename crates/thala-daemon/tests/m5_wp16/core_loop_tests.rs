//! WP16-3：doctor 只讀 store 事實，不依賴 Git 或執行中的 daemon。

use super::m5_child_claims::doctor_entries;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};
use thala_domain::child_claim::{child_spawn_evaluation, ChildClaimAllowanceRecord};
use thala_domain::closure::Closure;
use thala_domain::decision::{Decision, DecisionKind};
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{
    AcceptanceCriterionId, BudgetId, ChildName, ClaimId, DecisionId, LedgerEntryId, NonEmptyString,
    ReservationId, Seq,
};
use thala_domain::plan::AcceptanceProducer;
use thala_domain::projection::{DoctorEntry, DoctorKind};
use thala_domain::workflow::{ChildClaimDeclaration, Workflow};
use thala_store::connection::{open_in_memory, Connection};
use thala_store::{facts, write};
use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

fn parent() -> Connection {
    parent_with(|_| {})
}

fn parent_with(configure: impl FnOnce(&mut ClaimFacts)) -> Connection {
    let connection = open_in_memory().unwrap();
    let mut parent = ClaimFactsBuilder::new("parent").build();
    let research: Workflow = serde_json::from_str(include_str!(
        "../../../thala-domain/tests/fixtures/workflow/multi_producer_integrate.json"
    ))
    .unwrap();
    write::insert_workflow(&connection, &research).unwrap();
    let mut template = serde_json::to_value(&parent.spec).unwrap();
    template["id"] = "{parent_claim}~{child_name}".into();
    parent.workflow = research.clone();
    parent.workflow.children.push(ChildClaimDeclaration {
        name: ChildName::from("research"),
        workflow: research.identity(),
        spec_template: serde_json::to_string(&template).unwrap(),
    });
    parent.claim.workflow = parent.workflow.identity();
    let plan = parent.plan.as_mut().unwrap();
    plan.workflow = parent.workflow.identity();
    plan.acceptance_mapping.clear();
    // 兩條驗收標準依賴同一子 claim，必須只出一筆告警。
    let mut criterion = parent.spec.acceptance_criteria[0].clone();
    criterion.id = AcceptanceCriterionId::from("AC-duplicate");
    parent.spec.acceptance_criteria.push(criterion);
    for id in ["AC-1", "AC-duplicate"] {
        plan.acceptance_mapping.insert(
            AcceptanceCriterionId::from(id),
            AcceptanceProducer::ChildClaim(ChildName::from("research")),
        );
    }
    parent.authorization.child_claim_allowance = Some(ChildClaimAllowanceRecord {
        allowed_children: [ChildName::from("research")].into_iter().collect(),
        budget_units_per_child: Units(30),
        total_budget_units: Units(90),
        max_children: 4,
    });
    parent.budgets.push(
        Budget::new(
            BudgetId::from("parent-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(parent.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
    );
    configure(&mut parent);
    write_claim_facts_fixture(&connection, &parent).unwrap();
    connection
}

fn total_changes(connection: &Connection) -> u64 {
    connection
        .query_row("SELECT total_changes()", [], |row| row.get(0))
        .unwrap()
}

fn spawn(connection: &Connection) -> ClaimId {
    let parent = facts::load_claim_facts(connection, &ClaimId::from("parent")).unwrap();
    let intent = child_spawn_evaluation(&parent, &ChildName::from("research")).unwrap();
    write::spawn_child_claim(connection, &intent, 2_000)
        .unwrap()
        .unwrap()
        .child
}

fn reject(connection: &Connection, child: &ClaimId) {
    let reason = NonEmptyString::new("research rejected").unwrap();
    let decision = Decision {
        id: DecisionId::from("reject-child"),
        claim: Some(child.clone()),
        kind: DecisionKind::Reject {
            reason: reason.clone(),
        },
        seq: Seq(500),
    };
    write::insert_decision(connection, &decision).unwrap();
    write::close_claim(
        connection,
        child,
        &Closure::Reject {
            reason,
            decided_by: decision.id,
        },
        3_000,
        60,
    )
    .unwrap();
}

#[test]
fn m5_chd9_rejected_child_blocks_parent_no_respawn() {
    let connection = parent();
    let child = spawn(&connection);
    reject(&connection, &child);
    let expected = vec![DoctorEntry {
        kind: DoctorKind::ChildClaimRefused,
        claim: Some(ClaimId::from("parent")),
        job: None,
        detail: "research: {\"child_not_done\":{\"child\":\"parent~research\"}}".into(),
    }];
    let changes = total_changes(&connection);
    assert_eq!(doctor_entries(&connection, 3_001).unwrap(), expected);
    assert_eq!(doctor_entries(&connection, 3_002).unwrap(), expected);
    assert_eq!(total_changes(&connection), changes, "doctor 必須純讀");
    assert_eq!(
        facts::load_child_spawns(&connection, &ClaimId::from("parent"))
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn m5_wp16_stale_hold_reports_child_hold_pending() {
    let connection = parent();
    let child = spawn(&connection);
    // 尚未 Release 的子 budget reservation，會使 hold 結算停住。
    for (index, kind) in [LedgerKind::Estimate, LedgerKind::Reserve]
        .into_iter()
        .enumerate()
    {
        write::insert_ledger_entry(
            &connection,
            &LedgerEntry {
                id: LedgerEntryId::from(format!("child-ledger-{index}")),
                budget: BudgetId::from("parent~research:budget"),
                reservation: ReservationId::from("child-reservation"),
                kind,
                amount: Units(20),
                job: None,
                settlement_key: None,
                seq: Seq(100 + index as u64),
            },
        )
        .unwrap();
    }
    reject(&connection, &child);
    let changes = total_changes(&connection);
    let holds = |now| {
        doctor_entries(&connection, now)
            .unwrap()
            .into_iter()
            .filter(|entry| entry.kind == DoctorKind::ChildHoldPending)
            .collect::<Vec<_>>()
    };
    assert!(holds(6_599).is_empty(), "未滿一小時不告警");
    assert_eq!(holds(6_601), vec![DoctorEntry {
        kind: DoctorKind::ChildHoldPending,
        claim: Some(child),
        job: None,
        detail: "hold:parent~research: {\"subtree_reservation_open\":{\"reservation\":\"child-reservation\"}}".into(),
    }]);
    assert_eq!(total_changes(&connection), changes, "doctor 不得結算 hold");
}

#[test]
fn m5_wp16_child_refusal_reports_evaluation_reason_once() {
    let connection = parent_with(|facts| facts.budgets.clear());
    assert_eq!(
        doctor_entries(&connection, 3_001).unwrap(),
        vec![DoctorEntry {
            kind: DoctorKind::ChildClaimRefused,
            claim: Some(ClaimId::from("parent")),
            job: None,
            detail: "research: {\"budget_insufficient\":{\"requested\":30,\"remaining\":0}}".into(),
        }]
    );
}

#[test]
fn m5_wp16_child_approval_recognizes_both_ids_and_requires_own_parent() {
    for approved in ["research", "parent~research"] {
        let connection = parent_with(|facts| {
            facts.authorization.child_claim_allowance = None;
            facts.decisions.push(Decision {
                id: DecisionId::from("approval"),
                claim: Some(facts.claim.id.clone()),
                kind: DecisionKind::ChildClaimAuthorized {
                    child: ClaimId::from(approved),
                    name: ChildName::from("research"),
                },
                seq: Seq(501),
            });
        });
        assert_eq!(
            doctor_entries(&connection, 3_001).unwrap(),
            vec![DoctorEntry {
                kind: DoctorKind::ChildClaimRefused,
                claim: Some(ClaimId::from("parent")),
                job: None,
                detail: "research: \"authorization_not_derivable\"".into(),
            }]
        );
    }
    let connection = parent_with(|facts| {
        facts.authorization.child_claim_allowance = None;
        facts.decisions.push(Decision {
            id: DecisionId::from("other-approval"),
            claim: None,
            kind: DecisionKind::ChildClaimAuthorized {
                child: ClaimId::from("research"),
                name: ChildName::from("research"),
            },
            seq: Seq(501),
        });
    });
    assert!(doctor_entries(&connection, 3_001).unwrap().is_empty());
}

#[test]
fn m5_wp16_child_without_spawn_is_refused_only_for_m5_parent() {
    for m5 in [true, false] {
        let connection = parent_with(|facts| {
            if !m5 {
                facts.authorization.child_claim_allowance = None;
            }
        });
        let facts = facts::load_claim_facts(&connection, &ClaimId::from("parent")).unwrap();
        let mut child = facts.claim.clone();
        child.id = ClaimId::from("legacy-child");
        child.parent = Some(facts.claim.id.clone());
        child.workflow = facts.workflow.children[0].workflow.clone();
        write::insert_claim(&connection, &child).unwrap();
        write::insert_authorization(&connection, &child.id, &facts.authorization).unwrap();
        reject(&connection, &child.id);
        let entries = doctor_entries(&connection, 3_001).unwrap();
        if m5 {
            assert_eq!(
                entries,
                vec![DoctorEntry {
                    kind: DoctorKind::ChildClaimRefused,
                    claim: Some(ClaimId::from("parent")),
                    job: None,
                    detail: "research: {\"spawn_record_missing\":{\"child\":\"legacy-child\"}}"
                        .into(),
                }]
            );
        } else {
            assert!(entries.is_empty(), "舊子 claim 不套用 M5 spawn 規則");
        }
    }
}

#[test]
fn m5_wp16_child_healthy_or_waiting_approval_has_no_refusal() {
    let connection = parent();
    assert!(doctor_entries(&connection, 3_001).unwrap().is_empty());
    spawn(&connection);
    assert!(doctor_entries(&connection, 3_001).unwrap().is_empty());
    let connection = parent_with(|facts| {
        facts
            .authorization
            .child_claim_allowance
            .as_mut()
            .unwrap()
            .allowed_children
            .clear();
    });
    assert!(doctor_entries(&connection, 3_001).unwrap().is_empty());
}
