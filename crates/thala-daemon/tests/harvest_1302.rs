#![cfg(feature = "test-support")]

mod common;

use std::collections::{BTreeMap, BTreeSet};

use thala_domain::agent::{
    harvest_acceptance, job_result_from_terminal, BuildInputKind, BuildLocationFacts,
    DiscoveryRecord, GateRunnerKind, HarnessKind, LoginState, SkillSupport,
};
use thala_domain::authorization::AgentModel;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::candidate::CandidateIdentity;
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{
    AcceptanceCriterionId, BudgetId, BuildId, CommitId, JobId, ReservationId, Seq, TreeId,
};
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
        child_inputs: BTreeMap::new(),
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
        quota_windows: Vec::new(),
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
        unavailable_reason: None,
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

#[test]
fn c4_1302_live_target_dir_inside_worktree_gives_build_id() {
    let fixture = common::harvest::CoreHarvestFixture::measured_gate(
        "c4-1302-live-target",
        GateRunnerKind::CargoTest,
    );
    common::wp10_harvest::confirm_synthetic_exit(&fixture);
    fixture.collect_with_real_core();

    let result = fixture.result();
    assert_eq!(
        result.binding.actual_build,
        fixture.job.input.expected_build
    );
    assert_eq!(persisted_acceptance(&fixture).0, "applied");
    assert!(fixture.evidence().is_some_and(|evidence| evidence.accepted));
}

#[test]
fn c4_1302_live_shared_target_dir_is_history_only() {
    let fixture = common::harvest::CoreHarvestFixture::measured_gate(
        "c4-1302-shared-target",
        GateRunnerKind::CargoTest,
    );
    fixture.update_terminal(|terminal| {
        terminal
            .build_location
            .as_mut()
            .unwrap()
            .executed_artifacts
            .as_mut()
            .unwrap()[0]
            .path = "../shared-target/debug/deps/fixture-test".into();
    });
    common::wp10_harvest::confirm_synthetic_exit(&fixture);
    fixture.collect_with_real_core();

    assert_eq!(fixture.result().binding.actual_build, None);
    let (acceptance, mismatch) = persisted_acceptance(&fixture);
    assert_eq!(acceptance, "history_only");
    assert!(mismatch.unwrap().contains("build_id"));
    assert!(!fixture.evidence().is_some_and(|evidence| evidence.accepted));
}

#[test]
fn c4_1302_live_ship_candidate_uses_temp_ref_integration_tree() {
    let fixture =
        common::harvest::CoreHarvestFixture::ship_candidate_gate("c4-1302-ship-integration");
    common::wp10_harvest::confirm_synthetic_exit(&fixture);
    let runtime_instance_id = "ri-harvest-c4-1302-ship-integration";
    let mut core =
        common::core_loop::spawn_core(&fixture.runtime, &fixture.config, runtime_instance_id)
            .expect("spawn true Core for integration gate harvest");
    core.wait_for_runtime_identity()
        .expect("Core publishes its runtime identity");

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let (facts, view) = loop {
        let facts = thala_store::facts::load_claim_facts(&fixture.connection, &fixture.job.claim)
            .expect("load integration claim facts");
        let collected: bool = fixture
            .connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
                |row| row.get(0),
            )
            .expect("read integration gate collection state");
        let view = thala_store::facts::load_derived_view(&fixture.connection, &fixture.job.claim)
            .expect("load Core projection");
        if collected
            && view
                .as_ref()
                .is_some_and(|view| view.facts_seq >= facts.observed_seq)
        {
            break (
                facts,
                view.expect("Core persisted the next-tick projection"),
            );
        }
        assert!(
            std::time::Instant::now() < deadline,
            "Core did not collect the integration job and reproject its result; {}",
            core.stderr_diagnostics()
        );
        std::thread::yield_now();
    };

    let ship_id = fixture
        .job
        .input
        .ship_candidate_input
        .as_ref()
        .expect("integration job has a ship candidate");
    let evidence = facts
        .evidence
        .iter()
        .find(|evidence| {
            evidence.accepted
                && evidence.subject
                    == thala_domain::evidence::EvidenceSubject::ShipCandidate(ship_id.clone())
                && evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-3"))
        })
        .expect("true Core harvest must attach integration evidence to the ship and AC-3");
    let derived = thala_domain::next_step::derive_next_step(
        &facts,
        &thala_git::cli::GitCli::open(&fixture.runtime.repo_dir).expect("open fixture Git"),
        &thala_domain::ports::DeterministicFallback,
    );
    let thala_domain::next_step::Derivation::Continue(step) = derived else {
        panic!("open claim remains in the Core loop: {derived:#?}");
    };
    assert!(
        step.trace.criteria.iter().any(|evaluation| {
            evaluation.id == AcceptanceCriterionId::from("AC-3")
                && matches!(
                    evaluation.verdict,
                    thala_domain::next_step::CriterionVerdict::Satisfied { .. }
                )
        }),
        "integration evidence must satisfy AC-3; trace={:#?}; evidence={evidence:#?}",
        step.trace.criteria
    );
    assert!(evidence.accepted);
    assert_eq!(
        facts
            .jobs
            .iter()
            .filter(|job| job.stage.as_ref() == "integration-gate")
            .count(),
        1,
        "a satisfied integration gate must not be dispatched again on the following tick"
    );
    assert_eq!(view.facts_seq, facts.observed_seq);
    core.request_stop().expect("request Core shutdown");
    assert!(core.wait().expect("Core shutdown").success());

    assert_eq!(
        fixture.result().binding.actual_build,
        fixture.job.input.expected_build
    );
    assert_eq!(persisted_acceptance(&fixture).0, "applied");
    let evidence = fixture.evidence().expect("ship gate evidence is persisted");
    assert_eq!(
        evidence.subject,
        thala_domain::evidence::EvidenceSubject::ShipCandidate(
            fixture
                .job
                .input
                .ship_candidate_input
                .clone()
                .expect("ship candidate input")
        )
    );
    assert!(evidence.accepted);
}

