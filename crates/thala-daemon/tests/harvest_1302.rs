#![cfg(feature = "test-support")]

use std::collections::{BTreeMap, BTreeSet};

use thala_domain::agent::{
    harvest_acceptance, job_result_from_terminal, BuildInputKind, BuildLocationFacts,
    DiscoveryRecord, GateRunnerKind, HarnessKind, LoginState, SkillSupport,
};
use thala_domain::authorization::AgentModel;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::candidate::CandidateIdentity;
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{BudgetId, BuildId, CommitId, JobId, ReservationId, Seq, TreeId};
use thala_domain::job::{
    InputManifest, Job, JobIsolation, JobOutcome, JobRef, JobResult, JobState, LaunchKind,
    LaunchRecord, ProcessTreeRef, RuntimeEnvelope, RuntimeRecord, Shell, TerminalRecord,
    WorkspaceCheckFacts,
};
use thala_domain::next_step::{Derivation, NextAction, ProduceReason, Producer};
use thala_domain::persona::Persona;
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_testkit::builders::{facts_git_for_test, ClaimFactsBuilder};

fn reviewer_facts() -> ClaimFacts {
    ClaimFactsBuilder::development_m3()
        .accepted_candidate("wp10-1302-source-tree", "T0")
        .build()
}

fn launch_fixture(
    facts: &ClaimFacts,
    persona: Persona,
    job_name: &str,
) -> (Job, LaunchRecord, RuntimeRecord, TerminalRecord) {
    let stage = facts
        .plan
        .as_ref()
        .expect("development plan exists")
        .stages
        .iter()
        .find(|stage| stage.persona == persona)
        .expect("plan has a stage for the fixture persona");
    let candidate = facts.candidates.first().expect("fixture has a candidate");
    let CandidateIdentity::Git { tree, .. } = &candidate.identity else {
        panic!("fixture candidate is a Git candidate")
    };
    let expected_build = BuildId::of_candidate(&candidate.identity);
    let harness = match persona {
        Persona::Builder => "codex",
        Persona::Reviewer => "claude",
        Persona::Planner => "codex",
    };
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == harness)
        .cloned()
        .unwrap_or_else(|| AgentModel {
            harness: harness.into(),
            model: "fixture-model".into(),
        });
    let job_ref = JobRef {
        job: JobId::from(job_name),
        attempt: 1,
    };
    let input = InputManifest {
        skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
        required_skill_digests: stage.required_skill_digests.clone(),
        seed_inputs: BTreeMap::new(),
        candidate_input: Some(candidate.id.clone()),
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: Some(expected_build),
    };
    let contract = stage.contract_digest();
    let runtime_instance_id = "ri-wp10-1302".to_owned();
    let nonce = format!("nonce-{job_name}");
    let envelope = RuntimeEnvelope {
        runtime_instance_id: runtime_instance_id.clone(),
        pid: 42,
        process_start_time: 43,
        process_group_id: 44,
        nonce: nonce.clone(),
    };
    let job = Job {
        r#ref: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona,
        agent_model: model.clone(),
        shell: Shell::Bash,
        stage_contract_digest: contract,
        input: input.clone(),
        reservation: ReservationId::from(format!("reservation-{job_name}")),
        generation: 1,
        state: JobState::Launched(envelope.clone()),
        last_runtime_envelope: Some(envelope.clone()),
        current: true,
    };
    let launch = LaunchRecord {
        format_version: 1,
        job: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona,
        kind: LaunchKind::Harness,
        agent_model: model.clone(),
        shell: Shell::Bash,
        shell_program: "bash".into(),
        stage_contract_digest: contract,
        input_manifest_digest: input.digest(),
        skill_list_digest: input.skill_list_digest,
        materialized_skills: Vec::new(),
        skill_mount: "skills".into(),
        runtime_instance_id: runtime_instance_id.clone(),
        nonce,
        isolation: JobIsolation::UidSeparated,
        worktree_path: Some("worktree".into()),
        job_home: "home".into(),
        argv: Vec::new(),
        env: BTreeMap::new(),
        uid_gid: None,
        timeout_secs: 60,
        launch_commit: Some(CommitId::from("launch-commit")),
        worktrees_before: BTreeSet::new(),
        seed_digests: BTreeMap::new(),
        checkout_baseline_digest: None,
        build_input: Some(BuildInputKind::CurrentCandidate),
    };
    let runtime = RuntimeRecord {
        format_version: 1,
        job: job_ref.clone(),
        envelope,
        resolved_agent_model: model.clone(),
        process_tree: ProcessTreeRef::ProcessGroup { pgid: 44 },
        isolation: JobIsolation::UidSeparated,
        launched_unix: 100,
    };
    let terminal = TerminalRecord {
        format_version: 1,
        job: job_ref,
        runtime_instance_id,
        nonce: launch.nonce.clone(),
        exit_code: Some(0),
        timed_out: false,
        stragglers_killed: 0,
        rate_limit_retry_after_secs: None,
        observed_agent_model: Some(model),
        payload: Some(serde_json::json!({"findings": []})),
        failure_markers: BTreeSet::new(),
        used_skills: Vec::new(),
        skill_usage_reported: false,
        skills_after: Vec::new(),
        build_location: Some(BuildLocationFacts {
            input: BuildInputKind::CurrentCandidate,
            gate_job: false,
            mutating_job: persona == Persona::Builder,
            measured_with_isolated_git: true,
            cwd_in_worktree: true,
            worktree_fresh_at_launch: true,
            tracked_matches_baseline: persona != Persona::Builder,
            runner: None::<GateRunnerKind>,
            executed_artifacts: None,
            gate_build_succeeded: None,
            artifacts_verified: None,
            launch_tree: Some(tree.clone()),
            head_tree: Some(if persona == Persona::Builder {
                TreeId::from("builder-head-after-commit")
            } else {
                tree.clone()
            }),
        }),
        workspace_check: Some(WorkspaceCheckFacts {
            head_branch: None,
            head_commit: Some(CommitId::from("launch-commit")),
            head_descends_from_launch: true,
            registered_branch: None,
            worktrees_after: BTreeSet::new(),
            seed_digests_after: BTreeMap::new(),
        }),
    };
    (job, launch, runtime, terminal)
}

