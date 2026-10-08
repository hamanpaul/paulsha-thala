use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};
use thala_domain::git_operation::{GitOperation, GitOperationKind, GitOperationResult};
use thala_domain::ids::{
    BranchName, BudgetId, CommitId, LedgerEntryId, OperationId, RepoId, ReservationId, Seq,
};
use thala_domain::next_step::derive_next_step;
use thala_domain::ports::DeterministicFallback;
use thala_domain::ship_candidate::TargetTip;
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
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
        requested_seq: Seq(99),
        result: None,
    });
    for facts in [a, b, c] {
        assert_materialized_facts(facts);
    }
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
            requested_seq: Seq(904),
            result: Some(GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: None,
                pr_number: Some(78),
                completed_seq: Seq(905),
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
fn running_jobs_from_other_claims_consume_global_capacity() {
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
    seed.authorization.max_concurrent_jobs_global = 1;
    seed.authorization.max_concurrent_jobs_per_subscription = 1;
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
        "without claim B's running job, claim A should be schedulable: {:?}",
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