#[test]
fn c4_1302_preseeded_ignored_artifact_is_history_only() {
    let fixture = common::harvest::CoreHarvestFixture::measured_gate(
        "c4-1302-preseeded-artifact",
        GateRunnerKind::CargoTest,
    );
    fixture.update_terminal(|terminal| {
        terminal
            .build_location
            .as_mut()
            .unwrap()
            .worktree_fresh_at_launch = false;
    });
    common::wp10_harvest::confirm_synthetic_exit(&fixture);
    fixture.collect_with_real_core();

    assert_eq!(fixture.result().binding.actual_build, None);
    assert_eq!(persisted_acceptance(&fixture).0, "history_only");
}

#[test]
fn c4_1302_tracked_change_during_run_is_history_only() {
    let fixture = common::harvest::CoreHarvestFixture::measured_gate(
        "c4-1302-tracked-change",
        GateRunnerKind::CargoTest,
    );
    fixture.update_terminal(|terminal| {
        terminal
            .build_location
            .as_mut()
            .unwrap()
            .tracked_matches_baseline = false;
    });
    common::wp10_harvest::confirm_synthetic_exit(&fixture);
    fixture.collect_with_real_core();

    assert_eq!(fixture.result().binding.actual_build, None);
    assert_eq!(persisted_acceptance(&fixture).0, "history_only");
}

#[test]
fn c4_1302_cargo_config_target_dir_overridden_by_env() {
    let fixture = common::harvest::CoreHarvestFixture::measured_gate(
        "c4-1302-target-dir-env",
        GateRunnerKind::CargoTest,
    );
    fixture.update_terminal(|terminal| {
        terminal
            .build_location
            .as_mut()
            .unwrap()
            .executed_artifacts
            .as_mut()
            .unwrap()[0]
            .path = "target/debug/deps/fixture-test".into();
    });
    common::wp10_harvest::confirm_synthetic_exit(&fixture);
    fixture.collect_with_real_core();

    assert_eq!(
        fixture.result().binding.actual_build,
        fixture.job.input.expected_build
    );
    assert_eq!(persisted_acceptance(&fixture).0, "applied");
}

#[test]
fn c4_1302_measured_with_isolated_git_env() {
    let fixture = common::harvest::CoreHarvestFixture::measured_gate(
        "c4-1302-isolated-git",
        GateRunnerKind::CargoTest,
    );
    fixture.update_terminal(|terminal| {
        terminal
            .build_location
            .as_mut()
            .unwrap()
            .measured_with_isolated_git = true;
    });
    common::wp10_harvest::confirm_synthetic_exit(&fixture);
    fixture.collect_with_real_core();

    assert_eq!(
        fixture.result().binding.actual_build,
        fixture.job.input.expected_build
    );
    assert_eq!(persisted_acceptance(&fixture).0, "applied");
}

