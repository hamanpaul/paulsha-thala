use thala_domain::authorization::{AgentModel, IndependenceRequirement};
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};
use thala_domain::candidate::{CandidateIdentity, CandidateOrigin, CandidateRefRecord};
use thala_domain::decision::{Decision, DecisionKind};
use thala_domain::git_operation::{
    ExpectedResult, GitOperation, GitOperationKind, GitOperationResult,
};
use thala_domain::ids::{
    BranchName, BudgetId, BuildId, CandidateId, ChildName, CommitId, DecisionId, GateRevision,
    JobId, LedgerEntryId, NonEmptyString, OperationId, RepoId, ReservationId, Seq, StageId, TreeId,
    WorktreeId,
};
use thala_domain::job::{
    JobOutcome, JobRef, JobResult, JobResultBinding, JobState, RuntimeEnvelope,
};
use thala_domain::next_step::derive_next_step;
use thala_domain::ports::{DeterministicFallback, GitHistoryPort};
use thala_domain::resource::SubscriptionAvailability;
use thala_domain::ship_candidate::{MergeStrategy, ShipCandidate, TargetTip};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_domain::worktree::{
    worktree_cleanup, worktree_condition, WorktreeEvent, WorktreeIntent, WorktreeOutcome,
    WorktreeReason, WorktreeRecord,
};
use thala_store::connection::{open_fixture_in_memory, StoreError};
use thala_store::facts::load_claim_facts;
use thala_testkit::builders::{
    assert_both_paths, facts_git_for_test, reviewer_model, write_claim_facts_fixture,
    ClaimFactsBuilder,
};

fn assert_materialized_facts(facts: thala_domain::facts::ClaimFacts) {
    let connection = open_fixture_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &facts).unwrap();

    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert_eq!(loaded.observed_seq, facts.observed_seq);
    assert_eq!(loaded.spec_latest_version, facts.spec_latest_version);
    assert_eq!(loaded.latest_spec, facts.latest_spec);
    assert_eq!(
        loaded.authorization_latest_version,
        facts.authorization_latest_version
    );
    assert_eq!(loaded.latest_authorization, facts.latest_authorization);
    assert_eq!(loaded.children, facts.children);
    assert_eq!(loaded.merge_queue, facts.merge_queue);
    assert_eq!(
        loaded.resources.subscriptions,
        facts.resources.subscriptions
    );
    assert_eq!(
        loaded.resources.api_budget_remaining,
        facts.resources.api_budget_remaining
    );
    assert_eq!(
        loaded.resources.running_jobs_global,
        facts.resources.running_jobs_global
    );
    assert_eq!(
        loaded.resources.running_jobs_per_subscription,
        facts.resources.running_jobs_per_subscription
    );
    assert_eq!(
        loaded.resources.workspace_capacity,
        loaded
            .authorization
            .max_concurrent_jobs_global
            .saturating_sub(loaded.resources.running_jobs_global)
    );
    assert_eq!(loaded.jobs, facts.jobs);
    assert_eq!(loaded.evidence, facts.evidence);
    assert_eq!(loaded.ledger, facts.ledger);
    assert_eq!(loaded.git_operations, facts.git_operations);
    assert_eq!(
        loaded.cleanup_candidate_references,
        facts.cleanup_candidate_references
    );

    let git = facts_git_for_test(&loaded);
    let store_derivation = derive_next_step(&loaded, &git, &DeterministicFallback);
    let testkit_derivation = assert_both_paths(&facts, &DeterministicFallback);
    assert_eq!(store_derivation, testkit_derivation);
}

#[test]
fn store_assembles_claim_facts_for_scenarios_a_b_and_c() {
    let a = ClaimFactsBuilder::scenario_a();
    let b = ClaimFactsBuilder::scenario_b();
    let mut c = ClaimFactsBuilder::scenario_c();
    c.budgets.push(
        Budget::new(
            BudgetId::from("facts-assembly-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(c.claim.id.clone()),
            Units(40),
        )
        .unwrap(),
    );
    c.ledger.push(LedgerEntry {
        id: LedgerEntryId::from("facts-assembly-estimate"),
        budget: BudgetId::from("facts-assembly-budget"),
        reservation: ReservationId::from("facts-assembly-reservation"),
        kind: LedgerKind::Estimate,
        amount: Units(12),
        job: None,
        settlement_key: None,
        seq: Seq(98),
    });
    c.git_operations.push(GitOperation {
        id: OperationId::from("facts-assembly-git-operation"),
        claim: c.claim.id.clone(),
        kind: GitOperationKind::Archive,
        expected_source: None,
        expected_target: None,
        strategy: None,
        expected_result: None,
        ship_candidate: None,
        candidate: None,
        child_candidate: None,
        requested_seq: Seq(99),
        result: None,
    });
    for facts in [a, b, c] {
        assert_materialized_facts(facts);
    }
}

#[test]
fn m2_adv_16_sqlite_facts_keep_accepted_output_without_candidate_ref() {
    let mut facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("adv16-store-tree", "T0")
        .build();
    let candidate = facts.candidates.last().unwrap().clone();
    let job_ref = match &candidate.lineage.origin {
        thala_domain::candidate::CandidateOrigin::JobOutput(job) => job.clone(),
        _ => panic!("fixture candidate comes from a builder job"),
    };
    let job = facts
        .jobs
        .iter_mut()
        .find(|job| job.r#ref == job_ref)
        .unwrap();
    job.last_runtime_envelope = Some(thala_domain::job::RuntimeEnvelope {
        runtime_instance_id: "old-runtime".into(),
        pid: 10,
        process_start_time: 20,
        process_group_id: 30,
        nonce: "nonce".into(),
    });
    let worktree = WorktreeRecord {
        intent: WorktreeIntent {
            id: WorktreeId(format!("{}@{}", job_ref.job, job_ref.attempt)),
            job: job_ref,
            claim: facts.claim.id.clone(),
            path: "tmp/adv16-worktree".into(),
            branch: None,
            temp_ref: None,
        },
        events: vec![
            (Seq(facts.observed_seq.0 + 10), WorktreeEvent::Intended),
            (Seq(facts.observed_seq.0 + 11), WorktreeEvent::Created),
        ],
    };
    facts.worktrees.push(worktree.clone());

    let connection = open_fixture_in_memory().unwrap();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    let mut loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    loaded.current_runtime_instance_id = "current-runtime".into();
    let loaded_worktree = loaded
        .worktrees
        .iter()
        .find(|record| record.intent.id == worktree.intent.id)
        .unwrap();
    let condition = worktree_condition(&loaded, loaded_worktree);
    assert!(condition.process_exited);
    assert!(condition.terminal_collected);
    assert!(!condition.output_preserved);
    assert!(condition.not_referenced);
    assert_eq!(
        worktree_cleanup(loaded_worktree, &condition),
        WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::OutputNotPreserved]
        }
    );
    assert!(loaded.candidate_refs.is_empty());
}