fn harvest_result(
    launch: &LaunchRecord,
    runtime: &RuntimeRecord,
    terminal: Option<&TerminalRecord>,
) -> JobResult {
    job_result_from_terminal(
        launch,
        runtime,
        terminal,
        None,
        &BTreeSet::new(),
        false,
        &[],
        &BTreeSet::new(),
        Seq(0),
    )
}

#[test]
fn c4_1302_synthesized_failure_for_candidate_input_is_history_only_and_repaired() {
    let mut facts = reviewer_facts();
    if let Some(budget) = facts
        .budgets
        .iter_mut()
        .find(|budget| budget.scope == BudgetScope::Claim)
    {
        budget.limit = Units(100);
    } else {
        facts.budgets.push(
            Budget::new(
                BudgetId::from("wp10-1302-claim-budget"),
                BudgetScope::Claim,
                BudgetOwner::Claim(facts.claim.id.clone()),
                Units(100),
            )
            .expect("claim budget owner matches scope"),
        );
    }
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.persona == Persona::Reviewer)
        .expect("review stage exists")
        .clone();
    let candidate = facts.candidates[0].clone();
    let expected = BuildId::of_candidate(&candidate.identity);
    let (mut job, launch, runtime, _) =
        launch_fixture(&facts, Persona::Reviewer, "wp10-1302-crash");
    job.state = JobState::Terminal { collected: true };
    let result = harvest_result(&launch, &runtime, None);

    assert_eq!(result.binding.actual_build, None);
    assert_eq!(
        harvest_acceptance(&job, &result),
        thala_domain::job::ResultAcceptance::HistoryOnly(vec![
            thala_domain::job::BindingMismatch::BuildId
        ])
    );
    let discovery = DiscoveryRecord {
        harness: if job.agent_model.harness == "claude" {
            HarnessKind::Claude
        } else {
            HarnessKind::Codex
        },
        cli_present: true,
        version: Some("fixture".into()),
        available_models: vec![job.agent_model.model.clone()],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: BTreeSet::new(),
        observed_unix: 100,
        login_failure_valid_until_unix: None,
    };
    facts.snapshots.insert(
        SnapshotKind::AgentCapability,
        Snapshot::new(
            SnapshotKind::AgentCapability,
            facts.observed_seq,
            SnapshotBody::AgentCapability {
                available: vec![job.agent_model.clone()],
                discovered: vec![discovery],
            },
        )
        .expect("valid agent capability snapshot"),
    );
    facts.jobs.push(job.clone());
    facts.pending_results.push(result);
    let git = facts_git_for_test(&facts);
    let derivation = thala_domain::next_step::derive_next_step(
        &facts,
        &git,
        &thala_domain::ports::DeterministicFallback,
    );
    let Derivation::Continue(step) = derivation else {
        panic!("open claim remains actionable")
    };
    assert!(step.trace.producers.iter().any(|producer| matches!(
        producer,
        Producer::Stage {
            stage: repair_stage,
            input: thala_domain::plan::StageInput::CurrentCandidate,
            reason: ProduceReason::SemanticRepair { failed_attempt },
        } if repair_stage == &stage.id && failed_attempt == &job.r#ref
    )));
    assert!(
        step.actions().iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(ready)
                if ready.stage == stage.id && ready.input.expected_build == Some(expected)
        )),
        "repair action missing: {:?}; trace: {:?}",
        step.actions(),
        step.trace
    );
}

#[test]
fn c4_1302_reviewer_timeout_with_wrapper_alive_is_applied_timeout() {
    let facts = reviewer_facts();
    let (job, launch, runtime, mut terminal) =
        launch_fixture(&facts, Persona::Reviewer, "wp10-1302-timeout");
    let expected = job.input.expected_build.unwrap();
    terminal.timed_out = true;
    terminal.exit_code = None;
    let result = harvest_result(&launch, &runtime, Some(&terminal));

    assert_eq!(
        result.outcome,
        JobOutcome::Failed(thala_domain::job::FailureClass::Timeout)
    );
    assert_eq!(result.binding.actual_build, Some(expected));
    assert_eq!(
        harvest_acceptance(&job, &result),
        thala_domain::job::ResultAcceptance::Applied
    );
}

#[test]
fn c4_1302_repair_builder_build_id_from_launch_tree() {
    let facts = reviewer_facts();
    let (job, launch, runtime, terminal) =
        launch_fixture(&facts, Persona::Builder, "wp10-1302-repair-builder");
    let expected = job.input.expected_build.unwrap();
    let result = harvest_result(&launch, &runtime, Some(&terminal));

    assert!(matches!(result.outcome, JobOutcome::Completed { .. }));
    assert_eq!(result.binding.actual_build, Some(expected));
    assert_eq!(
        harvest_acceptance(&job, &result),
        thala_domain::job::ResultAcceptance::Applied
    );
}