#[test]
fn c4_1302_reviewer_result_measured_and_applied() {
    use std::path::Path;
    use std::time::{Duration, Instant};

    let fixture = common::harvest::CoreHarvestFixture::reviewer_for_core_confirm4(
        "c4-1302-reviewer-measured",
    );
    common::wp10_harvest::confirm_synthetic_exit(&fixture);
    fixture.collect_with_real_core();

    assert_eq!(
        fixture.result().binding.actual_build,
        fixture.job.input.expected_build
    );
    assert_eq!(persisted_acceptance(&fixture).0, "applied");
    let evidence = fixture.evidence().expect("reviewer evidence is persisted");
    assert!(evidence.accepted);
    assert!(matches!(
        evidence.verdict,
        thala_domain::evidence::EvidenceVerdict::Pass
    ));
    assert_eq!(
        evidence.criteria,
        BTreeSet::from([AcceptanceCriterionId::from("AC-2")]),
        "review evidence must name the criterion mapped to its reviewer stage"
    );

    let reviewer_attempts_before =
        thala_store::facts::load_jobs(&fixture.connection, &fixture.job.claim)
            .expect("load reviewer attempts after harvest")
            .into_iter()
            .filter(|job| job.stage == fixture.job.stage)
            .count();
    let tick_path = Path::new(&fixture.config.paths.state_dir).join("core-tick.json");
    let tick_before = std::fs::metadata(&tick_path)
        .and_then(|metadata| metadata.modified())
        .expect("read tick timestamp after first Core collection");
    let mut core = common::core_loop::spawn_core(
        &fixture.runtime,
        &fixture.config,
        "ri-1302-review-follow-up-tick",
    )
    .expect("spawn another real Core for the next tick");
    core.wait_for_runtime_identity()
        .expect("follow-up Core publishes runtime identity");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if std::fs::metadata(&tick_path)
            .and_then(|metadata| metadata.modified())
            .is_ok_and(|modified| modified > tick_before)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not publish its next tick"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    core.request_stop().expect("stop follow-up Core");
    assert!(core.wait().expect("follow-up Core shutdown").success());

    let facts = thala_store::facts::load_claim_facts(&fixture.connection, &fixture.job.claim)
        .expect("load facts after follow-up Core tick");
    let git = thala_git::cli::GitCli::open(&fixture.runtime.repo_dir)
        .expect("open isolated Git repository");
    let step = match thala_domain::next_step::derive_next_step(
        &facts,
        &git,
        &thala_domain::ports::DeterministicFallback,
    ) {
        thala_domain::next_step::Derivation::Continue(step) => step,
        thala_domain::next_step::Derivation::Close(_) => panic!("claim remains open"),
    };
    assert!(
        step.trace.criteria.iter().any(|evaluation| {
            evaluation.id == AcceptanceCriterionId::from("AC-2")
                && matches!(
                    &evaluation.verdict,
                    thala_domain::next_step::CriterionVerdict::Satisfied { evidence: id }
                        if id == &evidence.id
                )
        }),
        "accepted reviewer evidence must satisfy AC-2; evaluations: {:#?}",
        step.trace.criteria,
    );
    assert!(
        !step.actions().iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(ready) if ready.stage == fixture.job.stage
        )),
        "Satisfied review must not be dispatched again on the next Core tick"
    );
    let reviewer_attempts_after =
        thala_store::facts::load_jobs(&fixture.connection, &fixture.job.claim)
            .expect("load reviewer attempts after follow-up tick")
            .into_iter()
            .filter(|job| job.stage == fixture.job.stage)
            .count();
    assert_eq!(reviewer_attempts_after, reviewer_attempts_before);
}

#[test]
fn c4_1302_live_installed_binary_on_path_is_history_only() {
    let fixture = common::harvest::CoreHarvestFixture::unmeasured_gate("c4-1302-installed-binary");
    common::wp10_harvest::confirm_synthetic_exit(&fixture);
    fixture.collect_with_real_core();

    assert_eq!(fixture.result().binding.actual_build, None);
    assert_eq!(persisted_acceptance(&fixture).0, "history_only");
}

#[test]
fn c4_1302_non_current_harvest_does_not_raise() {
    let fixture = common::harvest::CoreHarvestFixture::non_current_reviewer("c4-1302-non-current");
    fixture.update_terminal(|terminal| {
        terminal
            .build_location
            .as_mut()
            .unwrap()
            .tracked_matches_baseline = false;
    });
    common::wp10_harvest::confirm_synthetic_exit(&fixture);
    fixture.collect_with_real_core();

    assert_eq!(persisted_acceptance(&fixture).0, "history_only");
    let collected: bool = fixture
        .connection
        .query_row(
            "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
            |row| row.get(0),
        )
        .expect("read terminal collection state");
    assert!(collected, "non-current result was committed and collected");
}

#[test]
fn c4_1302_crlf_checkout_unmodified_is_not_flagged() {
    let fixture = common::harvest::CoreHarvestFixture::measured_gate(
        "c4-1302-crlf-baseline",
        GateRunnerKind::CargoTest,
    );
    fixture.update_terminal(|terminal| {
        let location = terminal.build_location.as_mut().unwrap();
        location.tracked_matches_baseline = true;
        location.worktree_fresh_at_launch = true;
    });
    common::wp10_harvest::confirm_synthetic_exit(&fixture);
    fixture.collect_with_real_core();

    assert_eq!(
        fixture.result().binding.actual_build,
        fixture.job.input.expected_build
    );
    assert_eq!(persisted_acceptance(&fixture).0, "applied");
}