fn worktree_for_candidate(
    facts: &mut thala_domain::facts::ClaimFacts,
    candidate: &thala_domain::candidate::Candidate,
    key: &str,
) -> WorktreeRecord {
    let thala_domain::candidate::CandidateOrigin::JobOutput(job_ref) = &candidate.lineage.origin
    else {
        panic!("fixture candidate comes from a builder job")
    };
    facts
        .jobs
        .iter_mut()
        .find(|job| job.r#ref == *job_ref)
        .unwrap()
        .last_runtime_envelope = Some(RuntimeEnvelope {
        runtime_instance_id: "old-runtime".into(),
        pid: 10,
        process_start_time: 20,
        process_group_id: 30,
        nonce: format!("nonce-{key}"),
    });
    WorktreeRecord {
        intent: WorktreeIntent {
            id: WorktreeId(format!("{}@{}", job_ref.job, job_ref.attempt)),
            job: job_ref.clone(),
            claim: facts.claim.id.clone(),
            path: format!("tmp/adv16-{key}"),
            branch: None,
            temp_ref: None,
        },
        events: vec![
            (Seq(facts.observed_seq.0 + 10), WorktreeEvent::Intended),
            (Seq(facts.observed_seq.0 + 11), WorktreeEvent::Created),
        ],
    }
}

fn worktree_for_job_ref(
    facts: &mut thala_domain::facts::ClaimFacts,
    job_ref: &JobRef,
    key: &str,
) -> WorktreeRecord {
    facts
        .jobs
        .iter_mut()
        .find(|job| job.r#ref == *job_ref)
        .unwrap()
        .last_runtime_envelope = Some(RuntimeEnvelope {
        runtime_instance_id: "old-runtime".into(),
        pid: 10,
        process_start_time: 20,
        process_group_id: 30,
        nonce: format!("nonce-{key}"),
    });
    WorktreeRecord {
        intent: WorktreeIntent {
            id: WorktreeId(format!("{}@{}", job_ref.job, job_ref.attempt)),
            job: job_ref.clone(),
            claim: facts.claim.id.clone(),
            path: format!("tmp/adv29-{key}"),
            branch: None,
            temp_ref: None,
        },
        events: vec![
            (Seq(facts.observed_seq.0 + 10), WorktreeEvent::Intended),
            (Seq(facts.observed_seq.0 + 11), WorktreeEvent::Created),
        ],
    }
}

fn add_live_candidate_ref(
    facts: &mut thala_domain::facts::ClaimFacts,
    candidate: &thala_domain::candidate::Candidate,
    key: &str,
) {
    let CandidateIdentity::Git { tree, .. } = &candidate.identity else {
        panic!("fixture candidate is Git")
    };
    let operation_id = OperationId::from(format!("adv16-ref-{key}"));
    let source_commit = facts_git_for_test(facts)
        .commit_of_candidate(&candidate.identity)
        .unwrap();
    facts.git_operations.push(GitOperation {
        id: operation_id.clone(),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: Some(source_commit),
        expected_target: None,
        strategy: None,
        expected_result: Some(ExpectedResult::ResultTree(tree.clone())),
        ship_candidate: None,
        candidate: Some(candidate.id.clone()),
        child_candidate: None,
        requested_seq: Seq(facts.observed_seq.0 + 20),
        result: Some(GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: None,
            archive: None,
            completed_seq: Seq(facts.observed_seq.0 + 21),
        }),
    });
    facts.candidate_refs.push(CandidateRefRecord {
        claim: facts.claim.id.clone(),
        candidate: candidate.id.clone(),
        ref_name: format!("refs/thala/candidates/{}/{}", facts.claim.id, candidate.id),
        created_by: operation_id,
        recycled_by: None,
        retain_until_unix: None,
    });
}

fn check_loaded_worktree_outcome(
    connection: &rusqlite::Connection,
    claim: &thala_domain::ids::ClaimId,
    worktree_id: &WorktreeId,
    expected: WorktreeOutcome,
) -> thala_domain::facts::ClaimFacts {
    let mut loaded = load_claim_facts(connection, claim).unwrap();
    loaded.current_runtime_instance_id = "current-runtime".into();
    let worktree = loaded
        .worktrees
        .iter()
        .find(|record| &record.intent.id == worktree_id)
        .unwrap();
    let condition = worktree_condition(&loaded, worktree);
    assert_eq!(worktree_cleanup(worktree, &condition), expected);
    loaded
}

#[test]
fn m2_adv_16_sqlite_live_candidate_ref_allows_worktree_cleanup() {
    let mut facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("adv16-ref-tree", "T0")
        .build();
    let candidate = facts.candidates.last().unwrap().clone();
    let worktree = worktree_for_candidate(&mut facts, &candidate, "live-ref");
    facts.worktrees.push(worktree.clone());
    add_live_candidate_ref(&mut facts, &candidate, "live");
    let connection = open_fixture_in_memory().unwrap();
    write_claim_facts_fixture(&connection, &facts).unwrap();

    let loaded = check_loaded_worktree_outcome(
        &connection,
        &facts.claim.id,
        &worktree.intent.id,
        WorktreeOutcome::Delete,
    );
    assert_eq!(loaded.candidate_refs.len(), 1);
    assert_eq!(loaded.candidate_refs[0].candidate, candidate.id);
}

#[test]
fn m2_adv_16_sqlite_candidate_not_retained_allows_unaccepted_output_cleanup() {
    let mut facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("adv16-not-retained-tree", "T0")
        .build();
    let candidate = facts.candidates.last_mut().unwrap();
    candidate.accepted = None;
    let candidate = candidate.clone();
    facts.evidence.clear();
    let worktree = worktree_for_candidate(&mut facts, &candidate, "not-retained");
    facts.worktrees.push(worktree.clone());
    let thala_domain::candidate::CandidateOrigin::JobOutput(job) = &candidate.lineage.origin else {
        panic!("fixture candidate comes from a builder job")
    };
    facts.decisions.push(Decision {
        id: DecisionId::from("adv16-not-retained-decision"),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::CandidateNotRetained {
            commit: CommitId::from("adv16-discarded-commit"),
            job: job.clone(),
            reason: NonEmptyString::new("candidate rejected").unwrap(),
        },
        seq: Seq(facts.observed_seq.0 + 15),
    });
    let connection = open_fixture_in_memory().unwrap();
    write_claim_facts_fixture(&connection, &facts).unwrap();

    let loaded = check_loaded_worktree_outcome(
        &connection,
        &facts.claim.id,
        &worktree.intent.id,
        WorktreeOutcome::Delete,
    );
    assert!(loaded.candidate_refs.is_empty());
    assert!(loaded.decisions.iter().any(|decision| matches!(
        decision.kind,
        DecisionKind::CandidateNotRetained { job: ref decision_job, .. } if decision_job == job
    )));
}

#[test]
fn m2_adv_29_sqlite_conflict_resolution_output_tracks_accepted_job_and_reference() {
    fn prepared() -> (
        thala_domain::facts::ClaimFacts,
        thala_domain::candidate::Candidate,
        JobRef,
        WorktreeRecord,
    ) {
        let mut facts = ClaimFactsBuilder::development_m2()
            .accepted_candidate("adv29-conflict-tree", "T0")
            .build();
        let candidate = facts.candidates.last().unwrap().clone();
        let producer = candidate
            .accepted
            .as_ref()
            .and_then(|accepted| accepted.by_job.clone())
            .expect("accepted candidate records producer job");
        facts
            .candidates
            .iter_mut()
            .find(|candidate_row| candidate_row.id == candidate.id)
            .unwrap()
            .lineage
            .origin = CandidateOrigin::ConflictResolution {
            from: candidate.id.clone(),
            ship_candidate: thala_domain::ids::ShipCandidateId::from("adv29-ship"),
        };
        let worktree = worktree_for_job_ref(&mut facts, &producer, "conflict");
        facts.worktrees.push(worktree.clone());
        (facts, candidate, producer, worktree)
    }

    let (facts, candidate, _, worktree) = prepared();
    let connection = open_fixture_in_memory().unwrap();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    let loaded = check_loaded_worktree_outcome(
        &connection,
        &facts.claim.id,
        &worktree.intent.id,
        WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::OutputNotPreserved],
        },
    );
    assert!(loaded.candidate_refs.is_empty());
    assert_eq!(loaded.candidates[0].id, candidate.id);

    let (mut facts, candidate, producer, worktree) = prepared();
    add_live_candidate_ref(&mut facts, &candidate, "conflict-live");
    let review_stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("review"))
        .unwrap()
        .clone();
    let mut current = facts.jobs[0].clone();
    current.r#ref = JobRef {
        job: JobId::from("adv29-current-reviewer"),
        attempt: 1,
    };
    current.stage = review_stage.id.clone();
    current.persona = thala_domain::persona::Persona::Reviewer;
    current.stage_contract_digest = review_stage.contract_digest();
    current.reservation = ReservationId::from("adv29-current-reviewer-reservation");
    current.input.candidate_input = Some(candidate.id.clone());
    current.input.ship_candidate_input = None;
    current.input.expected_build = Some(BuildId::of_candidate(&candidate.identity));
    current.current = true;
    let current_runtime = RuntimeEnvelope {
        runtime_instance_id: "adv29-current-runtime".into(),
        pid: 31,
        process_start_time: 32,
        process_group_id: 33,
        nonce: "adv29-current-nonce".into(),
    };
    current.state = JobState::Launched(current_runtime.clone());
    current.last_runtime_envelope = Some(current_runtime);
    facts.jobs.push(current);
    assert_eq!(worktree.intent.job, producer);

    let connection = open_fixture_in_memory().unwrap();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    let loaded = check_loaded_worktree_outcome(
        &connection,
        &facts.claim.id,
        &worktree.intent.id,
        WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::StillReferenced],
        },
    );
    assert_eq!(loaded.candidate_refs.len(), 1);
    assert_eq!(loaded.candidate_refs[0].candidate, candidate.id);
}

