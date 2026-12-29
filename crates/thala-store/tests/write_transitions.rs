use std::collections::BTreeSet;

mod common;

use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};
use thala_domain::candidate::{
    AcceptanceRecord, Candidate, CandidateChecks, CandidateIdentity, CandidateOrigin,
    CandidateRefRecord, Lineage,
};
use thala_domain::decision::{Decision, DecisionKind, FinalApproval};
use thala_domain::digest::Digest;
use thala_domain::evidence::{
    Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict, Provenance,
};
use thala_domain::git_operation::{
    ExpectedResult, GitOperation, GitOperationFailure, GitOperationKind, GitOperationResult,
    ResyncReceipt,
};
use thala_domain::ids::{
    AcceptanceCriterionId, BudgetId, BuildId, CandidateId, ClaimId, CommitId, DecisionId,
    EvidenceId, JobId, JudgmentId, LedgerEntryId, OperationId, ReservationId, Seq, ShipCandidateId,
    TreeId, WorkDiffId,
};
use thala_domain::job::{
    FailureClass, Job, JobOutcome, JobRef, JobResult, JobResultBinding, JobState, RuntimeEnvelope,
};
use thala_domain::judgment::{
    Judgment, JudgmentInput, JudgmentOutcome, JudgmentPoint, JudgmentReply, JudgmentRequest,
    QualificationKey,
};
use thala_domain::merge_queue::{MergeQueueEvent, MergeQueueKey};
use thala_domain::ports::{DeterministicFallback, GitHistoryPort, GitOperationPort};
use thala_domain::ship_candidate::TargetTip;
use thala_store::connection::{open_fixture_in_memory, StoreError};
use thala_store::facts::{
    load_claim_facts, load_decisions, load_git_operations, load_job_results, load_ledger,
};
use thala_testkit::builders::{facts_git_for_test, write_claim_facts_fixture, ClaimFactsBuilder};

fn seeded_facts() -> (
    thala_store::connection::Connection,
    thala_domain::facts::ClaimFacts,
) {
    let connection = open_fixture_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &ClaimFactsBuilder::scenario_a()).unwrap();
    (connection, facts)
}

fn assert_hint_failure_rolls_back(
    connection: &thala_store::connection::Connection,
    fail_kind: &str,
    expected_kind: &str,
    action: impl Fn() -> Result<(), StoreError>,
    state_count: impl Fn() -> i64,
) {
    let state_before = state_count();
    let notifications_before: i64 = connection
        .query_row("SELECT count(*) FROM notifications", [], |row| row.get(0))
        .unwrap();
    connection
        .execute_batch(&format!(
            "CREATE TRIGGER fail_writer_hint BEFORE INSERT ON notifications
             WHEN NEW.kind = '{fail_kind}'
             BEGIN SELECT RAISE(ABORT, 'forced writer hint failure'); END;"
        ))
        .unwrap();
    assert!(action().is_err(), "{fail_kind} hint insertion must fail");
    assert_eq!(
        state_count(),
        state_before,
        "{fail_kind} state must roll back"
    );
    assert_eq!(
        connection
            .query_row("SELECT count(*) FROM notifications", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        notifications_before,
        "failed writer must not leave a hint"
    );
    connection
        .execute_batch("DROP TRIGGER fail_writer_hint;")
        .unwrap();
    action().unwrap();
    let newest: (String, String) = connection
        .query_row(
            "SELECT kind, event_id FROM notifications ORDER BY notification_seq DESC LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(newest.0, expected_kind);
    assert!(!newest.1.is_empty());
    let duplicate_event_id: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM notifications GROUP BY event_id HAVING count(*) > 1)",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        !duplicate_event_id,
        "notification event_id values are unique"
    );
}

type HintWriterCase = (&'static str, Box<dyn FnOnce()>);

#[test]
fn insert_candidate_ref_rejects_operation_bound_to_another_candidate() {
    let (connection, facts) = seeded_facts();
    let source = facts.candidates[0].clone();
    let CandidateIdentity::Git { tree, .. } = &source.identity else {
        panic!("source candidate is Git")
    };
    let other = Candidate::new(
        facts.claim.id.clone(),
        CandidateIdentity::Git {
            tree: TreeId::from("other-ref-tree"),
            base: CommitId::from("T0"),
            work_diff: WorkDiffId::from("other-ref-diff"),
        },
        facts.spec.version,
        Lineage {
            parent: None,
            origin: CandidateOrigin::Imported,
        },
        None,
    );
    thala_store::write::insert_candidate(&connection, &other).unwrap();
    let operation_id = OperationId::from("ref-for-source-candidate");
    thala_store::write::insert_git_operation(
        &connection,
        &GitOperation {
            id: operation_id.clone(),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::CreateCandidateRef,
            expected_source: Some(CommitId::from("source-commit")),
            expected_target: None,
            strategy: None,
            expected_result: Some(ExpectedResult::ResultTree(tree.clone())),
            ship_candidate: None,
            candidate: Some(source.id.clone()),
            child_candidate: None,
            requested_seq: Seq(600),
            result: Some(GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: None,
                pr_number: None,
                resync: None,
                archive: None,
                completed_seq: Seq(601),
            }),
        },
    )
    .unwrap();

    let error = thala_store::write::insert_candidate_ref(
        &connection,
        &CandidateRefRecord {
            claim: facts.claim.id.clone(),
            candidate: other.id.clone(),
            ref_name: format!("refs/thala/candidates/{}/{}", facts.claim.id, other.id),
            created_by: operation_id,
            recycled_by: None,
            retain_until_unix: None,
        },
    )
    .expect_err("candidate ref registration must match the operation candidate");
    assert!(error
        .to_string()
        .contains("operation candidate 與 CandidateRefRecord 不一致"));
}

#[test]
fn insert_git_operation_rejects_result_tree_different_from_candidate_identity() {
    let (connection, facts) = seeded_facts();
    let candidate = facts.candidates[0].clone();
    let operation_id = OperationId::from("ref-with-wrong-tree");
    let error = thala_store::write::insert_git_operation(
        &connection,
        &GitOperation {
            id: operation_id.clone(),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::CreateCandidateRef,
            expected_source: Some(CommitId::from("source-commit")),
            expected_target: None,
            strategy: None,
            expected_result: Some(ExpectedResult::ResultTree(TreeId::from("wrong-tree"))),
            ship_candidate: None,
            candidate: Some(candidate.id.clone()),
            child_candidate: None,
            requested_seq: Seq(600),
            result: Some(GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: None,
                pr_number: None,
                resync: None,
                archive: None,
                completed_seq: Seq(601),
            }),
        },
    )
    .expect_err("candidate ref result tree must equal the Git candidate identity");
    assert!(error.to_string().contains("M2: create_candidate_ref"));
    let operation_count: i64 = connection
        .query_row(
            "SELECT count(*) FROM git_operations WHERE operation_id = ?1",
            [operation_id.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        operation_count, 0,
        "invalid ref request has no store record"
    );
}

#[test]
fn unregistered_worktree_directory_writes_notification_hint_only() {
    let (connection, facts) = seeded_facts();

    let outcome = thala_store::write::classify_worktree_directory(
        &connection,
        &facts.claim.id,
        "unregistered-fixture-path",
        true,
    )
    .unwrap();
    assert_eq!(
        outcome,
        Err(thala_domain::worktree::WorktreeOutcome::Keep {
            reasons: vec![thala_domain::worktree::WorktreeReason::NotRegistered],
        })
    );
    let notification: (String, Option<String>) = connection
        .query_row(
            "SELECT kind, claim_id FROM notifications ORDER BY notification_seq DESC LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        notification,
        (
            "worktree_not_registered".into(),
            Some(facts.claim.id.to_string())
        )
    );
    let worktrees: i64 = connection
        .query_row("SELECT count(*) FROM worktrees", [], |row| row.get(0))
        .unwrap();
    assert_eq!(worktrees, 0);
}

fn launched_stage_job(facts: &thala_domain::facts::ClaimFacts, stage_id: &str, id: &str) -> Job {
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id.as_ref() == stage_id)
        .unwrap();
    let runtime = RuntimeEnvelope {
        runtime_instance_id: format!("runtime-{id}"),
        pid: 501,
        process_start_time: 502,
        process_group_id: 503,
        nonce: format!("nonce-{id}"),
    };
    let mut job = facts.jobs[0].clone();
    job.r#ref = JobRef {
        job: JobId::from(id),
        attempt: 1,
    };
    job.stage = stage.id.clone();
    job.stage_contract_digest = stage.contract_digest();
    job.reservation = ReservationId::from(format!("reservation-{id}"));
    job.input.candidate_input = stage
        .inputs
        .iter()
        .any(|input| matches!(input, thala_domain::plan::StageInput::CurrentCandidate))
        .then(|| facts.candidates[0].id.clone());
    job.input.ship_candidate_input = None;
    job.state = JobState::Launched(runtime.clone());
    job.last_runtime_envelope = Some(runtime);
    job.current = true;
    job
}

fn insert_plan_adoption(
    connection: &thala_store::connection::Connection,
    plan: &thala_domain::plan::Plan,
    decision_id: &str,
    seq: u64,
) {
    let decision = Decision {
        id: DecisionId::from(decision_id),
        claim: Some(plan.claim.clone()),
        kind: DecisionKind::PlanAdopted {
            plan: plan.id.clone(),
            revision: plan.revision,
            plan_review: None,
        },
        seq: Seq(seq),
    };
    thala_store::write::insert_decision(connection, &decision).unwrap();
    thala_store::write::adopt_plan(connection, &plan.id, plan.revision, &decision.id, &|_| true)
        .unwrap();
}

fn plan_adoption_decision(
    claim: &ClaimId,
    plan: &thala_domain::plan::Plan,
    decision_id: &str,
    plan_review: Option<EvidenceId>,
    seq: u64,
) -> Decision {
    Decision {
        id: DecisionId::from(decision_id),
        claim: Some(claim.clone()),
        kind: DecisionKind::PlanAdopted {
            plan: plan.id.clone(),
            revision: plan.revision,
            plan_review,
        },
        seq: Seq(seq),
    }
}

fn assert_plan_revision_remains_unadopted(
    connection: &thala_store::connection::Connection,
    plan: &thala_domain::plan::Plan,
) {
    let adopted: Option<String> = connection
        .query_row(
            "SELECT adopted_decision_id FROM plans WHERE plan_id = ?1 AND revision = ?2",
            rusqlite::params![plan.id.as_ref(), plan.revision],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        adopted, None,
        "failed validation must leave the plan unadopted"
    );
}

fn insert_origin_result(
    connection: &thala_store::connection::Connection,
    facts: &thala_domain::facts::ClaimFacts,
    evidence: &mut Evidence,
    suffix: &str,
    outcome: JobOutcome,
    terminal_exit: Option<i32>,
) {
    let mut job = facts.jobs[0].clone();
    job.r#ref = JobRef {
        job: JobId::from(format!("evidence-origin-{suffix}")),
        attempt: 1,
    };
    job.persona = thala_domain::persona::Persona::Reviewer;
    job.agent_model = evidence.provenance.agent_model.clone();
    match &evidence.subject {
        EvidenceSubject::Candidate(candidate) => {
            job.input.candidate_input = Some(candidate.clone());
            job.input.ship_candidate_input = None;
        }
        EvidenceSubject::ShipCandidate(ship_candidate) => {
            job.input.candidate_input = None;
            job.input.ship_candidate_input = Some(ship_candidate.clone());
        }
        EvidenceSubject::CandidatePair { left, right } => {
            let left_build = facts
                .candidates
                .iter()
                .find(|candidate| &candidate.id == left)
                .map(|candidate| BuildId::of_candidate(&candidate.identity).0);
            let right_build = facts
                .candidates
                .iter()
                .find(|candidate| &candidate.id == right)
                .map(|candidate| BuildId::of_candidate(&candidate.identity).0);
            if let (Some(left_build), Some(right_build)) = (left_build, right_build) {
                job.input.seed_inputs = std::collections::BTreeMap::from([
                    ("left".into(), left_build),
                    ("right".into(), right_build),
                ]);
            }
            job.input.candidate_input = None;
            job.input.ship_candidate_input = None;
        }
        EvidenceSubject::Spec(_) | EvidenceSubject::Plan { .. } => {
            job.input.candidate_input = None;
            job.input.ship_candidate_input = None;
        }
    }
    job.reservation = ReservationId::from(format!("evidence-reservation-{suffix}"));
    let runtime = RuntimeEnvelope {
        runtime_instance_id: format!("evidence-runtime-{suffix}"),
        pid: 700,
        process_start_time: 701,
        process_group_id: 702,
        nonce: format!("evidence-nonce-{suffix}"),
    };
    job.state = JobState::Launched(runtime.clone());
    job.last_runtime_envelope = Some(runtime.clone());
    job.current = true;
    thala_store::write::insert_job(connection, &job).unwrap();
    let result = JobResult {
        binding: JobResultBinding {
            job: job.r#ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            runtime_instance_id: runtime.runtime_instance_id,
            resolved_agent_model: job.agent_model.clone(),
            actual_build: job.input.expected_build,
        },
        outcome,
        used_skills: Vec::new(),
        result_seq: Seq(800),
        terminal_exit,
    };
    thala_store::write::accept_job_result(connection, &job, &result).unwrap();
    evidence.origin = job.r#ref;
    evidence.accepted = false;
    evidence.provenance.persona = thala_domain::persona::Persona::Reviewer;
}

#[test]
fn accept_candidate_evidence_and_plan_are_one_time_transitions() {
    let (connection, facts) = seeded_facts();
    let candidate = Candidate::new(
        facts.claim.id.clone(),
        CandidateIdentity::Git {
            tree: TreeId::from("candidate-transition-tree"),
            base: thala_domain::ids::CommitId::from("T0"),
            work_diff: WorkDiffId::from("candidate-transition-diff"),
        },
        facts.spec.version,
        Lineage {
            parent: None,
            origin: CandidateOrigin::Imported,
        },
        None,
    );
    thala_store::write::insert_candidate(&connection, &candidate).unwrap();
    let acceptance = AcceptanceRecord::new(
        Some(facts.jobs[0].r#ref.clone()),
        None,
        Seq(110),
        CandidateChecks {
            commit_exists: true,
            lineage_ok: true,
            within_allowed_scope: true,
            branch_rules_ok: true,
            terminal_collected: true,
        },
    )
    .unwrap();
    thala_store::write::accept_candidate(&connection, &candidate.id, &acceptance).unwrap();
    assert!(matches!(
        thala_store::write::accept_candidate(&connection, &candidate.id, &acceptance),
        Err(StoreError::InvalidData(message)) if message.contains("已接受")
    ));

    let mut evidence = facts.evidence[0].clone();
    evidence.id = EvidenceId::from("evidence-transition");
    evidence.accepted = false;
    thala_store::write::insert_evidence(&connection, &evidence).unwrap();
    thala_store::write::accept_evidence(&connection, &evidence.id).unwrap();
    assert!(matches!(
        thala_store::write::accept_evidence(&connection, &evidence.id),
        Err(StoreError::InvalidData(message)) if message.contains("已接受")
    ));

    let plan = facts.plan.as_ref().unwrap();
    let decision = Decision {
        id: DecisionId::from("plan-adoption-decision"),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::PlanAdopted {
            plan: plan.id.clone(),
            revision: plan.revision,
            plan_review: None,
        },
        seq: Seq(111),
    };
    thala_store::write::insert_decision(&connection, &decision).unwrap();
    thala_store::write::adopt_plan(&connection, &plan.id, plan.revision, &decision.id, &|_| {
        true
    })
    .unwrap();
    assert!(matches!(
        thala_store::write::adopt_plan(&connection, &plan.id, plan.revision, &decision.id, &|_| true),
        Err(StoreError::InvalidData(message)) if message.contains("已採信")
    ));
    let adopted: String = connection
        .query_row(
            "SELECT adopted_decision_id FROM plans WHERE plan_id = ?1 AND revision = ?2",
            [plan.id.as_ref(), &plan.revision.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(adopted, decision.id.as_ref());
}

#[test]
fn adopt_plan_rejects_unpinned_ship_gate() {
    let mut input = ClaimFactsBuilder::scenario_a();
    let mut ship_gate = input.gates[0].clone();
    ship_gate.id = thala_domain::ids::GateId::from("ship-release");
    ship_gate.revision = thala_domain::ids::GateRevision(1);
    ship_gate.ship_required = true;
    ship_gate
        .implementation_paths
        .insert("src/release.rs".into());
    input
        .gate_sources
        .insert(ship_gate.identity(), input.merge_queue.current_tip.clone());
    input.gates.push(ship_gate);

    let connection = open_fixture_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &input).unwrap();
    let plan = facts.plan.as_ref().unwrap();
    let decision = plan_adoption_decision(
        &facts.claim.id,
        plan,
        "decision-unpinned-ship-gate",
        None,
        1_000,
    );
    thala_store::write::insert_decision(&connection, &decision).unwrap();
    let error =
        thala_store::write::adopt_plan(&connection, &plan.id, plan.revision, &decision.id, &|_| {
            true
        })
        .unwrap_err();
    assert!(
        matches!(error, StoreError::InvalidData(message) if message.contains("ShipGateNotPinned"))
    );
    assert_plan_revision_remains_unadopted(&connection, plan);
}

#[test]
fn plan_adoption_checks_gate_digest_encoding_before_sequence() {
    let (connection, facts) = seeded_facts();
    let plan = facts.plan.as_ref().unwrap();
    let decision = plan_adoption_decision(&facts.claim.id, plan, "plan-gate-errors", None, 1_000);
    thala_store::write::insert_decision(&connection, &decision).unwrap();
    let adopt = || {
        thala_store::write::adopt_plan(&connection, &plan.id, plan.revision, &decision.id, &|_| {
            false
        })
    };
    connection
        .execute_batch(
            "CREATE TEMP TABLE gates AS SELECT * FROM main.gates;
         UPDATE gates SET created_seq = -1, content_digest = 'bad';",
        )
        .unwrap();
    assert!(matches!(adopt(), Err(StoreError::Json(_))));
    connection
        .execute_batch(
            "UPDATE gates SET content_digest = (SELECT content_digest FROM main.gates LIMIT 1)",
        )
        .unwrap();
    assert!(matches!(
        adopt(),
        Err(StoreError::InvalidData(message)) if message == "gate created_seq 為負值"
    ));
    connection.execute_batch("DROP TABLE temp.gates").unwrap();
    assert!(matches!(
        adopt(),
        Err(StoreError::InvalidData(message)) if message.contains("GateSourceNotOnTarget")
    ));
    assert_plan_revision_remains_unadopted(&connection, plan);
}

#[test]
fn adopt_plan_rejects_gate_source_not_on_target() {
    let (connection, facts) = seeded_facts();
    let plan = facts.plan.as_ref().unwrap();
    let decision = plan_adoption_decision(
        &facts.claim.id,
        plan,
        "decision-gate-source-off-target",
        None,
        1_000,
    );
    thala_store::write::insert_decision(&connection, &decision).unwrap();

    let error =
        thala_store::write::adopt_plan(&connection, &plan.id, plan.revision, &decision.id, &|_| {
            false
        })
        .unwrap_err();
    assert!(
        matches!(error, StoreError::InvalidData(message) if message.contains("GateSourceNotOnTarget"))
    );
    assert_plan_revision_remains_unadopted(&connection, plan);
}

#[test]
fn adopt_plan_rejects_ship_gate_pinned_to_older_revision() {
    let mut input = ClaimFactsBuilder::scenario_a();
    let mut newest = input
        .gates
        .iter()
        .find(|gate| gate.id.as_ref() == "integration")
        .unwrap()
        .clone();
    newest.revision = thala_domain::ids::GateRevision(newest.revision.0 + 1);
    newest.ship_required = true;
    newest
        .implementation_paths
        .insert("src/integration.rs".into());
    let newest_identity = newest.identity();
    input.gates.push(newest);
    input
        .gate_sources
        .insert(newest_identity, input.merge_queue.current_tip.clone());

    let connection = open_fixture_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &input).unwrap();
    let plan = facts.plan.as_ref().unwrap();
    let decision = plan_adoption_decision(
        &facts.claim.id,
        plan,
        "decision-old-ship-gate-pin",
        None,
        1_000,
    );
    thala_store::write::insert_decision(&connection, &decision).unwrap();
    let error =
        thala_store::write::adopt_plan(&connection, &plan.id, plan.revision, &decision.id, &|_| {
            true
        })
        .unwrap_err();
    assert!(
        matches!(error, StoreError::InvalidData(message) if message.contains("GatePinDowngradeUnflagged"))
    );
    assert_plan_revision_remains_unadopted(&connection, plan);
}

#[test]
fn adopt_plan_rejects_missing_plan_review_on_high_risk() {
    let mut input = ClaimFactsBuilder::scenario_a();
    input.authorization.require_plan_review_on_risk = true;
    input
        .plan
        .as_mut()
        .unwrap()
        .planning_risk
        .privileged_git_operation = true;
    let connection = open_fixture_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &input).unwrap();
    let plan = facts.plan.as_ref().unwrap();
    let decision = plan_adoption_decision(
        &facts.claim.id,
        plan,
        "decision-missing-high-risk-review",
        None,
        1_000,
    );
    thala_store::write::insert_decision(&connection, &decision).unwrap();

    let error =
        thala_store::write::adopt_plan(&connection, &plan.id, plan.revision, &decision.id, &|_| {
            true
        })
        .unwrap_err();
    assert!(
        matches!(error, StoreError::InvalidData(message) if message.contains("PlanReviewMissing"))
    );
    assert_plan_revision_remains_unadopted(&connection, plan);
}

