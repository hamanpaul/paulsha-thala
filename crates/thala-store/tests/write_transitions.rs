use std::collections::BTreeSet;

use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};
use thala_domain::candidate::{
    AcceptanceRecord, Candidate, CandidateChecks, CandidateIdentity, CandidateOrigin, Lineage,
};
use thala_domain::decision::{Decision, DecisionKind, FinalApproval};
use thala_domain::digest::Digest;
use thala_domain::evidence::{
    Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict, Provenance,
};
use thala_domain::git_operation::{
    GitOperation, GitOperationFailure, GitOperationKind, GitOperationResult,
};
use thala_domain::ids::{
    AcceptanceCriterionId, BudgetId, ClaimId, DecisionId, EvidenceId, JobId, JudgmentId,
    LedgerEntryId, OperationId, ReservationId, Seq, ShipCandidateId, TreeId, WorkDiffId,
};
use thala_domain::job::{
    Job, JobOutcome, JobRef, JobResult, JobResultBinding, JobState, RuntimeEnvelope,
};
use thala_domain::judgment::{
    Judgment, JudgmentInput, JudgmentOutcome, JudgmentPoint, JudgmentReply, JudgmentRequest,
    QualificationKey,
};
use thala_domain::merge_queue::{MergeQueueEvent, MergeQueueKey};
use thala_domain::ports::DeterministicFallback;
use thala_store::connection::{open_in_memory, StoreError};
use thala_store::facts::{
    load_claim_facts, load_decisions, load_git_operations, load_job_results, load_ledger,
};
use thala_testkit::builders::{facts_git_for_test, write_claim_facts_fixture, ClaimFactsBuilder};

fn seeded_facts() -> (
    thala_store::connection::Connection,
    thala_domain::facts::ClaimFacts,
) {
    let connection = open_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &ClaimFactsBuilder::scenario_a()).unwrap();
    (connection, facts)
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
    thala_store::write::adopt_plan(connection, &plan.id, plan.revision, &decision.id).unwrap();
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
    thala_store::write::adopt_plan(&connection, &plan.id, plan.revision, &decision.id).unwrap();
    assert!(matches!(
        thala_store::write::adopt_plan(&connection, &plan.id, plan.revision, &decision.id),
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
fn changed_gate_pin_invalidates_only_its_launched_gate_jobs() {
    let (connection, facts) = seeded_facts();
    let old_plan = facts.plan.as_ref().unwrap().clone();
    let changed_gate_job = launched_stage_job(&facts, "unit-gate", "job-unit-gate-stale");
    let unaffected_gate_job =
        launched_stage_job(&facts, "integration-gate", "job-integration-gate-current");
    thala_store::write::insert_job(&connection, &changed_gate_job).unwrap();
    thala_store::write::insert_job(&connection, &unaffected_gate_job).unwrap();
    insert_plan_adoption(&connection, &old_plan, "decision-adopt-plan-v1", 120);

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
    let (connection, facts) = seeded_facts();
    let operation = GitOperation {
        id: OperationId::from("operation-result"),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::Archive,
        expected_source: None,
        expected_target: None,
        strategy: None,
        expected_result: None,
        ship_candidate: None,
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
    let connection = open_in_memory().unwrap();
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
    let connection = open_in_memory().unwrap();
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
    let connection = open_in_memory().unwrap();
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