#[test]
fn m2_adv_30_sqlite_builder_without_candidate_or_decision_keeps_worktree() {
    let mut facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("adv30-empty-output-tree", "T0")
        .build();
    let candidate = facts.candidates.last().unwrap().clone();
    let producer = match &candidate.lineage.origin {
        CandidateOrigin::JobOutput(job) => job.clone(),
        _ => panic!("fixture candidate comes from a builder job"),
    };
    facts.candidates.clear();
    facts.evidence.clear();
    let builder = facts
        .jobs
        .iter_mut()
        .find(|job| job.r#ref == producer)
        .expect("builder job remains in facts");
    assert_eq!(builder.persona, thala_domain::persona::Persona::Builder);
    builder.state = JobState::Terminal { collected: true };
    let worktree = worktree_for_job_ref(&mut facts, &producer, "empty-output");
    facts.worktrees.push(worktree.clone());

    let connection = open_fixture_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &facts).unwrap();
    let loaded = check_loaded_worktree_outcome(
        &connection,
        &facts.claim.id,
        &worktree.intent.id,
        WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::OutputNotPreserved],
        },
    );
    assert!(loaded.candidates.is_empty());
    assert!(!loaded.decisions.iter().any(|decision| matches!(
        &decision.kind,
        DecisionKind::CandidateNotRetained { job, .. } if job == &producer
    )));
    // §13.8 m2-adv-34：store 刪除防線與 domain 一致——沒有決定前，直接寫 Deleted 被拒。
    let refused = thala_store::write::append_worktree_event(
        &connection,
        &worktree.intent.id,
        &WorktreeEvent::Deleted,
    );
    let refused = refused.expect_err("builder worktree without disposition must not be deleted");
    assert!(
        refused.to_string().contains("CandidateNotRetained"),
        "deletion refused by the builder disposition guard: {refused}"
    );

    let not_retained = Decision {
        id: DecisionId::from("adv30-empty-output-not-retained"),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::CandidateNotRetained {
            commit: CommitId::from("adv30-empty-output-commit"),
            job: producer.clone(),
            reason: NonEmptyString::new("builder produced no candidate row").unwrap(),
        },
        seq: Seq(facts.observed_seq.0 + 1),
    };
    thala_store::write::insert_decision(&connection, &not_retained).unwrap();
    let loaded = check_loaded_worktree_outcome(
        &connection,
        &facts.claim.id,
        &worktree.intent.id,
        WorktreeOutcome::Delete,
    );
    assert!(loaded.decisions.iter().any(|decision| matches!(
        &decision.kind,
        DecisionKind::CandidateNotRetained { job, .. } if job == &producer
    )));
    thala_store::write::append_worktree_event(
        &connection,
        &worktree.intent.id,
        &WorktreeEvent::Deleted,
    )
    .expect("builder worktree with CandidateNotRetained can be deleted");
}