#[test]
fn m2_adv_03_uncompleted_builder_cannot_supply_plan_review() {
    let mut input = ClaimFactsBuilder::scenario_a();
    input.authorization.require_plan_review_on_risk = true;
    input
        .plan
        .as_mut()
        .unwrap()
        .planning_risk
        .privileged_git_operation = true;
    let connection = open_fixture_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &input).unwrap();
    let plan = facts.plan.as_ref().unwrap();

    let mut origin = facts.jobs[0].clone();
    origin.r#ref = JobRef {
        job: JobId::from("uncompleted-builder-plan-review"),
        attempt: 1,
    };
    origin.persona = thala_domain::persona::Persona::Builder;
    origin.input.candidate_input = None;
    origin.input.ship_candidate_input = None;
    thala_store::write::insert_job(&connection, &origin).unwrap();
    let result_count: i64 = connection
        .query_row(
            "SELECT count(*) FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![origin.r#ref.job.as_ref(), origin.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(result_count, 0);

    let mut fake_review = facts.evidence[0].clone();
    fake_review.id = EvidenceId::from("uncompleted-builder-plan-review-evidence");
    fake_review.subject = EvidenceSubject::Plan {
        plan: plan.id.clone(),
        revision: plan.revision,
    };
    fake_review.producer = EvidenceProducer::Reviewer { round: 1 };
    fake_review.origin = origin.r#ref.clone();
    fake_review.provenance.agent_model = origin.agent_model.clone();
    fake_review.provenance.persona = thala_domain::persona::Persona::Reviewer;
    fake_review.accepted = true;
    assert!(matches!(
        thala_store::write::insert_evidence(&connection, &fake_review),
        Err(StoreError::InvalidData(message)) if message == "builder 不可自行產生 evidence"
    ));

    fake_review.accepted = false;
    thala_store::write::insert_evidence(&connection, &fake_review).unwrap();
    assert!(thala_store::write::accept_evidence(&connection, &fake_review.id).is_err());
    let decision = plan_adoption_decision(
        &facts.claim.id,
        plan,
        "decision-uncompleted-builder-plan-review",
        Some(fake_review.id),
        1_000,
    );
    thala_store::write::insert_decision(&connection, &decision).unwrap();
    let error =
        thala_store::write::adopt_plan(&connection, &plan.id, plan.revision, &decision.id, &|_| {
            true
        })
        .unwrap_err();
    assert!(
        matches!(error, StoreError::InvalidData(message) if message.contains("PlanReviewMissing"))
    );
    assert_plan_revision_remains_unadopted(&connection, plan);
}

#[test]
fn m2_adv_03_insert_accepted_reviewer_evidence_admits_completed_origin() {
    let (connection, facts) = seeded_facts();
    let mut evidence = facts.evidence[0].clone();
    evidence.id = EvidenceId::from("accepted-insert-admission-positive");
    evidence.producer = EvidenceProducer::Reviewer { round: 1 };
    insert_origin_result(
        &connection,
        &facts,
        &mut evidence,
        "accepted-insert-positive",
        JobOutcome::Completed {
            payload: serde_json::Value::Null,
        },
        None,
    );
    evidence.accepted = true;

    thala_store::write::insert_evidence(&connection, &evidence)
        .expect("accepted=true insertion must run and pass complete admission");

    let accepted: i64 = connection
        .query_row(
            "SELECT accepted FROM evidence WHERE evidence_id = ?1",
            [evidence.id.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(accepted, 1);
}

#[test]
fn m2_adv_03_insert_accepted_non_builder_without_applied_result_is_rejected() {
    let (connection, facts) = seeded_facts();
    let mut origin = facts.jobs[0].clone();
    origin.r#ref = JobRef {
        job: JobId::from("accepted-insert-no-result-reviewer"),
        attempt: 1,
    };
    origin.persona = thala_domain::persona::Persona::Reviewer;
    origin.input.candidate_input = Some(facts.candidates[0].id.clone());
    origin.input.ship_candidate_input = None;
    thala_store::write::insert_job(&connection, &origin).unwrap();

    let mut evidence = facts.evidence[0].clone();
    evidence.id = EvidenceId::from("accepted-insert-no-result-evidence");
    evidence.producer = EvidenceProducer::Reviewer { round: 1 };
    evidence.origin = origin.r#ref.clone();
    evidence.provenance.agent_model = origin.agent_model.clone();
    evidence.provenance.persona = thala_domain::persona::Persona::Reviewer;
    evidence.accepted = true;

    assert!(matches!(
        thala_store::write::insert_evidence(&connection, &evidence),
        Err(StoreError::InvalidData(message))
            if message.contains("來源 job 沒有已套用且成功")
    ));
    let count: i64 = connection
        .query_row(
            "SELECT count(*) FROM evidence WHERE evidence_id = ?1",
            [evidence.id.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 0, "failed admission must roll back the insert");
}

#[test]
fn m2_adv_01_selector_ready_job_result_and_evidence_admission_reach_selection() {
    let mut builder = ClaimFactsBuilder::development_m2();
    for index in 0..3 {
        builder = builder.accepted_candidate(&format!("selector-tree-{index}"), "T0");
    }
    let mut facts = builder.build();
    facts.budgets.push(
        Budget::new(
            BudgetId::from("m2-adv-01-selector-claim-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
    );
    facts.workflow.kind = thala_domain::workflow::WorkflowKind::GenerateSelect;
    facts.workflow.params = thala_domain::workflow::KindParams::GenerateSelect {
        generators: 3,
        selection: thala_domain::workflow::SelectionContract {
            selector: "review".into(),
            criteria: vec![AcceptanceCriterionId::from("AC-2")],
        },
    };
    facts.workflow.fan_in = thala_domain::workflow::FanIn::AllOf {
        of: BTreeSet::from([thala_domain::workflow::FanInSet::Producers]),
    };
    facts
        .workflow
        .producers
        .iter_mut()
        .find(|producer| producer.name == "review")
        .unwrap()
        .input = thala_domain::workflow::ProducerInput::AllProducers;
    facts.claim.workflow = facts.workflow.identity();
    facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-2"))
    });
    let plan = facts.plan.as_mut().unwrap();
    plan.workflow = facts.workflow.identity();
    plan.stages
        .iter_mut()
        .find(|stage| stage.id.as_ref() == "review")
        .unwrap()
        .inputs = vec![thala_domain::plan::StageInput::Spec];

    let connection = open_fixture_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &facts).unwrap();
    let git = facts_git_for_test(&facts);
    let thala_domain::next_step::Derivation::Continue(before) =
        thala_domain::next_step::derive_next_step(&facts, &git, &DeterministicFallback)
    else {
        panic!("open GenerateSelect claim must derive a next step")
    };
    let ready = before
        .actions()
        .iter()
        .find_map(|action| match action {
            thala_domain::next_step::NextAction::ReadyJob(job)
                if job.stage.as_ref() == "review" =>
            {
                Some(job.clone())
            }
            _ => None,
        })
        .unwrap_or_else(|| {
            panic!(
                "selector stage dispatches a ReadyJob: {:?}",
                before.actions()
            )
        });
    assert_eq!(ready.input.candidate_input, None);
    assert_eq!(ready.input.ship_candidate_input, None);
    assert_eq!(ready.input.seed_inputs.len(), facts.candidates.len());

    let runtime = RuntimeEnvelope {
        runtime_instance_id: "m2-adv-01-store-selector-runtime".into(),
        pid: 901,
        process_start_time: 902,
        process_group_id: 903,
        nonce: "m2-adv-01-store-selector-nonce".into(),
    };
    let job = Job {
        r#ref: JobRef {
            job: JobId::from("m2-adv-01-store-selector-job"),
            attempt: ready.attempt,
        },
        claim: facts.claim.id.clone(),
        stage: ready.stage.clone(),
        persona: ready.persona,
        agent_model: ready.agent_model.clone(),
        shell: facts.jobs[0].shell,
        stage_contract_digest: ready.stage_contract_digest,
        input: ready.input.clone(),
        reservation: ReservationId::from("m2-adv-01-store-selector-reservation"),
        generation: 1,
        state: JobState::Launched(runtime.clone()),
        last_runtime_envelope: Some(runtime.clone()),
        current: true,
    };
    thala_store::write::insert_job(&connection, &job).unwrap();
    let result = JobResult {
        binding: JobResultBinding {
            job: job.r#ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            runtime_instance_id: runtime.runtime_instance_id,
            resolved_agent_model: job.agent_model.clone(),
            actual_build: None,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::json!({"recommended": facts.candidates[0].id}),
        },
        used_skills: Vec::new(),
        result_seq: Seq(900),
        terminal_exit: Some(0),
    };
    assert_eq!(
        thala_store::write::accept_job_result(&connection, &job, &result).unwrap(),
        thala_domain::job::ResultAcceptance::Applied
    );

    let recommended = &facts.candidates[0];
    let evidence = Evidence {
        id: EvidenceId::from("m2-adv-01-store-selector-recommendation"),
        claim: facts.claim.id.clone(),
        subject: EvidenceSubject::Candidate(recommended.id.clone()),
        producer: EvidenceProducer::Reviewer { round: 1 },
        criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-2")]),
        required_surfaces: recommended.surfaces(facts.spec.content_digest()).surfaces,
        verdict: EvidenceVerdict::Pass,
        origin: job.r#ref.clone(),
        provenance: Provenance {
            agent_model: job.agent_model.clone(),
            persona: thala_domain::persona::Persona::Reviewer,
            workflow_kind: thala_domain::workflow::WorkflowKind::GenerateSelect,
            candidate_origin: None,
        },
        freshness: None,
        accepted: false,
    };
    thala_store::write::insert_evidence(&connection, &evidence).unwrap();
    thala_store::write::accept_evidence(&connection, &evidence.id).unwrap();

    let mut outside = evidence.clone();
    outside.id = EvidenceId::from("m2-adv-01-store-selector-outside-candidate-set");
    outside.subject = EvidenceSubject::Candidate(thala_domain::ids::CandidateId::from(
        "outside-selector-seed-inputs",
    ));
    thala_store::write::insert_evidence(&connection, &outside).unwrap();
    let outside_error = thala_store::write::accept_evidence(&connection, &outside.id).unwrap_err();
    assert!(
        matches!(outside_error, StoreError::InvalidData(ref message) if message == "evidence 的 subject 不是來源 job 的輸入"),
        "unexpected outside candidate admission error: {outside_error:?}"
    );

    let after = load_claim_facts(&connection, &facts.claim.id).unwrap();
    let git = facts_git_for_test(&after);
    let thala_domain::next_step::Derivation::Continue(after) =
        thala_domain::next_step::derive_next_step(&after, &git, &DeterministicFallback)
    else {
        panic!("selector evidence must keep claim open")
    };
    assert!(after.actions().iter().any(|action| matches!(
        action,
        thala_domain::next_step::NextAction::AskMainAgent(
            thala_domain::next_step::Question::SelectCandidate { .. }
        )
    )));
}

#[test]
fn m2_adv_26_selector_seed_gate_evidence_is_rejected_by_both_store_paths() {
    let connection = open_fixture_in_memory().unwrap();
    let mut facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("m2-adv-26-selector-tree", "T0")
        .build();
    let candidate = facts.candidates[0].clone();
    let stage = facts
        .plan
        .as_mut()
        .unwrap()
        .stages
        .iter_mut()
        .find(|stage| stage.id.as_ref() == "review")
        .expect("selector review stage");
    stage.inputs = vec![thala_domain::plan::StageInput::Spec];
    let stage = stage.clone();
    facts = write_claim_facts_fixture(&connection, &facts).unwrap();

    let mut origin = facts.jobs[0].clone();
    origin.r#ref = JobRef {
        job: JobId::from("m2-adv-26-store-selector"),
        attempt: 1,
    };
    origin.stage = stage.id.clone();
    origin.persona = thala_domain::persona::Persona::Reviewer;
    origin.stage_contract_digest = stage.contract_digest();
    origin.input.candidate_input = None;
    origin.input.ship_candidate_input = None;
    origin.input.expected_build = None;
    origin.input.seed_inputs.clear();
    origin.input.seed_inputs = std::collections::BTreeMap::from([(
        candidate.id.to_string(),
        BuildId::of_candidate(&candidate.identity).0,
    )]);
    let runtime = RuntimeEnvelope {
        runtime_instance_id: "m2-adv-26-store-runtime".into(),
        pid: 911,
        process_start_time: 912,
        process_group_id: 913,
        nonce: "m2-adv-26-store-nonce".into(),
    };
    origin.state = JobState::Launched(runtime.clone());
    origin.last_runtime_envelope = Some(runtime.clone());
    origin.reservation = ReservationId::from("m2-adv-26-store-reservation");
    thala_store::write::insert_job(&connection, &origin).unwrap();
    let result = JobResult {
        binding: JobResultBinding {
            job: origin.r#ref.clone(),
            stage_contract_digest: origin.stage_contract_digest,
            input_manifest_digest: origin.input.digest(),
            runtime_instance_id: runtime.runtime_instance_id,
            resolved_agent_model: origin.agent_model.clone(),
            actual_build: None,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::Value::Null,
        },
        used_skills: Vec::new(),
        result_seq: Seq(910),
        terminal_exit: Some(0),
    };
    assert_eq!(
        thala_store::write::accept_job_result(&connection, &origin, &result).unwrap(),
        thala_domain::job::ResultAcceptance::Applied
    );

    let mut reviewer = facts.evidence[0].clone();
    reviewer.id = EvidenceId::from("m2-adv-26-store-reviewer-positive");
    reviewer.subject = EvidenceSubject::Candidate(candidate.id.clone());
    reviewer.producer = EvidenceProducer::Reviewer { round: 1 };
    reviewer.required_surfaces = candidate.surfaces(facts.spec.content_digest()).surfaces;
    reviewer.origin = origin.r#ref.clone();
    reviewer.provenance.agent_model = origin.agent_model.clone();
    reviewer.provenance.persona = thala_domain::persona::Persona::Reviewer;
    reviewer.accepted = true;
    thala_store::write::insert_evidence(&connection, &reviewer)
        .expect("selector Reviewer evidence remains admissible");

    let gate = facts.gates.first().expect("fixture has a gate");
    let mut forged = reviewer;
    forged.id = EvidenceId::from("m2-adv-26-store-forged-gate-pass");
    forged.producer = EvidenceProducer::Gate {
        identity: gate.identity(),
    };
    forged.criteria.clear();
    forged.required_surfaces = gate
        .evidence_surfaces
        .iter()
        .map(|surface| (*surface, Digest::of("m2-adv-26-gate-surface")))
        .collect();
    assert!(matches!(
        thala_store::write::insert_evidence(&connection, &forged),
        Err(StoreError::InvalidData(message))
            if message == "evidence 的 subject 不是來源 job 的輸入"
    ));

    let staged = EvidenceId::from("m2-adv-26-store-forged-gate-staged");
    forged.id = staged.clone();
    thala_store::write::insert_evidence_pending(&connection, &forged)
        .expect("pending Gate evidence can be staged before admission");
    assert!(matches!(
        thala_store::write::accept_evidence(&connection, &staged),
        Err(StoreError::InvalidData(message))
            if message == "evidence 的 subject 不是來源 job 的輸入"
    ));
}

