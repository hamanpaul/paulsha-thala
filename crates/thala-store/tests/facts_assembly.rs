use thala_domain::authorization::{AgentModel, IndependenceRequirement};
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};
use thala_domain::git_operation::{GitOperation, GitOperationKind, GitOperationResult};
use thala_domain::ids::{
    BranchName, BudgetId, CommitId, GateRevision, LedgerEntryId, OperationId, RepoId,
    ReservationId, Seq, WorktreeId,
};
use thala_domain::next_step::derive_next_step;
use thala_domain::ports::DeterministicFallback;
use thala_domain::resource::SubscriptionAvailability;
use thala_domain::ship_candidate::TargetTip;
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_domain::worktree::{
    worktree_cleanup, worktree_condition, WorktreeEvent, WorktreeIntent, WorktreeOutcome,
    WorktreeReason, WorktreeRecord,
};
use thala_store::connection::{open_in_memory, StoreError};
use thala_store::facts::load_claim_facts;
use thala_testkit::builders::{
    assert_both_paths, facts_git_for_test, write_claim_facts_fixture, ClaimFactsBuilder,
};

fn assert_materialized_facts(facts: thala_domain::facts::ClaimFacts) {
    let connection = open_in_memory().unwrap();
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

    let connection = open_in_memory().unwrap();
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

#[test]
fn store_loads_latest_authorization_content_and_version() {
    let mut facts = ClaimFactsBuilder::t0();
    let mut latest = facts.authorization.clone();
    latest.version = 2;
    latest.max_concurrent_jobs_global = 3;
    facts.authorization_latest_version = 2;
    facts.latest_authorization = Some(latest.clone());
    let connection = open_in_memory().unwrap();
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
    let connection = open_in_memory().unwrap();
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
    let connection = open_in_memory().unwrap();
    write_claim_facts_fixture(&connection, &facts).unwrap();

    let error = load_claim_facts(&connection, &facts.claim.id).unwrap_err();
    assert!(matches!(
        error,
        StoreError::InvalidData(message) if message.contains("目標分支 snapshot")
    ));
}

#[test]
fn target_tip_snapshot_selection_is_scoped_to_the_claim() {
    let connection = open_in_memory().unwrap();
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
    let connection = open_in_memory().unwrap();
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
    let connection = open_in_memory().unwrap();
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
    let connection = open_in_memory().unwrap();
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
    let connection = open_in_memory().unwrap();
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

    let connection = open_in_memory().unwrap();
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
    let connection = open_in_memory().unwrap();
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
    let connection = open_in_memory().unwrap();
    write_claim_facts_fixture(&connection, &facts).unwrap();

    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert_eq!(loaded.candidate_touched_paths.get(&candidate), Some(&paths));
}

#[test]
fn evidence_seq_filled_from_created_seq() {
    let connection = open_in_memory().unwrap();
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
    let connection = open_in_memory().unwrap();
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
    let connection = open_in_memory().unwrap();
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
    assert_other_claim_job_blocks_with_limits(1, 8);
}

#[test]
fn running_jobs_from_other_claims_consume_harness_subscription_capacity() {
    assert_other_claim_job_blocks_with_limits(8, 1);
}

fn assert_other_claim_job_blocks_with_limits(global_limit: u32, subscription_limit: u32) {
    let connection = open_in_memory().unwrap();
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
    assert!(!step
        .actions()
        .iter()
        .any(|action| matches!(action, thala_domain::next_step::NextAction::ReadyJob(_))));
}

#[test]
fn quota_snapshots_keep_each_agent_model_for_a_shared_harness() {
    let connection = open_in_memory().unwrap();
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
    let astra_quota = SubscriptionAvailability {
        subscription: "codex-primary".into(),
        agent_model: astra.clone(),
        weekly_remaining_pct: Some(60),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: Some(30),
        credential_ok: true,
        cli_present: true,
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
    assert!(!step
        .actions()
        .iter()
        .any(|action| matches!(action, thala_domain::next_step::NextAction::ReadyJob(_))));
}