#[test]
fn m2_adv_34_sqlite_intent_only_builder_worktree_recycles_without_disposition() {
    // §13.8 m2-adv-34：只有 intended、從未建立目錄的 builder worktree 可直接回收意圖，不需要 CandidateNotRetained。
    let mut facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("adv34-intent-only-tree", "T0")
        .build();
    let candidate = facts.candidates.last().unwrap().clone();
    let producer = match &candidate.lineage.origin {
        CandidateOrigin::JobOutput(job) => job.clone(),
        _ => panic!("fixture candidate comes from a builder job"),
    };
    facts.candidates.clear();
    facts.evidence.clear();
    let mut worktree = worktree_for_job_ref(&mut facts, &producer, "intent-only");
    worktree.events.truncate(1);
    assert_eq!(worktree.events[0].1, WorktreeEvent::Intended);
    facts.worktrees.push(worktree.clone());

    let connection = open_fixture_in_memory().unwrap();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    thala_store::write::append_worktree_event(
        &connection,
        &worktree.intent.id,
        &WorktreeEvent::Deleted,
    )
    .expect("intent-only recycling stays allowed");
}

fn cross_claim_worktree_fixture(
    candidate_input: bool,
    ship_input: bool,
) -> (
    rusqlite::Connection,
    thala_domain::ids::ClaimId,
    WorktreeRecord,
    CandidateId,
    Option<ShipCandidate>,
) {
    let mut child = ClaimFactsBuilder::new("adv16-child-claim")
        .accepted_candidate("adv16-child-tree", "T0")
        .build();
    for snapshot in child.snapshots.values_mut() {
        *snapshot = Snapshot::new(
            snapshot.kind,
            Seq(snapshot.observed_seq.0 + 1),
            snapshot.body.clone(),
        )
        .unwrap();
    }
    let mut parent = ClaimFactsBuilder::development_m2().build();
    parent.workflow = serde_json::from_str(include_str!(
        "../../thala-domain/tests/fixtures/workflow/classify_children.json"
    ))
    .unwrap();
    parent.claim.workflow = parent.workflow.identity();
    parent.plan.as_mut().unwrap().workflow = parent.workflow.identity();
    let parent_id = parent.claim.id.clone();
    child.claim.root = parent_id.clone();
    child.claim.parent = Some(parent_id.clone());
    let child_candidate = child.candidates.last_mut().unwrap();
    if candidate_input || ship_input {
        child_candidate.accepted = None;
        child.evidence.clear();
    }
    let child_candidate = child_candidate.clone();
    let child_job_ref = match &child_candidate.lineage.origin {
        thala_domain::candidate::CandidateOrigin::JobOutput(job) => job.clone(),
        _ => panic!("fixture candidate comes from a builder job"),
    };
    if candidate_input || ship_input {
        child.decisions.push(Decision {
            id: DecisionId::from("adv16-cross-claim-not-retained"),
            claim: Some(child.claim.id.clone()),
            kind: DecisionKind::CandidateNotRetained {
                commit: CommitId::from("adv16-cross-claim-discarded"),
                job: child_job_ref,
                reason: NonEmptyString::new("unaccepted child output is explicitly discarded")
                    .unwrap(),
            },
            seq: Seq(child.observed_seq.0 + 15),
        });
    }

    let ship = ship_input.then(|| {
        ShipCandidate::new(
            parent_id.clone(),
            child_candidate.id.clone(),
            TargetTip {
                repo: parent.claim.repo.clone(),
                branch: parent.claim.target_branch.clone(),
                commit: CommitId::from("adv16-parent-ship-target"),
            },
            MergeStrategy::Squash,
            TreeId::from("adv16-parent-ship-tree"),
            None,
            Seq(parent.observed_seq.0 + 30),
        )
    });
    if candidate_input || ship_input {
        let mut parent_job = child.jobs[0].clone();
        let review = parent
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id == StageId::from("review"))
            .unwrap();
        parent_job.r#ref = JobRef {
            job: JobId::from(if ship_input {
                "adv16-parent-ship-integrator"
            } else {
                "adv16-parent-candidate-integrator"
            }),
            attempt: 1,
        };
        parent_job.claim = parent.claim.id.clone();
        parent_job.stage = review.id.clone();
        parent_job.persona = thala_domain::persona::Persona::Reviewer;
        parent_job.agent_model = reviewer_model();
        parent_job.stage_contract_digest = review.contract_digest();
        parent_job.input.skill_list_digest = parent.plan.as_ref().unwrap().skill_list_digest;
        parent_job.input.required_skill_digests = review.required_skill_digests.clone();
        parent_job.current = true;
        let runtime = RuntimeEnvelope {
            runtime_instance_id: "parent-runtime".into(),
            pid: 41,
            process_start_time: 42,
            process_group_id: 43,
            nonce: "parent-integrator".into(),
        };
        parent_job.state = JobState::Launched(runtime.clone());
        parent_job.last_runtime_envelope = Some(runtime);
        parent_job.reservation = ReservationId::from("adv16-parent-integrator-reservation");
        if let Some(ship) = &ship {
            parent_job.input.candidate_input = None;
            parent_job.input.ship_candidate_input = Some(ship.id.clone());
        } else {
            parent_job.input.candidate_input = Some(child_candidate.id.clone());
            parent_job.input.ship_candidate_input = None;
        }
        parent.jobs.push(parent_job);
    }

    let worktree = worktree_for_candidate(&mut child, &child_candidate, "cross-claim");
    child.worktrees.push(worktree.clone());
    if child_candidate.accepted.is_some() {
        add_live_candidate_ref(&mut child, &child_candidate, "cross-claim");
    }

    let connection = open_fixture_in_memory().unwrap();
    write_claim_facts_fixture(&connection, &parent).unwrap();
    write_claim_facts_fixture(&connection, &child).unwrap();
    connection
        .execute(
            "UPDATE claims SET child_name = ?1 WHERE claim_id = ?2",
            rusqlite::params![ChildName::from("child_a").as_ref(), child.claim.id.as_ref()],
        )
        .unwrap();
    if let Some(ship) = &ship {
        thala_store::write::insert_ship_candidate(&connection, ship).unwrap();
    }

    let parent_loaded = load_claim_facts(&connection, &parent_id).unwrap();
    assert_eq!(parent_loaded.children.len(), 1);
    assert_eq!(
        parent_loaded.children[0].terminal_candidate,
        child_candidate
            .accepted
            .as_ref()
            .map(|_| child_candidate.id.clone()),
        "SQLite ChildOutput row resolves to the accepted child candidate"
    );
    (
        connection,
        child.claim.id.clone(),
        worktree,
        child_candidate.id,
        ship,
    )
}

#[test]
fn m2_adv_16_sqlite_child_output_keeps_worktree() {
    let (connection, claim, worktree, candidate, _) = cross_claim_worktree_fixture(false, false);
    let loaded = check_loaded_worktree_outcome(
        &connection,
        &claim,
        &worktree.intent.id,
        WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::StillReferenced],
        },
    );
    assert!(loaded.cleanup_candidate_references.contains(&candidate));
}