#[test]
fn plan_adopted_with_review_writes_reviewer_evidence_id() {
    let (connection, facts) = seeded_facts();
    let plan = facts.plan.as_ref().unwrap();
    let mut review = facts.evidence[0].clone();
    review.id = EvidenceId::from("plan-review-evidence-binding");
    review.subject = EvidenceSubject::Plan {
        plan: plan.id.clone(),
        revision: plan.revision,
    };
    review.producer = EvidenceProducer::Reviewer { round: 1 };
    review.accepted = true;
    review.provenance.persona = thala_domain::persona::Persona::Reviewer;
    insert_origin_result(
        &connection,
        &facts,
        &mut review,
        "plan-review-binding",
        JobOutcome::Completed {
            payload: serde_json::Value::Null,
        },
        None,
    );
    thala_store::write::insert_evidence(&connection, &review).unwrap();
    thala_store::write::accept_evidence(&connection, &review.id).unwrap();
    let decision = plan_adoption_decision(
        &facts.claim.id,
        plan,
        "decision-plan-review-binding",
        Some(review.id.clone()),
        1_000,
    );
    thala_store::write::insert_decision(&connection, &decision).unwrap();

    let stored: Option<String> = connection
        .query_row(
            "SELECT reviewer_evidence_id FROM decisions WHERE decision_id = ?1",
            [decision.id.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stored.as_deref(), Some(review.id.as_ref()));
}

#[test]
fn claim_ready_seq_allocated_by_store() {
    let (connection, facts) = seeded_facts();
    let key = MergeQueueKey {
        repo: facts.claim.repo.clone(),
        branch: facts.claim.target_branch.clone(),
    };
    let ready_claim_id = ClaimId::from("ready-seq-allocated");
    let mut ready_claim = facts.claim.clone();
    ready_claim.id = ready_claim_id.clone();
    ready_claim.root = ready_claim_id.clone();
    ready_claim.parent = None;
    thala_store::write::insert_claim(&connection, &ready_claim).unwrap();
    let next_before: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .unwrap();

    thala_store::merge_queue::apply_event(
        &connection,
        &key,
        &MergeQueueEvent::ClaimReady {
            claim: ready_claim_id,
            seq: Seq(1),
        },
    )
    .unwrap();

    let ready_seq: i64 = connection
        .query_row(
            "SELECT ready_seq FROM merge_queue WHERE claim_id = 'ready-seq-allocated'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let next_after: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(ready_seq, next_before);
    assert_ne!(ready_seq, 1, "caller-provided sequence is ignored");
    assert_eq!(next_after, next_before + 1);
}

#[test]
fn job_results_keep_sequence_order_and_late_errors_across_temp_tables() {
    use thala_store::facts::{load_job_results, visit_job_results};

    let (db, facts) = seeded_facts();
    let mut evidence = facts.evidence[0].clone();
    for suffix in ["z", "a", "b"] {
        insert_origin_result(
            &db,
            &facts,
            &mut evidence,
            suffix,
            JobOutcome::Completed {
                payload: serde_json::json!(suffix),
            },
            Some(0),
        );
    }
    let original = load_job_results(&db, &facts.claim.id).unwrap();
    db.execute_batch(
        "CREATE TEMP TABLE job_results AS SELECT * FROM main.job_results
         WHERE job_id IN ('evidence-origin-a','evidence-origin-b','evidence-origin-z')
         ORDER BY job_id DESC;
         UPDATE job_results SET result_seq = CASE WHEN job_id='evidence-origin-b' THEN 1 ELSE 2 END;"
    ).unwrap();
    let mut seen = Vec::new();
    visit_job_results(&db, &facts.claim.id, &mut |result| seen.push(result)).unwrap();
    assert_eq!(
        seen.iter()
            .map(|r| r.binding.job.job.as_ref())
            .collect::<Vec<_>>(),
        [
            "evidence-origin-b",
            "evidence-origin-a",
            "evidence-origin-z"
        ]
    );
    db.execute_batch(
        "UPDATE job_results SET binding_json = '{', terminal_exit = x'ff'
         WHERE job_id = 'evidence-origin-z';",
    )
    .unwrap();
    let mut prefix = Vec::new();
    let err =
        visit_job_results(&db, &facts.claim.id, &mut |result| prefix.push(result)).unwrap_err();
    assert_eq!(prefix, seen[..2]);
    assert!(matches!(err,
        StoreError::Sqlite(rusqlite::Error::InvalidColumnType(6, name, _)) if name == "terminal_exit"
    ));
    db.execute_batch("DROP TABLE temp.job_results").unwrap();
    assert_eq!(load_job_results(&db, &facts.claim.id).unwrap(), original);
}

#[test]
fn evidence_checks_all_result_bindings_before_unrelated_acceptance() {
    let (connection, facts) = seeded_facts();
    let mut evidence = facts.evidence[0].clone();
    evidence.id = EvidenceId::from("evidence-check-order");
    let completed = JobOutcome::Completed {
        payload: serde_json::Value::Null,
    };
    let mut other = evidence.clone();
    insert_origin_result(
        &connection,
        &facts,
        &mut other,
        "a-other",
        completed.clone(),
        Some(0),
    );
    insert_origin_result(
        &connection,
        &facts,
        &mut evidence,
        "z-origin",
        completed,
        Some(0),
    );
    thala_store::write::insert_evidence(&connection, &evidence).unwrap();
    connection
        .execute_batch(
            "CREATE TEMP TABLE job_results AS SELECT * FROM main.job_results;
             UPDATE job_results SET acceptance = 'history_only', mismatch_json = '{'
             WHERE job_id = 'evidence-origin-a-other';
             UPDATE job_results SET outcome = 'bad' WHERE job_id = 'evidence-origin-z-origin';",
        )
        .unwrap();
    let accept = || thala_store::write::accept_evidence(&connection, &evidence.id);
    assert!(matches!(
        accept(),
        Err(StoreError::InvalidData(message)) if message == "未知 job result outcome：bad"
    ));
    connection
        .execute_batch("UPDATE job_results SET outcome = 'completed' WHERE outcome = 'bad'")
        .unwrap();
    assert!(matches!(accept(), Err(StoreError::Json(_))));
    connection
        .execute_batch("DROP TABLE temp.job_results")
        .unwrap();
    accept().unwrap();
}

#[test]
fn evidence_acceptance_uses_binding_key_even_when_the_result_row_disagrees() {
    let (connection, facts) = seeded_facts();
    let mut evidence = facts.evidence[0].clone();
    evidence.id = EvidenceId::from("evidence-key");
    insert_origin_result(
        &connection,
        &facts,
        &mut evidence,
        "key",
        JobOutcome::Completed {
            payload: serde_json::Value::Null,
        },
        Some(0),
    );
    thala_store::write::insert_evidence(&connection, &evidence).unwrap();
    connection
        .execute_batch(
            "CREATE TEMP TABLE job_results AS SELECT * FROM main.job_results;
         UPDATE job_results SET binding_json=replace(binding_json,'evidence-origin-key','absent')
         WHERE job_id='evidence-origin-key';",
        )
        .unwrap();
    let accept = || thala_store::write::accept_evidence(&connection, &evidence.id);
    assert!(matches!(
        accept(),
        Err(StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows))
    ));
    connection
        .execute_batch("DROP TABLE temp.job_results")
        .unwrap();
    accept().unwrap();
}

#[test]
fn accept_evidence_rejects_failed_origin() {
    let (connection, facts) = seeded_facts();
    let mut evidence = facts.evidence[0].clone();
    evidence.id = EvidenceId::from("evidence-failed-origin-rejected");
    insert_origin_result(
        &connection,
        &facts,
        &mut evidence,
        "failed",
        JobOutcome::Failed(FailureClass::Unknown),
        Some(1),
    );
    thala_store::write::insert_evidence(&connection, &evidence).unwrap();

    let result = thala_store::write::accept_evidence(&connection, &evidence.id);
    assert!(
        matches!(&result, Err(StoreError::InvalidData(message)) if message.contains("來源 job 沒有已套用且成功")),
        "failed origin must be rejected before acceptance: {result:?}"
    );
}

#[test]
fn accept_evidence_rejects_pass_without_terminal_exit_zero() {
    let (connection, facts) = seeded_facts();
    let mut evidence = facts.evidence[0].clone();
    evidence.id = EvidenceId::from("evidence-pass-without-zero-exit");
    insert_origin_result(
        &connection,
        &facts,
        &mut evidence,
        "no-exit",
        JobOutcome::Completed {
            payload: serde_json::json!({"done": true}),
        },
        None,
    );
    thala_store::write::insert_evidence(&connection, &evidence).unwrap();

    let result = thala_store::write::accept_evidence(&connection, &evidence.id);
    assert!(
        matches!(&result, Err(StoreError::InvalidData(message)) if message.contains("來源 job 沒有已套用且成功")),
        "Pass evidence without terminal exit zero must be rejected: {result:?}"
    );
}

#[test]
fn accept_evidence_rejects_unknown_gate_identity() {
    let (connection, facts) = seeded_facts();
    let mut evidence = facts.evidence[0].clone();
    evidence.id = EvidenceId::from("evidence-unknown-gate");
    evidence.producer = EvidenceProducer::Gate {
        identity: thala_domain::gate::GateIdentity(Digest::of("unknown-gate-identity")),
    };
    evidence.accepted = false;
    thala_store::write::insert_evidence(&connection, &evidence).unwrap();

    assert!(matches!(
        thala_store::write::accept_evidence(&connection, &evidence.id),
        Err(StoreError::InvalidData(message)) if message.contains("gate identity 不在權威 gate 清單")
    ));
}

#[test]
fn worktree_deleted_event_mirrors_deleted_seq() {
    let (connection, facts) = seeded_facts();
    let mut job = facts.jobs[0].clone();
    job.r#ref.job = JobId::from("deleted-seq-worktree-job");
    job.reservation = ReservationId::from("deleted-seq-worktree-reservation");
    thala_store::write::insert_job(&connection, &job).unwrap();
    let intent = thala_domain::worktree::WorktreeIntent {
        id: thala_domain::ids::WorktreeId("deleted-seq-worktree".into()),
        job: job.r#ref.clone(),
        claim: facts.claim.id.clone(),
        path: "tmp/deleted-seq-worktree".into(),
        branch: None,
        temp_ref: None,
    };
    thala_store::write::insert_worktree_intent(&connection, &intent).unwrap();
    thala_store::write::append_worktree_event(
        &connection,
        &intent.id,
        &thala_domain::worktree::WorktreeEvent::Created,
    )
    .unwrap();
    // §13.8 m2-adv-34：builder worktree 無已接受產出，刪除前須有 CandidateNotRetained（輸入補齊，期望不變）。
    thala_store::write::insert_decision(
        &connection,
        &thala_domain::decision::Decision {
            id: thala_domain::ids::DecisionId::from("deleted-seq-worktree-not-retained"),
            claim: Some(facts.claim.id.clone()),
            kind: thala_domain::decision::DecisionKind::CandidateNotRetained {
                commit: thala_domain::ids::CommitId::from("deleted-seq-worktree-commit"),
                job: job.r#ref.clone(),
                reason: thala_domain::ids::NonEmptyString::new("builder output not retained")
                    .unwrap(),
            },
            seq: thala_domain::ids::Seq(facts.observed_seq.0 + 1),
        },
    )
    .unwrap();
    let deleted_seq = thala_store::write::append_worktree_event(
        &connection,
        &intent.id,
        &thala_domain::worktree::WorktreeEvent::Deleted,
    )
    .unwrap();

    let mirrored: i64 = connection
        .query_row(
            "SELECT deleted_seq FROM worktrees WHERE worktree_id = ?1",
            [intent.id.0.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    let event_seq: i64 = connection
        .query_row(
            "SELECT seq FROM worktree_events WHERE worktree_id = ?1 AND kind = 'deleted'",
            [intent.id.0.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(mirrored, i64::try_from(deleted_seq.0).unwrap());
    assert_eq!(mirrored, event_seq);
}

#[test]
fn candidate_selected_writes_selection_edges() {
    let (connection, facts) = seeded_facts();
    let selected = facts.candidates[0].id.clone();
    let other = Candidate::new(
        facts.claim.id.clone(),
        CandidateIdentity::Git {
            tree: TreeId::from("selection-edge-other-tree"),
            base: thala_domain::ids::CommitId::from("T0"),
            work_diff: WorkDiffId::from("selection-edge-other-diff"),
        },
        facts.spec.version,
        Lineage {
            parent: None,
            origin: CandidateOrigin::Imported,
        },
        None,
    );
    thala_store::write::insert_candidate(&connection, &other).unwrap();
    let considered = facts
        .candidates
        .iter()
        .map(|candidate| candidate.id.clone())
        .chain(std::iter::once(other.id.clone()))
        .collect::<BTreeSet<_>>();
    assert!(considered.len() >= 2);
    let decision = Decision {
        id: DecisionId::from("candidate-selection-decision"),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::CandidateSelected {
            selected: selected.clone(),
            considered: considered.clone(),
            selection_evidence: BTreeSet::new(),
            spec_version: facts.spec.version,
        },
        seq: Seq(950),
    };
    thala_store::write::insert_decision(&connection, &decision).unwrap();

    let edges = connection
        .prepare("SELECT parent_candidate_id, child_candidate_id FROM candidate_edges WHERE kind = 'selection' ORDER BY parent_candidate_id")
        .unwrap()
        .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let expected = considered
        .into_iter()
        .filter(|candidate| candidate != &selected)
        .map(|candidate| (candidate.to_string(), selected.to_string()))
        .collect::<Vec<_>>();
    assert_eq!(edges, expected);
}

#[test]
fn insert_candidate_writes_edges_mechanically() {
    let (connection, facts) = seeded_facts();
    let source = facts.candidates[0].id.clone();
    let mut chain_job = facts.jobs[0].clone();
    chain_job.r#ref = JobRef {
        job: JobId::from("job-chain-input"),
        attempt: 1,
    };
    chain_job.input.candidate_input = Some(source.clone());
    chain_job.reservation = ReservationId::from("reservation-chain-input");
    thala_store::write::insert_job(&connection, &chain_job).unwrap();

    let mut child_claim = facts.claim.clone();
    child_claim.id = ClaimId::from("claim-child-output");
    child_claim.root = facts.claim.id.clone();
    child_claim.parent = Some(facts.claim.id.clone());
    child_claim.closure = None;
    thala_store::write::insert_claim(&connection, &child_claim).unwrap();
    let mut child_job = facts.jobs[0].clone();
    child_job.r#ref = JobRef {
        job: JobId::from("job-child-output"),
        attempt: 1,
    };
    child_job.claim = child_claim.id.clone();
    child_job.reservation = ReservationId::from("reservation-child-output");
    thala_store::write::insert_job(&connection, &child_job).unwrap();
    let child_acceptance = AcceptanceRecord::new(
        Some(child_job.r#ref.clone()),
        None,
        Seq(700),
        CandidateChecks {
            commit_exists: true,
            lineage_ok: true,
            within_allowed_scope: true,
            branch_rules_ok: true,
            terminal_collected: true,
        },
    )
    .unwrap();
    let child_source = Candidate::new(
        child_claim.id.clone(),
        CandidateIdentity::Git {
            tree: TreeId::from("child-source-tree"),
            base: thala_domain::ids::CommitId::from("T0"),
            work_diff: WorkDiffId::from("child-source-diff"),
        },
        facts.spec.version,
        Lineage {
            parent: None,
            origin: CandidateOrigin::Imported,
        },
        Some(child_acceptance),
    );
    thala_store::write::insert_candidate(&connection, &child_source).unwrap();

    let child_origins = [
        (
            "resync",
            CandidateOrigin::Resync {
                from: source.clone(),
                new_base: thala_domain::ids::CommitId::from("T1"),
            },
        ),
        (
            "conflict",
            CandidateOrigin::ConflictResolution {
                from: source.clone(),
                ship_candidate: ShipCandidateId::from("ship-candidate-edge"),
            },
        ),
        (
            "archive",
            CandidateOrigin::Archive {
                from: source.clone(),
            },
        ),
        ("chain", CandidateOrigin::JobOutput(chain_job.r#ref.clone())),
        (
            "child",
            CandidateOrigin::ChildOutput(child_claim.id.clone()),
        ),
    ];
    let mut expected = Vec::new();
    for (label, origin) in child_origins {
        let (parent, claim) = match &origin {
            CandidateOrigin::ChildOutput(_) => (child_source.id.clone(), facts.claim.id.clone()),
            _ => (source.clone(), facts.claim.id.clone()),
        };
        let candidate = Candidate::new(
            claim,
            CandidateIdentity::Git {
                tree: TreeId::from(format!("edge-tree-{label}")),
                base: thala_domain::ids::CommitId::from("T0"),
                work_diff: WorkDiffId::from(format!("edge-diff-{label}")),
            },
            facts.spec.version,
            Lineage {
                parent: Some(parent.clone()),
                origin,
            },
            None,
        );
        let paths = BTreeSet::from([format!("src/{label}.rs")]);
        if label == "resync" {
            thala_store::write::insert_candidate_with_touched_paths(
                &connection,
                &candidate,
                Some(&paths),
            )
            .unwrap();
        } else {
            thala_store::write::insert_candidate(&connection, &candidate).unwrap();
        }
        let kind = match label {
            "resync" => "resync",
            "conflict" => "conflict_resolution",
            "archive" => "archive",
            "chain" => "chain_input",
            "child" => "child_output",
            _ => unreachable!(),
        };
        expected.push((
            parent.to_string(),
            candidate.id.to_string(),
            kind.to_owned(),
        ));
    }
    let edges = connection
        .prepare(
            "SELECT parent_candidate_id, child_candidate_id, kind FROM candidate_edges ORDER BY kind",
        )
        .unwrap()
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    expected.sort_by(|left, right| left.2.cmp(&right.2));
    assert_eq!(edges, expected);
    let resync_id = expected
        .iter()
        .find(|(_, _, kind)| kind == "resync")
        .unwrap()
        .1
        .clone();
    let touched: String = connection
        .query_row(
            "SELECT touched_paths_json FROM candidates WHERE candidate_id = ?1",
            [resync_id.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        serde_json::from_str::<BTreeSet<String>>(&touched).unwrap(),
        BTreeSet::from(["src/resync.rs".into()])
    );
    let untouched: Option<String> = connection
        .query_row(
            "SELECT touched_paths_json FROM candidates WHERE candidate_id = ?1",
            [expected[0].1.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(untouched, None, "missing paths persist as SQL NULL, not []");
}

#[test]
fn insert_gate_is_idempotent_for_same_digest() {
    let (connection, facts) = seeded_facts();
    let gate = facts.gates[0].clone();
    let record = thala_domain::gate::GateRecord {
        content_digest: Digest::of(&gate),
        source_commit: facts.gate_sources[&gate.identity()].clone(),
        gate,
        created_seq: Seq(1),
    };
    thala_store::write::insert_gate(&connection, &record).unwrap();
}

#[test]
fn insert_gate_rejects_conflicting_digest() {
    let (connection, facts) = seeded_facts();
    let mut gate = facts.gates[0].clone();
    gate.how_to_execute.push_str(" --conflicting-content");
    let record = thala_domain::gate::GateRecord {
        content_digest: Digest::of(&gate),
        source_commit: facts.gate_sources[&facts.gates[0].identity()].clone(),
        gate,
        created_seq: Seq(1),
    };
    assert!(matches!(
        thala_store::write::insert_gate(&connection, &record),
        Err(StoreError::InvalidData(message)) if message.contains("已存在不同內容")
    ));
}

fn seeded_resync_operation() -> (
    thala_store::connection::Connection,
    thala_domain::facts::ClaimFacts,
    OperationId,
    thala_domain::ids::CommitId,
) {
    seeded_resync_operation_with_child(None, None)
}

fn seeded_resync_operation_with_child(
    child_candidate: Option<CandidateId>,
    expected_result: Option<ExpectedResult>,
) -> (
    thala_store::connection::Connection,
    thala_domain::facts::ClaimFacts,
    OperationId,
    thala_domain::ids::CommitId,
) {
    let (connection, facts) = seeded_facts();
    let source_commit = thala_domain::ids::CommitId::from("source-candidate-commit");
    let source_candidate = &facts.candidates[0];
    let CandidateIdentity::Git { tree, .. } = &source_candidate.identity else {
        panic!("source candidate is Git")
    };
    let create_ref_id = OperationId::from("create-source-candidate-ref");
    let create_ref = GitOperation {
        id: create_ref_id.clone(),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: Some(source_commit.clone()),
        expected_target: None,
        strategy: None,
        expected_result: Some(ExpectedResult::ResultTree(tree.clone())),
        ship_candidate: None,
        candidate: Some(source_candidate.id.clone()),
        child_candidate: None,
        requested_seq: Seq(600),
        result: Some(GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: None,
            archive: None,
            completed_seq: Seq(601),
        }),
    };
    thala_store::write::insert_git_operation(&connection, &create_ref).unwrap();
    thala_store::write::insert_candidate_ref(
        &connection,
        &CandidateRefRecord {
            claim: facts.claim.id.clone(),
            candidate: source_candidate.id.clone(),
            ref_name: format!(
                "refs/thala/candidates/{}/{}",
                facts.claim.id, source_candidate.id
            ),
            created_by: create_ref_id,
            recycled_by: None,
            retain_until_unix: Some(0),
        },
    )
    .unwrap();
    let resync_id = OperationId::from("resync-source-candidate");
    let resync = GitOperation {
        id: resync_id.clone(),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::Resync,
        expected_source: Some(source_commit.clone()),
        expected_target: Some(TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: thala_domain::ids::CommitId::from("resync-target-T1"),
        }),
        strategy: None,
        expected_result,
        ship_candidate: None,
        candidate: None,
        child_candidate,
        requested_seq: Seq(700),
        result: None,
    };
    thala_store::write::insert_git_operation(&connection, &resync).unwrap();
    (connection, facts, resync_id, source_commit)
}

fn expected_resync_child_id() -> CandidateId {
    let (_, facts) = seeded_facts();
    let source = &facts.candidates[0];
    let work_diff = match &source.identity {
        CandidateIdentity::Git { work_diff, .. } => work_diff.clone(),
        CandidateIdentity::Blob { .. } => unreachable!(),
    };
    Candidate::new(
        facts.claim.id,
        CandidateIdentity::Git {
            tree: TreeId::from("resynced-tree"),
            base: CommitId::from("resync-target-T1"),
            work_diff,
        },
        source.spec_version,
        Lineage {
            parent: Some(source.id.clone()),
            origin: CandidateOrigin::Resync {
                from: source.id.clone(),
                new_base: CommitId::from("resync-target-T1"),
            },
        },
        None,
    )
    .id
}

fn expected_resync_result() -> ExpectedResult {
    ExpectedResult::ResultTree(TreeId::from("resynced-tree"))
}

#[test]
fn resync_result_creates_resync_candidate_accepted_by_operation() {
    let (connection, facts, operation, _) = seeded_resync_operation();
    let source = &facts.candidates[0];
    let source_work_diff = match &source.identity {
        CandidateIdentity::Git { work_diff, .. } => work_diff.clone(),
        CandidateIdentity::Blob { .. } => unreachable!(),
    };
    let touched = BTreeSet::from(["src/resynced.rs".to_owned()]);
    thala_store::write::record_git_operation_result(
        &connection,
        &operation,
        &GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: Some(ResyncReceipt {
                commit: thala_domain::ids::CommitId::from("resynced-source-commit"),
                tree: TreeId::from("resynced-tree"),
                work_diff: source_work_diff.clone(),
                touched_paths: touched.clone(),
            }),
            archive: None,
            completed_seq: Seq(10_000),
        },
    )
    .unwrap();

    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    let candidate = loaded
        .candidates
        .iter()
        .find(|candidate| matches!(candidate.lineage.origin, CandidateOrigin::Resync { .. }))
        .expect("successful Resync materializes a candidate");
    assert_eq!(candidate.lineage.parent, Some(source.id.clone()));
    assert_eq!(
        candidate.accepted.as_ref().unwrap().by_operation,
        Some(operation.clone())
    );
    assert_eq!(candidate.accepted.as_ref().unwrap().by_job, None);
    assert_eq!(candidate.accepted.as_ref().unwrap().seq, Seq(10_000));
    assert_eq!(loaded.candidate_touched_paths[&candidate.id], touched);
    let operation_row: (String, String, String) = connection
        .query_row(
            "SELECT result_candidate_id, result_tree, result_work_diff_id
             FROM git_operations WHERE operation_id = 'resync-source-candidate'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(operation_row.0, candidate.id.as_ref());
    assert_eq!(operation_row.1, "resynced-tree");
    assert_eq!(operation_row.2, source_work_diff.to_string());
    assert_eq!(
        loaded
            .git_operations
            .iter()
            .find(|value| value.id == operation)
            .and_then(|value| value.result.clone()),
        Some(GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: Some(ResyncReceipt {
                commit: thala_domain::ids::CommitId::from("resynced-source-commit"),
                tree: TreeId::from("resynced-tree"),
                work_diff: source_work_diff,
                touched_paths: touched,
            }),
            archive: None,
            completed_seq: Seq(10_000),
        })
    );
}

#[test]
fn resync_child_candidate_round_trips_and_writes_candidate_ref_atomically() {
    let child = expected_resync_child_id();
    let (connection, facts, operation, _) =
        seeded_resync_operation_with_child(Some(child.clone()), Some(expected_resync_result()));
    assert_eq!(
        load_git_operations(&connection, &facts.claim.id)
            .unwrap()
            .into_iter()
            .find(|value| value.id == operation)
            .unwrap()
            .child_candidate,
        Some(child.clone())
    );
    let source = &facts.candidates[0];
    let work_diff = match &source.identity {
        CandidateIdentity::Git { work_diff, .. } => work_diff.clone(),
        CandidateIdentity::Blob { .. } => unreachable!(),
    };
    thala_store::write::record_git_operation_result(
        &connection,
        &operation,
        &GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: Some(ResyncReceipt {
                commit: CommitId::from("resynced-source-commit"),
                tree: TreeId::from("resynced-tree"),
                work_diff,
                touched_paths: BTreeSet::from(["src/resynced.rs".to_owned()]),
            }),
            archive: None,
            completed_seq: Seq(10_000),
        },
    )
    .unwrap();
    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert!(loaded
        .candidates
        .iter()
        .any(|candidate| candidate.id == child));
    assert!(loaded.candidate_refs.iter().any(|reference| {
        reference.candidate == child
            && reference.ref_name == format!("refs/thala/candidates/{}/{child}", facts.claim.id)
            && reference.created_by == operation
    }));
}

#[test]
fn create_candidate_ref_result_keeps_existing_resync_creator_and_retention() {
    let child = expected_resync_child_id();
    let (connection, facts, resync, _) =
        seeded_resync_operation_with_child(Some(child.clone()), Some(expected_resync_result()));
    finish_child_resync(&connection, &facts, &resync);
    connection
        .execute(
            "UPDATE candidate_refs SET retain_until_unix = 123456
             WHERE candidate_id = ?1",
            [child.as_ref()],
        )
        .unwrap();

    let create = GitOperation {
        id: OperationId::from("create-resync-child-ref-again"),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: Some(CommitId::from("resynced-source-commit")),
        expected_target: None,
        strategy: None,
        expected_result: Some(expected_resync_result()),
        ship_candidate: None,
        candidate: Some(child.clone()),
        child_candidate: None,
        requested_seq: Seq(10_001),
        result: None,
    };
    thala_store::write::insert_git_operation(&connection, &create).unwrap();
    thala_store::write::record_git_operation_result(
        &connection,
        &create.id,
        &GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: None,
            archive: None,
            completed_seq: Seq(10_002),
        },
    )
    .expect("existing live Resync ref is acknowledged without changing its creator");

    let (count, created_by, retain_until, result_kind): (i64, String, Option<i64>, String) =
        connection
            .query_row(
                "SELECT count(*), min(r.created_by), min(r.retain_until_unix),
                        (SELECT result_kind FROM git_operations WHERE operation_id = ?2)
                 FROM candidate_refs r WHERE r.claim_id = ?1 AND r.candidate_id = ?3",
                rusqlite::params![facts.claim.id.as_ref(), create.id.as_ref(), child.as_ref()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
    assert_eq!(count, 1);
    assert_eq!(created_by, resync.as_ref());
    assert_eq!(retain_until, Some(123456));
    assert_eq!(result_kind, "succeeded");
}

#[test]
fn resync_child_id_mismatch_rolls_back_candidate_and_operation_result() {
    let (connection, facts, operation, _) = seeded_resync_operation_with_child(
        Some(CandidateId::from("wrong-child-id")),
        Some(expected_resync_result()),
    );
    let source = &facts.candidates[0];
    let work_diff = match &source.identity {
        CandidateIdentity::Git { work_diff, .. } => work_diff.clone(),
        CandidateIdentity::Blob { .. } => unreachable!(),
    };
    let error = thala_store::write::record_git_operation_result(
        &connection,
        &operation,
        &GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: Some(ResyncReceipt {
                commit: CommitId::from("resynced-source-commit"),
                tree: TreeId::from("resynced-tree"),
                work_diff,
                touched_paths: BTreeSet::from(["src/resynced.rs".to_owned()]),
            }),
            archive: None,
            completed_seq: Seq(10_000),
        },
    )
    .unwrap_err();
    assert!(
        matches!(error, StoreError::InvalidData(message) if message.contains("child_candidate"))
    );
    let state: (Option<String>, i64) = connection
        .query_row(
            "SELECT result_kind, (SELECT count(*) FROM candidates WHERE lineage_json LIKE '%resync%')
             FROM git_operations WHERE operation_id = ?1",
            [operation.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(state, (None, 0));
}

#[test]
fn resync_result_with_drifted_work_diff_is_invalid_data() {
    let (connection, _, operation, _) = seeded_resync_operation();
    let error = thala_store::write::record_git_operation_result(
        &connection,
        &operation,
        &GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: Some(ResyncReceipt {
                commit: thala_domain::ids::CommitId::from("drifted-resync-commit"),
                tree: TreeId::from("drifted-resync-tree"),
                work_diff: WorkDiffId::from("different-work-diff"),
                touched_paths: BTreeSet::from(["src/resynced.rs".to_owned()]),
            }),
            archive: None,
            completed_seq: Seq(10_000),
        },
    )
    .unwrap_err();
    assert!(
        matches!(error, StoreError::InvalidData(message) if message.contains("Resync work_diff"))
    );
    let result_kind: Option<String> = connection
        .query_row(
            "SELECT result_kind FROM git_operations WHERE operation_id = 'resync-source-candidate'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        result_kind, None,
        "failed transaction leaves the operation pending"
    );
}

fn archive_operation(
    connection: &thala_store::connection::Connection,
    facts: &thala_domain::facts::ClaimFacts,
    source_commit: thala_domain::ids::CommitId,
    operation_id: &str,
) -> GitOperation {
    let operation = GitOperation {
        id: OperationId::from(operation_id),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::Archive,
        expected_source: Some(source_commit),
        expected_target: None,
        strategy: None,
        expected_result: None,
        ship_candidate: None,
        candidate: None,
        child_candidate: None,
        requested_seq: Seq(710),
        result: None,
    };
    thala_store::write::insert_git_operation(connection, &operation).unwrap();
    operation
}

fn archive_operation_with_tree(
    connection: &thala_store::connection::Connection,
    facts: &thala_domain::facts::ClaimFacts,
    source_commit: thala_domain::ids::CommitId,
    operation_id: &str,
    expected_tree: TreeId,
) -> GitOperation {
    let operation = GitOperation {
        id: OperationId::from(operation_id),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::Archive,
        expected_source: Some(source_commit),
        expected_target: None,
        strategy: None,
        expected_result: Some(ExpectedResult::ResultTree(expected_tree)),
        ship_candidate: None,
        candidate: None,
        child_candidate: None,
        requested_seq: Seq(711),
        result: None,
    };
    thala_store::write::insert_git_operation(connection, &operation).unwrap();
    operation
}

fn candidate_ref_record(
    claim: &ClaimId,
    candidate: CandidateId,
    operation: OperationId,
) -> CandidateRefRecord {
    CandidateRefRecord {
        claim: claim.clone(),
        ref_name: format!("refs/thala/candidates/{claim}/{candidate}"),
        candidate,
        created_by: operation,
        recycled_by: None,
        retain_until_unix: None,
    }
}

fn finish_child_resync(
    connection: &thala_store::connection::Connection,
    facts: &thala_domain::facts::ClaimFacts,
    operation: &OperationId,
) {
    let source = &facts.candidates[0];
    let work_diff = match &source.identity {
        CandidateIdentity::Git { work_diff, .. } => work_diff.clone(),
        CandidateIdentity::Blob { .. } => unreachable!(),
    };
    thala_store::write::record_git_operation_result(
        connection,
        operation,
        &GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: Some(ResyncReceipt {
                commit: CommitId::from("resynced-source-commit"),
                tree: TreeId::from("resynced-tree"),
                work_diff,
                touched_paths: BTreeSet::from(["src/resynced.rs".to_owned()]),
            }),
            archive: None,
            completed_seq: Seq(10_000),
        },
    )
    .unwrap();
}

#[test]
fn insert_candidate_ref_rejects_completed_resync_without_child_candidate() {
    let child = expected_resync_child_id();
    let (connection, facts, operation, _) = seeded_resync_operation();
    let operation_record = load_git_operations(&connection, &facts.claim.id)
        .unwrap()
        .into_iter()
        .find(|value| value.id == operation)
        .unwrap();
    assert_eq!(operation_record.expected_result, None);
    finish_child_resync(&connection, &facts, &operation);
    let ref_count: i64 = connection
        .query_row(
            "SELECT count(*) FROM candidate_refs WHERE created_by = ?1",
            [operation.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        ref_count, 0,
        "a Resync without child_candidate writes no ref"
    );
    let error = thala_store::write::insert_candidate_ref(
        &connection,
        &candidate_ref_record(&facts.claim.id, child, operation),
    )
    .unwrap_err();
    assert!(matches!(error, StoreError::InvalidData(message)
        if message == "git operation candidate 與 CandidateRefRecord 不一致"));
}

#[test]
fn insert_candidate_ref_rejects_resync_child_id_mismatch() {
    let child = expected_resync_child_id();
    let (connection, facts, operation, _) =
        seeded_resync_operation_with_child(Some(child.clone()), Some(expected_resync_result()));
    finish_child_resync(&connection, &facts, &operation);
    connection
        .execute_batch(
            "DROP TRIGGER candidate_refs_no_delete;
             DELETE FROM candidate_refs WHERE created_by = 'resync-source-candidate';
             DROP TRIGGER git_operations_result_immutable;
             DROP TRIGGER git_operations_request_immutable;",
        )
        .unwrap();
    connection
        .execute(
            "UPDATE git_operations SET child_candidate_id = 'wrong-child-id'
             WHERE operation_id = ?1",
            [operation.as_ref()],
        )
        .unwrap();
    let error = thala_store::write::insert_candidate_ref(
        &connection,
        &candidate_ref_record(&facts.claim.id, child, operation),
    )
    .unwrap_err();
    assert!(matches!(error, StoreError::InvalidData(message)
        if message == "git operation candidate 與 CandidateRefRecord 不一致"));
}

#[test]
fn insert_candidate_ref_rejects_non_resync_operation() {
    let (connection, facts, _, source_commit) = seeded_resync_operation();
    let archive = archive_operation_with_tree(
        &connection,
        &facts,
        source_commit,
        "archive-ref-not-resync",
        TreeId::from("tree-1"),
    );
    let source = facts.candidates[0].clone();
    let error = thala_store::write::insert_candidate_ref(
        &connection,
        &candidate_ref_record(&facts.claim.id, source.id, archive.id),
    )
    .unwrap_err();
    assert!(matches!(error, StoreError::InvalidData(message)
        if message == "git operation candidate 與 CandidateRefRecord 不一致"));
}

#[test]
fn insert_candidate_ref_rejects_result_candidate_mismatch() {
    let child = expected_resync_child_id();
    let (connection, facts, operation, _) =
        seeded_resync_operation_with_child(Some(child.clone()), Some(expected_resync_result()));
    finish_child_resync(&connection, &facts, &operation);
    connection
        .execute_batch(
            "DROP TRIGGER candidate_refs_no_delete;
             DELETE FROM candidate_refs WHERE created_by = 'resync-source-candidate';
             DROP TRIGGER git_operations_result_immutable;",
        )
        .unwrap();
    connection
        .execute(
            "UPDATE git_operations SET result_candidate_id = ?1 WHERE operation_id = ?2",
            rusqlite::params![facts.candidates[0].id.as_ref(), operation.as_ref()],
        )
        .unwrap();
    let error = thala_store::write::insert_candidate_ref(
        &connection,
        &candidate_ref_record(&facts.claim.id, child, operation),
    )
    .unwrap_err();
    assert!(matches!(error, StoreError::InvalidData(message)
        if message == "git operation candidate 與 CandidateRefRecord 不一致"));
}

#[test]
fn insert_candidate_ref_accepts_matching_successful_resync() {
    let child = expected_resync_child_id();
    let (connection, facts, operation, _) =
        seeded_resync_operation_with_child(Some(child.clone()), Some(expected_resync_result()));
    finish_child_resync(&connection, &facts, &operation);
    connection
        .execute_batch(
            "DROP TRIGGER candidate_refs_no_delete;
             DELETE FROM candidate_refs WHERE created_by = 'resync-source-candidate';",
        )
        .unwrap();
    thala_store::write::insert_candidate_ref(
        &connection,
        &candidate_ref_record(&facts.claim.id, child.clone(), operation.clone()),
    )
    .unwrap();
    let created_by: String = connection
        .query_row(
            "SELECT created_by FROM candidate_refs WHERE candidate_id = ?1",
            [child.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(created_by, operation.as_ref());
}

#[test]
fn resync_created_ref_is_a_source_for_later_archive_and_resync() {
    let child = expected_resync_child_id();
    let (connection, facts, first_resync, _source_commit) =
        seeded_resync_operation_with_child(Some(child.clone()), Some(expected_resync_result()));
    finish_child_resync(&connection, &facts, &first_resync);
    let first_loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert!(first_loaded
        .candidate_refs
        .iter()
        .any(|reference| { reference.candidate == child && reference.created_by == first_resync }));

    let archive_tree = TreeId::from("archive-from-resync-tree");
    let archive = archive_operation_with_tree(
        &connection,
        &facts,
        CommitId::from("resynced-source-commit"),
        "archive-from-resync-ref",
        archive_tree.clone(),
    );
    let work_diff = match &facts.candidates[0].identity {
        CandidateIdentity::Git { work_diff, .. } => work_diff.clone(),
        CandidateIdentity::Blob { .. } => unreachable!(),
    };
    thala_store::write::record_git_operation_result(
        &connection,
        &archive.id,
        &GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: None,
            archive: Some(thala_domain::git_operation::ArchiveReceipt {
                commit: CommitId::from("archive-from-resync-commit"),
                tree: archive_tree,
                work_diff: work_diff.clone(),
                touched_paths: BTreeSet::from(["src/archive-resync.rs".into()]),
            }),
            completed_seq: Seq(10_100),
        },
    )
    .unwrap();

    let second = GitOperation {
        id: OperationId::from("resync-from-resync-ref"),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::Resync,
        expected_source: Some(CommitId::from("resynced-source-commit")),
        expected_target: Some(TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: CommitId::from("resync-target-T2"),
        }),
        strategy: None,
        expected_result: Some(ExpectedResult::ResultTree(TreeId::from("resynced-tree-T2"))),
        ship_candidate: None,
        candidate: None,
        child_candidate: None,
        requested_seq: Seq(10_101),
        result: None,
    };
    thala_store::write::insert_git_operation(&connection, &second).unwrap();
    thala_store::write::record_git_operation_result(
        &connection,
        &second.id,
        &GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: Some(ResyncReceipt {
                commit: CommitId::from("resync-from-resync-commit"),
                tree: TreeId::from("resynced-tree-T2"),
                work_diff,
                touched_paths: BTreeSet::from(["src/resync-again.rs".into()]),
            }),
            archive: None,
            completed_seq: Seq(10_102),
        },
    )
    .unwrap();
    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert!(loaded
        .git_operations
        .iter()
        .any(|operation| operation.id == archive.id));
    assert!(loaded
        .git_operations
        .iter()
        .any(|operation| operation.id == second.id));
    assert!(loaded.candidates.iter().any(|candidate| {
        candidate
            .accepted
            .as_ref()
            .is_some_and(|accepted| accepted.by_operation.as_ref() == Some(&second.id))
            && matches!(
                &candidate.lineage.origin,
                CandidateOrigin::Resync { new_base, .. }
                    if new_base == &CommitId::from("resync-target-T2")
            )
    }));
}

#[test]
fn archive_result_with_tree_change_creates_archive_candidate() {
    let (connection, facts, _, source_commit) = seeded_resync_operation();
    let operation = archive_operation(&connection, &facts, source_commit, "archive-tree-change");
    let source = &facts.candidates[0];
    let (base, source_tree) = match &source.identity {
        CandidateIdentity::Git { base, tree, .. } => (base.clone(), tree.clone()),
        CandidateIdentity::Blob { .. } => unreachable!(),
    };
    let touched_paths = BTreeSet::from(["src/archive.rs".to_owned()]);
    let mut git = thala_testkit::git_sim::SimGit::new();
    git.seed_branch_history(
        &facts.claim.repo,
        &facts.claim.target_branch,
        std::slice::from_ref(operation.expected_source.as_ref().unwrap()),
    );
    git.set_archive_tree_for_operation(
        &operation.id,
        TreeId::from("archive-changed-tree"),
        WorkDiffId::from("archive-work-diff"),
        touched_paths.clone(),
    );
    let GitOperationResult::Succeeded {
        archive: Some(receipt),
        ..
    } = git.execute(&operation).unwrap()
    else {
        panic!("SimGit changed Archive tree must return ArchiveReceipt");
    };
    let archive_commit = receipt.commit.clone();
    thala_store::write::record_git_operation_result(
        &connection,
        &operation.id,
        &GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: None,
            archive: Some(receipt),
            completed_seq: Seq(711),
        },
    )
    .unwrap();

    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    let archive = loaded
        .candidates
        .iter()
        .find(|candidate| matches!(candidate.lineage.origin, CandidateOrigin::Archive { .. }))
        .expect("Archive result creates a child candidate");
    assert_eq!(archive.lineage.parent, Some(source.id.clone()));
    assert_eq!(archive.spec_version, source.spec_version);
    assert_eq!(
        archive.accepted.as_ref().unwrap().by_operation,
        Some(operation.id.clone())
    );
    assert_eq!(
        archive.identity,
        CandidateIdentity::Git {
            tree: TreeId::from("archive-changed-tree"),
            base,
            work_diff: WorkDiffId::from("archive-work-diff"),
        }
    );
    assert_ne!(source_tree, TreeId::from("archive-changed-tree"));
    assert_eq!(loaded.candidate_touched_paths[&archive.id], touched_paths);
    let edge_kind: String = connection
        .query_row(
            "SELECT kind FROM candidate_edges WHERE child_candidate_id = ?1 AND parent_candidate_id = ?2",
            rusqlite::params![archive.id.as_ref(), source.id.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(edge_kind, "archive");
    let operation_row: (Option<String>, Option<String>, Option<String>, Option<String>) = connection
        .query_row(
            "SELECT result_kind, receipt_commit, result_candidate_id, result_work_diff_id FROM git_operations WHERE operation_id = ?1",
            [operation.id.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(operation_row.0.as_deref(), Some("succeeded"));
    assert_eq!(operation_row.1.as_deref(), Some(archive_commit.as_ref()));
    assert_eq!(operation_row.2.as_deref(), Some(archive.id.as_ref()));
    assert_eq!(operation_row.3.as_deref(), Some("archive-work-diff"));
}

#[test]
fn archive_result_without_tree_change_does_not_create_candidate() {
    let (connection, facts, _, source_commit) = seeded_resync_operation();
    let operation = archive_operation(
        &connection,
        &facts,
        thala_domain::ids::CommitId::from("unmapped-source-with-no-change"),
        "archive-tree-unchanged",
    );
    let before: i64 = connection
        .query_row("SELECT count(*) FROM candidates", [], |row| row.get(0))
        .unwrap();
    let mut git = thala_testkit::git_sim::SimGit::new();
    let source = operation.expected_source.as_ref().unwrap();
    git.seed_branch_history(
        &facts.claim.repo,
        &facts.claim.target_branch,
        std::slice::from_ref(source),
    );
    let source_tree = git.tree_of(source).unwrap();
    git.set_archive_tree_for_operation(
        &operation.id,
        source_tree,
        WorkDiffId::from("unchanged-work-diff"),
        BTreeSet::new(),
    );
    let GitOperationResult::Succeeded { archive: None, .. } = git.execute(&operation).unwrap()
    else {
        panic!("SimGit unchanged Archive tree must return no receipt");
    };
    thala_store::write::record_git_operation_result(
        &connection,
        &operation.id,
        &GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: None,
            archive: None,
            completed_seq: Seq(711),
        },
    )
    .unwrap();
    let after: i64 = connection
        .query_row("SELECT count(*) FROM candidates", [], |row| row.get(0))
        .unwrap();
    assert_eq!(after, before);
    assert!(load_git_operations(&connection, &facts.claim.id)
        .unwrap()
        .iter()
        .any(|stored| stored.id == operation.id));
    assert_ne!(
        source_commit,
        thala_domain::ids::CommitId::from("unmapped-source-with-no-change")
    );
}

#[test]
fn archive_receipt_with_source_tree_is_invalid_data() {
    let (connection, facts, _, source_commit) = seeded_resync_operation();
    let operation = archive_operation(&connection, &facts, source_commit, "archive-same-tree");
    let source = &facts.candidates[0];
    let (tree, work_diff) = match &source.identity {
        CandidateIdentity::Git {
            tree, work_diff, ..
        } => (tree.clone(), work_diff.clone()),
        CandidateIdentity::Blob { .. } => unreachable!(),
    };
    let mut git = thala_testkit::git_sim::SimGit::new();
    git.seed_branch_history(
        &facts.claim.repo,
        &facts.claim.target_branch,
        std::slice::from_ref(operation.expected_source.as_ref().unwrap()),
    );
    git.set_archive_tree_for_operation(
        &operation.id,
        tree,
        work_diff,
        BTreeSet::from(["src/archive.rs".to_owned()]),
    );
    let GitOperationResult::Succeeded {
        archive: Some(receipt),
        ..
    } = git.execute(&operation).unwrap()
    else {
        panic!("SimGit returns configured tree-change receipt for store rejection");
    };
    let error = thala_store::write::record_git_operation_result(
        &connection,
        &operation.id,
        &GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: None,
            archive: Some(receipt),
            completed_seq: Seq(711),
        },
    )
    .unwrap_err();
    assert!(matches!(
        error,
        StoreError::InvalidData(message) if message.contains("Archive receipt tree 未改變")
    ));
    let result_kind: Option<String> = connection
        .query_row(
            "SELECT result_kind FROM git_operations WHERE operation_id = ?1",
            [operation.id.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(result_kind, None);
}

#[test]
fn close_claim_sets_closure_time_and_candidate_ref_retention() {
    let (connection, facts, _, _) = seeded_resync_operation();
    let closure = thala_domain::closure::Closure::Reject {
        reason: thala_domain::ids::NonEmptyString::new("declined").unwrap(),
        decided_by: DecisionId::from("decision-close-with-time"),
    };
    thala_store::write::close_claim_with_retention(
        &connection,
        &facts.claim.id,
        &closure,
        1_700,
        200,
    )
    .unwrap();

    let closure_unix: i64 = connection
        .query_row(
            "SELECT closure_unix FROM claims WHERE claim_id = ?1",
            [facts.claim.id.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    let retain_until: i64 = connection
        .query_row(
            "SELECT retain_until_unix FROM candidate_refs WHERE claim_id = ?1",
            [facts.claim.id.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(closure_unix, 1_700);
    assert_eq!(retain_until, 1_900);
}

#[test]
fn spec_revision_invalidates_only_launched_spec_input_jobs() {
    let (connection, facts) = seeded_facts();
    let spec_input_job = launched_stage_job(&facts, "build", "job-spec-input-stale");
    let unrelated_job = launched_stage_job(&facts, "review", "job-review-stays-current");
    thala_store::write::insert_job(&connection, &spec_input_job).unwrap();
    thala_store::write::insert_job(&connection, &unrelated_job).unwrap();

    let mut revised_spec = facts.spec.clone();
    revised_spec.version += 1;
    revised_spec.scope.push_str(" revised");
    thala_store::write::insert_spec(&connection, &revised_spec).unwrap();

    let jobs = thala_store::facts::load_jobs(&connection, &facts.claim.id).unwrap();
    let affected = jobs
        .iter()
        .find(|job| job.r#ref == spec_input_job.r#ref)
        .unwrap();
    let unaffected = jobs
        .iter()
        .find(|job| job.r#ref == unrelated_job.r#ref)
        .unwrap();
    assert!(!affected.current, "Spec-input stage job is invalidated");
    assert!(unaffected.current, "non-Spec stage job remains current");
}

#[test]
fn spec_and_authorization_revision_writers_emit_hints_in_their_transactions() {
    let (connection, facts) = seeded_facts();
    let before: i64 = connection
        .query_row(
            "SELECT count(*) FROM notifications WHERE kind = 'next_step_changed'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let mut revised_spec = facts.spec.clone();
    revised_spec.version += 1;
    revised_spec.scope.push_str(" hint test");
    thala_store::write::insert_spec(&connection, &revised_spec).unwrap();

    let mut revised_authorization = facts.authorization.clone();
    revised_authorization.version += 1;
    thala_store::write::insert_authorization_version(
        &connection,
        &facts.claim.id,
        revised_authorization.version,
        &revised_authorization,
    )
    .unwrap();
    let after: i64 = connection
        .query_row(
            "SELECT count(*) FROM notifications WHERE kind = 'next_step_changed'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(after, before + 2);
}

#[test]
fn spec_and_authorization_revision_writers_rollback_on_hint_failure() {
    let (connection, facts) = seeded_facts();
    let mut revised_spec = facts.spec.clone();
    revised_spec.version += 1;
    connection
        .execute_batch(
            "CREATE TRIGGER fail_revision_hint BEFORE INSERT ON notifications
             WHEN NEW.kind = 'next_step_changed'
             BEGIN SELECT RAISE(ABORT, 'forced revision hint failure'); END;",
        )
        .unwrap();
    assert!(thala_store::write::insert_spec(&connection, &revised_spec).is_err());
    let spec_rows: i64 = connection
        .query_row(
            "SELECT count(*) FROM specs WHERE spec_id = ?1 AND version = ?2",
            rusqlite::params![revised_spec.id.as_ref(), revised_spec.version],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(spec_rows, 0);
    let before_authorization: i64 = connection
        .query_row(
            "SELECT count(*) FROM notifications WHERE kind = 'next_step_changed'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let mut revised_authorization = facts.authorization.clone();
    revised_authorization.version += 1;
    assert!(thala_store::write::insert_authorization_version(
        &connection,
        &facts.claim.id,
        revised_authorization.version,
        &revised_authorization,
    )
    .is_err());
    let auth_rows: i64 = connection
        .query_row(
            "SELECT count(*) FROM authorization WHERE claim_id = ?1 AND version = ?2",
            rusqlite::params![facts.claim.id.as_ref(), revised_authorization.version],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(auth_rows, 0);
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM notifications WHERE kind = 'next_step_changed'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        before_authorization
    );

    connection
        .execute_batch("DROP TRIGGER fail_revision_hint;")
        .unwrap();
    let before_success: i64 = connection
        .query_row(
            "SELECT count(*) FROM notifications WHERE kind = 'next_step_changed'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    thala_store::write::insert_spec(&connection, &revised_spec).unwrap();
    thala_store::write::insert_authorization_version(
        &connection,
        &facts.claim.id,
        revised_authorization.version,
        &revised_authorization,
    )
    .unwrap();
    let written: (i64, i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM specs WHERE spec_id = ?1 AND version = ?2),
                    (SELECT count(*) FROM authorization WHERE claim_id = ?3 AND version = ?4),
                    (SELECT count(*) FROM notifications WHERE kind = 'next_step_changed')",
            rusqlite::params![
                revised_spec.id.as_ref(),
                revised_spec.version,
                facts.claim.id.as_ref(),
                revised_authorization.version
            ],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(written.0, 1);
    assert_eq!(written.1, 1);
    assert_eq!(written.2, before_success + 2);
}

#[test]
fn s15_4_every_writer_entry_emits_hint_in_same_transaction() {
    let cases: Vec<HintWriterCase> = vec![
        (
            "insert_gate",
            Box::new(|| {
                let (connection, facts) = seeded_facts();
                let mut gate = facts.gates[0].clone();
                let source_commit = facts.gate_sources[&gate.identity()].clone();
                gate.revision = thala_domain::ids::GateRevision(gate.revision.0 + 1);
                gate.how_to_execute.push_str(" --hint-matrix");
                let record = thala_domain::gate::GateRecord {
                    content_digest: Digest::of(&gate),
                    source_commit,
                    gate,
                    created_seq: Seq(5_500),
                };
                let gate_id = record.gate.id.clone();
                let revision = record.gate.revision.0;
                assert_hint_failure_rolls_back(
                    &connection,
                    "next_step_changed",
                    "next_step_changed",
                    || thala_store::write::insert_gate(&connection, &record),
                    || {
                        connection
                            .query_row(
                                "SELECT count(*) FROM gates WHERE gate_id = ?1 AND revision = ?2",
                                rusqlite::params![gate_id.as_ref(), revision],
                                |row| row.get(0),
                            )
                            .unwrap()
                    },
                );
            }),
        ),
        (
            "insert_worktree_intent",
            Box::new(|| {
                let (connection, facts) = seeded_facts();
                let intent = thala_domain::worktree::WorktreeIntent {
                    id: thala_domain::ids::WorktreeId("hint-intent@1".into()),
                    job: facts.jobs[0].r#ref.clone(),
                    claim: facts.claim.id.clone(),
                    path: "/tmp/hint-intent".into(),
                    branch: None,
                    temp_ref: None,
                };
                let worktree_id = intent.id.clone();
                assert_hint_failure_rolls_back(
                    &connection,
                    "next_step_changed",
                    "next_step_changed",
                    || thala_store::write::insert_worktree_intent(&connection, &intent).map(|_| ()),
                    || {
                        connection
                            .query_row(
                                "SELECT count(*) FROM worktrees WHERE worktree_id = ?1",
                                [worktree_id.0.as_str()],
                                |row| row.get(0),
                            )
                            .unwrap()
                    },
                );
            }),
        ),
        (
            "append_worktree_event",
            Box::new(|| {
                let (connection, facts) = seeded_facts();
                let intent = thala_domain::worktree::WorktreeIntent {
                    id: thala_domain::ids::WorktreeId("hint-event@1".into()),
                    job: facts.jobs[0].r#ref.clone(),
                    claim: facts.claim.id.clone(),
                    path: "/tmp/hint-event".into(),
                    branch: None,
                    temp_ref: None,
                };
                thala_store::write::insert_worktree_intent(&connection, &intent).unwrap();
                let worktree_id = intent.id.clone();
                assert_hint_failure_rolls_back(
                    &connection,
                    "next_step_changed",
                    "next_step_changed",
                    || {
                        thala_store::write::append_worktree_event(
                            &connection,
                            &worktree_id,
                            &thala_domain::worktree::WorktreeEvent::Created,
                        )
                        .map(|_| ())
                    },
                    || {
                        connection
                            .query_row(
                                "SELECT count(*) FROM worktree_events WHERE worktree_id = ?1 AND kind = 'created'",
                                [worktree_id.0.as_str()],
                                |row| row.get(0),
                            )
                            .unwrap()
                    },
                );
            }),
        ),
        (
            "adopt_plan",
            Box::new(|| {
                let (connection, facts) = seeded_facts();
                let plan = facts.plan.as_ref().unwrap();
                let decision = Decision {
                    id: DecisionId::from("hint-adopt-plan"),
                    claim: Some(facts.claim.id.clone()),
                    kind: DecisionKind::PlanAdopted {
                        plan: plan.id.clone(),
                        revision: plan.revision,
                        plan_review: None,
                    },
                    seq: Seq(5_501),
                };
                thala_store::write::insert_decision(&connection, &decision).unwrap();
                assert_hint_failure_rolls_back(
                    &connection,
                    "next_step_changed",
                    "next_step_changed",
                    || {
                        thala_store::write::adopt_plan(
                            &connection,
                            &plan.id,
                            plan.revision,
                            &decision.id,
                            &|_| true,
                        )
                    },
                    || {
                        connection
                            .query_row(
                                "SELECT count(*) FROM plans WHERE plan_id = ?1 AND revision = ?2 AND adopted_decision_id IS NOT NULL",
                                rusqlite::params![plan.id.as_ref(), plan.revision],
                                |row| row.get(0),
                            )
                            .unwrap()
                    },
                );
            }),
        ),
        (
            "insert_decision",
            Box::new(|| {
                let (connection, facts) = seeded_facts();
                let decision = Decision {
                    id: DecisionId::from("hint-direct-decision"),
                    claim: Some(facts.claim.id.clone()),
                    kind: DecisionKind::Reject {
                        reason: thala_domain::ids::NonEmptyString::new("hint matrix").unwrap(),
                    },
                    seq: Seq(5_502),
                };
                assert_hint_failure_rolls_back(
                    &connection,
                    "decision_recorded",
                    "decision_recorded",
                    || thala_store::write::insert_decision(&connection, &decision),
                    || {
                        connection
                            .query_row(
                                "SELECT count(*) FROM decisions WHERE decision_id = ?1",
                                [decision.id.as_ref()],
                                |row| row.get(0),
                            )
                            .unwrap()
                    },
                );
            }),
        ),
        (
            "insert_authorization_version",
            Box::new(|| {
                let (connection, facts) = seeded_facts();
                let mut authorization = facts.authorization.clone();
                authorization.version += 1;
                let version = authorization.version;
                let claim = facts.claim.id.clone();
                assert_hint_failure_rolls_back(
                    &connection,
                    "next_step_changed",
                    "next_step_changed",
                    || {
                        thala_store::write::insert_authorization_version(
                            &connection,
                            &claim,
                            version,
                            &authorization,
                        )
                    },
                    || {
                        connection
                            .query_row(
                                "SELECT count(*) FROM authorization WHERE claim_id = ?1 AND version = ?2",
                                rusqlite::params![claim.as_ref(), version],
                                |row| row.get(0),
                            )
                            .unwrap()
                    },
                );
            }),
        ),
        (
            "insert_authorization",
            Box::new(|| {
                let (connection, facts) = seeded_facts();
                let mut authorization = facts.authorization.clone();
                authorization.version += 1;
                let version = authorization.version;
                let claim = facts.claim.id.clone();
                assert_hint_failure_rolls_back(
                    &connection,
                    "next_step_changed",
                    "next_step_changed",
                    || {
                        thala_store::write::insert_authorization(
                            &connection,
                            &claim,
                            &authorization,
                        )
                    },
                    || {
                        connection
                            .query_row(
                                "SELECT count(*) FROM authorization WHERE claim_id = ?1 AND version = ?2",
                                rusqlite::params![claim.as_ref(), version],
                                |row| row.get(0),
                            )
                            .unwrap()
                    },
                );
            }),
        ),
        (
            "begin_launch",
            Box::new(|| {
                let (connection, facts, budget) = common::m3::seeded_m3(2);
                let dispatch = common::m3::dispatch_record(&facts, &budget, "hint-begin", 1);
                thala_store::write::dispatch_job(&connection, &dispatch, 8, 10).unwrap();
                let job = dispatch.job.r#ref.clone();
                assert_hint_failure_rolls_back(
                    &connection,
                    "next_step_changed",
                    "next_step_changed",
                    || {
                        thala_store::write::begin_launch(
                            &connection,
                            &job,
                            thala_domain::job::JobIsolation::UidSeparated,
                        )
                        .map(|_| ())
                    },
                    || {
                        connection
                            .query_row(
                                "SELECT count(*) FROM jobs WHERE job_id = ?1 AND launch_pending_seq IS NOT NULL",
                                [job.job.as_ref()],
                                |row| row.get(0),
                            )
                            .unwrap()
                    },
                );
            }),
        ),
        (
            "clear_launch_pending",
            Box::new(|| {
                let (connection, facts, budget) = common::m3::seeded_m3(2);
                let dispatch = common::m3::dispatch_record(&facts, &budget, "hint-clear", 1);
                thala_store::write::dispatch_job(&connection, &dispatch, 8, 10).unwrap();
                let job = dispatch.job.r#ref.clone();
                thala_store::write::begin_launch(
                    &connection,
                    &job,
                    thala_domain::job::JobIsolation::UidSeparated,
                )
                .unwrap();
                assert_hint_failure_rolls_back(
                    &connection,
                    "next_step_changed",
                    "next_step_changed",
                    || thala_store::write::clear_launch_pending(&connection, &job),
                    || {
                        connection
                            .query_row(
                                "SELECT count(*) FROM jobs WHERE job_id = ?1 AND launch_pending_seq IS NOT NULL",
                                [job.job.as_ref()],
                                |row| row.get(0),
                            )
                            .unwrap()
                    },
                );
            }),
        ),
        (
            "request_job_cancel",
            Box::new(|| {
                let (connection, facts, budget) = common::m3::seeded_m3(2);
                let dispatch = common::m3::dispatch_record(&facts, &budget, "hint-cancel", 1);
                thala_store::write::dispatch_job(&connection, &dispatch, 8, 10).unwrap();
                let job = dispatch.job.r#ref.clone();
                let intent = thala_domain::job::CancelIntent {
                    job: job.clone(),
                    reason: thala_domain::job::CancelReason::StaleAttempt,
                    detail: thala_domain::ids::NonEmptyString::new("hint matrix").unwrap(),
                    origin: thala_domain::decision::DecisionOrigin::Core,
                };
                assert_hint_failure_rolls_back(
                    &connection,
                    "job_cancel_requested",
                    "job_cancel_requested",
                    || thala_store::write::request_job_cancel(&connection, &intent),
                    || {
                        connection
                            .query_row(
                                "SELECT count(*) FROM job_cancel_requests WHERE job_id = ?1 AND attempt = ?2",
                                rusqlite::params![job.job.as_ref(), job.attempt],
                                |row| row.get(0),
                            )
                            .unwrap()
                    },
                );
            }),
        ),
        (
            "launch_job",
            Box::new(|| {
                let (connection, facts, budget) = common::m3::seeded_m3(2);
                let dispatch = common::m3::dispatch_record(&facts, &budget, "hint-launch", 1);
                thala_store::write::dispatch_job(&connection, &dispatch, 8, 10).unwrap();
                let job = dispatch.job.r#ref.clone();
                thala_store::write::begin_launch(
                    &connection,
                    &job,
                    thala_domain::job::JobIsolation::UidSeparated,
                )
                .unwrap();
                let envelope = thala_domain::job::RuntimeEnvelope {
                    runtime_instance_id: "hint-launch-runtime".into(),
                    pid: 5_601,
                    process_start_time: 5_602,
                    process_group_id: 5_603,
                    nonce: "hint-launch-nonce".into(),
                };
                assert_hint_failure_rolls_back(
                    &connection,
                    "job_launched",
                    "job_launched",
                    || thala_store::write::launch_job(&connection, &job, &envelope, 5_604),
                    || {
                        connection
                            .query_row(
                                "SELECT count(*) FROM jobs WHERE job_id = ?1 AND state = 'launched'",
                                [job.job.as_ref()],
                                |row| row.get(0),
                            )
                            .unwrap()
                    },
                );
            }),
        ),
        (
            "record_process_tree_exit",
            Box::new(|| {
                let (connection, facts, budget) = common::m3::seeded_m3(2);
                let dispatch = common::m3::dispatch_record(&facts, &budget, "hint-exit", 1);
                thala_store::write::dispatch_job(&connection, &dispatch, 8, 10).unwrap();
                let job = dispatch.job.r#ref.clone();
                thala_store::write::begin_launch(
                    &connection,
                    &job,
                    thala_domain::job::JobIsolation::UidSeparated,
                )
                .unwrap();
                let envelope = thala_domain::job::RuntimeEnvelope {
                    runtime_instance_id: "hint-exit-runtime".into(),
                    pid: 5_611,
                    process_start_time: 5_612,
                    process_group_id: 5_613,
                    nonce: "hint-exit-nonce".into(),
                };
                thala_store::write::launch_job(&connection, &job, &envelope, 5_614).unwrap();
                assert_hint_failure_rolls_back(
                    &connection,
                    "next_step_changed",
                    "next_step_changed",
                    || {
                        thala_store::write::record_process_tree_exit(
                            &connection,
                            &job,
                            &envelope.runtime_instance_id,
                            "tree_exited",
                        )
                    },
                    || {
                        connection
                            .query_row(
                                "SELECT count(*) FROM process_tree_exits WHERE job_id = ?1 AND attempt = ?2",
                                rusqlite::params![job.job.as_ref(), job.attempt],
                                |row| row.get(0),
                            )
                            .unwrap()
                    },
                );
            }),
        ),
        (
            "isolate_snapshot",
            Box::new(|| {
                let (connection, facts) = seeded_facts();
                let snapshot = facts.snapshots.values().next().unwrap().id.clone();
                assert_hint_failure_rolls_back(
                    &connection,
                    "snapshot_changed",
                    "snapshot_changed",
                    || thala_store::write::isolate_snapshot(&connection, &snapshot, "hint matrix"),
                    || {
                        connection
                            .query_row(
                                "SELECT count(*) FROM isolated_snapshots WHERE snapshot_id = ?1",
                                [snapshot.as_ref()],
                                |row| row.get(0),
                            )
                            .unwrap()
                    },
                );
            }),
        ),
        (
            "admit_derived_approval",
            Box::new(|| {
                let (connection, facts, derived) = derived_approval_fixture();
                let step = admitted_step(&facts, derived);
                let requested = Ok(Box::new(step.actions()[0].clone()));
                assert_hint_failure_rolls_back(
                    &connection,
                    "decision_recorded",
                    "decision_recorded",
                    || thala_store::write::admit(&connection, &facts, &step, &requested),
                    || {
                        connection
                            .query_row(
                                "SELECT (SELECT count(*) FROM decisions WHERE decision_id LIKE 'derived-approval-%') +
                                        (SELECT count(*) FROM merge_queue WHERE claim_id = ?1)",
                                [facts.claim.id.as_ref()],
                                |row| row.get(0),
                            )
                            .unwrap()
                    },
                );
            }),
        ),
        (
            "admit_queue_event",
            Box::new(|| {
                let (connection, facts, derived) = derived_approval_fixture();
                let mut step = admitted_step(&facts, derived);
                step.trace.derived_approval = None;
                let requested = Ok(Box::new(step.actions()[0].clone()));
                assert_hint_failure_rolls_back(
                    &connection,
                    "next_step_changed",
                    "next_step_changed",
                    || thala_store::write::admit(&connection, &facts, &step, &requested),
                    || {
                        connection
                            .query_row(
                                "SELECT count(*) FROM merge_queue WHERE claim_id = ?1",
                                [facts.claim.id.as_ref()],
                                |row| row.get(0),
                            )
                            .unwrap()
                    },
                );
            }),
        ),
        (
            "launch_cancel_race",
            Box::new(|| {
                let (connection, facts, budget) = common::m3::seeded_m3(2);
                let dispatch = common::m3::dispatch_record(&facts, &budget, "hint-launch-race", 1);
                thala_store::write::dispatch_job(&connection, &dispatch, 8, 10).unwrap();
                let job = dispatch.job.r#ref.clone();
                thala_store::write::supersede_ready_job(&connection, &job, 11).unwrap();
                let envelope = thala_domain::job::RuntimeEnvelope {
                    runtime_instance_id: "hint-launch-race-runtime".into(),
                    pid: 5_621,
                    process_start_time: 5_622,
                    process_group_id: 5_623,
                    nonce: "hint-launch-race-nonce".into(),
                };
                assert_hint_failure_rolls_back(
                    &connection,
                    "job_cancel_requested",
                    "job_launched",
                    || thala_store::write::launch_job(&connection, &job, &envelope, 5_624),
                    || {
                        connection
                            .query_row(
                                "SELECT count(*) FROM job_cancel_requests WHERE job_id = ?1 AND attempt = ?2",
                                rusqlite::params![job.job.as_ref(), job.attempt],
                                |row| row.get(0),
                            )
                            .unwrap()
                    },
                );
            }),
        ),
        (
            "insert_git_operation",
            Box::new(|| {
                let (connection, facts) = seeded_facts();
                let candidate = &facts.candidates[0];
                let CandidateIdentity::Git { tree, .. } = &candidate.identity else {
                    panic!("fixture candidate is Git")
                };
                let operation = GitOperation {
                    id: OperationId::from("hint-insert-git-operation"),
                    claim: facts.claim.id.clone(),
                    kind: GitOperationKind::CreateCandidateRef,
                    expected_source: Some(CommitId::from("hint-source")),
                    expected_target: None,
                    strategy: None,
                    expected_result: Some(ExpectedResult::ResultTree(tree.clone())),
                    ship_candidate: None,
                    candidate: Some(candidate.id.clone()),
                    child_candidate: None,
                    requested_seq: Seq(5_700),
                    result: None,
                };
                assert_hint_failure_rolls_back(
                    &connection,
                    "next_step_changed",
                    "next_step_changed",
                    || thala_store::write::insert_git_operation(&connection, &operation),
                    || {
                        connection
                            .query_row(
                                "SELECT count(*) FROM git_operations WHERE operation_id = ?1",
                                [operation.id.as_ref()],
                                |row| row.get(0),
                            )
                            .unwrap()
                    },
                );
            }),
        ),
        (
            "record_git_operation_result",
            Box::new(|| {
                let (connection, facts, operation, _) = seeded_resync_operation();
                let source = &facts.candidates[0];
                let work_diff = match &source.identity {
                    CandidateIdentity::Git { work_diff, .. } => work_diff.clone(),
                    CandidateIdentity::Blob { .. } => unreachable!(),
                };
                let result = GitOperationResult::Succeeded {
                    receipt: None,
                    ship_candidate: None,
                    pr_number: None,
                    resync: Some(ResyncReceipt {
                        commit: CommitId::from("hint-resync-commit"),
                        tree: TreeId::from("hint-resync-tree"),
                        work_diff,
                        touched_paths: BTreeSet::from(["src/hint.rs".to_owned()]),
                    }),
                    archive: None,
                    completed_seq: Seq(5_701),
                };
                assert_hint_failure_rolls_back(
                    &connection,
                    "next_step_changed",
                    "next_step_changed",
                    || {
                        thala_store::write::record_git_operation_result(
                            &connection,
                            &operation,
                            &result,
                        )
                    },
                    || {
                        connection
                            .query_row(
                                "SELECT count(*) FROM git_operations WHERE operation_id = ?1 AND result_kind IS NOT NULL",
                                [operation.as_ref()],
                                |row| row.get(0),
                            )
                            .unwrap()
                    },
                );
            }),
        ),
        (
            "cancel_claim",
            Box::new(|| {
                let (connection, facts) = seeded_facts();
                let claim = facts.claim.id.clone();
                assert_hint_failure_rolls_back(
                    &connection,
                    "claim_closed",
                    "claim_closed",
                    || {
                        thala_store::write::cancel_claim(
                            &connection,
                            &claim,
                            "hint matrix cancellation",
                            5_800,
                            60,
                        )
                    },
                    || {
                        connection
                            .query_row(
                                "SELECT count(*) FROM claims WHERE claim_id = ?1 AND closure_kind IS NOT NULL",
                                [claim.as_ref()],
                                |row| row.get(0),
                            )
                            .unwrap()
                    },
                );
            }),
        ),
        (
            "record_worktree_cleanup_failed",
            Box::new(|| {
                let connection = common::seeded();
                connection
                    .execute(
                        "INSERT INTO worktrees(worktree_id, job_id, attempt, claim_id, path, branch, temp_ref, created_seq, deleted_seq)
                         VALUES ('hint-cleanup@1', 'job-1', 1, 'claim-1', '/tmp/hint-cleanup', NULL, 'refs/thala/tmp/hint-cleanup', 6, 7)",
                        [],
                    )
                    .unwrap();
                let worktree = thala_domain::ids::WorktreeId("hint-cleanup@1".into());
                assert_hint_failure_rolls_back(
                    &connection,
                    "worktree_cleanup_failed",
                    "worktree_cleanup_failed",
                    || {
                        thala_store::write::record_worktree_cleanup_failed(
                            &connection,
                            &worktree,
                            "hint matrix failure",
                        )
                    },
                    || {
                        connection
                            .query_row(
                                "SELECT count(*) FROM worktree_cleanup_failures WHERE worktree_id = ?1",
                                [worktree.0.as_str()],
                                |row| row.get(0),
                            )
                            .unwrap()
                    },
                );
            }),
        ),
    ];

    for (_writer, run) in cases {
        run();
    }
}

#[test]
fn changed_gate_pin_invalidates_only_its_launched_gate_jobs() {
    let (connection, facts) = seeded_facts();
    let old_plan = facts.plan.as_ref().unwrap().clone();
    let changed_gate_job = launched_stage_job(&facts, "unit-gate", "job-unit-gate-stale");
    let unaffected_gate_job =
        launched_stage_job(&facts, "integration-gate", "job-integration-gate-current");
    thala_store::write::insert_job(&connection, &changed_gate_job).unwrap();
    thala_store::write::insert_job(&connection, &unaffected_gate_job).unwrap();
    insert_plan_adoption(&connection, &old_plan, "decision-adopt-plan-v1", 120);

    let mut revised_gate = facts
        .gates
        .iter()
        .find(|gate| gate.id.as_ref() == "unit")
        .unwrap()
        .clone();
    revised_gate.revision = thala_domain::ids::GateRevision(2);
    thala_store::write::insert_gate(
        &connection,
        &thala_domain::gate::GateRecord {
            content_digest: Digest::of(&revised_gate),
            gate: revised_gate,
            source_commit: thala_domain::ids::CommitId::from("T0"),
            created_seq: Seq(121),
        },
    )
    .unwrap();

    let mut revised_plan = old_plan.clone();
    revised_plan.revision += 1;
    revised_plan
        .gate_pins
        .iter_mut()
        .find(|pin| pin.gate.as_ref() == "unit")
        .unwrap()
        .revision = thala_domain::ids::GateRevision(2);
    thala_store::write::insert_plan(&connection, &revised_plan).unwrap();
    insert_plan_adoption(&connection, &revised_plan, "decision-adopt-plan-v2", 121);

    let jobs = thala_store::facts::load_jobs(&connection, &facts.claim.id).unwrap();
    let affected = jobs
        .iter()
        .find(|job| job.r#ref == changed_gate_job.r#ref)
        .unwrap();
    let unaffected = jobs
        .iter()
        .find(|job| job.r#ref == unaffected_gate_job.r#ref)
        .unwrap();
    assert!(
        !affected.current,
        "job for the changed gate pin is invalidated"
    );
    assert!(
        unaffected.current,
        "job for the unchanged gate pin stays current"
    );
}

#[test]
fn git_job_result_and_ledger_writes_persist_once() {
    let mut input = ClaimFactsBuilder::scenario_a();
    input.evidence.clear();
    input.evidence_seq.clear();
    let connection = open_fixture_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &input).unwrap();
    let operation = GitOperation {
        id: OperationId::from("operation-result"),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::Archive,
        expected_source: None,
        expected_target: None,
        strategy: None,
        expected_result: None,
        ship_candidate: None,
        candidate: None,
        child_candidate: None,
        requested_seq: Seq(110),
        result: None,
    };
    thala_store::write::insert_git_operation(&connection, &operation).unwrap();
    let operation_result = GitOperationResult::Failed {
        failure: GitOperationFailure::ProviderRejected {
            code: "denied".into(),
            message: "archive failed".into(),
        },
        completed_seq: Seq(111),
    };
    thala_store::write::record_git_operation_result(&connection, &operation.id, &operation_result)
        .unwrap();
    assert!(thala_store::write::record_git_operation_result(
        &connection,
        &operation.id,
        &operation_result
    )
    .is_err());
    let operations = load_git_operations(&connection, &facts.claim.id).unwrap();
    assert_eq!(operations.len(), 1);
    assert_eq!(operations[0].result, Some(operation_result));

    let mut job = facts.jobs[0].clone();
    job.r#ref = JobRef {
        job: JobId::from("job-result-transition"),
        attempt: 1,
    };
    job.reservation = ReservationId::from("job-result-reservation");
    let runtime = RuntimeEnvelope {
        runtime_instance_id: "runtime-result-transition".into(),
        pid: 7,
        process_start_time: 8,
        process_group_id: 9,
        nonce: "nonce-result-transition".into(),
    };
    job.state = JobState::Launched(runtime.clone());
    job.last_runtime_envelope = Some(runtime.clone());
    job.current = true;
    thala_store::write::insert_job(&connection, &job).unwrap();
    let result = JobResult {
        binding: JobResultBinding {
            job: job.r#ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            runtime_instance_id: runtime.runtime_instance_id,
            resolved_agent_model: job.agent_model.clone(),

            actual_build: None,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::json!({"ok": true}),
        },
        used_skills: Vec::new(),
        result_seq: Seq(112),

        terminal_exit: None,
    };
    let mut stale_job = job.clone();
    stale_job.stage_contract_digest = Digest::of("stale-stage-contract");
    assert_eq!(
        thala_store::write::accept_job_result(&connection, &stale_job, &result).unwrap(),
        thala_domain::job::ResultAcceptance::Applied
    );
    assert!(thala_store::write::accept_job_result(&connection, &stale_job, &result).is_err());
    assert_eq!(
        load_job_results(&connection, &facts.claim.id).unwrap(),
        [result]
    );

    let budget = Budget::new(
        BudgetId::from("ledger-budget"),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(20),
    )
    .unwrap();
    thala_store::write::insert_budget(&connection, &budget).unwrap();
    let entry = LedgerEntry {
        id: LedgerEntryId::from("ledger-entry"),
        budget: budget.id.clone(),
        reservation: ReservationId::from("ledger-reservation"),
        kind: LedgerKind::Estimate,
        amount: Units(5),
        job: None,
        settlement_key: None,
        seq: Seq(113),
    };
    thala_store::write::insert_ledger_entry(&connection, &entry).unwrap();
    assert!(thala_store::write::insert_ledger_entry(&connection, &entry).is_err());
    assert_eq!(load_ledger(&connection, &facts.claim.id).unwrap(), [entry]);
}

#[test]
fn merge_queue_apply_event_persists_and_replays_queue_state() {
    let connection = open_fixture_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &ClaimFactsBuilder::scenario_c()).unwrap();
    let key = MergeQueueKey {
        repo: facts.claim.repo.clone(),
        branch: facts.claim.target_branch.clone(),
    };
    thala_store::merge_queue::apply_event(
        &connection,
        &key,
        &MergeQueueEvent::ClaimNotReady(ClaimId::from("claim-b")),
    )
    .unwrap();
    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert_eq!(loaded.merge_queue.position, Some(1));
    assert_eq!(loaded.merge_queue.ahead, [ClaimId::from("claim-a")]);

    thala_store::merge_queue::apply_event(
        &connection,
        &key,
        &MergeQueueEvent::ClaimClosed(facts.claim.id.clone()),
    )
    .unwrap();
    let remaining: i64 = connection
        .query_row("SELECT count(*) FROM merge_queue", [], |row| row.get(0))
        .unwrap();
    assert_eq!(remaining, 1);
}

#[test]
fn replayed_and_stale_head_merged_events_preserve_the_new_head() {
    let connection = open_fixture_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &ClaimFactsBuilder::scenario_c()).unwrap();
    let key = MergeQueueKey {
        repo: facts.claim.repo.clone(),
        branch: facts.claim.target_branch.clone(),
    };
    let entries = connection
        .prepare(
            "SELECT claim_id, ready_seq FROM merge_queue WHERE repo = ?1 AND target_branch = ?2 ORDER BY ready_seq",
        )
        .unwrap()
        .query_map(rusqlite::params![key.repo.as_ref(), key.branch.as_ref()], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let first_head_seq = entries[0].1;
    let head_seq = |claim: &str| {
        Seq(u64::try_from(
            entries
                .iter()
                .find(|(candidate, _)| candidate == claim)
                .unwrap()
                .1,
        )
        .unwrap())
    };
    assert!(
        entries.len() >= 3,
        "fixture has two queued callers behind the head"
    );
    let merged = MergeQueueEvent::HeadMerged {
        claim: ClaimId::from("claim-a"),
        ready_seq: Seq(u64::try_from(first_head_seq).unwrap()),
    };
    let (after_merge, applied) =
        thala_store::merge_queue::apply_event(&connection, &key, &merged).unwrap();
    assert!(applied);
    let (after_replay, replayed) =
        thala_store::merge_queue::apply_event(&connection, &key, &merged).unwrap();
    assert!(!replayed);
    assert_eq!(after_replay, after_merge);

    let stale_sequence = MergeQueueEvent::HeadMerged {
        claim: ClaimId::from("claim-b"),
        ready_seq: Seq(head_seq("claim-b").0 + 1),
    };
    let wrong_sequence =
        thala_store::merge_queue::apply_event(&connection, &key, &stale_sequence).unwrap_err();
    assert!(matches!(
        wrong_sequence,
        StoreError::MergeQueueHeadMismatch { .. }
    ));

    let stale_non_head = MergeQueueEvent::HeadMerged {
        claim: ClaimId::from("claim-c"),
        ready_seq: head_seq("claim-c"),
    };
    let non_head =
        thala_store::merge_queue::apply_event(&connection, &key, &stale_non_head).unwrap_err();
    assert!(matches!(
        non_head,
        StoreError::MergeQueueHeadMismatch { .. }
    ));

    let remaining = connection
        .prepare("SELECT claim_id, ready_seq FROM merge_queue ORDER BY ready_seq")
        .unwrap()
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert!(first_head_seq > 0);
    assert_eq!(
        remaining.len(),
        2,
        "replay and mismatched stale callers must preserve every unmerged queue entry"
    );
    assert_eq!(remaining[0].0, "claim-b");
}

fn derived_approval_fixture() -> (
    thala_store::connection::Connection,
    thala_domain::facts::ClaimFacts,
    DecisionKind,
) {
    let connection = open_fixture_in_memory().unwrap();
    let mut facts = ClaimFactsBuilder::scenario_a();
    facts.observed_seq = Seq(200);
    let source = facts.candidates[0].clone();
    let work_diff = match &source.identity {
        CandidateIdentity::Git { work_diff, .. } => work_diff.clone(),
        CandidateIdentity::Blob { .. } => unreachable!(),
    };
    let source_candidate = Candidate::new(
        facts.claim.id.clone(),
        CandidateIdentity::Git {
            tree: TreeId::from("derived-source-tree"),
            base: thala_domain::ids::CommitId::from("T0"),
            work_diff: WorkDiffId::from("derived-source-diff"),
        },
        facts.spec.version,
        Lineage {
            parent: Some(source.id.clone()),
            origin: CandidateOrigin::ConflictResolution {
                from: source.id.clone(),
                ship_candidate: ShipCandidateId::from("derived-ship"),
            },
        },
        None,
    );
    let evidence_id = EvidenceId::from("derived-review-evidence");
    let evidence = Evidence {
        id: evidence_id.clone(),
        claim: facts.claim.id.clone(),
        subject: EvidenceSubject::Candidate(source_candidate.id.clone()),
        producer: EvidenceProducer::Reviewer { round: 1 },
        criteria: BTreeSet::<AcceptanceCriterionId>::new(),
        required_surfaces: source_candidate
            .surfaces(facts.spec.content_digest())
            .surfaces,
        verdict: EvidenceVerdict::Pass,
        origin: JobRef {
            job: JobId::from("derived-review-job"),
            attempt: 1,
        },
        provenance: Provenance {
            agent_model: thala_domain::authorization::AgentModel {
                harness: "claude".into(),
                model: "haiku".into(),
            },
            persona: thala_domain::persona::Persona::Reviewer,
            workflow_kind: thala_domain::workflow::WorkflowKind::SatisfyUntilDone,
            candidate_origin: None,
        },
        freshness: None,
        accepted: true,
    };
    facts.candidates.push(source_candidate.clone());
    facts.evidence.push(evidence);
    let judgment_id = JudgmentId::from("derived-scope-judgment");
    facts.judgments.push(Judgment {
        id: judgment_id.clone(),
        request: JudgmentRequest {
            point: JudgmentPoint::ConflictResolutionScope,
            claim: Some(facts.claim.id.clone()),
            input: JudgmentInput::Opaque(serde_json::json!({})),
        },
        reply: JudgmentReply::Answer {
            value: serde_json::json!({"scope_unchanged": true}),
            qualification: QualificationKey {
                model_rev: "m1".into(),
                criteria_rev: "c1".into(),
                schema_rev: "s1".into(),
                domain: "conflict-scope".into(),
                dataset_rev: "d1".into(),
            },
        },
        outcome: JudgmentOutcome::Adopted,
        seq: Seq(121),
    });
    let original = Decision {
        id: DecisionId::from("derived-original-approval"),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::FinalApproval(FinalApproval {
            work_diff,
            spec_version: facts.spec.version,
            source_candidate: source.id,
            ship_candidate_id: None,
        }),
        seq: Seq(122),
    };
    facts.decisions.push(original.clone());
    let derived = DecisionKind::DerivedApproval {
        original: original.id,
        new_source: source_candidate.id,
        resolution_diff: Digest([8; 32]),
        reviewer_evidence: evidence_id,
        judgment: judgment_id,
        authorization_version: facts.authorization.version,
    };
    let facts = write_claim_facts_fixture(&connection, &facts).unwrap();
    (connection, facts, derived)
}

fn admitted_step(
    facts: &thala_domain::facts::ClaimFacts,
    derived: DecisionKind,
) -> thala_domain::next_step::NextStep {
    let git = facts_git_for_test(facts);
    let thala_domain::next_step::Derivation::Continue(mut step) =
        thala_domain::next_step::derive_next_step(facts, &git, &DeterministicFallback)
    else {
        panic!("open fixture must derive a next step")
    };
    step.trace.derived_approval = Some(derived);
    step.trace.queue_event = Some(MergeQueueEvent::ClaimNotReady(facts.claim.id.clone()));
    step
}

#[test]
fn admit_atomically_persists_queue_event_and_derived_approval() {
    let (connection, facts, derived) = derived_approval_fixture();
    let step = admitted_step(&facts, derived);
    let requested = Ok(Box::new(step.actions()[0].clone()));
    thala_store::write::admit(&connection, &facts, &step, &requested).unwrap();

    let decisions = load_decisions(&connection, &facts.claim.id).unwrap();
    let persisted = decisions
        .iter()
        .find(|decision| matches!(decision.kind, DecisionKind::DerivedApproval { .. }))
        .unwrap();
    assert_eq!(persisted.id.as_ref(), "derived-approval-201");
    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert_eq!(loaded.merge_queue.position, None);
}

#[test]
fn wp4_store_decision_paths_record_core_origin() {
    let (connection, facts) = seeded_facts();
    let direct = Decision {
        id: DecisionId::from("wp4-core-origin-direct"),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::Reject {
            reason: thala_domain::ids::NonEmptyString::new("test decision").unwrap(),
        },
        seq: Seq(5_000),
    };
    thala_store::write::insert_decision(&connection, &direct).unwrap();
    let direct_origin: String = connection
        .query_row(
            "SELECT origin FROM decisions WHERE decision_id = ?1",
            [direct.id.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(direct_origin, "core");

    let plan = facts.plan.as_ref().unwrap();
    let adoption = Decision {
        id: DecisionId::from("wp4-core-origin-adoption"),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::PlanAdopted {
            plan: plan.id.clone(),
            revision: plan.revision,
            plan_review: None,
        },
        seq: Seq(5_001),
    };
    thala_store::write::insert_decision(&connection, &adoption).unwrap();
    thala_store::write::adopt_plan(&connection, &plan.id, plan.revision, &adoption.id, &|_| {
        true
    })
    .unwrap();
    let adoption_origin: String = connection
        .query_row(
            "SELECT origin FROM decisions WHERE decision_id = ?1",
            [adoption.id.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(adoption_origin, "core");

    let (connection, facts, derived) = derived_approval_fixture();
    let step = admitted_step(&facts, derived);
    let requested = Ok(Box::new(step.actions()[0].clone()));
    thala_store::write::admit(&connection, &facts, &step, &requested).unwrap();
    let derived_origin: String = connection
        .query_row(
            "SELECT origin FROM decisions WHERE decision_id = 'derived-approval-201'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(derived_origin, "core");
}

#[test]
fn admit_rolls_back_queue_event_when_p4_rejects_derived_approval() {
    let (connection, facts, mut derived) = derived_approval_fixture();
    if let DecisionKind::DerivedApproval { judgment, .. } = &mut derived {
        *judgment = JudgmentId::from("missing-adopted-judgment");
    }
    let step = admitted_step(&facts, derived);
    let requested = Ok(Box::new(step.actions()[0].clone()));
    let error = thala_store::write::admit(&connection, &facts, &step, &requested).unwrap_err();
    assert!(
        error.to_string().contains("P4"),
        "unexpected error: {error}"
    );
    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert_eq!(loaded.merge_queue.position, Some(0));
    let derived_count: i64 = connection
        .query_row(
            "SELECT count(*) FROM decisions WHERE kind = 'derived_approval'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(derived_count, 0);
}

#[test]
fn c2_501_zero_churn_store_rows_stable() {
    use std::collections::BTreeMap;
    use thala_domain::job::{FailureClass, InputManifest, Shell};
    use thala_domain::persona::Persona;
    use thala_testkit::builders::{assert_both_paths, reviewer_model};

    let connection = open_fixture_in_memory().unwrap();
    let mut input = ClaimFactsBuilder::development_m2()
        .accepted_candidate("c2-501-zero-churn-tree", "T0")
        .build();
    input.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-2"))
    });
    let review_stage = input
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == thala_domain::ids::StageId::from("review"))
        .unwrap()
        .clone();
    let candidate = input.candidates[0].clone();
    let review_ref = JobRef {
        job: JobId::from("c2-501-store-review-attempt"),
        attempt: 1,
    };
    let runtime = RuntimeEnvelope {
        runtime_instance_id: "c2-501-store-review-runtime".into(),
        pid: 501,
        process_start_time: 502,
        process_group_id: 503,
        nonce: "c2-501-store-review-nonce".into(),
    };
    let review_input = InputManifest {
        skill_list_digest: input.plan.as_ref().unwrap().skill_list_digest,
        required_skill_digests: review_stage.required_skill_digests.clone(),
        seed_inputs: BTreeMap::new(),
        candidate_input: Some(candidate.id.clone()),
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: Some(thala_domain::ids::BuildId::of_candidate(
            &candidate.identity,
        )),
        child_inputs: BTreeMap::new(),
    };
    let review_job = Job {
        r#ref: review_ref.clone(),
        claim: input.claim.id.clone(),
        stage: review_stage.id.clone(),
        persona: Persona::Reviewer,
        agent_model: reviewer_model(),
        shell: Shell::Bash,
        stage_contract_digest: review_stage.contract_digest(),
        input: review_input.clone(),
        reservation: ReservationId::from("c2-501-store-review-reservation"),
        generation: 1,
        state: JobState::Terminal { collected: true },
        last_runtime_envelope: Some(runtime.clone()),
        current: true,
    };
    input.jobs.push(review_job.clone());
    input.pending_results.push(JobResult {
        binding: JobResultBinding {
            job: review_ref,
            stage_contract_digest: review_job.stage_contract_digest,
            input_manifest_digest: review_input.digest(),
            runtime_instance_id: runtime.runtime_instance_id,
            resolved_agent_model: review_job.agent_model.clone(),
            actual_build: review_input.expected_build,
        },
        outcome: JobOutcome::Failed(FailureClass::ExecutorConfig),
        used_skills: Vec::new(),
        result_seq: Seq(input.observed_seq.0 + 1),
        terminal_exit: Some(1),
    });
    let facts = write_claim_facts_fixture(&connection, &input).unwrap();
    let evidence_id = facts
        .evidence
        .iter()
        .find(|evidence| {
            evidence.accepted
                && evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-1"))
        })
        .expect("#501 fixture retains the original accepted unit evidence")
        .id
        .clone();
    let evidence_count: i64 = connection
        .query_row("SELECT count(*) FROM evidence", [], |row| row.get(0))
        .unwrap();
    let jobs_count: i64 = connection
        .query_row("SELECT count(*) FROM jobs", [], |row| row.get(0))
        .unwrap();
    let decision_count: i64 = connection
        .query_row("SELECT count(*) FROM decisions", [], |row| row.get(0))
        .unwrap();
    let contracts = || {
        let mut statement = connection
            .prepare(
                "SELECT job_id, attempt, stage_contract_digest, input_manifest_digest,
                        skill_list_digest
                 FROM jobs ORDER BY job_id, attempt",
            )
            .unwrap();
        statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, u32>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    let contract_columns = contracts();
    let observed_seq = facts.observed_seq;
    let jobs_len = facts.jobs.len();
    let evidence_len = facts.evidence.len();
    assert_both_paths(&facts, &DeterministicFallback);
    let mut diagnostic_count = None;
    let mut previous_derivation: Option<Vec<u8>> = None;
    for _ in 0..5 {
        let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
        let git = facts_git_for_test(&loaded);
        let derivation =
            thala_domain::next_step::derive_next_step(&loaded, &git, &DeterministicFallback);
        let serialized = serde_json::to_vec(&derivation).unwrap();
        let thala_domain::next_step::Derivation::Continue(step) = derivation else {
            panic!("#501 facts keep a usable next step")
        };
        assert!(step.trace.definitions.ok);
        assert!(step.trace.criteria.iter().any(|criterion| {
            criterion.id == AcceptanceCriterionId::from("AC-1")
                && matches!(
                    &criterion.verdict,
                    thala_domain::next_step::CriterionVerdict::Satisfied { evidence }
                        if evidence == &evidence_id
                )
        }));
        assert!(step.actions().iter().any(|action| matches!(
            action,
            thala_domain::next_step::NextAction::Blocked {
                reason: thala_domain::next_step::BlockedReason::JobRecoveryBlocked(
                    FailureClass::ExecutorConfig
                )
            }
        )));
        assert!(!step.actions().iter().any(|action| matches!(
            action,
            thala_domain::next_step::NextAction::ReadyJob(job) if job.stage == review_stage.id
        )));
        assert_eq!(loaded.observed_seq, observed_seq);
        assert_eq!(loaded.jobs.len(), jobs_len);
        assert_eq!(loaded.evidence.len(), evidence_len);
        assert_eq!(contracts(), contract_columns);
        let count = step.diagnostics.len();
        if let Some(previous) = diagnostic_count {
            assert_eq!(
                count, previous,
                "diagnostic count stays stable across rounds"
            );
        }
        diagnostic_count = Some(count);
        if let Some(previous) = &previous_derivation {
            assert_eq!(
                &serialized, previous,
                "five store derives serialize byte-for-byte equally"
            );
        }
        previous_derivation = Some(serialized);
    }
    let jobs_count_after: i64 = connection
        .query_row("SELECT count(*) FROM jobs", [], |row| row.get(0))
        .unwrap();
    let evidence_count_after: i64 = connection
        .query_row("SELECT count(*) FROM evidence", [], |row| row.get(0))
        .unwrap();
    let decision_count_after: i64 = connection
        .query_row("SELECT count(*) FROM decisions", [], |row| row.get(0))
        .unwrap();
    assert_eq!(jobs_count_after, jobs_count);
    assert_eq!(evidence_count_after, evidence_count);
    assert_eq!(decision_count_after, decision_count);
    assert_eq!(contracts(), contract_columns);

    let mut failed_input = input.clone();
    failed_input
        .evidence
        .iter_mut()
        .find(|evidence| {
            evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-1"))
        })
        .unwrap()
        .verdict = EvidenceVerdict::Fail {
        findings: Vec::new(),
    };
    let failed_connection = open_fixture_in_memory().unwrap();
    let failed_facts = write_claim_facts_fixture(&failed_connection, &failed_input).unwrap();
    let failed_jobs_len = failed_facts.jobs.len();
    let failed_evidence_len = failed_facts.evidence.len();
    let failed_observed_seq = failed_facts.observed_seq;
    let failed_evidence_count: i64 = failed_connection
        .query_row("SELECT count(*) FROM evidence", [], |row| row.get(0))
        .unwrap();
    let failed_jobs_count: i64 = failed_connection
        .query_row("SELECT count(*) FROM jobs", [], |row| row.get(0))
        .unwrap();
    let failed_contracts = || {
        let mut statement = failed_connection
            .prepare(
                "SELECT job_id, attempt, stage_contract_digest, input_manifest_digest,
                        skill_list_digest
                 FROM jobs ORDER BY job_id, attempt",
            )
            .unwrap();
        statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, u32>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    let failed_contract_columns = failed_contracts();
    let mut failed_diagnostic_count = None;
    let mut failed_previous_derivation: Option<Vec<u8>> = None;
    for _ in 0..5 {
        let loaded = load_claim_facts(&failed_connection, &failed_facts.claim.id).unwrap();
        let git = facts_git_for_test(&loaded);
        let derivation =
            thala_domain::next_step::derive_next_step(&loaded, &git, &DeterministicFallback);
        let serialized = serde_json::to_vec(&derivation).unwrap();
        let thala_domain::next_step::Derivation::Continue(step) = derivation else {
            panic!("#501 fail-evidence facts keep a usable next step")
        };
        assert!(step.trace.definitions.ok);
        assert!(step.trace.criteria.iter().any(|criterion| {
            criterion.id == AcceptanceCriterionId::from("AC-1")
                && matches!(
                    &criterion.verdict,
                    thala_domain::next_step::CriterionVerdict::Failed { .. }
                )
        }));
        assert!(step.actions().iter().any(|action| matches!(
            action,
            thala_domain::next_step::NextAction::Blocked {
                reason: thala_domain::next_step::BlockedReason::JobRecoveryBlocked(
                    FailureClass::ExecutorConfig
                )
            }
        )));
        assert!(!step.actions().iter().any(|action| matches!(
            action,
            thala_domain::next_step::NextAction::ReadyJob(job) if job.stage == review_stage.id
        )));
        assert_eq!(loaded.observed_seq, failed_observed_seq);
        assert_eq!(loaded.jobs.len(), failed_jobs_len);
        assert_eq!(loaded.evidence.len(), failed_evidence_len);
        assert_eq!(failed_contracts(), failed_contract_columns);
        let count = step.diagnostics.len();
        if let Some(previous) = failed_diagnostic_count {
            assert_eq!(count, previous, "fail-evidence diagnostics stay stable");
        }
        failed_diagnostic_count = Some(count);
        if let Some(previous) = &failed_previous_derivation {
            assert_eq!(
                &serialized, previous,
                "five fail-evidence store derives serialize byte-for-byte equally"
            );
        }
        failed_previous_derivation = Some(serialized);
    }
    let failed_jobs_count_after: i64 = failed_connection
        .query_row("SELECT count(*) FROM jobs", [], |row| row.get(0))
        .unwrap();
    let failed_evidence_count_after: i64 = failed_connection
        .query_row("SELECT count(*) FROM evidence", [], |row| row.get(0))
        .unwrap();
    assert_eq!(failed_jobs_count_after, failed_jobs_count);
    assert_eq!(failed_evidence_count_after, failed_evidence_count);
    assert_eq!(failed_contracts(), failed_contract_columns);
}

#[test]
fn c4_1302_store_rejects_accepted_history_only_evidence() {
    use std::collections::BTreeMap;
    use thala_domain::job::{InputManifest, Shell};
    use thala_domain::persona::Persona;
    use thala_testkit::builders::reviewer_model;

    let connection = open_fixture_in_memory().unwrap();
    let facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("c4-store-runtime-pin-tree", "T0")
        .build();
    let facts = write_claim_facts_fixture(&connection, &facts).unwrap();
    let source = facts.candidates[0].clone();
    let unit_pin = facts
        .plan
        .as_ref()
        .unwrap()
        .gate_pins
        .iter()
        .find(|pin| pin.gate == thala_domain::ids::GateId::from("unit"))
        .unwrap()
        .identity();
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == thala_domain::ids::StageId::from("unit-gate"))
        .unwrap()
        .clone();
    let expected = thala_domain::ids::BuildId::of_candidate(&source.identity);
    let thala_domain::candidate::CandidateIdentity::Git {
        base, work_diff, ..
    } = &source.identity
    else {
        unreachable!("M2 development candidate has a Git identity")
    };
    let wrong_build = thala_domain::ids::BuildId::of_candidate(&CandidateIdentity::Git {
        tree: TreeId::from("c4-store-runtime-pin-wrong-tree"),
        base: base.clone(),
        work_diff: work_diff.clone(),
    });
    let original = facts
        .evidence
        .iter()
        .find(|evidence| {
            evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-1"))
        })
        .unwrap()
        .clone();
    let runtime = RuntimeEnvelope {
        runtime_instance_id: "c4-store-runtime-pin-runtime".into(),
        pid: 1302,
        process_start_time: 1303,
        process_group_id: 1304,
        nonce: "c4-store-runtime-pin-nonce".into(),
    };
    let job_ref = JobRef {
        job: JobId::from("c4-store-runtime-pin-job"),
        attempt: 1,
    };
    let input = InputManifest {
        skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
        required_skill_digests: stage.required_skill_digests.clone(),
        seed_inputs: BTreeMap::new(),
        candidate_input: Some(source.id.clone()),
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: Some(expected),
        child_inputs: BTreeMap::new(),
    };
    let job = Job {
        r#ref: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona: Persona::Reviewer,
        agent_model: reviewer_model(),
        shell: Shell::Bash,
        stage_contract_digest: stage.contract_digest(),
        input: input.clone(),
        reservation: ReservationId::from("c4-store-runtime-pin-reservation"),
        generation: 1,
        state: JobState::Launched(runtime.clone()),
        last_runtime_envelope: Some(runtime.clone()),
        current: true,
    };
    thala_store::write::insert_job(&connection, &job).unwrap();
    let result = JobResult {
        binding: JobResultBinding {
            job: job_ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: input.digest(),
            runtime_instance_id: runtime.runtime_instance_id,
            resolved_agent_model: job.agent_model.clone(),
            actual_build: Some(wrong_build),
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::json!({"target":expected.0.to_string()}),
        },
        used_skills: Vec::new(),
        result_seq: Seq(facts.observed_seq.0 + 1),
        terminal_exit: Some(0),
    };
    assert_eq!(
        thala_store::write::accept_job_result(&connection, &job, &result).unwrap(),
        thala_domain::job::ResultAcceptance::HistoryOnly(vec![
            thala_domain::job::BindingMismatch::BuildId
        ])
    );
    let mut pending = original;
    pending.id = EvidenceId::from("c4-store-runtime-pin-history-only");
    pending.origin = job_ref;
    pending.producer = EvidenceProducer::Gate { identity: unit_pin };
    pending.accepted = false;
    thala_store::write::insert_evidence(&connection, &pending).unwrap();

    let before: (i64, Option<i64>) = connection
        .query_row(
            "SELECT accepted, accepted_seq FROM evidence WHERE evidence_id = ?1",
            [pending.id.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(before, (0, None));
    let error = thala_store::write::accept_evidence(&connection, &pending.id)
        .expect_err("production accept_evidence must reject a history-only origin result");
    assert!(matches!(
        &error,
        StoreError::InvalidData(message)
            if message == "evidence 的來源 job 沒有已套用且成功（terminal exit 0）的結果"
    ));
    let after: (i64, Option<i64>) = connection
        .query_row(
            "SELECT accepted, accepted_seq FROM evidence WHERE evidence_id = ?1",
            [pending.id.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(after, before);

    let err = connection
        .execute(
            "UPDATE evidence SET accepted = 1, accepted_seq = 999 WHERE evidence_id = ?1",
            [pending.id.as_ref()],
        )
        .expect_err("the SQL guard also rejects direct acceptance of a history-only result");
    let sqlite_error = err
        .sqlite_error()
        .expect("history-only accepted flag is rejected by the SQLite trigger");
    assert_eq!(
        sqlite_error.code,
        rusqlite::ffi::ErrorCode::ConstraintViolation
    );
    assert_eq!(
        sqlite_error.extended_code,
        rusqlite::ffi::SQLITE_CONSTRAINT_TRIGGER
    );

    let successful_ref = JobRef {
        job: JobId::from("c4-store-runtime-pin-success-job"),
        attempt: 1,
    };
    let successful_runtime = RuntimeEnvelope {
        runtime_instance_id: "c4-store-runtime-pin-success-runtime".into(),
        pid: 1305,
        process_start_time: 1306,
        process_group_id: 1307,
        nonce: "c4-store-runtime-pin-success-nonce".into(),
    };
    let successful_job = Job {
        r#ref: successful_ref.clone(),
        reservation: ReservationId::from("c4-store-runtime-pin-success-reservation"),
        state: JobState::Launched(successful_runtime.clone()),
        last_runtime_envelope: Some(successful_runtime.clone()),
        current: true,
        ..job
    };
    thala_store::write::insert_job(&connection, &successful_job).unwrap();
    let successful_result = JobResult {
        binding: JobResultBinding {
            job: successful_ref.clone(),
            stage_contract_digest: successful_job.stage_contract_digest,
            input_manifest_digest: successful_job.input.digest(),
            runtime_instance_id: successful_runtime.runtime_instance_id,
            resolved_agent_model: successful_job.agent_model.clone(),
            actual_build: Some(expected),
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::json!({"target":"unneeded"}),
        },
        used_skills: Vec::new(),
        result_seq: Seq(facts.observed_seq.0 + 2),
        terminal_exit: Some(0),
    };
    assert_eq!(
        thala_store::write::accept_job_result(&connection, &successful_job, &successful_result)
            .unwrap(),
        thala_domain::job::ResultAcceptance::Applied
    );
    let mut successful_evidence = pending;
    successful_evidence.id = EvidenceId::from("c4-store-runtime-pin-applied-evidence");
    successful_evidence.origin = successful_ref;
    thala_store::write::insert_evidence(&connection, &successful_evidence).unwrap();
    thala_store::write::accept_evidence(&connection, &successful_evidence.id)
        .expect("matching actual build can be accepted through production API");
    let accepted: (i64, Option<i64>) = connection
        .query_row(
            "SELECT accepted, accepted_seq FROM evidence WHERE evidence_id = ?1",
            [successful_evidence.id.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(accepted.0, 1);
    assert!(accepted.1.is_some());
}

#[test]
fn c4_1289_store_acceptance_checks_gate_surfaces() {
    use std::collections::BTreeMap;
    use thala_domain::candidate::Surface;
    use thala_domain::digest::Digest;

    for (suffix, surfaces, missing_surface, should_accept) in [
        ("empty", BTreeMap::new(), Some(Surface::Base), false),
        (
            "missing_integration_tree",
            BTreeMap::from([(Surface::Base, Digest::of("surface-base"))]),
            Some(Surface::IntegrationTree),
            false,
        ),
        (
            "missing_base",
            BTreeMap::from([(
                Surface::IntegrationTree,
                Digest::of("surface-integration-tree"),
            )]),
            Some(Surface::Base),
            false,
        ),
        (
            "complete",
            BTreeMap::from([
                (
                    Surface::IntegrationTree,
                    Digest::of("surface-integration-tree"),
                ),
                (Surface::Base, Digest::of("surface-base")),
            ]),
            None,
            true,
        ),
    ] {
        let connection = open_fixture_in_memory().unwrap();
        let mut input = ClaimFactsBuilder::development_m2()
            .accepted_candidate("c4-1289-store-surface-tree", "T0")
            .build();
        input
            .gates
            .iter_mut()
            .find(|gate| gate.id == thala_domain::ids::GateId::from("integration"))
            .unwrap()
            .evidence_surfaces = BTreeSet::from([Surface::IntegrationTree, Surface::Base]);
        let facts = write_claim_facts_fixture(&connection, &input).unwrap();
        let integration_gate = facts
            .gates
            .iter()
            .find(|gate| gate.id == thala_domain::ids::GateId::from("integration"))
            .unwrap();
        let mut evidence = facts.evidence[0].clone();
        evidence.id = EvidenceId::from(format!("c4-1289-store-{suffix}"));
        evidence.producer = EvidenceProducer::Gate {
            identity: integration_gate.identity(),
        };
        evidence.criteria = BTreeSet::from([AcceptanceCriterionId::from("AC-3")]);
        evidence.required_surfaces = surfaces;
        evidence.verdict = EvidenceVerdict::Pass;
        insert_origin_result(
            &connection,
            &facts,
            &mut evidence,
            &format!("c4-1289-{suffix}"),
            JobOutcome::Completed {
                payload: serde_json::json!({"integration":"pass"}),
            },
            Some(0),
        );
        thala_store::write::insert_evidence(&connection, &evidence).unwrap();

        let result = thala_store::write::accept_evidence(&connection, &evidence.id);
        let accepted: (i64, Option<i64>) = connection
            .query_row(
                "SELECT accepted, accepted_seq FROM evidence WHERE evidence_id = ?1",
                [evidence.id.as_ref()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        if should_accept {
            result.expect("complete gate surfaces are accepted by production API");
            assert_eq!(accepted.0, 1);
            assert!(accepted.1.is_some());
        } else {
            let missing_surface = missing_surface.unwrap();
            assert!(matches!(
                &result,
                Err(StoreError::InvalidData(message))
                    if message.contains(&format!("surface：{missing_surface:?}"))
            ));
            assert_eq!(accepted, (0, None));
        }
    }
}

#[test]
fn c4_380_store_adopt_plan_checks_automated_gate_pin() {
    use thala_domain::ids::{GateId, GateRevision};

    for (suffix, unresolved) in [("missing_revision", true), ("pinned_revision", false)] {
        let mut input = ClaimFactsBuilder::development_m2()
            .accepted_candidate(&format!("c4-380-adopt-{suffix}"), "T0")
            .build();
        let plan = input.plan.as_mut().unwrap();
        let unit_pin = plan
            .gate_pins
            .iter_mut()
            .find(|pin| pin.gate == GateId::from("unit"))
            .expect("development plan pins the ordinary unit gate");
        assert!(
            !input
                .gates
                .iter()
                .find(|gate| gate.id == GateId::from("unit"))
                .unwrap()
                .ship_required
        );
        if unresolved {
            unit_pin.revision = GateRevision(2);
        }

        let connection = open_fixture_in_memory().unwrap();
        let facts = write_claim_facts_fixture(&connection, &input).unwrap();
        let plan = facts.plan.as_ref().unwrap();
        let decision = plan_adoption_decision(
            &facts.claim.id,
            plan,
            &format!("c4-380-adopt-{suffix}-decision"),
            None,
            1_000,
        );
        thala_store::write::insert_decision(&connection, &decision).unwrap();

        let result = thala_store::write::adopt_plan(
            &connection,
            &plan.id,
            plan.revision,
            &decision.id,
            &|_| true,
        );
        if unresolved {
            assert!(matches!(
                result,
                Err(StoreError::InvalidData(message))
                    if message.contains("GatePinUnresolved")
            ));
            assert_plan_revision_remains_unadopted(&connection, plan);
        } else {
            result.expect("the pinned ordinary automated gate permits plan adoption");
            let adopted: Option<String> = connection
                .query_row(
                    "SELECT adopted_decision_id FROM plans WHERE plan_id = ?1 AND revision = ?2",
                    rusqlite::params![plan.id.as_ref(), plan.revision],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(adopted.as_deref(), Some(decision.id.as_ref()));
        }
    }
}
