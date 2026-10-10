use std::collections::{BTreeMap, BTreeSet};

use thala_domain::agent::{
    actual_build_from_location, availability_inputs, effective_availability,
    gate_verdict_from_exit, job_result_from_terminal, merge_discovery, merge_quota_observation,
    observation_valid_until, path_within, workspace_violation, BuildInputKind, BuildLocationFacts,
    DiscoveryRecord, DiscoverySignalKind, ExecutedArtifact, GateRunnerKind, LoginState,
    QuotaReading, SkillSupport,
};
use thala_domain::authorization::AgentModel;
use thala_domain::digest::Digest;
use thala_domain::evidence::{EvidenceVerdict, Finding, FindingDisposition};
use thala_domain::gate::GateIdentity;
use thala_domain::ids::{BuildId, ClaimId, CommitId, JobId, Seq, StageId, TreeId};
use thala_domain::job::{
    CancelIntent, CancelReason, FailureClass, JobIsolation, JobOutcome, JobRef, LaunchKind,
    LaunchRecord, ProcessTreeRef, RuntimeEnvelope, RuntimeRecord, Shell, TerminalRecord,
    WorkspaceCheckFacts,
};
use thala_domain::persona::Persona;
use thala_domain::resource::{decide_availability, AvailabilityDecision, SubscriptionAvailability};
use thala_domain::skill::SkillListSnapshot;
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};

fn model() -> AgentModel {
    AgentModel {
        harness: "codex".into(),
        model: "model".into(),
    }
}

fn discovery(login: LoginState, observed_unix: u64) -> DiscoveryRecord {
    DiscoveryRecord {
        harness: thala_domain::agent::HarnessKind::Codex,
        cli_present: true,
        version: Some("1.0".into()),
        available_models: vec!["model".into()],
        login,
        quota_readable: true,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: BTreeSet::from([DiscoverySignalKind::CliVersion]),
        observed_unix,
        login_failure_valid_until_unix: None,
    }
}

fn availability() -> SubscriptionAvailability {
    SubscriptionAvailability {
        subscription: "codex-primary".into(),
        agent_model: AgentModel {
            harness: "codex".into(),
            model: "model".into(),
        },
        weekly_remaining_pct: Some(40),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: None,
        five_hour_reset_unix: None,
        observed_unix: Some(100),
        valid_until_unix: None,
    }
}

fn build_location() -> BuildLocationFacts {
    BuildLocationFacts {
        input: BuildInputKind::CurrentCandidate,
        gate_job: true,
        mutating_job: false,
        measured_with_isolated_git: true,
        cwd_in_worktree: true,
        worktree_fresh_at_launch: true,
        tracked_matches_baseline: true,
        runner: Some(GateRunnerKind::CargoTest),
        executed_artifacts: Some(vec![ExecutedArtifact {
            path: "target/debug/deps/gate-test".into(),
            digest: Digest([3; 32]),
            unchanged_after_run: true,
        }]),
        gate_build_succeeded: Some(true),
        artifacts_verified: Some(true),
        launch_tree: Some(TreeId::from("candidate-tree")),
        head_tree: Some(TreeId::from("candidate-tree")),
    }
}

fn launch(kind: LaunchKind) -> LaunchRecord {
    let job = JobRef {
        job: JobId::from("m3-job"),
        attempt: 1,
    };
    let gate = matches!(kind, LaunchKind::Gate { .. });
    LaunchRecord {
        format_version: 1,
        job,
        claim: ClaimId::from("m3-claim"),
        stage: StageId::from("m3-stage"),
        persona: if gate {
            Persona::Reviewer
        } else {
            Persona::Builder
        },
        kind,
        agent_model: if gate {
            AgentModel::local_gate()
        } else {
            model()
        },
        shell: Shell::Bash,
        shell_program: "/bin/bash".into(),
        stage_contract_digest: Digest([1; 32]),
        input_manifest_digest: Digest([2; 32]),
        skill_list_digest: Digest([3; 32]),
        materialized_skills: Vec::new(),
        skill_mount: "/protected/skills".into(),
        runtime_instance_id: "runtime".into(),
        nonce: "nonce".into(),
        isolation: JobIsolation::SameUidOptIn,
        worktree_path: Some("/tmp/worktree".into()),
        job_home: "/tmp/job-home".into(),
        argv: Vec::new(),
        env: BTreeMap::new(),
        uid_gid: None,
        timeout_secs: 10,
        launch_commit: Some(CommitId::from("launch-commit")),
        worktrees_before: BTreeSet::new(),
        seed_digests: BTreeMap::new(),
        checkout_baseline_digest: None,
    }
}