#[test]
fn m2_adv_16_sqlite_current_candidate_input_keeps_unaccepted_output_worktree() {
    let (connection, claim, worktree, candidate, _) = cross_claim_worktree_fixture(true, false);
    let loaded = check_loaded_worktree_outcome(
        &connection,
        &claim,
        &worktree.intent.id,
        WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::StillReferenced],
        },
    );
    assert!(loaded.cleanup_candidate_references.contains(&candidate));
    let parent = load_claim_facts(
        &connection,
        &ClaimFactsBuilder::development_m2().build().claim.id,
    )
    .unwrap();
    assert_eq!(parent.children[0].terminal_candidate, None);
}

#[test]
fn m2_adv_16_sqlite_current_ship_candidate_input_keeps_worktree() {
    let (connection, claim, worktree, candidate, ship) = cross_claim_worktree_fixture(false, true);
    let ship = ship.unwrap();
    let loaded = check_loaded_worktree_outcome(
        &connection,
        &claim,
        &worktree.intent.id,
        WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::StillReferenced],
        },
    );
    assert!(loaded.cleanup_candidate_references.contains(&candidate));
    assert!(loaded.cleanup_candidate_references.contains(&ship.source));
    let parent = load_claim_facts(
        &connection,
        &ClaimFactsBuilder::development_m2().build().claim.id,
    )
    .unwrap();
    assert_eq!(parent.children[0].terminal_candidate, None);
}

#[test]
fn wp12b_r10_cross_claim_consumer_reference_ends_after_core_collection() {
    assert_cross_claim_consumer_reference_ends_after_core_collection(false);
}

#[test]
fn wp12b_r10_cross_claim_ship_consumer_reference_ends_after_core_collection() {
    assert_cross_claim_consumer_reference_ends_after_core_collection(true);
}

fn assert_cross_claim_consumer_reference_ends_after_core_collection(ship_input: bool) {
    let (connection, claim, worktree, candidate, ship) =
        cross_claim_worktree_fixture(!ship_input, ship_input);
    let reference = ship
        .as_ref()
        .map(|ship| ship.source.clone())
        .unwrap_or(candidate);

    let before_collection = check_loaded_worktree_outcome(
        &connection,
        &claim,
        &worktree.intent.id,
        WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::StillReferenced],
        },
    );
    assert!(
        before_collection
            .cleanup_candidate_references
            .contains(&reference),
        "an uncollected cross-claim consumer keeps its candidate referenced"
    );

    let parent = load_claim_facts(
        &connection,
        &ClaimFactsBuilder::development_m2().build().claim.id,
    )
    .unwrap();
    let consumer = parent
        .jobs
        .iter()
        .find(|job| {
            job.r#ref.job
                == JobId::from(if ship_input {
                    "adv16-parent-ship-integrator"
                } else {
                    "adv16-parent-candidate-integrator"
                })
        })
        .expect("cross-claim consumer job");
    let RuntimeEnvelope {
        runtime_instance_id,
        ..
    } = match &consumer.state {
        JobState::Launched(envelope) => envelope,
        state => panic!("consumer must be launched before collection: {state:?}"),
    };
    let result = JobResult {
        binding: JobResultBinding {
            job: consumer.r#ref.clone(),
            stage_contract_digest: consumer.stage_contract_digest,
            input_manifest_digest: consumer.input.digest(),
            runtime_instance_id: runtime_instance_id.clone(),
            resolved_agent_model: consumer.agent_model.clone(),
            actual_build: None,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::Value::Null,
        },
        used_skills: Vec::new(),
        result_seq: Seq(0),
        terminal_exit: Some(0),
    };
    thala_store::write::harvest_job_result(
        &connection,
        &thala_store::write::HarvestRecord {
            job: consumer.r#ref.clone(),
            result,
            isolation: thala_domain::job::JobIsolation::SameUidOptIn,
            candidate: None,
            evidence: None,
            settle: None,
            release: None,
            quota: None,
            quality: None,
        },
        2_000_000_000,
    )
    .expect("Core collects the cross-claim consumer");

    let loaded = check_loaded_worktree_outcome(
        &connection,
        &claim,
        &worktree.intent.id,
        WorktreeOutcome::Delete,
    );
    assert!(
        !loaded.cleanup_candidate_references.contains(&reference),
        "a collected cross-claim consumer no longer references its consumed candidate"
    );
}

#[test]
fn store_loads_latest_authorization_content_and_version() {
    let mut facts = ClaimFactsBuilder::t0();
    let mut latest = facts.authorization.clone();
    latest.version = 2;
    latest.max_concurrent_jobs_global = 3;
    facts.authorization_latest_version = 2;
    facts.latest_authorization = Some(latest.clone());
    let connection = open_fixture_in_memory().unwrap();
    let expected = write_claim_facts_fixture(&connection, &facts).unwrap();

    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert_eq!(loaded.authorization_latest_version, 2);
    assert_eq!(loaded.latest_authorization, Some(latest));
    assert_eq!(loaded.observed_seq, expected.observed_seq);
}

#[test]
fn store_loads_latest_spec_content_and_version() {
    let mut facts = ClaimFactsBuilder::t0();
    let mut latest = facts.spec.clone();
    latest.version = facts.spec.version + 1;
    latest.scope.push_str(" revised");
    facts.spec_latest_version = latest.version;
    facts.latest_spec = Some(latest.clone());
    let connection = open_fixture_in_memory().unwrap();
    let expected = write_claim_facts_fixture(&connection, &facts).unwrap();

    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert_eq!(loaded.spec, facts.spec, "claim pin remains the old spec");
    assert_eq!(loaded.spec_latest_version, latest.version);
    assert_eq!(loaded.latest_spec, Some(latest));
    assert_eq!(loaded.observed_seq, expected.observed_seq);
}

#[test]
fn missing_target_tip_snapshot_is_an_explicit_store_error() {
    let mut facts = ClaimFactsBuilder::t0();
    facts.snapshots.remove(&SnapshotKind::GitTargetTip);
    let connection = open_fixture_in_memory().unwrap();
    write_claim_facts_fixture(&connection, &facts).unwrap();

    let error = load_claim_facts(&connection, &facts.claim.id).unwrap_err();
    assert!(matches!(
        error,
        StoreError::InvalidData(message) if message.contains("目標分支 snapshot")
    ));
}

