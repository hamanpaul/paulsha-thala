//! #111：同一 stage 的 current job 處於「程序已結束、結果尚未收集」時，Core 不得為該 stage 建立
//! 新的 attempt（所有 persona 皆同）。這裡直接驅動私有的 `derive_core_step_with_gate`。
use super::*;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::ids::{BudgetId, ClaimId, CommitId, JobId, ReservationId};
use thala_domain::job::{
    FailureClass, Job, JobOutcome, JobResult, JobResultBinding, RuntimeEnvelope, Shell,
};
use thala_domain::next_step::{ReadyJob, WaitingCondition};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};

/// 暫存的 Git 倉庫，提供 target tip（不讀任何真實使用者狀態）。
fn temp_repository() -> (tempfile::TempDir, GitCli, CommitId) {
    let repository = tempfile::tempdir().expect("temporary Git repository");
    let dir = repository.path();
    let run = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("run git");
        assert!(output.status.success(), "git {args:?} failed");
    };
    run(&["init", "--quiet", "--initial-branch=main"]);
    run(&["config", "user.name", "Core Test"]);
    run(&["config", "user.email", "core-test@example.invalid"]);
    std::fs::write(dir.join("README.md"), "await collect\n").unwrap();
    run(&["add", "--all"]);
    run(&["commit", "--quiet", "-m", "target"]);
    let mut git = GitCli::open(dir).expect("open temporary Git repository");
    let head = git.head_commit(dir).unwrap().expect("target commit exists");
    (repository, git, head)
}

/// 把 target tip 綁到暫存倉庫的 HEAD。
fn bind_tip(facts: &mut ClaimFacts, head: CommitId) {
    facts.merge_queue.current_tip = head.clone();
    facts
        .gate_sources
        .values_mut()
        .for_each(|source| *source = head.clone());
    let snapshot = facts.snapshots.get(&SnapshotKind::GitTargetTip).unwrap();
    let SnapshotBody::GitTargetTip(mut target) = snapshot.body.clone() else {
        panic!("target tip snapshot has the declared body");
    };
    target.commit = head;
    facts.snapshots.insert(
        SnapshotKind::GitTargetTip,
        Snapshot::new(
            SnapshotKind::GitTargetTip,
            snapshot.observed_seq,
            SnapshotBody::GitTargetTip(target),
        )
        .unwrap(),
    );
}

fn claim_budget(facts: &ClaimFacts) -> Budget {
    Budget::new(
        BudgetId::from("await-collect-budget"),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(100),
    )
    .unwrap()
}

fn derive(facts: &ClaimFacts, git: &mut GitCli) -> NextStep {
    let tables =
        crate::agents::load_harness_command_tables(concat!(env!("CARGO_MANIFEST_DIR"), "/harness"))
            .expect("load harness command tables");
    let Derivation::Continue(step) =
        derive_core_step_with_gate(None, facts, git, &tables, &BTreeMap::new())
    else {
        panic!("claim unexpectedly closed");
    };
    step
}

fn ready_for<'a>(step: &'a NextStep, stage: &str) -> Option<&'a ReadyJob> {
    step.actions().iter().find_map(|action| match action {
        NextAction::ReadyJob(ready) if ready.stage.as_ref() == stage => Some(ready),
        _ => None,
    })
}

fn job_from(ready: &ReadyJob, claim: &ClaimId, attempt: u32, state: JobState) -> Job {
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "await-collect-runtime".into(),
        pid: 1,
        process_start_time: 1,
        process_group_id: 1,
        nonce: format!("await-collect-{attempt}"),
    };
    Job {
        r#ref: JobRef {
            job: JobId::from(format!("await-collect-{}", ready.stage)),
            attempt,
        },
        claim: claim.clone(),
        stage: ready.stage.clone(),
        persona: ready.persona,
        agent_model: ready.agent_model.clone(),
        shell: Shell::Bash,
        stage_contract_digest: ready.stage_contract_digest,
        input: ready.input.clone(),
        reservation: ReservationId::from(format!("await-collect-reservation-{attempt}")),
        generation: 1,
        last_runtime_envelope: Some(envelope),
        state,
        current: true,
    }
}

fn failed_result(job: &Job, facts: &ClaimFacts) -> JobResult {
    JobResult {
        binding: JobResultBinding {
            job: job.r#ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            runtime_instance_id: "await-collect-runtime".into(),
            resolved_agent_model: job.agent_model.clone(),
            actual_build: None,
        },
        outcome: JobOutcome::Failed(FailureClass::Unknown),
        used_skills: Vec::new(),
        result_seq: Seq(facts.observed_seq.0 + 1),
        terminal_exit: Some(1),
    }
}