fn make_runtime_record(launch: &LaunchRecord) -> RuntimeRecord {
    RuntimeRecord {
        format_version: 1,
        job: launch.job.clone(),
        envelope: RuntimeEnvelope {
            runtime_instance_id: launch.runtime_instance_id.clone(),
            pid: 8,
            process_start_time: 9,
            process_group_id: 8,
            nonce: launch.nonce.clone(),
        },
        resolved_agent_model: launch.agent_model.clone(),
        process_tree: ProcessTreeRef::ProcessGroup { pgid: 8 },
        isolation: launch.isolation,
        launched_unix: 10,
    }
}

fn terminal(launch: &LaunchRecord) -> thala_domain::job::TerminalRecord {
    TerminalRecord {
        format_version: 1,
        job: launch.job.clone(),
        runtime_instance_id: launch.runtime_instance_id.clone(),
        nonce: launch.nonce.clone(),
        exit_code: Some(0),
        timed_out: false,
        stragglers_killed: 0,
        observed_agent_model: matches!(launch.kind, LaunchKind::Harness)
            .then(|| launch.agent_model.clone()),
        payload: None,
        failure_markers: BTreeSet::new(),
        used_skills: Vec::new(),
        skill_usage_reported: false,
        skills_after: launch.materialized_skills.clone(),
        build_location: None,
        workspace_check: Some(WorkspaceCheckFacts {
            head_branch: None,
            head_commit: launch.launch_commit.clone(),
            registered_branch: None,
            worktrees_after: BTreeSet::new(),
            seed_digests_after: launch.seed_digests.clone(),
            gitdir_entry_intact: true,
        }),
    }
}

fn result_for(
    launch: &LaunchRecord,
    runtime: &RuntimeRecord,
    terminal: Option<&TerminalRecord>,
    cancel: Option<&CancelIntent>,
    required_skills: &BTreeSet<Digest>,
    skill_usage_declared: bool,
    aliases: &[(String, String)],
) -> thala_domain::job::JobResult {
    job_result_from_terminal(
        launch,
        runtime,
        terminal,
        cancel,
        &SkillListSnapshot {
            entries: Vec::new(),
            scanned_seq: Seq(1),
        },
        required_skills,
        skill_usage_declared,
        aliases,
        &BTreeSet::new(),
        Seq(2),
    )
}

#[test]
fn s11_12_availability_inputs_unknown_login_is_credential_ok_logged_out_is_not() {
    let unknown = availability_inputs(
        &discovery(LoginState::Unknown, 200),
        "codex-primary",
        "model",
        None,
    );
    let logged_out = availability_inputs(
        &discovery(LoginState::LoggedOut, 200),
        "codex-primary",
        "model",
        None,
    );
    assert!(unknown.credential_ok);
    assert!(!logged_out.credential_ok);
    assert_eq!(
        decide_availability(&unknown),
        AvailabilityDecision::AvailableQuotaUnknown
    );
    assert_eq!(
        decide_availability(&logged_out),
        AvailabilityDecision::UnavailableDoctor
    );
}