#[test]
fn target_tip_snapshot_selection_is_scoped_to_the_claim() {
    let connection = open_fixture_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &ClaimFactsBuilder::t0()).unwrap();
    let own_tip = facts.snapshots[&SnapshotKind::GitTargetTip].clone();
    for (repo, branch, commit, seq) in [
        ("other/repo", "main", "foreign-repo", 900),
        ("org/repo", "release", "foreign-branch", 901),
    ] {
        let snapshot = Snapshot::new(
            SnapshotKind::GitTargetTip,
            Seq(seq),
            SnapshotBody::GitTargetTip(TargetTip {
                repo: RepoId::from(repo),
                branch: BranchName::from(branch),
                commit: CommitId::from(commit),
            }),
        )
        .unwrap();
        thala_store::write::insert_snapshot(&connection, &snapshot).unwrap();
    }
    let own_pull_request = Snapshot::new(
        SnapshotKind::PullRequest,
        Seq(902),
        SnapshotBody::PullRequest {
            number: 78,
            head: CommitId::from("own-pr-head"),
            reviews: Vec::new(),
            comments: Vec::new(),
            state: "open".into(),
        },
    )
    .unwrap();
    thala_store::write::insert_snapshot(&connection, &own_pull_request).unwrap();
    let foreign_pull_request = Snapshot::new(
        SnapshotKind::PullRequest,
        Seq(903),
        SnapshotBody::PullRequest {
            number: 77,
            head: CommitId::from("foreign-pr-head"),
            reviews: Vec::new(),
            comments: Vec::new(),
            state: "open".into(),
        },
    )
    .unwrap();
    thala_store::write::insert_snapshot(&connection, &foreign_pull_request).unwrap();
    thala_store::write::insert_git_operation(
        &connection,
        &GitOperation {
            id: OperationId::from("claim-pull-request"),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::CreatePullRequest,
            expected_source: None,
            expected_target: None,
            strategy: None,
            expected_result: None,
            ship_candidate: None,
            candidate: None,
            child_candidate: None,
            requested_seq: Seq(904),
            result: Some(GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: None,
                pr_number: Some(78),
                archive: None,
                completed_seq: Seq(905),

                resync: None,
            }),
        },
    )
    .unwrap();

    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert_eq!(
        loaded.snapshots.get(&SnapshotKind::GitTargetTip),
        Some(&own_tip)
    );
    assert_eq!(loaded.merge_queue.current_tip, CommitId::from("T0"));
    assert!(matches!(
        loaded
            .snapshots
            .get(&SnapshotKind::PullRequest)
            .map(|snapshot| &snapshot.body),
        Some(SnapshotBody::PullRequest { number: 78, .. })
    ));
}

#[test]
fn store_does_not_infer_current_runtime_instance_from_historical_jobs() {
    let connection = open_fixture_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &ClaimFactsBuilder::t0()).unwrap();

    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert!(loaded.current_runtime_instance_id.is_empty());
}

#[test]
fn workspace_capacity_from_worktrees() {
    let mut facts = ClaimFactsBuilder::t0();
    facts.authorization.max_concurrent_jobs_global = 4;
    let intent = WorktreeIntent {
        id: WorktreeId("active-worktree".into()),
        job: facts.jobs[0].r#ref.clone(),
        claim: facts.claim.id.clone(),
        path: "test-worktrees/active".into(),
        branch: None,
        temp_ref: None,
    };
    facts.worktrees.push(WorktreeRecord {
        intent,
        events: vec![
            (Seq(1), WorktreeEvent::Intended),
            (Seq(2), WorktreeEvent::Created),
        ],
    });
    let connection = open_fixture_in_memory().unwrap();
    write_claim_facts_fixture(&connection, &facts).unwrap();

    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert_eq!(loaded.resources.workspace_capacity, 3);
}

#[test]
fn assemble_gates_reads_all_gate_rows_not_synthesized() {
    let mut facts = ClaimFactsBuilder::t0();
    let mut second = facts.gates[0].clone();
    second.revision = GateRevision(second.revision.0 + 1);
    second.how_to_execute.push_str(" --revision-2");
    facts.gates.push(second.clone());
    let second_source = CommitId::from("gate-revision-2-source");
    facts
        .gate_sources
        .insert(second.identity(), second_source.clone());
    let connection = open_fixture_in_memory().unwrap();
    write_claim_facts_fixture(&connection, &facts).unwrap();

    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    let mut expected_gates = facts.gates.clone();
    expected_gates
        .sort_by(|left, right| (&left.id, left.revision).cmp(&(&right.id, right.revision)));
    assert_eq!(loaded.gates, expected_gates);
    assert_eq!(
        loaded.gate_sources[&second.identity()],
        second_source,
        "each persisted revision keeps its source commit"
    );

    let mut no_gates = ClaimFactsBuilder::t0();
    no_gates.gates.clear();
    no_gates.gate_sources.clear();
    let connection = open_fixture_in_memory().unwrap();
    write_claim_facts_fixture(&connection, &no_gates).unwrap();
    assert!(load_claim_facts(&connection, &no_gates.claim.id)
        .unwrap()
        .gates
        .is_empty());
}

#[test]
fn assemble_gates_ordered_by_id_then_revision() {
    let mut facts = ClaimFactsBuilder::t0();
    let first_gate = facts.gates[0].clone();
    let mut later_revision = first_gate.clone();
    later_revision.revision = GateRevision(first_gate.revision.0 + 1);
    let other_gate = facts.gates[1].clone();
    facts.gates = vec![
        later_revision.clone(),
        other_gate.clone(),
        first_gate.clone(),
    ];
    facts.gate_sources = [
        (later_revision.identity(), CommitId::from("source-rev2")),
        (other_gate.identity(), CommitId::from("source-other")),
        (first_gate.identity(), CommitId::from("source-rev1")),
    ]
    .into_iter()
    .collect();

    let connection = open_fixture_in_memory().unwrap();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    let mut expected = facts.gates.clone();
    expected.sort_by(|left, right| (&left.id, left.revision).cmp(&(&right.id, right.revision)));
    assert_eq!(loaded.gates, expected);
    assert_eq!(
        loaded
            .gates
            .iter()
            .map(|gate| (gate.id.clone(), gate.revision))
            .collect::<Vec<_>>(),
        expected
            .iter()
            .map(|gate| (gate.id.clone(), gate.revision))
            .collect::<Vec<_>>()
    );
}

#[test]
fn gate_sources_filled_from_source_commit() {
    let mut facts = ClaimFactsBuilder::t0();
    let source = CommitId::from("gate-source-commit");
    facts
        .gate_sources
        .insert(facts.gates[0].identity(), source.clone());
    let connection = open_fixture_in_memory().unwrap();
    write_claim_facts_fixture(&connection, &facts).unwrap();

    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert_eq!(loaded.gate_sources[&facts.gates[0].identity()], source);
}

