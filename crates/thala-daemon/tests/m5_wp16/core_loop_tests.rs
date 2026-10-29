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

mod dispatch_tests {
    use super::*;
    use std::sync::{Arc, Barrier};
    use thala_domain::authorization::IndependenceRequirement;
    use thala_domain::child_claim::{ChildClaimIntent, ChildClaimRefusalReason};
    use thala_domain::ids::StageId;
    use thala_domain::next_step::{
        derive_next_step, BlockedReason, Derivation, NextAction, NextStep,
    };
    use thala_domain::persona::Persona;
    use thala_domain::plan::{Stage, StageInput, StageOutput};
    use thala_domain::ports::DeterministicFallback;
    use thala_domain::snapshot::Snapshot;
    use thala_domain::spec::VerificationKind;
    use thala_domain::workflow::BindingSource;
    use thala_store::connection::open_path;
    use thala_testkit::builders::facts_git_for_test;

    fn seed_parent(connection: &Connection, id: &str, with_budget: bool) {
        let mut parent = ClaimFactsBuilder::new(id).build();
        // 同一資料庫以新觀測序號記錄相同 target／skill 內容，避免重複 snapshot id。
        let snapshot_seq: u64 = connection
            .query_row(
                "SELECT coalesce(max(observed_seq), 0) FROM snapshots",
                [],
                |row| row.get(0),
            )
            .unwrap();
        for snapshot in parent.snapshots.values_mut() {
            if snapshot_seq >= snapshot.observed_seq.0 {
                *snapshot =
                    Snapshot::new(snapshot.kind, Seq(snapshot_seq + 1), snapshot.body.clone())
                        .unwrap();
            }
        }
        parent.spec.acceptance_criteria.truncate(1);
        parent.spec.acceptance_criteria[0].verification = VerificationKind::Review {
            independence: IndependenceRequirement::DifferentAgentModel,
        };
        let research: Workflow = serde_json::from_str(include_str!(
            "../../../thala-domain/tests/fixtures/workflow/multi_producer_integrate.json"
        ))
        .unwrap();
        write::insert_workflow(connection, &research).unwrap();
        let mut template = serde_json::to_value(&parent.spec).unwrap();
        template["id"] = "{parent_claim}~{child_name}".into();
        let mut workflow: Workflow = serde_json::from_str(include_str!(
            "../../../thala-domain/tests/fixtures/workflow/classify_children.json"
        ))
        .unwrap();
        workflow.children = vec![ChildClaimDeclaration {
            name: ChildName::from("research"),
            workflow: research.identity(),
            spec_template: serde_json::to_string(&template).unwrap(),
        }];
        workflow.bindings.truncate(1);
        workflow.bindings[0].from = BindingSource::Child(ChildName::from("research"));
        parent.workflow = workflow;
        parent.claim.workflow = parent.workflow.identity();
        let plan = parent.plan.as_mut().unwrap();
        plan.workflow = parent.workflow.identity();
        plan.stages.push(Stage {
            id: StageId::from("classifier"),
            persona: Persona::Planner,
            inputs: vec![StageInput::Spec],
            outputs: vec![StageOutput::Plan],
            required_skill_digests: Default::default(),
            required_skill_names: Default::default(),
        });
        plan.acceptance_mapping = [(
            AcceptanceCriterionId::from("AC-1"),
            AcceptanceProducer::ChildClaim(ChildName::from("research")),
        )]
        .into_iter()
        .collect();
        parent.authorization.child_claim_allowance = Some(ChildClaimAllowanceRecord {
            allowed_children: [ChildName::from("research")].into_iter().collect(),
            budget_units_per_child: Units(30),
            total_budget_units: Units(90),
            max_children: 4,
        });
        if with_budget {
            parent.budgets.push(
                Budget::new(
                    BudgetId::from(format!("{id}-budget")),
                    BudgetScope::Claim,
                    BudgetOwner::Claim(parent.claim.id.clone()),
                    Units(100),
                )
                .unwrap(),
            );
        }
        write_claim_facts_fixture(connection, &parent).unwrap();
    }

    fn derive(connection: &Connection, id: &str) -> (ClaimFacts, NextStep) {
        let facts = facts::load_claim_facts(connection, &ClaimId::from(id)).unwrap();
        let Derivation::Continue(step) =
            derive_next_step(&facts, &facts_git_for_test(&facts), &DeterministicFallback)
        else {
            panic!("父 claim 應保持未結案");
        };
        (facts, step)
    }

    fn intent(step: &NextStep) -> &ChildClaimIntent {
        let [NextAction::CreateChildClaim(intent)] = step.actions() else {
            panic!("應只建立一個子 claim：{:?}", step.actions());
        };
        intent
    }