#[test]
fn s17_2_merge_discovery_and_expiry_table() {
    let mut old = discovery(LoginState::LoggedOut, 10);
    old.login_failure_valid_until_unix = Some(100);
    let unknown = merge_discovery(Some(&old), discovery(LoginState::Unknown, 50), 99);
    assert_eq!(unknown.login, LoginState::LoggedOut);
    let expired = merge_discovery(Some(&old), discovery(LoginState::Unknown, 50), 100);
    assert_eq!(expired.login, LoginState::Unknown);

    let mut previous = availability();
    previous.rate_limited_retry_after_secs = Some(30);
    previous.valid_until_unix = Some(130);
    previous.observed_unix = Some(100);
    let latest_discovery = discovery(LoginState::LoggedOut, 110);
    let merged = merge_quota_observation(Some(&previous), None, &latest_discovery, 120).unwrap();
    assert_eq!(merged.rate_limited_retry_after_secs, Some(30));
    assert_eq!(merged.valid_until_unix, Some(130));
    assert!(!merged.credential_ok);
    assert_eq!(
        decide_availability(&merged),
        AvailabilityDecision::UnavailableDoctor
    );

    let effective = effective_availability(&merged, 130);
    assert_eq!(effective.rate_limited_retry_after_secs, None);
    assert_eq!(effective.weekly_remaining_pct, None);
}

#[test]
fn s17_2_observation_valid_until_table() {
    let cases = [
        (
            QuotaReading {
                weekly_remaining_pct: None,
                five_hour_exhausted: false,
                rate_limited_retry_after_secs: Some(30),
                weekly_reset_unix: None,
                five_hour_reset_unix: None,
            },
            130,
        ),
        (
            QuotaReading {
                weekly_remaining_pct: Some(9),
                five_hour_exhausted: false,
                rate_limited_retry_after_secs: None,
                weekly_reset_unix: Some(500),
                five_hour_reset_unix: None,
            },
            500,
        ),
        (
            QuotaReading {
                weekly_remaining_pct: None,
                five_hour_exhausted: true,
                rate_limited_retry_after_secs: None,
                weekly_reset_unix: None,
                five_hour_reset_unix: Some(300),
            },
            300,
        ),
        (
            QuotaReading {
                weekly_remaining_pct: None,
                five_hour_exhausted: false,
                rate_limited_retry_after_secs: None,
                weekly_reset_unix: None,
                five_hour_reset_unix: None,
            },
            3700,
        ),
    ];
    for (quota, expected) in cases {
        assert_eq!(observation_valid_until(100, &quota), expected);
    }
}

#[test]
fn c4_1302_gate_runner_artifact_rules_table() {
    let good = build_location();
    assert_eq!(
        actual_build_from_location(&good),
        Some(BuildId::of_integration_tree(&TreeId::from(
            "candidate-tree"
        )))
    );

    let mut outside = good.clone();
    outside.executed_artifacts.as_mut().unwrap()[0].path = "../outside/test".into();
    assert_eq!(actual_build_from_location(&outside), None);

    let mut changed = good.clone();
    changed.executed_artifacts.as_mut().unwrap()[0].unchanged_after_run = false;
    assert_eq!(actual_build_from_location(&changed), None);

    let mut build_failed = good.clone();
    build_failed.gate_build_succeeded = Some(false);
    build_failed.executed_artifacts = Some(Vec::new());
    assert_eq!(
        actual_build_from_location(&build_failed),
        Some(BuildId::of_integration_tree(&TreeId::from(
            "candidate-tree"
        )))
    );

    let mut untrusted = good;
    untrusted.measured_with_isolated_git = false;
    assert_eq!(actual_build_from_location(&untrusted), None);

    let mut worktree_exec = build_location();
    worktree_exec.runner = Some(GateRunnerKind::WorktreeExec);
    worktree_exec.executed_artifacts = Some(vec![ExecutedArtifact {
        path: "tests/gate.py".into(),
        digest: Digest([4; 32]),
        unchanged_after_run: true,
    }]);
    worktree_exec.gate_build_succeeded = None;
    assert!(actual_build_from_location(&worktree_exec).is_some());

    let mut unverified_entry = worktree_exec.clone();
    unverified_entry.artifacts_verified = Some(false);
    assert_eq!(actual_build_from_location(&unverified_entry), None);
    let mut outside_entry = worktree_exec.clone();
    outside_entry.executed_artifacts.as_mut().unwrap()[0].path = "../outside.py".into();
    assert_eq!(actual_build_from_location(&outside_entry), None);
    let mut multiple_entries = worktree_exec;
    multiple_entries
        .executed_artifacts
        .as_mut()
        .unwrap()
        .push(ExecutedArtifact {
            path: "tests/another.py".into(),
            digest: Digest([5; 32]),
            unchanged_after_run: true,
        });
    assert_eq!(actual_build_from_location(&multiple_entries), None);
}

