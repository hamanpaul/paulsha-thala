//! M5 出關整合修正包 P9（R75 #08）：integration gate Fail 之後，上一個 builder attempt 的 process tree
//! 已結束、harvest 尚未收取時，Core 的 tick 不得再派下一個 builder attempt。
//!
//! 本檔是 `core_loop.rs` 檔尾 `m5_exit_p9_tests` 子模組的本體（以 `#[path]` 掛入，比照
//! `tests/m5_exit_cleanup/core_loop_tests.rs`），直接驅動私有的 `process_claim`：每個 tick 先跑
//! `process_claim`（推導與派工），之後才 `harvest_ready_jobs`。R75 的序列是 build@3 的 process tree 在
//! seq 391 結束、Core 在 393 派出 build@4、build@3 的 harvest 在 401～414；store 的 `StageOccupied`
//! 只擋到 process tree 結束為止，所以缺口在推導端：integration Fail 分支的 builder producer 沒有
//! `AlreadyRunning`。

use super::tests::m4_fixture_config;
use super::*;
use std::collections::BTreeSet;
use thala_domain::candidate::Surface;
use thala_domain::evidence::{
    EvidenceProducer, EvidenceSubject, EvidenceVerdict, Finding, FindingDisposition,
};
use thala_domain::ids::{
    AcceptanceCriterionId, BuildId, ClaimId, EvidenceId, JobId, ReservationId, StageId,
};
use thala_domain::job::{
    Job, JobOutcome, JobRef, JobResult, JobResultBinding, ResultAcceptance, RuntimeEnvelope,
};
use thala_domain::next_step::WaitingCondition;

pub(super) const RUNTIME: &str = "ri-p9-runtime";

/// `tests::m4_ship_fixture` 的同形 fixture（真 Git repo、已收下的 candidate、FormShipCandidate 意圖），
/// 授權並發上限與 claim budget 比照 R75 #08（global 4、每個 subscription 3、claim budget 100 job units），
/// 仍在跑的 builder 不會讓派工先落到 `AgentCapacity` 或 `BudgetExhausted`。
pub(super) fn p9_ship_fixture() -> P9Site {
    p9_ship_fixture_with(|_| {})
}

/// P9／P10b 的 daemon fixture：真 Git repo、store 連線、已寫入的 facts、FormShipCandidate 意圖。
pub(super) type P9Site = (
    thala_git::fixture::RepoFixture,
    Connection,
    ClaimFacts,
    GitOperationIntent,
);