#[test]
fn c4_1302_cargo_partial_artifacts_with_compile_failure_is_not_pass() {
    let failed_build = common::harvest::CoreHarvestFixture::measured_gate(
        "c4-1302-partial-build-exit-101",
        GateRunnerKind::CargoTest,
    );
    failed_build.update_terminal(|terminal| {
        terminal.exit_code = Some(101);
        let location = terminal.build_location.as_mut().unwrap();
        location.gate_build_succeeded = Some(false);
        location.executed_artifacts = Some(Vec::new());
    });
    common::wp10_harvest::confirm_synthetic_exit(&failed_build);
    failed_build.collect_with_real_core();

    assert_eq!(
        failed_build.result().binding.actual_build,
        failed_build.job.input.expected_build
    );
    let evidence = failed_build
        .evidence()
        .expect("failed compile produces gate evidence");
    assert!(matches!(
        evidence.verdict,
        thala_domain::evidence::EvidenceVerdict::Fail { .. }
    ));
    assert!(evidence.accepted);

    let false_success = common::harvest::CoreHarvestFixture::measured_gate(
        "c4-1302-partial-build-exit-zero",
        GateRunnerKind::CargoTest,
    );
    false_success.update_terminal(|terminal| {
        terminal.exit_code = Some(0);
        let location = terminal.build_location.as_mut().unwrap();
        location.gate_build_succeeded = Some(false);
        location.executed_artifacts = Some(Vec::new());
    });
    common::wp10_harvest::confirm_synthetic_exit(&false_success);
    false_success.collect_with_real_core();

    assert_eq!(
        false_success.result().outcome,
        JobOutcome::Failed(thala_domain::job::FailureClass::OutputInvalid)
    );
    assert!(false_success.evidence().is_none());
}

#[test]
fn c4_1302_worktree_exec_tracked_script_with_package_in_worktree_binds_build() {
    let fixture = common::harvest::CoreHarvestFixture::measured_gate(
        "c4-1302-worktree-exec-local",
        GateRunnerKind::WorktreeExec,
    );
    common::wp10_harvest::confirm_synthetic_exit(&fixture);
    fixture.collect_with_real_core();

    assert_eq!(
        fixture.result().binding.actual_build,
        fixture.job.input.expected_build
    );
    assert_eq!(persisted_acceptance(&fixture).0, "applied");
}

#[test]
fn c4_1302_worktree_exec_installed_package_loaded_outside_worktree_is_history_only() {
    let fixture = common::harvest::CoreHarvestFixture::measured_gate(
        "c4-1302-worktree-exec-installed",
        GateRunnerKind::WorktreeExec,
    );
    fixture.update_terminal(|terminal| {
        let location = terminal.build_location.as_mut().unwrap();
        location.artifacts_verified = Some(false);
    });
    common::wp10_harvest::confirm_synthetic_exit(&fixture);
    fixture.collect_with_real_core();

    assert_eq!(fixture.result().binding.actual_build, None);
    assert_eq!(persisted_acceptance(&fixture).0, "history_only");
}

#[test]
fn c4_1302_worktree_exec_unloaded_or_child_process_package_is_history_only() {
    for (suffix, verified) in [
        ("unloaded", false),
        ("python-child", false),
        ("git-child", true),
        ("missing-pipe-record", false),
    ] {
        let fixture = common::harvest::CoreHarvestFixture::measured_gate(
            &format!("c4-1302-worktree-exec-{suffix}"),
            GateRunnerKind::WorktreeExec,
        );
        if !verified {
            fixture.update_terminal(|terminal| {
                terminal.build_location.as_mut().unwrap().artifacts_verified = Some(false);
            });
        }
        common::wp10_harvest::confirm_synthetic_exit(&fixture);
        fixture.collect_with_real_core();
        if verified {
            assert_eq!(
                fixture.result().binding.actual_build,
                fixture.job.input.expected_build
            );
            assert_eq!(persisted_acceptance(&fixture).0, "applied");
            assert!(fixture.evidence().is_some_and(|evidence| evidence.accepted));
        } else {
            assert_eq!(fixture.result().binding.actual_build, None, "{suffix}");
            assert_eq!(persisted_acceptance(&fixture).0, "history_only", "{suffix}");
            assert!(
                !fixture.evidence().is_some_and(|evidence| evidence.accepted),
                "{suffix}"
            );
        }
    }
}

fn persisted_acceptance(fixture: &common::harvest::CoreHarvestFixture) -> (String, Option<String>) {
    fixture
        .connection
        .query_row(
            "SELECT acceptance, mismatch_json FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("harvest transaction persisted a result")
}