/// 建立：build attempt 1 已收集的語意失敗，加上 attempt 2 處於 `Terminal { collected: false }`。
fn build_awaiting_collection() -> (ClaimFacts, GitCli, tempfile::TempDir) {
    let (repository, git, head) = temp_repository();
    let mut facts = thala_testkit::builders::ClaimFactsBuilder::development_m2().build();
    bind_tip(&mut facts, head);
    facts.budgets.push(
        Budget::new(
            BudgetId::from("await-collect-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
    );
    let mut git = git;
    let baseline = derive(&facts, &mut git);
    let ready = ready_for(&baseline, "build")
        .unwrap_or_else(|| panic!("fixture must derive a build ReadyJob: {baseline:#?}"))
        .clone();
    let mut failed = job_from(
        &ready,
        &facts.claim.id,
        1,
        JobState::Terminal { collected: true },
    );
    failed.current = false;
    let result = failed_result(&failed, &facts);
    facts.jobs.push(failed);
    facts.pending_results.push(result);
    let inflight = job_from(
        &ready,
        &facts.claim.id,
        2,
        JobState::Terminal { collected: false },
    );
    facts.jobs.push(inflight);
    (facts, git, repository)
}

#[test]
fn m5_111_build_terminal_uncollected_waits_instead_of_retrying() {
    let (facts, mut git, _repo) = build_awaiting_collection();
    let step = derive(&facts, &mut git);
    assert!(
        ready_for(&step, "build").is_none(),
        "uncollected build attempt must not spawn another attempt: {step:#?}"
    );
    assert!(
        step.actions().iter().any(|action| matches!(
            action,
            NextAction::Waiting(WaitingCondition::RunningJob(job))
                if job.attempt == 2 && job.job.as_ref() == "await-collect-build"
        )),
        "build stage waits for collection of attempt 2: {step:#?}"
    );
}

#[test]
fn m5_111_build_launched_current_job_also_waits() {
    let (mut facts, mut git, _repo) = build_awaiting_collection();
    let envelope = facts.jobs[1].last_runtime_envelope.clone().unwrap();
    facts.jobs[1].state = JobState::Launched(envelope);
    let step = derive(&facts, &mut git);
    assert!(ready_for(&step, "build").is_none(), "{step:#?}");
}

#[test]
fn m5_111_collected_attempt_no_longer_waits() {
    let (mut facts, mut git, _repo) = build_awaiting_collection();
    // 收集完成、結果為成功：attempt 2 變成 collected，沒有失敗結果，也沒有候選時仍可能需要 build；
    // 這裡只釘住「等待」解除後，不再以舊的語意失敗推導 SemanticRepair。
    facts.jobs[1].state = JobState::Terminal { collected: true };
    let step = derive(&facts, &mut git);
    assert!(
        !step
            .actions()
            .iter()
            .any(|action| matches!(action, NextAction::Waiting(WaitingCondition::RunningJob(_)))),
        "collected attempt no longer waits: {step:#?}"
    );
}

#[test]
fn m5_111_collected_completed_build_with_candidate_goes_to_review_not_build() {
    let (_repository, mut git, head) = temp_repository();
    // 已收集且成功的 build 產生 candidate；單元驗收有證據，review 尚缺。
    let mut facts = thala_testkit::builders::ClaimFactsBuilder::new("claim-await-collect")
        .accepted_candidate("await-collect-tree", head.as_ref())
        .build();
    bind_tip(&mut facts, head);
    for model in [
        thala_testkit::builders::builder_model(),
        thala_testkit::builders::reviewer_model(),
    ] {
        if !facts.authorization.allowed_agent_models.contains(&model) {
            facts.authorization.allowed_agent_models.push(model);
        }
    }
    facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&thala_domain::ids::AcceptanceCriterionId::from("AC-2"))
    });
    facts.budgets.push(claim_budget(&facts));
    let step = derive(&facts, &mut git);
    assert!(
        ready_for(&step, "build").is_none(),
        "collected build with a candidate must not dispatch build again: {step:#?}"
    );
    assert!(
        ready_for(&step, "review").is_some(),
        "next step follows the collected result (review): {step:#?}"
    );
}

#[test]
fn m5_111_planner_uncollected_still_waits() {
    let (_repository, mut git, head) = temp_repository();
    let _ = head;
    let mut facts = thala_testkit::builders::ClaimFactsBuilder::new("claim-await-collect").build();
    facts.budgets.push(claim_budget(&facts));
    let baseline = derive(&facts, &mut git);
    let ready = ready_for(&baseline, "planning")
        .unwrap_or_else(|| panic!("fixture must derive a planning ReadyJob: {baseline:#?}"))
        .clone();
    let inflight = job_from(
        &ready,
        &facts.claim.id,
        1,
        JobState::Terminal { collected: false },
    );
    facts.jobs.push(inflight);
    let step = derive(&facts, &mut git);
    assert!(ready_for(&step, "planning").is_none(), "{step:#?}");
    assert!(
        step.actions().iter().any(|action| matches!(
            action,
            NextAction::Waiting(WaitingCondition::RunningJob(job)) if job.attempt == 1
        )),
        "planner keeps waiting for collection: {step:#?}"
    );
}