/// `p9_ship_fixture`，寫入 store 之前先以 `adjust` 調整 facts（P10b 用來調整授權的重試上限）。
pub(super) fn p9_ship_fixture_with(adjust: impl FnOnce(&mut ClaimFacts)) -> P9Site {
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
    use thala_domain::ids::BranchName;
    use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};
    let fixture = thala_git::fixture::RepoFixture::init(false);
    let target = fixture.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
    let source = fixture.commit_file("source.txt", b"verified source\n", "source");
    fixture.branch("source", &source);
    fixture.branch("main", &target);
    let identity = fixture
        .cli
        .candidate_identity_of(&ClaimId::from("p9"), &source, &target)
        .unwrap();
    let mut facts = ClaimFactsBuilder::new("p9")
        .accepted_candidate_identity(identity)
        .build();
    facts.claim.target_branch = BranchName::from("main");
    facts.merge_queue.current_tip = target.clone();
    facts
        .gate_sources
        .values_mut()
        .for_each(|value| *value = target.clone());
    facts.authorization.max_concurrent_jobs_global = 4;
    facts.authorization.max_concurrent_jobs_per_subscription = 3;
    facts.budgets.push(
        Budget::new(
            thala_domain::ids::BudgetId::from("p9-claim-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
    );
    let tip = TargetTip {
        repo: facts.claim.repo.clone(),
        branch: facts.claim.target_branch.clone(),
        commit: target,
    };
    facts.snapshots.insert(
        SnapshotKind::GitTargetTip,
        thala_domain::snapshot::Snapshot::new(
            SnapshotKind::GitTargetTip,
            Seq(1),
            SnapshotBody::GitTargetTip(tip.clone()),
        )
        .unwrap(),
    );
    let intent = GitOperationIntent::FormShipCandidate {
        source: facts.candidates[0].id.clone(),
        source_commit: source,
        target: tip,
        strategy: thala_domain::ship_candidate::MergeStrategy::MergeCommit,
    };
    adjust(&mut facts);
    let connection = thala_store::connection::open_in_memory().unwrap();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    (fixture, connection, facts, intent)
}

/// ship candidate 已建立，integration gate 對它的 evidence 是 Fail（R75：時序偶發的
/// `m5_jpv8_provider_unavailable_records_missing_never_blocks_dispatch`），沒有 FinalApproval。
pub(super) fn integration_failed_ship(
    fixture: &mut thala_git::fixture::RepoFixture,
    connection: &Connection,
    initial: &ClaimFacts,
    form: &GitOperationIntent,
) -> ClaimFacts {
    run_git_operation(connection, &mut fixture.cli, initial, form).unwrap();
    let facts = thala_store::facts::load_claim_facts(connection, &initial.claim.id).unwrap();
    let ship = &facts.ship_candidates[0];
    let source = &facts.candidates[0];
    let gate = facts
        .gates
        .iter()
        .find(|gate| gate.evidence_surfaces.contains(&Surface::IntegrationTree))
        .unwrap();
    let mut evidence = facts
        .evidence
        .iter()
        .find(|evidence| matches!(evidence.producer, EvidenceProducer::Reviewer { .. }))
        .unwrap()
        .clone();
    evidence.id = EvidenceId::from("p9-integration-fail");
    evidence.subject = EvidenceSubject::ShipCandidate(ship.id.clone());
    evidence.producer = EvidenceProducer::Gate {
        identity: gate.identity(),
    };
    evidence.criteria = BTreeSet::from([AcceptanceCriterionId::from("AC-3")]);
    evidence.required_surfaces = ship.surfaces(source, facts.spec.content_digest()).surfaces;
    evidence.verdict = EvidenceVerdict::Fail {
        findings: vec![Finding {
            id: "test core_loop::m5_wp14_tests::m5_jpv8_provider_unavailable_records_missing_never_blocks_dispatch ... FAILED".into(),
            disposition: FindingDisposition::Repair,
        }],
    };
    let mut job = facts
        .jobs
        .iter()
        .find(|job| job.r#ref == evidence.origin)
        .unwrap()
        .clone();
    job.r#ref.job = JobId::from("p9-integration-job");
    job.last_runtime_envelope.as_mut().unwrap().nonce = "p9-integration".into();
    job.agent_model = thala_domain::authorization::AgentModel::local_gate();
    job.input.candidate_input = None;
    job.input.ship_candidate_input = Some(ship.id.clone());
    job.input.expected_build = Some(BuildId::of_integration_tree(&ship.result_tree));
    evidence.origin = job.r#ref.clone();
    evidence.provenance.agent_model = job.agent_model.clone();
    thala_store::write::insert_job(connection, &job).unwrap();
    let result = JobResult {
        binding: JobResultBinding {
            job: job.r#ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            runtime_instance_id: job
                .last_runtime_envelope
                .as_ref()
                .unwrap()
                .runtime_instance_id
                .clone(),
            resolved_agent_model: job.agent_model.clone(),
            actual_build: job.input.expected_build,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::Value::Null,
        },
        used_skills: Vec::new(),
        result_seq: next_facts_seq(connection).unwrap(),
        terminal_exit: Some(101),
    };
    assert_eq!(
        thala_store::write::accept_job_result(connection, &job, &result).unwrap(),
        ResultAcceptance::Applied
    );
    thala_store::write::insert_evidence(connection, &evidence).unwrap();
    thala_store::facts::load_claim_facts(connection, &facts.claim.id).unwrap()
}

/// integration 修復的 builder attempt（R75：build@3）已 Launched，process tree 已結束，harvest 尚未收取。
fn exited_unharvested_builder(connection: &Connection, facts: &ClaimFacts) -> JobRef {
    let ship = &facts.ship_candidates[0];
    let mut job: Job = facts
        .jobs
        .iter()
        .find(|job| job.stage == StageId::from("build"))
        .unwrap()
        .clone();
    let attempt = facts
        .jobs
        .iter()
        .filter(|job| job.stage == StageId::from("build"))
        .map(|job| job.r#ref.attempt)
        .max()
        .unwrap()
        + 1;
    job.r#ref.attempt = attempt;
    job.input.candidate_input = Some(facts.candidates[0].id.clone());
    job.input.ship_candidate_input = Some(ship.id.clone());
    job.reservation = ReservationId::from(format!("p9-build-reservation-{attempt}"));
    let envelope = RuntimeEnvelope {
        runtime_instance_id: RUNTIME.into(),
        pid: 39_100,
        process_start_time: 391,
        process_group_id: 39_100,
        nonce: format!("p9-build-{attempt}"),
    };
    job.state = JobState::Launched(envelope.clone());
    job.last_runtime_envelope = Some(envelope);
    job.current = true;
    thala_store::write::insert_job(connection, &job).unwrap();
    thala_store::write::record_process_tree_exit(connection, &job.r#ref, RUNTIME, "tree_exited")
        .unwrap();
    job.r#ref
}

pub(super) fn build_attempts(connection: &Connection, claim: &ClaimId) -> Vec<u32> {
    let mut attempts = thala_store::facts::load_jobs(connection, claim)
        .unwrap()
        .into_iter()
        .filter(|job| job.stage == StageId::from("build"))
        .map(|job| job.r#ref.attempt)
        .collect::<Vec<_>>();
    attempts.sort_unstable();
    attempts
}

#[test]
fn m5_exit_p9_tick_does_not_dispatch_builder_before_previous_attempt_is_harvested() {
    let (mut fixture, connection, initial, form) = p9_ship_fixture();
    let facts = integration_failed_ship(&mut fixture, &connection, &initial, &form);
    let running = exited_unharvested_builder(&connection, &facts);
    let claim = facts.claim.id.clone();
    let mut config = m4_fixture_config(&fixture, &facts);
    config.worktree_capacity = 16;
    let before = build_attempts(&connection, &claim);
    let now = 1_800_000_000;

    // R75：build@3 的 exit row（391）已在、harvest（401～414）還沒跑時的那個 tick（393 派出 build@4）。
    // 整個 process_claim（推導、admit、store 派工）不得寫出新的 build row。
    process_claim(
        &connection,
        &config,
        RUNTIME,
        thala_domain::job::JobIsolation::UidSeparated,
        &mut fixture.cli,
        &claim,
        now,
    )
    .unwrap();
    assert_eq!(
        build_attempts(&connection, &claim),
        before,
        "process_claim dispatched a builder attempt before harvesting {running:?}"
    );

    // 推導本身：exit row 已在、job 仍 Launched（未收取）→ 等它收取，不派 build@N+1。
    let tick_facts = load_claim_facts_for_tick(&connection, &claim, RUNTIME, now, &config).unwrap();
    assert!(tick_facts.exited_process_trees.contains(&running));
    let Derivation::Continue(step) =
        derive_core_step_for_tick(&connection, &tick_facts, &mut fixture.cli, &config, now)
            .unwrap()
    else {
        panic!("the claim stays open");
    };
    assert!(
        !step.actions().iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(ready) if ready.stage == StageId::from("build")
        )),
        "an exited but unharvested builder must not get a successor: {step:#?}"
    );
    assert!(
        step.actions().iter().any(|action| matches!(
            action,
            NextAction::Waiting(WaitingCondition::RunningJob(job)) if job == &running
        )),
        "Core waits for the builder's harvest: {step:#?}"
    );
}