#[test]
fn candidate_touched_paths_filled() {
    let mut facts = ClaimFactsBuilder::t0();
    let candidate = facts.candidates[0].id.clone();
    let paths = std::collections::BTreeSet::from(["src/changed.rs".to_owned()]);
    facts
        .candidate_touched_paths
        .insert(candidate.clone(), paths.clone());
    let connection = open_fixture_in_memory().unwrap();
    write_claim_facts_fixture(&connection, &facts).unwrap();

    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert_eq!(loaded.candidate_touched_paths.get(&candidate), Some(&paths));
}

#[test]
fn evidence_seq_filled_from_created_seq() {
    let connection = open_fixture_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &ClaimFactsBuilder::t0()).unwrap();
    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    for evidence in &loaded.evidence {
        let created: i64 = connection
            .query_row(
                "SELECT created_seq FROM evidence WHERE evidence_id = ?1",
                [evidence.id.as_ref()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(loaded.evidence_seq[&evidence.id], Seq(created as u64));
    }
}

#[test]
fn watermark_above_content_is_invalid_data() {
    let connection = open_fixture_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &ClaimFactsBuilder::t0()).unwrap();
    connection
        .execute(
            "INSERT INTO specs(spec_id, version, content_json, content_digest, created_seq)
             VALUES (?1, 99, ?2, ?3, 999)",
            rusqlite::params![
                facts.spec.id.as_ref(),
                serde_json::to_string(&facts.spec).unwrap(),
                facts.spec.content_digest().to_string(),
            ],
        )
        .unwrap();

    assert!(matches!(
        load_claim_facts(&connection, &facts.claim.id),
        Err(StoreError::InvalidData(message)) if message.contains("spec row 身分與版本不一致")
    ));
}

#[test]
fn authorization_watermark_above_content_is_invalid_data() {
    let connection = open_fixture_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &ClaimFactsBuilder::t0()).unwrap();
    let mut mismatched = facts.authorization.clone();
    mismatched.version = 1;
    connection
        .execute(
            "INSERT INTO authorization(claim_id, version, content_json, content_digest, created_seq)
             VALUES (?1, 99, ?2, ?3, 999)",
            rusqlite::params![
                facts.claim.id.as_ref(),
                serde_json::to_string(&mismatched).unwrap(),
                mismatched.content_digest().to_string(),
            ],
        )
        .unwrap();

    assert!(matches!(
        load_claim_facts(&connection, &facts.claim.id),
        Err(StoreError::InvalidData(message)) if message.contains("authorization row 身分與版本不一致")
    ));
}

#[test]
fn running_jobs_from_other_claims_consume_global_capacity_independently() {
    assert_other_claim_job_blocks_with_limits(1, 8, false);
}

#[test]
fn running_jobs_from_other_claims_consume_harness_subscription_capacity() {
    assert_other_claim_job_blocks_with_limits(8, 1, true);
}

