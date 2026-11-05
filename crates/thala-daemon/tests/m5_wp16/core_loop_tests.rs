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
    seed_parent_on(&connection, configure);
    connection
}

fn seed_parent_on(connection: &Connection, configure: impl FnOnce(&mut ClaimFacts)) {
    let mut parent = ClaimFactsBuilder::new("parent").build();
    let research: Workflow = serde_json::from_str(include_str!(
        "../../../thala-domain/tests/fixtures/workflow/multi_producer_integrate.json"
    ))
    .unwrap();
    write::insert_workflow(connection, &research).unwrap();
    let mut template = serde_json::to_value(&parent.spec).unwrap();
    template["id"] = "{parent_claim}+{child_name}".into();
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
    write_claim_facts_fixture(connection, &parent).unwrap();
}

fn total_changes(connection: &Connection) -> u64 {
    connection
        .query_row("SELECT total_changes()", [], |row| row.get(0))
        .unwrap()
}

#[test]
fn m5_wp16_doctor_before_first_core_tip_sync_keeps_other_claim_diagnostics() {
    let connection = parent();
    let child = spawn(&connection);
    reject(&connection, &child);
    let expected = doctor_entries(&connection, 3_001).unwrap();
    assert_eq!(expected.len(), 1);

    // Production intake persists no target snapshot. The daemon can run doctor before
    // Core's first tick, including when a new claim is submitted to a running daemon.
    let fresh = ClaimFactsBuilder::new("fresh").build();
    let record = thala_domain::projection::SubmitRecord {
        claim: fresh.claim.id.clone(),
        issue: None,
        repo: "fresh-repo".into(),
        target_branch: "main".into(),
        spec: fresh.spec,
        authorization: fresh.authorization,
        budget: Budget::new(
            BudgetId::from("fresh-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(fresh.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
        workflow: fresh.workflow.kind,
    };
    write::submit_claim(&connection, &record, &fresh.workflow).unwrap();
    let error = facts::load_claim_facts(&connection, &record.claim).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("缺少目標分支 snapshot：fresh-repo/main"),
        "{error}"
    );
    let changes = total_changes(&connection);
    assert_eq!(doctor_entries(&connection, 3_001).unwrap(), expected);
    assert_eq!(total_changes(&connection), changes, "doctor 必須純讀");
    assert!(facts::load_claim_facts(&connection, &record.claim).is_err());
}

#[test]
fn m5_wp16_doctor_retries_child_refusal_after_target_snapshot_arrives() {
    use thala_domain::snapshot::SnapshotKind;

    let mut target = None;
    let connection = parent_with(|facts| {
        target = facts.snapshots.remove(&SnapshotKind::GitTargetTip);
        facts.budgets.clear();
    });
    let claim = ClaimId::from("parent");
    let error = facts::load_claim_facts(&connection, &claim).unwrap_err();
    assert!(error.to_string().contains("缺少目標分支 snapshot"));
    let changes = total_changes(&connection);
    assert!(doctor_entries(&connection, 3_001).unwrap().is_empty());
    assert_eq!(total_changes(&connection), changes);

    // Only Core's observation repairs the missing prerequisite; doctor neither creates
    // a synthetic tip nor caches an empty result that would hide the later refusal.
    write::insert_snapshot(&connection, &target.unwrap()).unwrap();
    let changes = total_changes(&connection);
    assert_eq!(
        doctor_entries(&connection, 3_002).unwrap(),
        vec![DoctorEntry {
            kind: DoctorKind::ChildClaimRefused,
            claim: Some(claim),
            job: None,
            detail: "research: {\"budget_insufficient\":{\"requested\":30,\"remaining\":0}}".into(),
        }]
    );
    assert_eq!(total_changes(&connection), changes);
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
        detail: "research: {\"child_not_done\":{\"child\":\"parent+research\"}}".into(),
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
                budget: BudgetId::from("parent+research:budget"),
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
        detail: "hold:parent+research: {\"subtree_reservation_open\":{\"reservation\":\"child-reservation\"}}".into(),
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
    for approved in ["research", "parent+research"] {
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
        seed_parent_with(connection, id, with_budget, |_| {});
    }

    pub(super) fn seed_parent_with(
        connection: &Connection,
        id: &str,
        with_budget: bool,
        configure: impl FnOnce(&mut ClaimFacts),
    ) {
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
        template["id"] = "{parent_claim}+{child_name}".into();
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
        configure(&mut parent);
        write_claim_facts_fixture(connection, &parent).unwrap();
    }

    pub(super) fn derive(connection: &Connection, id: &str) -> (ClaimFacts, NextStep) {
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
        for (parent, child) in [("P1", "P1+research"), ("P2", "P2+research")] {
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
        assert_one_spawn(&connection, "P1", "P1+research");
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
        assert_one_spawn(&connection, "P1", "P1+research");
    }

    #[test]
    fn m5_chd18_spawn_conflict_is_refused_without_writes_or_io_error() {
        let connection = open_in_memory().unwrap();
        seed_parent(&connection, "P1", true);
        let (facts, step) = derive(&connection, "P1");
        // 模擬同名子 claim 已由其他寫入者建立，store 必須回 SpawnConflict。
        let mut child = facts.claim.clone();
        child.id = ClaimId::from("P1+research");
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

    mod answer_tests {
        use super::super::super::{process_claim, tests::m4_fixture_config};
        use super::*;
        use thala_domain::child_claim::ChildAuthorizationSourceKind;
        use thala_domain::decision::{AnswerRecord, AnswerRequest, DecisionOrigin};
        use thala_domain::digest::Digest;
        use thala_domain::ids::BuildId;
        use thala_domain::job::JobIsolation;
        use thala_domain::measurement::{
            freeze_digest, MeasurementFreezeRecord, RouteVersionKind, StatDefinitionKind,
            SuspensionClockKind, WallClockPolicyKind, TAXONOMY_REVISION,
        };
        use thala_domain::next_step::NextAction;
        use thala_domain::next_step::Question;
        use thala_domain::ship_candidate::TargetTip;
        use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
        use thala_domain::trial::TrialEnvelopeRecord;
        use thala_git::fixture::RepoFixture;

        fn allowance(units: u64) -> ChildClaimAllowanceRecord {
            ChildClaimAllowanceRecord {
                allowed_children: [ChildName::from("research")].into_iter().collect(),
                budget_units_per_child: Units(units),
                total_budget_units: Units(units),
                max_children: 1,
            }
        }

        fn install_freeze(connection: &Connection, parent: &ClaimFacts, units: u64) -> Digest {
            let mut freeze = MeasurementFreezeRecord {
                freeze_digest: Digest([0; 32]),
                schema_version: 1,
                source_repo: "owner/repo".into(),
                rc_build_id: BuildId(Digest([9; 32])),
                target_repo: parent.claim.repo.to_string(),
                trial_branch: parent.claim.target_branch.to_string(),
                inject_branch: "m5-inject".into(),
                evidence_branch: "m5-evidence".into(),
                base_commit: "a".repeat(40),
                issue_registry_digest: Digest([1; 32]),
                taxonomy_revision: TAXONOMY_REVISION.into(),
                counted_kinds: thala_domain::intervention::counted_intervention_kinds(),
                min_cohort_items: 8,
                wall_limit_secs: 172_800,
                wall_clock_policy: WallClockPolicyKind::ExcludeFinalApprovalWait,
                suspension_clock: SuspensionClockKind::ExcludeSuspended,
                approval_wait_cap_secs: 43_200,
                deduction_total_cap_secs: 86_400,
                mean_intervention_max_milli: 1_000,
                zero_intervention_min_milli: 750,
                cost_ratio_max_milli: 1_500,
                statistic: StatDefinitionKind::NearestRank,
                regression_window_secs: 0,
                parallel_window_secs: 1_800,
                parallel_min_active_claims: 3,
                parallel_gap_tolerance_secs: 300,
                price_table_digest: Digest([2; 32]),
                control_group_schema_revision: "m5-control-1".into(),
                size_rule_revision: "m5-size-1".into(),
                route_version: RouteVersionKind::Full,
                tier_set_revision: "tier-1".into(),
                tier_set_digest: Digest([3; 32]),
                command_map: Vec::new(),
                envelope: TrialEnvelopeRecord {
                    claude_kilo_tokens_per_basis_point: Default::default(),
                    per_harness: Vec::new(),
                    per_claim_job_max: 24,
                    warn_basis_points: 8_000,
                    suspend_basis_points: 10_000,
                    max_consecutive_429: 6,
                    cooldown_secs: 300,
                    throttle_suspend_secs: 7_200,
                },
                lane_caps: Default::default(),
                skip_cap: 1,
                break_glass_readiness_threshold: 2,
                rc_subset_fixtures: vec!["F-CHD17".into()],
                follow_up_issue_authors: ["owner".into()].into_iter().collect(),
                follow_up_check_max_age_secs: 86_400,
                break_glass_event_gap_secs: 1_800,
                child_allowance_cap: Some(allowance(units)),
                judgment_outbound_revision: "m5-outbound-1".into(),
            };
            freeze.freeze_digest = freeze_digest(&freeze);
            write::install_measurement_freeze(connection, &freeze, 500).unwrap();
            freeze.freeze_digest
        }

        fn approve_and_tick(config_units: Option<u64>, frozen_units: Option<u64>) {
            let connection = open_in_memory().unwrap();
            let mut fixture = RepoFixture::init(false);
            let tip = fixture.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
            seed_parent_with(&connection, "P1", true, |parent| {
                parent.authorization.child_claim_allowance = None;
                parent.authorization.measurement_freeze =
                    frozen_units.map(|units| install_freeze(&connection, parent, units));
                parent
                    .gate_sources
                    .values_mut()
                    .for_each(|source| *source = tip.clone());
                parent.merge_queue.current_tip = tip.clone();
                parent.snapshots.insert(
                    SnapshotKind::GitTargetTip,
                    Snapshot::new(
                        SnapshotKind::GitTargetTip,
                        Seq(100),
                        SnapshotBody::GitTargetTip(TargetTip {
                            repo: parent.claim.repo.clone(),
                            branch: parent.claim.target_branch.clone(),
                            commit: tip,
                        }),
                    )
                    .unwrap(),
                );
            });
            let (before, step) = derive(&connection, "P1");
            let question = Question::ApproveChildClaim(ChildName::from("research"));
            assert_eq!(
                step.actions(),
                &[NextAction::AskMainAgent(question.clone())]
            );
            let mut config = serde_json::to_value(m4_fixture_config(&fixture, &before)).unwrap();
            // 舊設定不含此欄，Local 預設必須為 None；有值則走正式 serde 載入路徑。
            config
                .as_object_mut()
                .unwrap()
                .remove("child_allowance_cap");
            if let Some(units) = config_units {
                config["child_allowance_cap"] = serde_json::to_value(allowance(units)).unwrap();
            }
            let config = serde_json::from_value(config).unwrap();
            assert_eq!(
                serde_json::to_value(&config)
                    .unwrap()
                    .get("child_allowance_cap"),
                Some(&serde_json::to_value(config_units.map(allowance)).unwrap())
            );
            let request_id = write::request_answer(
                &connection,
                &AnswerRequest {
                    claim: before.claim.id.clone(),
                    question,
                    answer: AnswerRecord::Approve,
                    origin: DecisionOrigin::MainAgentCli,
                },
            )
            .unwrap();
            process_claim(
                &connection,
                &config,
                "runtime",
                JobIsolation::UidSeparated,
                &mut fixture.cli,
                &before.claim.id,
                1_000,
            )
            .unwrap();
            let outcome: String = connection
                .query_row(
                    "SELECT outcome FROM answer_requests WHERE request_id = ?1",
                    [&request_id],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(
                outcome,
                "applied",
                "必須由 Core 套用待答覆列：{:?}",
                facts::load_derived_view(&connection, &before.claim.id).unwrap()
            );
            let (after, next) = derive(&connection, "P1");
            assert!(
                after.children.is_empty(),
                "套用答覆的 tick 尚未建立子 claim"
            );
            let expected_units = frozen_units.or(config_units);
            let authorization = after
                .latest_authorization
                .as_ref()
                .unwrap_or(&after.authorization);
            assert_eq!(
                authorization.child_claim_allowance,
                expected_units.map(allowance)
            );
            let changes: Vec<_> = after
                .decisions
                .iter()
                .filter_map(|decision| match decision.kind {
                    DecisionKind::AuthorizationChanged { version } => Some(version),
                    _ => None,
                })
                .collect();
            assert_eq!(
                after
                    .decisions
                    .iter()
                    .filter(|decision| matches!(
                        &decision.kind, DecisionKind::ChildClaimAuthorized { name, .. }
                        if name.as_ref() == "research"
                    ))
                    .count(),
                1
            );
            if let Some(units) = expected_units {
                assert_eq!(authorization.version, before.authorization.version + 1);
                assert_eq!(changes, vec![authorization.version]);
                let origin: String = connection.query_row(
                    "SELECT origin FROM decisions WHERE claim_id = 'P1' AND kind = 'authorization_changed'",
                    [], |row| row.get(0),
                ).unwrap();
                assert_eq!(origin, "main_agent_cli");
                assert_eq!(
                    intent(&next).source,
                    ChildAuthorizationSourceKind::MainAgentDecision
                );
                assert_eq!(intent(&next).budget_units, Units(units));
                process_claim(
                    &connection,
                    &config,
                    "runtime",
                    JobIsolation::UidSeparated,
                    &mut fixture.cli,
                    &before.claim.id,
                    1_001,
                )
                .unwrap();
                assert_one_spawn(&connection, "P1", "P1+research");
                assert_eq!(
                    facts::load_child_spawns(&connection, &before.claim.id).unwrap()[0].source,
                    ChildAuthorizationSourceKind::MainAgentDecision
                );
            } else {
                assert_eq!(authorization, &before.authorization);
                assert!(changes.is_empty());
                assert!(next.actions().contains(&NextAction::Blocked {
                    reason: BlockedReason::ChildClaim {
                        name: ChildName::from("research"),
                        reason: ChildClaimRefusalReason::AuthorizationNotDerivable,
                    },
                }));
                assert!(!next
                    .actions()
                    .iter()
                    .any(|action| matches!(action, NextAction::CreateChildClaim(_))));
                assert_eq!(
                    doctor_entries(&connection, 1_001).unwrap(),
                    vec![DoctorEntry {
                        kind: DoctorKind::ChildClaimRefused,
                        claim: Some(before.claim.id),
                        job: None,
                        detail: "research: \"authorization_not_derivable\"".into(),
                    }]
                );
                assert!(after.child_spawns.is_empty());
            }
        }

        #[test]
        fn m5_chd17_approve_without_allowance_supplements_parent_authorization() {
            approve_and_tick(Some(30), None);
        }

        #[test]
        fn m5_chd17_no_config_cap_stays_blocked_and_doctor_reports_refusal() {
            approve_and_tick(None, None);
        }

        #[test]
        fn m5_chd17_frozen_cap_takes_precedence_over_daemon_config() {
            approve_and_tick(Some(30), Some(20));
        }
    }

    #[cfg(target_os = "linux")]
    mod crash_tests {
        use super::*;
        use std::collections::BTreeMap;
        use std::os::unix::process::ExitStatusExt;
        use thala_domain::digest::Digest;
        use thala_domain::ids::BuildId;
        use thala_domain::measurement::{
            freeze_digest, LaneKind, MeasurementFreezeRecord, RouteVersionKind, StatDefinitionKind,
            SuspensionClockKind, WallClockPolicyKind, TAXONOMY_REVISION,
        };
        use thala_domain::next_step::WaitingCondition;
        use thala_domain::trial::TrialEnvelopeRecord;

        fn seed_spawn_parent(connection: &Connection) {
            seed_parent(connection, "P1", true);
            let (parent, _) = derive(connection, "P1");
            let mut freeze = MeasurementFreezeRecord {
                freeze_digest: Digest([0; 32]),
                schema_version: 1,
                source_repo: "owner/repo".into(),
                rc_build_id: BuildId(Digest([9; 32])),
                target_repo: parent.claim.repo.to_string(),
                trial_branch: parent.claim.target_branch.to_string(),
                inject_branch: "m5-inject".into(),
                evidence_branch: "m5-evidence".into(),
                base_commit: "a".repeat(40),
                issue_registry_digest: Digest([1; 32]),
                taxonomy_revision: TAXONOMY_REVISION.into(),
                counted_kinds: thala_domain::intervention::counted_intervention_kinds(),
                min_cohort_items: 8,
                wall_limit_secs: 172_800,
                wall_clock_policy: WallClockPolicyKind::ExcludeFinalApprovalWait,
                suspension_clock: SuspensionClockKind::ExcludeSuspended,
                approval_wait_cap_secs: 43_200,
                deduction_total_cap_secs: 86_400,
                mean_intervention_max_milli: 1_000,
                zero_intervention_min_milli: 750,
                cost_ratio_max_milli: 1_500,
                statistic: StatDefinitionKind::NearestRank,
                regression_window_secs: 604_800,
                parallel_window_secs: 1_800,
                parallel_min_active_claims: 3,
                parallel_gap_tolerance_secs: 300,
                price_table_digest: Digest([2; 32]),
                control_group_schema_revision: "m5-control-1".into(),
                size_rule_revision: "m5-size-1".into(),
                route_version: RouteVersionKind::Full,
                tier_set_revision: "tier-1".into(),
                tier_set_digest: Digest([3; 32]),
                command_map: Vec::new(),
                envelope: TrialEnvelopeRecord {
                    claude_kilo_tokens_per_basis_point: Default::default(),
                    per_harness: Vec::new(),
                    per_claim_job_max: 24,
                    warn_basis_points: 8_000,
                    suspend_basis_points: 10_000,
                    max_consecutive_429: 6,
                    cooldown_secs: 300,
                    throttle_suspend_secs: 7_200,
                },
                lane_caps: [(LaneKind::Coverage, 6)].into_iter().collect(),
                skip_cap: 1,
                break_glass_readiness_threshold: 2,
                rc_subset_fixtures: vec!["F-CHD8".into()],
                follow_up_issue_authors: ["owner".into()].into_iter().collect(),
                follow_up_check_max_age_secs: 86_400,
                break_glass_event_gap_secs: 1_800,
                child_allowance_cap: parent.authorization.child_claim_allowance.clone(),
                judgment_outbound_revision: "m5-outbound-1".into(),
            };
            freeze.freeze_digest = freeze_digest(&freeze);
            write::install_measurement_freeze(connection, &freeze, 500).unwrap();
            let lane = write::open_measurement_lane(
                connection,
                LaneKind::Coverage,
                "F-CHD8 spawn recovery",
                None,
                "fixture-owner-signoff",
                600,
            )
            .unwrap();
            // fixture writer 尚未寫 claim_clock；在提交完成前接 lane，保留所有 SQL 守衛。
            connection
                .execute(
                    "INSERT INTO claim_lanes(claim_id, lane_id) VALUES ('P1', ?1)",
                    [&lane.lane_id],
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO claim_clock(claim_id, submitted_unix) VALUES ('P1', 1000)",
                    [],
                )
                .unwrap();
        }

        // 除了子 claim、hold、spawn、decision，也比對 clocks、通知、witness、稽核與序號。
        fn database_rows(
            connection: &Connection,
        ) -> BTreeMap<String, Vec<Vec<rusqlite::types::Value>>> {
            let tables = connection
                .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
                .unwrap()
                .query_map([], |row| row.get::<_, String>(0))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            tables
                .into_iter()
                .map(|table| {
                    let mut query = connection
                        .prepare(&format!("SELECT * FROM \"{table}\" ORDER BY rowid"))
                        .unwrap();
                    let columns = query.column_count();
                    let rows = query
                        .query_map([], |row| (0..columns).map(|index| row.get(index)).collect())
                        .unwrap()
                        .collect::<Result<_, _>>()
                        .unwrap();
                    (table, rows)
                })
                .collect()
        }

        fn assert_spawn_rows(connection: &Connection, expected: u64) {
            for sql in [
                "SELECT count(*) FROM claims WHERE parent_claim_id = 'P1'",
                "SELECT count(*) FROM specs WHERE spec_id = 'P1+research'",
                "SELECT count(*) FROM authorization WHERE claim_id = 'P1+research'",
                "SELECT count(*) FROM budgets WHERE claim_id = 'P1+research'",
                "SELECT count(*) FROM budget_holds WHERE reservation_id = 'hold:P1+research'",
                "SELECT count(*) FROM claim_lanes WHERE claim_id = 'P1+research'",
                "SELECT count(*) FROM child_claim_spawns WHERE parent_claim_id = 'P1'",
                "SELECT count(*) FROM claim_clock WHERE claim_id = 'P1+research'",
                "SELECT count(*) FROM decisions WHERE claim_id = 'P1' AND kind = 'child_claim_authorized'",
                "SELECT count(*) FROM decision_clock dc JOIN decisions d USING(decision_id)
                   WHERE d.claim_id = 'P1' AND d.kind = 'child_claim_authorized'",
            ] {
                assert_eq!(
                    connection.query_row(sql, [], |row| row.get::<_, u64>(0)).unwrap(),
                    expected,
                    "{sql}"
                );
            }
        }

        fn assert_waiting_for_child(connection: &Connection) {
            let (_, step) = derive(connection, "P1");
            assert_eq!(
                step.actions(),
                &[NextAction::Waiting(WaitingCondition::ChildClaims(vec![
                    ClaimId::from("P1+research",)
                ]))]
            );
        }

        fn assert_replays(connection: &Connection, parent: &ClaimFacts, intent: &ChildClaimIntent) {
            assert_one_spawn(connection, "P1", "P1+research");
            assert_spawn_rows(connection, 1);
            let before = database_rows(connection);
            let record = facts::load_child_spawns(connection, &intent.parent)
                .unwrap()
                .remove(0);
            assert_eq!(
                write::spawn_child_claim(connection, intent, 2_001).unwrap(),
                Ok(record)
            );
            super::super::super::m5_child_claim_dispatch(connection, parent, intent).unwrap();
            let mut conflicting = intent.clone();
            conflicting.budget_units = Units(31);
            let mut value = serde_json::to_value(&conflicting).unwrap();
            value.as_object_mut().unwrap().remove("intent_digest");
            conflicting.intent_digest = Digest::of(&value);
            assert_eq!(
                write::spawn_child_claim(connection, &conflicting, 2_002).unwrap(),
                Err(ChildClaimRefusalReason::SpawnConflict)
            );
            super::super::super::m5_child_claim_dispatch(connection, parent, &conflicting).unwrap();
            assert_eq!(database_rows(connection), before, "重送或內容衝突不得寫入");
            assert_spawn_rows(connection, 1);
            assert_waiting_for_child(connection);
        }

        #[test]
        fn m5_chd8_core_kill_during_spawn_never_duplicates() {
            // 分派空轉、吞掉 SQL 錯誤、半套提交或重送另建列，任一退化都應紅。
            for (table, condition) in [
                ("decisions", ""),
                ("decision_clock", ""),
                ("specs", ""),
                ("claims", ""),
                ("authorization", ""),
                ("budgets", ""),
                ("budget_holds", ""),
                ("claim_lanes", ""),
                ("child_claim_spawns", ""),
                ("claim_clock", ""),
                ("notifications", "WHEN NEW.claim_id = 'P1+research'"),
                ("notifications", "WHEN NEW.claim_id = 'P1'"),
            ] {
                let point = format!("{table} {condition}");
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("state.sqlite3");
                let connection = open_path(&path).unwrap();
                seed_spawn_parent(&connection);
                let (parent, step) = derive(&connection, "P1");
                let original = intent(&step);
                assert_spawn_rows(&connection, 0);
                let before = database_rows(&connection);
                connection
                    .execute_batch(&format!(
                        "CREATE TEMP TRIGGER wp16_inject BEFORE INSERT ON main.{table} {condition}
                           BEGIN SELECT RAISE(ABORT, 'wp16 inject'); END;"
                    ))
                    .unwrap();
                let error =
                    super::super::super::m5_child_claim_dispatch(&connection, &parent, original)
                        .unwrap_err();
                assert!(
                    error.to_string().contains("wp16 inject"),
                    "{point}: {error}"
                );
                assert!(connection.is_autocommit(), "{point}: 交易必須已回滾");
                assert_spawn_rows(&connection, 0);
                assert_eq!(
                    database_rows(&connection),
                    before,
                    "{point}: 不得殘留任何列"
                );
                connection
                    .execute_batch("DROP TRIGGER temp.wp16_inject;")
                    .unwrap();
                drop(connection);
                let connection = open_path(&path).unwrap();
                assert_eq!(
                    database_rows(&connection),
                    before,
                    "{point}: 重啟後仍無殘留"
                );
                let (parent, step) = derive(&connection, "P1");
                assert_eq!(intent(&step), original, "{point}: 重推必須是同一 intent");
                super::super::super::m5_child_claim_dispatch(&connection, &parent, intent(&step))
                    .unwrap();
                drop(connection);
                let connection = open_path(&path).unwrap();
                assert_replays(&connection, &parent, original);
            }

            // commit 後、Core 收到回報前消失：不保留結果，僅由重新載入的 facts 推導。
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("state.sqlite3");
            let connection = open_path(&path).unwrap();
            seed_spawn_parent(&connection);
            let (parent, step) = derive(&connection, "P1");
            let original = intent(&step);
            write::spawn_child_claim(&connection, original, 2_000)
                .unwrap()
                .unwrap();
            drop(connection);
            let connection = open_path(&path).unwrap();
            assert_waiting_for_child(&connection);
            assert_replays(&connection, &parent, original);
        }

        #[test]
        fn m5_chd8_process_abort_before_and_after_dispatch() {
            for point in ["before", "after"] {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("state.sqlite3");
                let connection = open_path(&path).unwrap();
                seed_spawn_parent(&connection);
                let (parent, step) = derive(&connection, "P1");
                let original = intent(&step);
                let before = database_rows(&connection);
                drop(connection);
                let output = std::process::Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "core_loop::m5_wp16_tests::dispatch_tests::crash_tests::m5_chd8_crash_subprocess_helper",
                        "--nocapture",
                    ])
                    .env_clear()
                    .env("THALA_TEST_WP16_SPAWN_DB", &path)
                    .env("THALA_TEST_WP16_SPAWN_CRASH", point)
                    .current_dir(dir.path())
                    .output()
                    .unwrap();
                assert_eq!(
                    output.status.signal(),
                    Some(libc::SIGABRT),
                    "{point}: 子行程必須命中 abort；{output:?}"
                );
                let connection = open_path(&path).unwrap();
                if point == "before" {
                    assert_eq!(database_rows(&connection), before);
                    assert_spawn_rows(&connection, 0);
                    let (parent, step) = derive(&connection, "P1");
                    assert_eq!(intent(&step), original);
                    super::super::super::m5_child_claim_dispatch(
                        &connection,
                        &parent,
                        intent(&step),
                    )
                    .unwrap();
                } else {
                    assert_waiting_for_child(&connection);
                }
                assert_replays(&connection, &parent, original);
            }
        }

        #[test]
        fn m5_chd8_crash_subprocess_helper() {
            let Some(path) = std::env::var_os("THALA_TEST_WP16_SPAWN_DB") else {
                return;
            };
            let point = std::env::var("THALA_TEST_WP16_SPAWN_CRASH").unwrap();
            assert!(matches!(point.as_str(), "before" | "after"));
            let connection = open_path(std::path::Path::new(&path)).unwrap();
            let (parent, step) = derive(&connection, "P1");
            if point == "before" {
                std::process::abort();
            }
            super::super::super::m5_child_claim_dispatch(&connection, &parent, intent(&step))
                .unwrap();
            std::process::abort();
        }

        #[test]
        fn s17f_7_child_candidate_ref_retained_until_parent_closed() {
            // F-GC1：Core 建立的子 claim，其 candidate ref 在父結案前不回收，父結案後才可回收。
            // daemon 的回收入口 recycle_candidate_ref 使用與主 agent 子 claim 相同的 domain 規則
            //（candidate_ref_recyclable，ParentClaimOpen）；本 fixture 驗這條路徑對「Core 建立」
            //的子 claim 同样成立——父 open 時 recycled_by 保持 NULL、refs/thala ref 仍在。
            let dir = tempfile::tempdir().unwrap();
            let connection = open_path(&dir.path().join("state.sqlite3")).unwrap();

            seed_parent_with(&connection, "P", true, |_| {});
            let (facts, step) = derive(&connection, "P");
            let intent = intent(&step);
            let child_id = intent.child.clone();
            super::super::super::m5_child_claim_dispatch(&connection, &facts, intent).unwrap();
            let parent_id = facts.claim.id.clone();

            // 先建立子 claim 的 Git candidate 與 CreateCandidateRef git operation；
            // record_git_operation_result 會為該操作建出 canonical candidate ref。
            let closure = thala_domain::closure::Closure::Done(thala_domain::closure::DoneRecord {
                ship_candidate: thala_domain::ids::ShipCandidateId::from("ship-child"),
                merge_operation: thala_domain::ids::OperationId::from("merge-child"),
                merge_commit: thala_domain::ids::CommitId::from("commit-child"),
                closing_operations: Vec::new(),
            });

            let child_facts = thala_store::facts::load_claim_facts(&connection, &child_id).unwrap();
            let candidate = thala_domain::candidate::Candidate::new(
                child_id.clone(),
                thala_domain::candidate::CandidateIdentity::Git {
                    tree: thala_domain::ids::TreeId::from("child-tree"),
                    base: thala_domain::ids::CommitId::from("child-base"),
                    work_diff: thala_domain::ids::WorkDiffId::from("child-wd"),
                },
                child_facts.spec.version,
                thala_domain::candidate::Lineage {
                    parent: None,
                    origin: thala_domain::candidate::CandidateOrigin::Imported,
                },
                None,
            );
            thala_store::write::insert_candidate(&connection, &candidate).unwrap();

            let operation_id = thala_domain::ids::OperationId::from("op-child-ref");
            let operation = thala_domain::git_operation::GitOperation {
                id: operation_id.clone(),
                claim: child_id.clone(),
                kind: thala_domain::git_operation::GitOperationKind::CreateCandidateRef,
                expected_source: Some(thala_domain::ids::CommitId::from("child-base")),
                expected_target: None,
                strategy: None,
                expected_result: Some(thala_domain::git_operation::ExpectedResult::ResultTree(
                    thala_domain::ids::TreeId::from("child-tree"),
                )),
                ship_candidate: None,
                candidate: Some(candidate.id.clone()),
                child_candidate: None,
                requested_seq: thala_domain::ids::Seq(2_000),
                result: None,
            };
            thala_store::write::insert_git_operation(&connection, &operation).unwrap();
            thala_store::write::record_git_operation_result(
                &connection,
                &operation_id,
                &thala_domain::git_operation::GitOperationResult::Succeeded {
                    receipt: None,
                    ship_candidate: None,
                    pr_number: None,
                    resync: None,
                    archive: None,
                    completed_seq: thala_domain::ids::Seq(2_001),
                },
            )
            .unwrap();

            let ref_name = format!("refs/thala/candidates/{}/{}", child_id, candidate.id);
            // 結案子 claim：close_claim 為既有的 candidate ref 設定 retention 截止（已過期）。
            thala_store::write::close_claim(&connection, &child_id, &closure, 1_000, 60).unwrap();

            // 父仍 open：recycle_candidate_ref 需先有成功的 RecycleCandidateRef git operation。
            let recycle_op = thala_domain::ids::OperationId::from("op-recycle-open");
            let recycle_op_row = thala_domain::git_operation::GitOperation {
                id: recycle_op.clone(),
                claim: child_id.clone(),
                kind: thala_domain::git_operation::GitOperationKind::RecycleCandidateRef,
                expected_source: Some(thala_domain::ids::CommitId::from("child-base")),
                expected_target: None,
                strategy: None,
                expected_result: None,
                ship_candidate: None,
                candidate: Some(candidate.id.clone()),
                child_candidate: None,
                requested_seq: thala_domain::ids::Seq(3_000),
                result: Some(thala_domain::git_operation::GitOperationResult::Succeeded {
                    receipt: None,
                    ship_candidate: None,
                    pr_number: None,
                    resync: None,
                    archive: None,
                    completed_seq: thala_domain::ids::Seq(3_001),
                }),
            };
            thala_store::write::insert_git_operation(&connection, &recycle_op_row).unwrap();

            let recycle_before = thala_store::write::recycle_candidate_ref(
                &connection,
                &ref_name,
                &recycle_op,
                5_000,
            );
            assert!(
                recycle_before.is_err(),
                "父 open 時子 ref 不得回收：{recycle_before:?}"
            );
            // 父 open 時阻擋應來自 ParentClaimOpen（child ref 由 parent 未結案保留）。
            match recycle_before {
                Err(thala_store::connection::StoreError::InvalidData(msg)) => assert!(
                    msg.contains("ParentClaimOpen") || msg.contains("尚不可回收"),
                    "父 open 時回收阻擋原因非 ParentClaimOpen：{msg}"
                ),
                other => panic!("父 open 時回收應失敗：{other:?}"),
            }
            let recycled_by: Option<String> = connection
                .query_row(
                    "SELECT recycled_by FROM candidate_refs WHERE ref_name = ?1",
                    [ref_name.as_str()],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(recycled_by, None, "父 open 時 recycled_by 仍為 NULL");
            let refs_exist: u64 = connection
                .query_row(
                    "SELECT count(*) FROM candidate_refs WHERE ref_name = ?1 AND recycled_by IS NULL",
                    [ref_name.as_str()],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(refs_exist, 1, "父 open 時 refs/thala ref 仍在");

            // 父結案後：子 ref 才可回收（ParentClaimOpen 解除）。
            let parent_closure =
                thala_domain::closure::Closure::Done(thala_domain::closure::DoneRecord {
                    ship_candidate: thala_domain::ids::ShipCandidateId::from("ship-parent"),
                    merge_operation: thala_domain::ids::OperationId::from("merge-parent"),
                    merge_commit: thala_domain::ids::CommitId::from("commit-parent"),
                    closing_operations: Vec::new(),
                });
            thala_store::write::close_claim(&connection, &parent_id, &parent_closure, 1_000, 60)
                .unwrap();
            thala_store::write::recycle_candidate_ref(&connection, &ref_name, &recycle_op, 5_000)
                .unwrap();
            let recycled_by: Option<String> = connection
                .query_row(
                    "SELECT recycled_by FROM candidate_refs WHERE ref_name = ?1",
                    [ref_name.as_str()],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(
                recycled_by,
                Some("op-recycle-open".to_owned()),
                "父結案後子 ref 應被回收"
            );
        }
    }
}

/// WP16-7：hold 檢查點（F-CHD7 Core 部分、F-BUD6、F-BUD8）。
mod hold_checkpoint_tests {
    use super::*;
    use rusqlite::params;
    use thala_domain::budget::{balance, SettlementKey};
    use thala_domain::closure::DoneRecord;
    use thala_domain::ids::{CommitId, JobId, OperationId, ShipCandidateId};
    use thala_domain::job::JobRef;
    use thala_store::connection::open_path;

    const CHILD: &str = "parent+research";

    fn checkpoint(connection: &Connection, now: u64) -> std::io::Result<()> {
        super::super::m5_hold_checkpoint(connection, now)
    }

    fn big_hold(parent: &mut ClaimFacts) {
        parent
            .authorization
            .child_claim_allowance
            .as_mut()
            .unwrap()
            .budget_units_per_child = Units(40);
    }

    fn done(connection: &Connection, child: &ClaimId) {
        let closure = Closure::Done(DoneRecord {
            ship_candidate: ShipCandidateId::from("ship-hold"),
            merge_operation: OperationId::from("merge-hold"),
            merge_commit: CommitId::from("commit-hold"),
            closing_operations: Vec::new(),
        });
        write::close_claim(connection, child, &closure, 3_000, 60).unwrap();
    }

    fn insert_ledger(connection: &Connection, tag: &str, kind: LedgerKind, amount: u64, seq: u64) {
        let reservation = ReservationId::from(format!("res-{tag}"));
        let job = JobRef {
            job: JobId::from(format!("job-{tag}")),
            attempt: 1,
        };
        let with_job = matches!(
            kind,
            LedgerKind::Bind | LedgerKind::Usage | LedgerKind::Settle
        );
        write::insert_ledger_entry(
            connection,
            &LedgerEntry {
                id: LedgerEntryId::from(format!("ledger-{tag}-{seq}")),
                budget: BudgetId::from(format!("{CHILD}:budget")),
                reservation,
                kind,
                amount: Units(amount),
                job: with_job.then_some(job),
                settlement_key: (kind == LedgerKind::Settle)
                    .then(|| SettlementKey::new(format!("{tag}:settle"))),
                seq: Seq(seq),
            },
        )
        .unwrap();
    }

    /// 子 budget 上一個 job：Estimate／Reserve／Bind，仍開著。
    fn job_open(connection: &Connection, tag: &str, reserved: u64, seq: u64) {
        connection
            .execute(
                "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model, shell,
                   stage_contract_digest, input_manifest_digest, input_manifest_json, skill_list_digest, reservation_id,
                   generation, state, is_current, terminal_collected, created_seq)
                 VALUES (?1, 1, ?2, 'build', 'builder', 'claude', 'haiku', 'bash', 'd', 'd', '{}', 'd', ?3, 0, 'terminal', 1, 0, ?4)",
                params![format!("job-{tag}"), CHILD, format!("res-{tag}"), seq],
            )
            .unwrap();
        for (offset, kind) in [LedgerKind::Estimate, LedgerKind::Reserve, LedgerKind::Bind]
            .into_iter()
            .enumerate()
        {
            insert_ledger(connection, tag, kind, reserved, seq + offset as u64);
        }
    }

    fn job_close(connection: &Connection, tag: &str, reserved: u64, spent: u64, seq: u64) {
        insert_ledger(connection, tag, LedgerKind::Settle, spent, seq);
        insert_ledger(
            connection,
            tag,
            LedgerKind::Release,
            reserved - spent,
            seq + 1,
        );
    }

    fn hold_rows(connection: &Connection) -> Vec<(String, u64)> {
        let mut statement = connection
            .prepare("SELECT kind, amount FROM budget_holds ORDER BY seq")
            .unwrap();
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn parent_balance(connection: &Connection) -> thala_domain::budget::Balance {
        let facts = facts::load_claim_facts(connection, &ClaimId::from("parent")).unwrap();
        let balance = balance(&facts.budgets[0], &facts.ledger);
        assert!(balance.reserved.0 + balance.settled.0 <= 100);
        balance
    }

    fn open_holds(connection: &Connection) -> usize {
        facts::load_reservation_audit(connection, 10_000)
            .unwrap()
            .iter()
            .map(|view| view.open_holds.len())
            .sum()
    }

    #[test]
    fn m5_chd7_child_hold_settles_after_subtree_final() {
        let connection = parent();
        let child = spawn(&connection);
        job_open(&connection, "a", 30, 100);
        job_close(&connection, "a", 30, 15, 103);
        let before = facts::load_ledger(&connection, &ClaimId::from("parent")).unwrap();
        // 子 claim 未結案：檢查點不動。
        checkpoint(&connection, 3_100).unwrap();
        assert_eq!(hold_rows(&connection), vec![("hold".to_owned(), 30)]);
        done(&connection, &child);
        assert_eq!(
            facts::load_ledger(&connection, &ClaimId::from("parent")).unwrap(),
            before,
            "結案當下父 ledger 無新列"
        );
        assert_eq!(open_holds(&connection), 1);
        checkpoint(&connection, 3_200).unwrap();
        assert_eq!(
            hold_rows(&connection),
            vec![
                ("hold".to_owned(), 30),
                ("hold_settle".to_owned(), 15),
                ("hold_release".to_owned(), 15)
            ]
        );
        assert_eq!(parent_balance(&connection).remaining, Units(85));
        let changes = total_changes(&connection);
        checkpoint(&connection, 3_300).unwrap();
        assert_eq!(total_changes(&connection), changes, "重跑不得再寫");
        assert_eq!(hold_rows(&connection).len(), 3);
        assert_eq!(open_holds(&connection), 0);
        let audit = facts::load_reservation_audit(&connection, 10_000).unwrap();
        assert!(audit.iter().all(|view| view
            .orphan_reservations
            .iter()
            .all(|r| !r.starts_with("hold:"))));
    }

    #[test]
    fn m5_bud6_late_settle_after_child_reject_settles_full_subtree() {
        let connection = parent_with(big_hold);
        let child = spawn(&connection);
        assert_eq!(parent_balance(&connection).remaining, Units(60));
        job_open(&connection, "a", 10, 100);
        job_close(&connection, "a", 10, 10, 103);
        job_open(&connection, "b", 20, 110);
        reject(&connection, &child);
        // 結案時刻 job B 仍開著：直連 SQL 寫結案時刻的 10 被觸發器擋下。
        let error = connection
            .execute(
                "INSERT INTO budget_holds(entry_id, budget_id, reservation_id, child_claim_id, kind, amount, settlement_key, seq)
                 VALUES ('late', 'parent-budget', 'hold:parent+research', 'parent+research', 'hold_settle', 10,
                         'hold-settle:parent+research', 9000)",
                [],
            )
            .unwrap_err();
        assert!(error.to_string().contains("子樹未全部結算"), "{error}");
        let changes = total_changes(&connection);
        checkpoint(&connection, 3_100).unwrap();
        assert_eq!(
            total_changes(&connection),
            changes,
            "SubtreeReservationOpen 不寫"
        );
        assert_eq!(parent_balance(&connection).remaining, Units(60));
        job_close(&connection, "b", 20, 20, 113);
        assert_eq!(parent_balance(&connection).remaining, Units(60));
        checkpoint(&connection, 3_200).unwrap();
        assert_eq!(
            hold_rows(&connection),
            vec![
                ("hold".to_owned(), 40),
                ("hold_settle".to_owned(), 30),
                ("hold_release".to_owned(), 10)
            ]
        );
        assert_eq!(parent_balance(&connection).remaining, Units(70));
    }

    #[test]
    fn m5_bud8_hold_settlement_pass_crash_safe_and_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sqlite3");
        let first = open_path(&path).unwrap();
        seed_parent_on(&first, |_| {});
        let child = spawn(&first);
        job_open(&first, "a", 20, 100);
        job_close(&first, "a", 20, 5, 103);
        done(&first, &child);
        // 第二筆 INSERT 前中止 → 兩筆皆無。
        first
            .execute_batch(
                "CREATE TEMP TRIGGER crash_release BEFORE INSERT ON budget_holds WHEN NEW.kind = 'hold_release'
                 BEGIN SELECT RAISE(ABORT, 'crash'); END;",
            )
            .unwrap();
        assert!(checkpoint(&first, 3_100).is_err());
        assert_eq!(hold_rows(&first), vec![("hold".to_owned(), 30)]);
        first.execute_batch("DROP TRIGGER crash_release").unwrap();
        // 兩條連線同時跑 → 恰一組。
        let second = open_path(&path).unwrap();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let workers = [first, second]
            .into_iter()
            .map(|connection| {
                let barrier = std::sync::Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    checkpoint(&connection, 3_200)
                })
            })
            .collect::<Vec<_>>();
        for worker in workers {
            worker.join().unwrap().unwrap();
        }
        let connection = open_path(&path).unwrap();
        assert_eq!(
            hold_rows(&connection),
            vec![
                ("hold".to_owned(), 30),
                ("hold_settle".to_owned(), 5),
                ("hold_release".to_owned(), 25)
            ]
        );
        assert_eq!(open_holds(&connection), 0);
    }

    #[test]
    fn m5_bud8_stale_pending_hold_is_reported_not_settled() {
        let connection = parent();
        let child = spawn(&connection);
        job_open(&connection, "a", 20, 100);
        reject(&connection, &child);
        checkpoint(&connection, 3_100).unwrap();
        assert_eq!(hold_rows(&connection), vec![("hold".to_owned(), 30)]);
        let pending = doctor_entries(&connection, 3_000 + 3_601)
            .unwrap()
            .into_iter()
            .filter(|entry| entry.kind == DoctorKind::ChildHoldPending)
            .count();
        assert_eq!(pending, 1);
        let stale = facts::load_reservation_audit(&connection, 3_000 + 3_601).unwrap();
        assert!(stale.iter().any(|view| !view.stale_holds.is_empty()));
    }
}

/// F-CHD10（§11.2 第 6 點、I-CH6）：父 reject 級聯的 Core 端到端。父經 Core tick 建立兩個子 claim
///（第三個子 claim 未在 allowance 內，Core 對主 agent 提問，主 agent 以 reject 回答），
/// 其中一個子 claim 有 running job。
mod cascade_tests {
    use super::*;
    use crate::config::DaemonConfig;
    use rusqlite::params;
    use thala_domain::budget::SettlementKey;
    use thala_domain::budget::{LedgerEntry, LedgerKind, Units};
    use thala_domain::ids::LedgerEntryId;
    use thala_domain::job::{
        FailureClass, Job, JobIsolation, JobOutcome, JobResult, JobResultBinding, JobState,
        RuntimeEnvelope,
    };
    use thala_domain::next_step::NextAction;
    use thala_git::fixture::RepoFixture;

    use super::super::tests::m4_fixture_config;
    use super::super::{run_tick, TargetTipWatch};

    const PARENT: &str = "parent";

    fn children() -> [ClaimId; 2] {
        [
            ClaimId::from("parent+research"),
            ClaimId::from("parent+survey"),
        ]
    }

    fn seed(connection: &Connection) {
        super::dispatch_tests::seed_parent_with(connection, PARENT, true, |parent| {
            let template = parent.workflow.children[0].spec_template.clone();
            let workflow = parent.workflow.children[0].workflow.clone();
            let mut criterion = parent.spec.acceptance_criteria[0].clone();
            let plan = parent.plan.as_mut().unwrap();
            for (index, name) in ["survey", "audit"].into_iter().enumerate() {
                criterion.id = AcceptanceCriterionId::from(format!("AC-extra-{index}"));
                parent.spec.acceptance_criteria.push(criterion.clone());
                plan.acceptance_mapping.insert(
                    criterion.id.clone(),
                    AcceptanceProducer::ChildClaim(ChildName::from(name)),
                );
                parent.workflow.children.push(ChildClaimDeclaration {
                    name: ChildName::from(name),
                    workflow: workflow.clone(),
                    spec_template: template.clone(),
                });
            }
            plan.workflow = parent.workflow.identity();
            parent.claim.workflow = parent.workflow.identity();
            parent.authorization.max_concurrent_jobs_global = 8;
            parent.authorization.max_concurrent_jobs_per_subscription = 8;
            parent
                .authorization
                .child_claim_allowance
                .as_mut()
                .unwrap()
                .allowed_children = ["research", "survey"]
                .into_iter()
                .map(ChildName::from)
                .collect();
        });
    }

    fn open_children(connection: &Connection) -> Vec<String> {
        connection
            .prepare("SELECT claim_id FROM claims WHERE parent_claim_id = ?1 AND closure_kind IS NULL ORDER BY claim_id")
            .unwrap()
            .query_map([PARENT], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    /// 主迴圈一輪：先跑 hold 檢查點（`run` 的迴圈頂端），再跑 production `run_tick`。
    fn tick(connection: &Connection, config: &DaemonConfig, fixture: &mut RepoFixture) {
        super::super::m5_hold_checkpoint(connection, 5_000).unwrap();
        let mut tips = TargetTipWatch::default();
        run_tick(
            connection,
            config,
            "runtime",
            JobIsolation::UidSeparated,
            &mut fixture.cli,
            &mut tips,
        )
        .unwrap();
    }

    fn ready_job(connection: &Connection, claim: &ClaimId) -> Job {
        facts::load_claim_facts(connection, claim)
            .unwrap()
            .jobs
            .into_iter()
            .find(|job| job.current && matches!(job.state, JobState::Ready))
            .unwrap_or_else(|| panic!("{claim} 沒有 Ready job"))
    }

    /// 以 store API 模擬 runtime 啟動 Core 派出的 Ready job（同 WP7 harvest 的啟動段）。
    fn launch(connection: &Connection, job: &Job) {
        assert!(write::begin_launch(connection, &job.r#ref, JobIsolation::UidSeparated).unwrap());
        let envelope = RuntimeEnvelope {
            runtime_instance_id: "runtime".into(),
            pid: 701,
            process_start_time: 702,
            process_group_id: 703,
            nonce: format!("nonce-{}", job.r#ref.job),
        };
        write::launch_job(connection, &job.r#ref, &envelope, 12).unwrap();
    }

    /// 被取消的 job 之後 terminal：以 store 的 harvest 交易收取並結算（等同既有取消路徑的終點）。
    fn terminate(connection: &Connection, job: &Job) {
        let reserve = facts::load_ledger(connection, &job.claim)
            .unwrap()
            .into_iter()
            .find(|entry| entry.reservation == job.reservation && entry.kind == LedgerKind::Reserve)
            .expect("job reservation");
        let id = format!("{}-{}", job.r#ref.job, job.r#ref.attempt);
        let spent = 0;
        let record = write::HarvestRecord {
            quality: None,
            job: job.r#ref.clone(),
            result: JobResult {
                binding: JobResultBinding {
                    job: job.r#ref.clone(),
                    stage_contract_digest: job.stage_contract_digest,
                    input_manifest_digest: job.input.digest(),
                    runtime_instance_id: "runtime".into(),
                    resolved_agent_model: job.agent_model.clone(),
                    actual_build: job.input.expected_build,
                },
                outcome: JobOutcome::Failed(FailureClass::ProcessCrash),
                used_skills: Vec::new(),
                result_seq: Seq(0),
                terminal_exit: None,
            },
            isolation: JobIsolation::UidSeparated,
            candidate: None,
            evidence: None,
            settle: Some(LedgerEntry {
                id: LedgerEntryId::from(format!("{id}-settle")),
                budget: reserve.budget.clone(),
                reservation: job.reservation.clone(),
                kind: LedgerKind::Settle,
                amount: Units(spent),
                job: Some(job.r#ref.clone()),
                settlement_key: Some(SettlementKey::new(format!(
                    "{}:{}:terminal",
                    job.r#ref.job, job.r#ref.attempt
                ))),
                seq: Seq(0),
            }),
            release: Some(LedgerEntry {
                id: LedgerEntryId::from(format!("{id}-release")),
                budget: reserve.budget.clone(),
                reservation: job.reservation.clone(),
                kind: LedgerKind::Release,
                amount: Units(reserve.amount.0 - spent),
                job: None,
                settlement_key: None,
                seq: Seq(0),
            }),
            quota: None,
        };
        let outcome = write::harvest_job_result_with_usage(connection, &record, None, 13).unwrap();
        assert!(
            matches!(outcome, write::HarvestOutcome::Collected(_)),
            "{outcome:?}"
        );
    }

    fn hold_kinds(connection: &Connection) -> Vec<(String, String)> {
        connection
            .prepare("SELECT child_claim_id, kind FROM budget_holds ORDER BY child_claim_id, seq")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    #[test]
    fn m5_chd10_parent_reject_cascades_to_open_children() {
        let mut fixture = RepoFixture::init(false);
        let connection = open_in_memory().unwrap();
        seed(&connection);
        let parent_id = ClaimId::from(PARENT);
        let facts = facts::load_claim_facts(&connection, &parent_id).unwrap();
        let config = m4_fixture_config(&fixture, &facts);
        std::fs::create_dir_all(&config.paths.skills_root).unwrap();
        std::fs::create_dir_all(&config.paths.skill_cache_root).unwrap();

        // Core 以 production 的 CreateChildClaim 分派建立兩個子 claim；第三個未在 allowance 內，維持提問。
        let (parent, step) = super::dispatch_tests::derive(&connection, PARENT);
        for action in step.actions() {
            if let NextAction::CreateChildClaim(intent) = action {
                super::super::m5_child_claim_dispatch(&connection, &parent, intent).unwrap();
            }
        }
        assert_eq!(
            open_children(&connection),
            ["parent+research", "parent+survey"]
        );
        tick(&connection, &config, &mut fixture);
        let [research, survey] = children();
        let running = ready_job(&connection, &research);
        let waiting = ready_job(&connection, &survey);
        launch(&connection, &running);
        assert_eq!(
            hold_kinds(&connection),
            [
                ("parent+research".to_owned(), "hold".to_owned()),
                ("parent+survey".to_owned(), "hold".to_owned())
            ]
        );

        // 主 agent reject 父 claim：`thala cancel` 的 store 路徑，同交易寫 reject decision 並結案（級聯掛在此交易）。
        write::cancel_claim(
            &connection,
            &parent_id,
            "main agent rejects the parent",
            4_000,
            0,
        )
        .unwrap();
        let (kind, origin): (String, String) = connection
            .query_row(
                "SELECT d.kind, d.origin FROM claims c JOIN decisions d
                   ON d.decision_id = json_extract(c.closure_json, '$.decided_by')
                 WHERE c.claim_id = ?1",
                [PARENT],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            (kind.as_str(), origin.as_str()),
            ("reject", "main_agent_cli")
        );

        // 級聯交易本身不轉換任何 hold（結算只由檢查點做）。
        assert!(
            hold_kinds(&connection)
                .iter()
                .all(|(_, kind)| kind == "hold"),
            "hold 在級聯交易內就被結算"
        );

        // Core tick 之後的整條鏈：級聯結果、取消請求、hold 檢查點。
        tick(&connection, &config, &mut fixture);

        // 父與兩個子 claim 皆 reject；子 claim 的 decided_by 是同交易寫入的 Core reject decision id。
        assert!(
            open_children(&connection).is_empty(),
            "子 claim 不得殘留 open"
        );
        let closed_parent: String = connection
            .query_row(
                "SELECT closure_kind FROM claims WHERE claim_id = ?1",
                [PARENT],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(closed_parent, "reject");
        for child in children() {
            let (kind, reason, decision_kind, decision_origin, decision_content): (
                String,
                String,
                String,
                String,
                String,
            ) = connection
                .query_row(
                    "SELECT c.closure_kind, json_extract(c.closure_json, '$.reason'),
                            d.kind, d.origin, d.content_json
                     FROM claims c JOIN decisions d
                       ON d.decision_id = json_extract(c.closure_json, '$.decided_by')
                     WHERE c.claim_id = ?1 AND d.claim_id = c.claim_id",
                    [child.as_ref()],
                    |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                        ))
                    },
                )
                .unwrap_or_else(|error| panic!("{child} 的 decided_by 沒有對應 decision：{error}"));
            assert_eq!(kind, "reject");
            assert_eq!(reason, format!("parent_closed:{PARENT}"));
            assert_eq!(
                (decision_kind.as_str(), decision_origin.as_str()),
                ("reject", "core")
            );
            assert!(decision_content.contains(&format!("parent_closed:{PARENT}")));
            let decided_by: String = connection
                .query_row(
                    "SELECT json_extract(closure_json, '$.decided_by') FROM claims WHERE claim_id = ?1",
                    [child.as_ref()],
                    |row| row.get(0),
                )
                .unwrap();
            assert_ne!(
                decided_by, "core",
                "decided_by 必須是 decision id，不是字串 core"
            );
        }

        // running job 有 Core 的取消請求；尚未 launch 的 Ready job 直接被取代，不寫取消請求。
        let cancel: (String, String) = connection
            .query_row(
                "SELECT reason_kind, origin FROM job_cancel_requests WHERE job_id = ?1 AND attempt = ?2",
                params![running.r#ref.job.as_ref(), running.r#ref.attempt],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("running job 的取消請求");
        assert_eq!(cancel, ("claim_rejected".to_owned(), "core".to_owned()));
        let waiting_cancels: u64 = connection
            .query_row(
                "SELECT count(*) FROM job_cancel_requests WHERE job_id = ?1",
                [waiting.r#ref.job.as_ref()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(waiting_cancels, 0);

        // 檢查點只結算子樹已全數終態的 hold：survey 沒有 running job，已結算；research 的 job 尚未
        // terminal，hold 不得結算。
        let before = hold_kinds(&connection);
        let kinds_of = |rows: &[(String, String)], child: &ClaimId| -> Vec<String> {
            rows.iter()
                .filter(|(claim, _)| claim == child.as_ref())
                .map(|(_, kind)| kind.clone())
                .collect()
        };
        assert_eq!(
            kinds_of(&before, &research),
            ["hold"],
            "job settle 之前 hold 不得結算"
        );
        assert_eq!(
            kinds_of(&before, &survey),
            ["hold", "hold_settle", "hold_release"]
        );
        let facts = facts::load_claim_facts(&connection, &research).unwrap();
        assert!(!facts
            .jobs
            .iter()
            .any(|job| matches!(job.state, JobState::Terminal { .. })));

        // 既有取消路徑終結 job 並 settle；其後的 tick 由 WP16-7 檢查點結算整棵子樹的 hold。
        terminate(&connection, &running);
        tick(&connection, &config, &mut fixture);
        let after = hold_kinds(&connection);
        assert_eq!(
            kinds_of(&after, &research),
            ["hold", "hold_settle", "hold_release"],
            "research 的 job settle 之後 hold 才由檢查點結算：{after:?}"
        );
        assert_eq!(kinds_of(&after, &survey), kinds_of(&before, &survey));
        tick(&connection, &config, &mut fixture);
        assert_eq!(hold_kinds(&connection), after, "檢查點重跑不得再寫");

        // exit-gate 由 WP17 交付；此處以 worktrees 表與 doctor 的 orphan_worktrees 代替。
        let live_worktrees: u64 = connection
            .query_row(
                "SELECT count(*) FROM worktrees WHERE claim_id LIKE 'parent+%' AND deleted_seq IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(live_worktrees, 0);
        assert_eq!(
            facts::load_doctor_facts(&connection)
                .unwrap()
                .orphan_worktrees,
            0
        );
    }
}

/// GS2（編排者 10-29）：只宣告 IntegrationTree 的 ship gate（testkit 的 integration gate），production
/// `run_tick` 派出一次、經 production `harvest::build_evidence` 收取後即被採信，不再重派而走到 merge。
mod ship_gate_evidence_tests {
    use super::*;
    use std::collections::BTreeSet;
    use thala_domain::candidate::Surface;
    use thala_domain::evidence::EvidenceSubject;
    use thala_domain::git_operation::GitOperationKind;
    use thala_domain::job::JobState;
    use thala_git::fixture::RepoFixture;

    use super::super::m5_wp7_tests::{harvest_ship_gate, queue_claim, tick};
    use super::super::tests::m4_fixture_config;
    use super::super::TargetTipWatch;

    fn integration_gate_jobs(connection: &Connection, claim: &ClaimId) -> usize {
        facts::load_claim_facts(connection, claim)
            .unwrap()
            .jobs
            .iter()
            .filter(|job| job.stage.as_ref() == "integration-gate")
            .count()
    }

    #[test]
    fn gs2_integration_tree_only_ship_gate_is_accepted_once_without_redispatch() {
        let mut fixture = RepoFixture::init(false);
        let connection = open_in_memory().unwrap();
        let base = fixture.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
        let claim = queue_claim(
            &mut fixture,
            &connection,
            "gs2",
            &base,
            b"gs2\n",
            false,
            true,
        );
        let id = claim.claim.id.clone();
        let gate = claim
            .gates
            .iter()
            .find(|gate| gate.evidence_surfaces.contains(&Surface::IntegrationTree))
            .expect("fixture integration gate");
        assert_eq!(
            gate.evidence_surfaces,
            BTreeSet::from([Surface::IntegrationTree]),
            "前提：ship gate 只宣告 IntegrationTree、未宣告 Base"
        );
        let config = m4_fixture_config(&fixture, &claim);
        std::fs::create_dir_all(&config.paths.skills_root).unwrap();
        std::fs::create_dir_all(&config.paths.skill_cache_root).unwrap();
        let mut tips = TargetTipWatch::default();
        for _ in 0..3 {
            tick(&connection, &config, &mut fixture, &mut tips);
        }
        assert_eq!(
            integration_gate_jobs(&connection, &id),
            1,
            "Core 形成 ship candidate 後派出一次 integration gate"
        );

        let ship = harvest_ship_gate(&connection, &claim, "integration-gate", true);
        let now = facts::load_claim_facts(&connection, &id).unwrap();
        let evidence = now
            .evidence
            .iter()
            .find(|evidence| {
                evidence.accepted
                    && evidence.subject == EvidenceSubject::ShipCandidate(ship.id.clone())
            })
            .expect("production 收取的 ship gate evidence");
        assert!(
            evidence.required_surfaces.contains_key(&Surface::Base),
            "ship gate evidence 帶 Base 面：{:?}",
            evidence.required_surfaces
        );

        for _ in 0..4 {
            tick(&connection, &config, &mut fixture, &mut tips);
        }
        let now = facts::load_claim_facts(&connection, &id).unwrap();
        assert_eq!(
            integration_gate_jobs(&connection, &id),
            1,
            "已採信的 ship gate evidence 不得讓 Core 重派 integration gate：{:?}",
            now.jobs
        );
        assert!(
            now.jobs
                .iter()
                .all(|job| !(job.stage.as_ref() == "integration-gate"
                    && matches!(job.state, JobState::Ready))),
            "integration gate 不得再有 Ready job"
        );
        let merge = now
            .git_operations
            .iter()
            .find(|op| op.kind == GitOperationKind::Merge)
            .expect("ship gate 一次即被採信，Core 走到 merge");
        assert_eq!(merge.ship_candidate.as_ref(), Some(&ship.id));
        assert!(merge.result.is_some(), "merge 已執行：{merge:?}");
    }
}