#[test]
fn c4_1302_load_rule_never_substitutes_head_without_location() {
    let mut facts = build_location();
    facts.launch_tree = None;
    assert_eq!(actual_build_from_location(&facts), None);
    facts.launch_tree = Some(TreeId::from("candidate-tree"));
    facts.head_tree = Some(TreeId::from("other-tree"));
    assert_eq!(actual_build_from_location(&facts), None);
}

#[test]
fn gate_verdict_is_derived_only_from_exit() {
    let finding = Finding {
        id: "finding".into(),
        disposition: FindingDisposition::Repair,
    };
    assert_eq!(
        gate_verdict_from_exit(Some(0), vec![finding.clone()]),
        EvidenceVerdict::Pass
    );
    assert_eq!(
        gate_verdict_from_exit(None, vec![finding.clone()]),
        EvidenceVerdict::Fail {
            findings: vec![finding.clone()]
        }
    );
    assert_eq!(
        gate_verdict_from_exit(Some(2), vec![finding.clone()]),
        EvidenceVerdict::Fail {
            findings: vec![finding]
        }
    );
}

#[test]
fn path_within_is_component_aware_and_rejects_parent_segments() {
    assert!(path_within("/work/tree", "/work/tree/src/lib.rs"));
    assert!(path_within("/work/tree", "/work/tree"));
    assert!(!path_within("/work/tree", "/work/tree-other/src.rs"));
    assert!(!path_within("/work/tree", "/work/tree/../outside"));
}

#[test]
fn f_t6_terminal_identity_is_checked_before_timeout() {
    let launch = launch(LaunchKind::Harness);
    let runtime = make_runtime_record(&launch);
    let mut terminal = terminal(&launch);
    terminal.timed_out = true;
    terminal.nonce = "wrong-nonce".into();
    let result = job_result_from_terminal(
        &launch,
        &runtime,
        Some(&terminal),
        None,
        &SkillListSnapshot {
            entries: Vec::new(),
            scanned_seq: Seq(1),
        },
        &BTreeSet::new(),
        false,
        &[],
        &BTreeSet::new(),
        Seq(2),
    );
    assert_eq!(
        result.outcome,
        JobOutcome::Failed(FailureClass::OutputInvalid)
    );
}

#[test]
fn c4_379_gate_nonzero_exit_is_completed_with_fail_verdict() {
    let launch = launch(LaunchKind::Gate {
        gate: GateIdentity(Digest([9; 32])),
        command: "cargo test".into(),
        required_environment: "".into(),
        runner: Some(GateRunnerKind::CargoTest),
    });
    let runtime = make_runtime_record(&launch);
    let mut terminal = terminal(&launch);
    terminal.exit_code = Some(7);
    terminal.failure_markers = BTreeSet::from([thala_domain::agent::FailureMarker::AuthRequired]);
    let result = job_result_from_terminal(
        &launch,
        &runtime,
        Some(&terminal),
        None,
        &SkillListSnapshot {
            entries: Vec::new(),
            scanned_seq: Seq(1),
        },
        &BTreeSet::new(),
        false,
        &[],
        &BTreeSet::new(),
        Seq(2),
    );
    assert_eq!(
        result.outcome,
        JobOutcome::Completed {
            payload: serde_json::Value::Null
        }
    );
    assert_eq!(
        result.binding.resolved_agent_model,
        AgentModel::local_gate()
    );
    assert!(matches!(
        gate_verdict_from_exit(result.terminal_exit, Vec::new()),
        EvidenceVerdict::Fail { findings } if findings.is_empty()
    ));
}