fn assert_other_claim_job_blocks_with_limits(
    global_limit: u32,
    subscription_limit: u32,
    mixed_gate_outputs: bool,
) {
    let connection = open_fixture_in_memory().unwrap();
    let mut seed = ClaimFactsBuilder::new("claim-capacity-b").build();
    seed.budgets.push(
        Budget::new(
            BudgetId::from("capacity-claim-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(seed.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
    );
    seed.authorization.max_concurrent_jobs_global = global_limit;
    seed.authorization.max_concurrent_jobs_per_subscription = subscription_limit;
    if mixed_gate_outputs {
        seed.plan
            .as_mut()
            .unwrap()
            .stages
            .iter_mut()
            .find(|stage| stage.id == StageId::from("unit-gate"))
            .unwrap()
            .outputs
            .push(thala_domain::plan::StageOutput::Candidate);
    }
    let baseline_git = facts_git_for_test(&seed);
    let baseline = derive_next_step(&seed, &baseline_git, &DeterministicFallback);
    let thala_domain::next_step::Derivation::Continue(baseline_step) = baseline else {
        panic!("baseline claim should remain open");
    };
    assert!(
        baseline_step
            .actions()
            .iter()
            .any(|action| matches!(action, thala_domain::next_step::NextAction::ReadyJob(_))),
        "without claim A's running job, claim B should be schedulable: {:?}",
        baseline_step.actions()
    );
    write_claim_facts_fixture(&connection, &seed).unwrap();
    connection
        .execute(
            "INSERT INTO claims(claim_id, root_claim_id, repo, target_branch, spec_id, spec_version, workflow_identity, authorization_version, created_seq)
             VALUES (?1, ?1, ?2, ?3, ?4, ?5, ?6, 1, 500)",
            rusqlite::params![
                "claim-capacity-a",
                seed.claim.repo.as_ref(),
                seed.claim.target_branch.as_ref(),
                seed.claim.spec.spec_id.as_ref(),
                seed.claim.spec.version,
                serde_json::to_value(&seed.claim.workflow).unwrap().as_str().unwrap(),
            ],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model, shell,
                              stage_contract_digest, input_manifest_digest, input_manifest_json, skill_list_digest,
                              reservation_id, generation, state, is_current, terminal_collected, created_seq)
             VALUES ('capacity-job-a', 1, 'claim-capacity-a', 'build', 'builder', 'codex', 'codex-model', 'bash',
                     'stage', 'manifest', '{}', 'skills', 'reservation', 1, 'launched', 1, 0, 501)",
            [],
        )
        .unwrap();

    let loaded = load_claim_facts(&connection, &seed.claim.id).unwrap();
    assert_eq!(loaded.resources.running_jobs_global, 1);
    assert_eq!(
        loaded.resources.running_jobs_per_subscription.get("codex"),
        Some(&1)
    );
    let git = facts_git_for_test(&loaded);
    let next = derive_next_step(&loaded, &git, &DeterministicFallback);
    let thala_domain::next_step::Derivation::Continue(step) = next else {
        panic!("claim should remain open");
    };
    assert!(
        step.actions().iter().any(|action| matches!(
            action,
            thala_domain::next_step::NextAction::Waiting(
                thala_domain::next_step::WaitingCondition::AgentCapacity
            )
        )),
        "global capacity must stop the otherwise schedulable claim: {:?}",
        step.actions()
    );
    assert!(
        !step
            .actions()
            .iter()
            .any(|action| matches!(action, thala_domain::next_step::NextAction::ReadyJob(_))),
        "capacity must block the non-gate stage: {:?}",
        step.actions()
    );
}

#[test]
fn quota_snapshots_keep_each_agent_model_for_a_shared_harness() {
    let connection = open_fixture_in_memory().unwrap();
    let astra = AgentModel {
        harness: "codex".into(),
        model: "gpt-6-astra".into(),
    };
    let luna = AgentModel {
        harness: "codex".into(),
        model: "gpt-6-luna".into(),
    };
    let mut astra_facts = ClaimFactsBuilder::new("claim-quota-astra").build();
    astra_facts.authorization.allowed_agent_models = vec![astra.clone()];
    astra_facts.authorization.independence = IndependenceRequirement::None;
    astra_facts.authorization.max_concurrent_jobs_global = 8;
    astra_facts
        .authorization
        .max_concurrent_jobs_per_subscription = 8;
    astra_facts.budgets.push(
        Budget::new(
            BudgetId::from("quota-claim-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(astra_facts.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
    );
    astra_facts
        .plan
        .as_mut()
        .unwrap()
        .stages
        .iter_mut()
        .find(|stage| stage.id == StageId::from("unit-gate"))
        .unwrap()
        .outputs
        .push(thala_domain::plan::StageOutput::Candidate);
    let astra_quota = SubscriptionAvailability {
        subscription: "codex-primary".into(),
        agent_model: astra.clone(),
        weekly_remaining_pct: Some(60),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: Some(30),
        credential_ok: true,
        cli_present: true,

        weekly_reset_unix: None,
        five_hour_reset_unix: None,
        observed_unix: None,
        valid_until_unix: None,
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
    };
    astra_facts.snapshots.insert(
        SnapshotKind::Quota,
        Snapshot::new(
            SnapshotKind::Quota,
            Seq(100),
            SnapshotBody::Quota(astra_quota),
        )
        .unwrap(),
    );
    write_claim_facts_fixture(&connection, &astra_facts).unwrap();

    let mut luna_facts = ClaimFactsBuilder::new("claim-quota-luna").build();
    let target_snapshot = luna_facts
        .snapshots
        .get(&SnapshotKind::GitTargetTip)
        .unwrap();
    let observed_seq = target_snapshot.observed_seq;
    let SnapshotBody::GitTargetTip(mut target) = target_snapshot.body.clone() else {
        panic!("target-tip snapshot has the matching body");
    };
    target.commit = CommitId::from("quota-luna-target");
    luna_facts.snapshots.insert(
        SnapshotKind::GitTargetTip,
        Snapshot::new(
            SnapshotKind::GitTargetTip,
            observed_seq,
            SnapshotBody::GitTargetTip(target.clone()),
        )
        .unwrap(),
    );
    let skill_body = luna_facts
        .snapshots
        .get(&SnapshotKind::SkillList)
        .unwrap()
        .body
        .clone();
    luna_facts.snapshots.insert(
        SnapshotKind::SkillList,
        Snapshot::new(SnapshotKind::SkillList, Seq(201), skill_body).unwrap(),
    );
    luna_facts.merge_queue.current_tip = target.commit;
    let luna_quota = SubscriptionAvailability {
        subscription: "codex-primary".into(),
        agent_model: luna.clone(),
        weekly_remaining_pct: Some(60),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,

        weekly_reset_unix: None,
        five_hour_reset_unix: None,
        observed_unix: None,
        valid_until_unix: None,
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
    };
    luna_facts.snapshots.insert(
        SnapshotKind::Quota,
        Snapshot::new(
            SnapshotKind::Quota,
            Seq(200),
            SnapshotBody::Quota(luna_quota),
        )
        .unwrap(),
    );
    write_claim_facts_fixture(&connection, &luna_facts).unwrap();

    let loaded = load_claim_facts(&connection, &astra_facts.claim.id).unwrap();
    assert!(loaded.resources.subscriptions.iter().any(|subscription| {
        subscription.agent_model == astra && subscription.rate_limited_retry_after_secs == Some(30)
    }));
    assert!(loaded
        .resources
        .subscriptions
        .iter()
        .any(|subscription| subscription.agent_model == luna));

    let git = facts_git_for_test(&loaded);
    let derivation = derive_next_step(&loaded, &git, &DeterministicFallback);
    let thala_domain::next_step::Derivation::Continue(step) = derivation else {
        panic!("quota-limited claim should remain open");
    };
    assert!(step.actions().iter().any(|action| matches!(
        action,
        thala_domain::next_step::NextAction::Waiting(
            thala_domain::next_step::WaitingCondition::RateLimitRetryAfter {
                subscription,
                retry_after_secs: Some(30),
            }
        ) if subscription == "codex-primary"
    )));
    assert!(
        !step
            .actions()
            .iter()
            .any(|action| matches!(action, thala_domain::next_step::NextAction::ReadyJob(_))),
        "the only eligible model is rate limited and must not be launched: {:?}",
        step.actions()
    );
}

/// v1 是送件版本，v2 是修訂版本；回傳載入後的 facts。
fn load_with_revision(
    v1: impl FnOnce(&mut thala_domain::authorization::Authorization),
    v2: impl FnOnce(&mut thala_domain::authorization::Authorization),
) -> thala_domain::facts::ClaimFacts {
    let mut facts = ClaimFactsBuilder::t0();
    v1(&mut facts.authorization);
    let intent = WorktreeIntent {
        id: WorktreeId("active-worktree".into()),
        job: facts.jobs[0].r#ref.clone(),
        claim: facts.claim.id.clone(),
        path: "test-worktrees/active".into(),
        branch: None,
        temp_ref: None,
    };
    facts.worktrees.push(WorktreeRecord {
        intent,
        events: vec![
            (Seq(1), WorktreeEvent::Intended),
            (Seq(2), WorktreeEvent::Created),
        ],
    });
    let connection = open_fixture_in_memory().unwrap();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    let mut next = facts.authorization.clone();
    next.version += 1;
    v2(&mut next);
    thala_store::write::insert_authorization_version(
        &connection,
        &facts.claim.id,
        next.version,
        &next,
    )
    .unwrap();
    load_claim_facts(&connection, &facts.claim.id).unwrap()
}

#[test]
fn resource_limits_use_latest_authorization() {
    let loaded = load_with_revision(
        |a| a.max_concurrent_jobs_global = 1,
        |a| a.max_concurrent_jobs_global = 4,
    );
    assert_eq!(loaded.resources.workspace_capacity, 3);
    let loaded = load_with_revision(
        |a| a.max_concurrent_jobs_global = 4,
        |a| a.max_concurrent_jobs_global = 1,
    );
    assert_eq!(loaded.resources.workspace_capacity, 0);

    let loaded = load_with_revision(
        |a| a.blocked_ask_after_secs = Some(60),
        |a| a.blocked_ask_after_secs = None,
    );
    assert!(loaded.blocked_deadline_passed);
    let loaded = load_with_revision(
        |a| a.blocked_ask_after_secs = None,
        |a| a.blocked_ask_after_secs = Some(60),
    );
    assert!(!loaded.blocked_deadline_passed);
}