    fn assert_one_spawn(connection: &Connection, parent: &str, child: &str) {
        let ids: Vec<String> = connection
            .prepare("SELECT claim_id FROM claims WHERE parent_claim_id = ?1 AND child_name = 'research'")
            .unwrap()
            .query_map([parent], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(ids, vec![child]);
        for (sql, key) in [
            (
                "SELECT count(*) FROM budget_holds WHERE reservation_id = ?1",
                format!("hold:{child}"),
            ),
            (
                "SELECT count(*) FROM child_claim_spawns WHERE parent_claim_id = ?1 AND child_name = 'research'",
                parent.to_owned(),
            ),
            (
                "SELECT count(*) FROM decisions WHERE claim_id = ?1 AND kind = 'child_claim_authorized'",
                parent.to_owned(),
            ),
        ] {
            assert_eq!(
                connection.query_row(sql, [key], |row| row.get::<_, u64>(0)).unwrap(),
                1,
                "{sql}"
            );
        }
    }

    #[test]
    fn m5_chd18_cross_parent_names_concurrent_ticks_and_missing_budget() {
        // (c) 分派若仍是空掛點，或 id 不含父名稱，便不會有這兩組獨立列。
        let dir = tempfile::tempdir().unwrap();
        let connection = open_path(&dir.path().join("state.sqlite3")).unwrap();
        for (parent, child) in [("P1", "P1~research"), ("P2", "P2~research")] {
            seed_parent(&connection, parent, true);
            let (facts, step) = derive(&connection, parent);
            let intent = intent(&step);
            assert_eq!(intent.child, ClaimId::from(child));
            super::super::m5_child_claim_dispatch(&connection, &facts, intent).unwrap();
            assert_one_spawn(&connection, parent, child);
        }
    }

    #[test]
    fn m5_chd18_concurrent_ticks_spawn_once_and_both_succeed() {
        // (d) 將冪等成功轉成錯誤，第二個呼叫便會失敗；初始資料必須尚未有子 claim。
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sqlite3");
        let first = open_path(&path).unwrap();
        seed_parent(&first, "P1", true);
        let second = open_path(&path).unwrap();
        let (first_facts, first_step) = derive(&first, "P1");
        let (second_facts, second_step) = derive(&second, "P1");
        assert_eq!(intent(&first_step), intent(&second_step));
        let barrier = Arc::new(Barrier::new(2));
        let workers = [
            (first, first_facts, first_step),
            (second, second_facts, second_step),
        ]
        .into_iter()
        .map(|(connection, facts, step)| {
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                super::super::m5_child_claim_dispatch(&connection, &facts, intent(&step))
            })
        })
        .collect::<Vec<_>>();
        for worker in workers {
            worker.join().unwrap().unwrap();
        }
        let connection = open_path(&path).unwrap();
        assert_one_spawn(&connection, "P1", "P1~research");
    }

    #[test]
    fn m5_chd18_missing_budget_blocks_before_dispatch() {
        // (e) allowance 不能代替父 claim-scope budget；不得產生可分派的 intent。
        let dir = tempfile::tempdir().unwrap();
        let connection = open_path(&dir.path().join("state.sqlite3")).unwrap();
        seed_parent(&connection, "P1", false);
        let (_, step) = derive(&connection, "P1");
        assert!(step.actions().contains(&NextAction::Blocked {
            reason: BlockedReason::ChildClaim {
                name: ChildName::from("research"),
                reason: ChildClaimRefusalReason::BudgetInsufficient {
                    requested: Units(30),
                    remaining: Units(0),
                },
            },
        }));
        assert!(!step
            .actions()
            .iter()
            .any(|action| matches!(action, NextAction::CreateChildClaim(_))));
        let children: u64 = connection
            .query_row(
                "SELECT count(*) FROM claims WHERE parent_claim_id = 'P1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(children, 0);
    }

    #[test]
    fn m5_chd18_parent_authorization_changed_is_retried_next_tick() {
        let connection = open_in_memory().unwrap();
        seed_parent(&connection, "P1", true);
        let (facts, step) = derive(&connection, "P1");
        let mut authorization = facts.authorization.clone();
        authorization.version += 1;
        write::insert_authorization(&connection, &facts.claim.id, &authorization).unwrap();
        let changes = total_changes(&connection);
        super::super::m5_child_claim_dispatch(&connection, &facts, intent(&step)).unwrap();
        assert_eq!(
            total_changes(&connection),
            changes,
            "舊授權 intent 不得寫入"
        );
        let (facts, step) = derive(&connection, "P1");
        assert_eq!(intent(&step).parent_authorization_version, 2);
        super::super::m5_child_claim_dispatch(&connection, &facts, intent(&step)).unwrap();
        assert_one_spawn(&connection, "P1", "P1~research");
    }

    #[test]
    fn m5_chd18_spawn_conflict_is_refused_without_writes_or_io_error() {
        let connection = open_in_memory().unwrap();
        seed_parent(&connection, "P1", true);
        let (facts, step) = derive(&connection, "P1");
        // 模擬同名子 claim 已由其他寫入者建立，store 必須回 SpawnConflict。
        let mut child = facts.claim.clone();
        child.id = ClaimId::from("P1~research");
        child.parent = Some(facts.claim.id.clone());
        child.workflow = facts.workflow.children[0].workflow.clone();
        write::insert_claim(&connection, &child).unwrap();
        let changes = total_changes(&connection);
        super::super::m5_child_claim_dispatch(&connection, &facts, intent(&step)).unwrap();
        assert_eq!(
            total_changes(&connection),
            changes,
            "拒絕不得寫 doctor 或 spawn"
        );
        assert!(facts::load_child_spawns(&connection, &facts.claim.id)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn m5_chd18_store_error_propagates_as_io_error() {
        let connection = open_in_memory().unwrap();
        seed_parent(&connection, "P1", true);
        let (facts, step) = derive(&connection, "P1");
        let mut intent = intent(&step).clone();
        intent.budget_units = Units(31); // digest 不再與內容相符，store 回 InvalidData。
        let changes = total_changes(&connection);
        let error =
            super::super::m5_child_claim_dispatch(&connection, &facts, &intent).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::Other);
        assert!(error.to_string().contains("intent digest"));
        assert_eq!(total_changes(&connection), changes);
    }
}