#[test]
fn workspace_violation_fails_closed_for_missing_builder_check() {
    let mut builder = launch(LaunchKind::Harness);
    assert_eq!(
        workspace_violation(&builder, None, &BTreeSet::new()),
        Some(FailureClass::BranchMutation)
    );
    let valid = terminal(&builder).workspace_check.unwrap();
    assert_eq!(
        workspace_violation(&builder, Some(&valid), &BTreeSet::new()),
        None
    );

    let mut branch_changed = valid.clone();
    branch_changed.head_commit = Some(CommitId::from("other-commit"));
    assert_eq!(
        workspace_violation(&builder, Some(&branch_changed), &BTreeSet::new()),
        Some(FailureClass::BranchMutation)
    );
    let mut gitdir_changed = valid.clone();
    gitdir_changed.gitdir_entry_intact = false;
    assert_eq!(
        workspace_violation(&builder, Some(&gitdir_changed), &BTreeSet::new()),
        Some(FailureClass::BranchMutation)
    );
    let mut unregistered_worktree = valid.clone();
    unregistered_worktree
        .worktrees_after
        .insert("foreign-tree".into());
    assert_eq!(
        workspace_violation(&builder, Some(&unregistered_worktree), &BTreeSet::new()),
        Some(FailureClass::BranchMutation)
    );
    assert_eq!(
        workspace_violation(
            &builder,
            Some(&unregistered_worktree),
            &BTreeSet::from(["foreign-tree".into()]),
        ),
        None
    );
    let mut seed_changed = valid;
    seed_changed
        .seed_digests_after
        .insert("config".into(), Digest([3; 32]));
    assert_eq!(
        workspace_violation(&builder, Some(&seed_changed), &BTreeSet::new()),
        Some(FailureClass::InputMutation)
    );
    builder.persona = Persona::Reviewer;
    assert_eq!(workspace_violation(&builder, None, &BTreeSet::new()), None);
}

#[test]
fn snapshot_m1_agent_capability_and_quota_json_round_trip_id_unchanged() {
    let capability = Snapshot::new(
        SnapshotKind::AgentCapability,
        Seq(17),
        SnapshotBody::AgentCapability {
            available: vec![model()],
            discovered: Vec::new(),
        },
    )
    .unwrap();
    let capability_id = capability.id.clone();
    let mut legacy_capability = serde_json::to_value(&capability).unwrap();
    legacy_capability["body"]["agent_capability"]
        .as_object_mut()
        .unwrap()
        .remove("discovered");
    let decoded_capability: Snapshot = serde_json::from_value(legacy_capability).unwrap();
    assert_eq!(decoded_capability.id, capability_id);
    assert_eq!(
        serde_json::to_value(decoded_capability).unwrap()["body"]["agent_capability"]
            .get("discovered"),
        None
    );

    let mut legacy_quota_value = availability();
    legacy_quota_value.observed_unix = None;
    legacy_quota_value.valid_until_unix = None;
    let quota = Snapshot::new(
        SnapshotKind::Quota,
        Seq(18),
        SnapshotBody::Quota(legacy_quota_value),
    )
    .unwrap();
    let quota_id = quota.id.clone();
    let mut legacy_quota = serde_json::to_value(&quota).unwrap();
    let quota_body = legacy_quota["body"]["quota"].as_object_mut().unwrap();
    for key in [
        "weekly_reset_unix",
        "five_hour_reset_unix",
        "observed_unix",
        "valid_until_unix",
    ] {
        quota_body.remove(key);
    }
    let decoded_quota: Snapshot = serde_json::from_value(legacy_quota).unwrap();
    assert_eq!(decoded_quota.id, quota_id);
    let encoded_quota = serde_json::to_value(decoded_quota).unwrap();
    for key in [
        "weekly_reset_unix",
        "five_hour_reset_unix",
        "observed_unix",
        "valid_until_unix",
    ] {
        assert_eq!(encoded_quota["body"]["quota"].get(key), None);
    }
}

#[test]
fn job_result_from_terminal_7_4_1_priority_table() {
    let mut harness = launch(LaunchKind::Harness);
    let runtime = make_runtime_record(&harness);
    let empty = BTreeSet::new();

    let timeout_cancel = CancelIntent {
        job: harness.job.clone(),
        reason: CancelReason::Timeout,
        detail: thala_domain::ids::NonEmptyString::new("deadline elapsed").unwrap(),
        origin: thala_domain::decision::DecisionOrigin::Core,
    };
    assert_eq!(
        result_for(
            &harness,
            &runtime,
            None,
            Some(&timeout_cancel),
            &empty,
            true,
            &[]
        )
        .outcome,
        JobOutcome::Failed(FailureClass::Timeout)
    );
    assert_eq!(
        result_for(&harness, &runtime, None, None, &empty, true, &[]).outcome,
        JobOutcome::Failed(FailureClass::ProcessCrash)
    );

    let mut timed_out = terminal(&harness);
    timed_out.timed_out = true;
    assert_eq!(
        result_for(
            &harness,
            &runtime,
            Some(&timed_out),
            None,
            &empty,
            true,
            &[]
        )
        .outcome,
        JobOutcome::Failed(FailureClass::Timeout)
    );

    let mut mutated_skills = terminal(&harness);
    mutated_skills
        .skills_after
        .push(("unexpected".into(), Digest([8; 32])));
    assert_eq!(
        result_for(
            &harness,
            &runtime,
            Some(&mutated_skills),
            None,
            &empty,
            true,
            &[]
        )
        .outcome,
        JobOutcome::Failed(FailureClass::InputMutation)
    );

    let mut workspace_changed = terminal(&harness);
    workspace_changed
        .workspace_check
        .as_mut()
        .unwrap()
        .gitdir_entry_intact = false;
    assert_eq!(
        result_for(
            &harness,
            &runtime,
            Some(&workspace_changed),
            None,
            &empty,
            true,
            &[]
        )
        .outcome,
        JobOutcome::Failed(FailureClass::BranchMutation)
    );

    let mut missing_workspace_check = terminal(&harness);
    missing_workspace_check.workspace_check = None;
    assert_eq!(
        result_for(
            &harness,
            &runtime,
            Some(&missing_workspace_check),
            None,
            &empty,
            true,
            &[]
        )
        .outcome,
        JobOutcome::Failed(FailureClass::BranchMutation)
    );

    let mut failure_without_identity = terminal(&harness);
    failure_without_identity.exit_code = Some(1);
    failure_without_identity.observed_agent_model = None;
    failure_without_identity.failure_markers =
        BTreeSet::from([thala_domain::agent::FailureMarker::AuthRequired]);
    let failed = result_for(
        &harness,
        &runtime,
        Some(&failure_without_identity),
        None,
        &empty,
        true,
        &[],
    );
    assert_eq!(failed.outcome, JobOutcome::Failed(FailureClass::Auth));
    assert_eq!(
        failed.binding.resolved_agent_model,
        runtime.resolved_agent_model
    );

    let mut missing_identity = terminal(&harness);
    missing_identity.observed_agent_model = None;
    assert_eq!(
        result_for(
            &harness,
            &runtime,
            Some(&missing_identity),
            None,
            &empty,
            true,
            &[]
        )
        .outcome,
        JobOutcome::Failed(FailureClass::ContractViolation)
    );

    let required = BTreeSet::from([Digest([4; 32])]);
    let mut unreported_required = terminal(&harness);
    assert_eq!(
        result_for(
            &harness,
            &runtime,
            Some(&unreported_required),
            None,
            &required,
            true,
            &[],
        )
        .outcome,
        JobOutcome::Failed(FailureClass::ContractViolation)
    );
    unreported_required.skill_usage_reported = true;
    assert_eq!(
        result_for(
            &harness,
            &runtime,
            Some(&unreported_required),
            None,
            &required,
            true,
            &[],
        )
        .outcome,
        JobOutcome::Failed(FailureClass::ContractViolation)
    );

    let mut invalid_skill = terminal(&harness);
    invalid_skill.skill_usage_reported = true;
    invalid_skill.used_skills = vec![("not-materialized".into(), Digest([7; 32]))];
    assert_eq!(
        result_for(
            &harness,
            &runtime,
            Some(&invalid_skill),
            None,
            &empty,
            true,
            &[]
        )
        .outcome,
        JobOutcome::Failed(FailureClass::OutputInvalid)
    );
    invalid_skill.used_skills.clear();
    assert_eq!(
        result_for(
            &harness,
            &runtime,
            Some(&invalid_skill),
            None,
            &empty,
            false,
            &[]
        )
        .outcome,
        JobOutcome::Failed(FailureClass::OutputInvalid)
    );

    let completed = result_for(
        &harness,
        &runtime,
        Some(&terminal(&harness)),
        None,
        &empty,
        true,
        &[],
    );
    assert_eq!(
        completed.outcome,
        JobOutcome::Completed {
            payload: serde_json::Value::Null,
        }
    );

    let selected = AgentModel {
        harness: "codex".into(),
        model: "m-a".into(),
    };
    harness.agent_model = selected.clone();
    let runtime = make_runtime_record(&harness);
    let aliases = vec![("m-a".to_owned(), "m-a-2026-10-01".to_owned())];
    for (observed_name, expected) in [
        ("m-a", selected.clone()),
        ("m-a-2026-10-01", selected.clone()),
        (
            "m-a-preview",
            AgentModel {
                harness: "codex".into(),
                model: "m-a-preview".into(),
            },
        ),
        (
            "m-ab",
            AgentModel {
                harness: "codex".into(),
                model: "m-ab".into(),
            },
        ),
    ] {
        let mut output = terminal(&harness);
        output.observed_agent_model = Some(AgentModel {
            harness: "codex".into(),
            model: observed_name.into(),
        });
        assert_eq!(
            result_for(
                &harness,
                &runtime,
                Some(&output),
                None,
                &empty,
                true,
                &aliases
            )
            .binding
            .resolved_agent_model,
            expected
        );
    }
}

#[test]
fn c5_failure_without_identity_keeps_failure_class() {
    let launch = launch(LaunchKind::Harness);
    let runtime = make_runtime_record(&launch);
    let cases = [
        (
            thala_domain::agent::FailureMarker::RateLimited,
            FailureClass::RateLimited,
        ),
        (
            thala_domain::agent::FailureMarker::AuthRequired,
            FailureClass::Auth,
        ),
        (
            thala_domain::agent::FailureMarker::WeeklyQuotaExhausted,
            FailureClass::WeeklyQuotaExhausted,
        ),
        (
            thala_domain::agent::FailureMarker::ModelUnavailable,
            FailureClass::ModelUnavailable,
        ),
    ];
    for (marker, expected) in cases {
        let mut terminal = terminal(&launch);
        terminal.exit_code = Some(1);
        terminal.observed_agent_model = None;
        terminal.failure_markers.insert(marker);
        let result = result_for(
            &launch,
            &runtime,
            Some(&terminal),
            None,
            &BTreeSet::new(),
            true,
            &[],
        );
        assert_eq!(result.outcome, JobOutcome::Failed(expected));
        assert_ne!(expected.recovery(), thala_domain::job::Recovery::Semantic);
        assert_eq!(
            result.binding.resolved_agent_model,
            runtime.resolved_agent_model
        );
    }
}

#[test]
fn c5_alias_table_exact_match_only() {
    let mut launch = launch(LaunchKind::Harness);
    launch.agent_model = AgentModel {
        harness: "codex".into(),
        model: "m-a".into(),
    };
    let runtime = make_runtime_record(&launch);
    let aliases = [("m-a".to_owned(), "m-a-2026-10-01".to_owned())];
    let cases = [
        ("m-a", "m-a"),
        ("m-a-2026-10-01", "m-a"),
        ("m-a-preview", "m-a-preview"),
        ("m-ab", "m-ab"),
    ];
    for (observed_name, expected_name) in cases {
        let mut terminal = terminal(&launch);
        terminal.observed_agent_model = Some(AgentModel {
            harness: "codex".into(),
            model: observed_name.into(),
        });
        assert_eq!(
            result_for(
                &launch,
                &runtime,
                Some(&terminal),
                None,
                &BTreeSet::new(),
                true,
                &aliases
            )
            .binding
            .resolved_agent_model,
            AgentModel {
                harness: "codex".into(),
                model: expected_name.into(),
            }
        );
    }
}
