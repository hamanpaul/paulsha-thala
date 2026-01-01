use proptest::prelude::*;
use serde::{de::DeserializeOwned, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use thala_domain::agent::{
    actual_build_from_location, availability_inputs, cancel_targets, effective_availability,
    gate_verdict_from_exit, harvest_acceptance, is_gate_stage, job_result_from_terminal,
    merge_discovery, merge_quota_observation, observation_valid_until, path_within,
    quota_after_job, workspace_violation, BuildInputKind, BuildLocationFacts, DiscoveryRecord,
    DiscoverySignalKind, ExecutedArtifact, FailureMarker, GateRunnerKind, LoginState, QuotaReading,
    SkillSupport, UnavailableReasonKind,
};
use thala_domain::authorization::AgentModel;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::closure::Closure;
use thala_domain::digest::Digest;
use thala_domain::evidence::{EvidenceVerdict, Finding, FindingDisposition};
use thala_domain::gate::GateIdentity;
use thala_domain::ids::{
    BudgetId, BuildId, ClaimId, CommitId, DecisionId, JobId, NonEmptyString, ReservationId, Seq,
    StageId, TreeId,
};
use thala_domain::job::{
    CancelIntent, CancelReason, FailureClass, InputManifest, Job, JobIsolation, JobOutcome, JobRef,
    JobState, LaunchKind, LaunchRecord, ProcessTreeRef, RuntimeEnvelope, RuntimeRecord, Shell,
    TerminalRecord, WorkspaceCheckFacts,
};
use thala_domain::next_step::{derive_next_step, Derivation};
use thala_domain::persona::Persona;
use thala_domain::ports::DeterministicFallback;
use thala_domain::projection::{
    derived_view_for, events_page_is_gapless, notification_event_id, validate_submit,
    MonitorCursor, NotificationKind, NotificationRecord, SubmitRecord,
};
use thala_domain::resource::{decide_availability, AvailabilityDecision, SubscriptionAvailability};
use thala_domain::skill::SkillFileFacts;
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_testkit::builders::{facts_git_for_test, ClaimFactsBuilder};

fn model() -> AgentModel {
    AgentModel {
        harness: "codex".into(),
        model: "model".into(),
    }
}

fn submit_record_with_claim(claim: &str) -> SubmitRecord {
    let facts = ClaimFactsBuilder::new("submit-claim-template").build();
    SubmitRecord {
        claim: ClaimId::from(claim),
        issue: None,
        repo: facts.claim.repo.as_ref().to_owned(),
        target_branch: facts.claim.target_branch.as_ref().to_owned(),
        spec: facts.spec,
        authorization: facts.authorization,
        budget: Budget::new(
            BudgetId::from("submit-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(ClaimId::from(claim)),
            Units(100),
        )
        .expect("claim budget matches the submitted claim"),
        workflow: facts.workflow.kind,
    }
}

#[test]
fn s7_submit_rejects_claim_ids_that_are_not_safe_single_path_components() {
    for claim in [
        "",
        ".",
        "..",
        ".hidden",
        "../escape",
        "/absolute",
        "C:drive",
        "has space",
        "含中文字",
    ] {
        assert!(
            validate_submit(&submit_record_with_claim(claim)).is_err(),
            "unsafe claim id must be rejected: {claim:?}"
        );
    }

    let too_long = "a".repeat(129);
    assert!(validate_submit(&submit_record_with_claim(&too_long)).is_err());
    let maximum_length = "a".repeat(128);
    for claim in ["a", "A._-9", maximum_length.as_str()] {
        assert!(
            validate_submit(&submit_record_with_claim(claim)).is_ok(),
            "safe claim id must be accepted: {claim:?}"
        );
    }
}

fn discovery(login: LoginState, observed_unix: u64) -> DiscoveryRecord {
    DiscoveryRecord {
        harness: thala_domain::agent::HarnessKind::Codex,
        unavailable_reason: None,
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

#[test]
fn discovery_record_unavailable_reason_reads_legacy_json() {
    let legacy = r#"{"harness":"copilot","cli_present":false,"version":null,"available_models":[],"login":"unknown","quota_readable":false,"skill_support":"unknown","signals":[],"observed_unix":123}"#;

    let record: DiscoveryRecord = serde_json::from_str(legacy).unwrap();

    assert_eq!(record.unavailable_reason, None);
    assert_eq!(serde_json::to_string(&record).unwrap(), legacy);
}

#[test]
fn discovery_record_none_unavailable_reason_keeps_legacy_json() {
    let record = discovery(LoginState::LoggedIn, 123);

    assert_eq!(
        serde_json::to_string(&record).unwrap(),
        r#"{"harness":"codex","cli_present":true,"version":"1.0","available_models":["model"],"login":"logged_in","quota_readable":true,"skill_support":"materialized_directory","signals":["cli_version"],"observed_unix":123}"#
    );
    assert_eq!(
        serde_json::to_value(&record)
            .unwrap()
            .get("unavailable_reason"),
        None
    );
}

#[test]
fn discovery_record_owner_disabled_unavailable_reason_round_trips() {
    let mut record = discovery(LoginState::Unknown, 123);
    record.unavailable_reason = Some(UnavailableReasonKind::OwnerDisabled);

    let encoded = serde_json::to_value(&record).unwrap();
    assert_eq!(encoded["unavailable_reason"], "owner_disabled");
    assert_eq!(
        serde_json::from_value::<DiscoveryRecord>(encoded).unwrap(),
        record
    );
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
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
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

fn harness_build_location(launch: &LaunchRecord) -> BuildLocationFacts {
    let mut facts = build_location();
    facts.gate_job = false;
    facts.mutating_job = launch.persona == Persona::Builder;
    facts.runner = None;
    facts.executed_artifacts = None;
    facts.gate_build_succeeded = None;
    facts.artifacts_verified = None;
    facts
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
        build_input: None,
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
        rate_limit_retry_after_secs: None,
        quota_windows: Vec::new(),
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
            head_descends_from_launch: true,
            registered_branch: None,
            worktrees_after: BTreeSet::new(),
            seed_digests_after: launch.seed_digests.clone(),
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
    let recovered = availability_inputs(&expired, "codex-primary", "model", None);
    assert!(recovered.credential_ok);
    assert_eq!(
        decide_availability(&recovered),
        AvailabilityDecision::AvailableQuotaUnknown,
        "login state recovers at its deadline without waiting for another job result"
    );

    let mut expired_failure = discovery(LoginState::LoggedOut, 50);
    expired_failure.login_failure_valid_until_unix = Some(100);
    let expired_failure = merge_discovery(None, expired_failure, 100);
    assert_eq!(expired_failure.login, LoginState::Unknown);
    assert!(availability_inputs(&expired_failure, "codex-primary", "model", None).credential_ok);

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
fn s17_2_merge_quota_observation_table_covers_fresh_unknown_expiry_and_discovery() {
    let latest_discovery = discovery(LoginState::LoggedIn, 200);
    let mut previous = availability();
    previous.weekly_remaining_pct = Some(8);
    previous.five_hour_exhausted = true;
    previous.rate_limited_retry_after_secs = Some(30);
    previous.weekly_reset_unix = Some(500);
    previous.five_hour_reset_unix = Some(400);
    previous.observed_unix = Some(100);
    previous.valid_until_unix = Some(300);

    let mut known_fresh = availability();
    known_fresh.weekly_remaining_pct = Some(40);
    let replaced = merge_quota_observation(
        Some(&previous),
        Some(known_fresh.clone()),
        &latest_discovery,
        200,
    )
    .unwrap();
    assert_eq!(replaced.weekly_remaining_pct, Some(40));
    assert!(!replaced.five_hour_exhausted);
    assert_eq!(replaced.rate_limited_retry_after_secs, None);

    let mut unknown_fresh = availability();
    unknown_fresh.weekly_remaining_pct = None;
    let retained = merge_quota_observation(
        Some(&previous),
        Some(unknown_fresh.clone()),
        &latest_discovery,
        200,
    )
    .unwrap();
    assert_eq!(retained.weekly_remaining_pct, Some(8));
    assert!(retained.five_hour_exhausted);
    assert_eq!(retained.rate_limited_retry_after_secs, Some(30));
    assert_eq!(retained.weekly_reset_unix, Some(500));
    assert_eq!(retained.five_hour_reset_unix, Some(400));
    assert_eq!(retained.observed_unix, Some(100));
    assert_eq!(retained.valid_until_unix, Some(300));
    assert!(retained.credential_ok);
    assert!(retained.cli_present);

    let expired = merge_quota_observation(
        Some(&previous),
        Some(unknown_fresh.clone()),
        &latest_discovery,
        300,
    )
    .unwrap();
    assert_eq!(expired.weekly_remaining_pct, None);
    assert!(!expired.five_hour_exhausted);
    assert_eq!(expired.rate_limited_retry_after_secs, None);

    assert_eq!(
        merge_quota_observation(Some(&previous), None, &latest_discovery, 300),
        None,
        "an expired failure with no fresh row must disappear"
    );

    let mut non_failure = availability();
    non_failure.weekly_remaining_pct = Some(50);
    assert_eq!(
        merge_quota_observation(Some(&non_failure), None, &latest_discovery, 200),
        None,
        "a previous available observation is not retained when discovery is unknown"
    );

    let mut missing_cli = discovery(LoginState::LoggedIn, 210);
    missing_cli.cli_present = false;
    let from_missing_cli =
        merge_quota_observation(Some(&previous), None, &missing_cli, 200).unwrap();
    assert!(!from_missing_cli.cli_present);
    assert!(!from_missing_cli.credential_ok);
    assert_eq!(
        decide_availability(&from_missing_cli),
        AvailabilityDecision::UnavailableDoctor
    );

    let logged_out = merge_quota_observation(
        Some(&previous),
        None,
        &discovery(LoginState::LoggedOut, 210),
        200,
    )
    .unwrap();
    assert!(!logged_out.credential_ok);
    assert_eq!(
        decide_availability(&logged_out),
        AvailabilityDecision::UnavailableDoctor
    );
}

#[test]
fn effective_availability_expires_only_stored_quota_observations() {
    let mut logged_out = availability();
    logged_out.credential_ok = false;
    logged_out.valid_until_unix = Some(130);
    assert!(!effective_availability(&logged_out, 129).credential_ok);
    assert!(!effective_availability(&logged_out, 130).credential_ok);

    let mut rate_limited = availability();
    rate_limited.rate_limited_retry_after_secs = Some(30);
    rate_limited.valid_until_unix = Some(130);
    let before = effective_availability(&rate_limited, 129);
    assert_eq!(before.rate_limited_retry_after_secs, Some(30));
    let expired = effective_availability(&rate_limited, 130);
    assert_eq!(expired.rate_limited_retry_after_secs, None);
    assert_eq!(expired.weekly_remaining_pct, None);

    let mut available = availability();
    available.weekly_remaining_pct = Some(50);
    available.valid_until_unix = Some(10);
    assert_eq!(effective_availability(&available, 10), available);
}

#[test]
fn quota_after_job_preserves_reset_deadlines_and_discovery_owns_credentials() {
    let mut previous = availability();
    previous.weekly_reset_unix = Some(10_000);
    previous.five_hour_reset_unix = Some(5_000);

    let weekly = quota_after_job(
        &previous,
        &JobOutcome::Failed(FailureClass::WeeklyQuotaExhausted),
        &BTreeSet::new(),
        100,
        None,
    )
    .unwrap();
    assert_eq!(weekly.weekly_remaining_pct, Some(0));
    assert_eq!(weekly.weekly_reset_unix, Some(10_000));
    assert_eq!(weekly.valid_until_unix, Some(10_000));
    assert_eq!(
        effective_availability(&weekly, 9_999).weekly_remaining_pct,
        Some(0)
    );
    assert_eq!(
        effective_availability(&weekly, 10_000).weekly_remaining_pct,
        None
    );

    let five_hour = quota_after_job(
        &previous,
        &JobOutcome::Failed(FailureClass::ModelUnavailable),
        &BTreeSet::from([FailureMarker::FiveHourExhausted]),
        100,
        None,
    )
    .unwrap();
    assert!(five_hour.five_hour_exhausted);
    assert_eq!(five_hour.five_hour_reset_unix, Some(5_000));
    assert_eq!(five_hour.valid_until_unix, Some(5_000));

    let auth = quota_after_job(
        &previous,
        &JobOutcome::Failed(FailureClass::Auth),
        &BTreeSet::new(),
        100,
        None,
    );
    assert_eq!(
        auth, None,
        "authentication observations belong to DiscoveryRecord"
    );
    assert_eq!(
        quota_after_job(
            &previous,
            &JobOutcome::Completed {
                payload: serde_json::Value::Null
            },
            &BTreeSet::new(),
            100,
            None,
        ),
        None
    );
}

#[test]
fn quota_after_job_failure_observations_always_expire() {
    let observed_unix = 100;
    let mut previous = availability();

    let weekly_exhausted = quota_after_job(
        &previous,
        &JobOutcome::Failed(FailureClass::WeeklyQuotaExhausted),
        &BTreeSet::new(),
        observed_unix,
        None,
    )
    .unwrap();
    assert_eq!(weekly_exhausted.weekly_remaining_pct, Some(0));
    assert_eq!(weekly_exhausted.observed_unix, Some(observed_unix));
    assert_eq!(weekly_exhausted.valid_until_unix, Some(3700));

    previous.weekly_reset_unix = Some(90);
    let weekly_low = quota_after_job(
        &previous,
        &JobOutcome::Failed(FailureClass::WeeklyQuotaLow),
        &BTreeSet::from([FailureMarker::WeeklyQuotaLow]),
        observed_unix,
        None,
    )
    .unwrap();
    assert_eq!(weekly_low.weekly_remaining_pct, Some(9));
    assert_eq!(weekly_low.valid_until_unix, Some(3700));

    previous.weekly_reset_unix = None;
    previous.five_hour_reset_unix = Some(90);
    let five_hour = quota_after_job(
        &previous,
        &JobOutcome::Failed(FailureClass::ModelUnavailable),
        &BTreeSet::from([FailureMarker::FiveHourExhausted]),
        observed_unix,
        Some(30),
    )
    .unwrap();
    assert!(five_hour.five_hour_exhausted);
    assert_eq!(five_hour.valid_until_unix, Some(3700));
    assert_eq!(five_hour.rate_limited_retry_after_secs, None);

    previous.five_hour_reset_unix = None;
    previous.rate_limited_retry_after_secs = None;
    let rate_limited_without_retry = quota_after_job(
        &previous,
        &JobOutcome::Failed(FailureClass::RateLimited),
        &BTreeSet::from([FailureMarker::RateLimited]),
        observed_unix,
        None,
    )
    .unwrap();
    assert_eq!(
        rate_limited_without_retry.rate_limited_retry_after_secs,
        Some(3600)
    );
    assert_eq!(rate_limited_without_retry.valid_until_unix, Some(3700));

    previous.rate_limited_retry_after_secs = Some(30);
    let rate_limited_with_retry = quota_after_job(
        &previous,
        &JobOutcome::Failed(FailureClass::RateLimited),
        &BTreeSet::from([FailureMarker::RateLimited]),
        observed_unix,
        Some(30),
    )
    .unwrap();
    assert_eq!(rate_limited_with_retry.observed_unix, Some(observed_unix));
    assert_eq!(
        rate_limited_with_retry.rate_limited_retry_after_secs,
        Some(30)
    );
    assert_eq!(rate_limited_with_retry.valid_until_unix, Some(130));
    assert_eq!(
        effective_availability(&rate_limited_with_retry, observed_unix + 31)
            .rate_limited_retry_after_secs,
        None,
        "31 seconds after retry-after, the expired observation is unknown"
    );

    let unchanged = quota_after_job(
        &rate_limited_with_retry,
        &JobOutcome::Failed(FailureClass::RateLimited),
        &BTreeSet::from([FailureMarker::RateLimited]),
        observed_unix,
        Some(30),
    );
    assert_eq!(unchanged, None);

    previous.rate_limited_retry_after_secs = Some(30);
    previous.weekly_reset_unix = None;
    let weekly_after_short_retry = quota_after_job(
        &previous,
        &JobOutcome::Failed(FailureClass::WeeklyQuotaExhausted),
        &BTreeSet::new(),
        observed_unix,
        None,
    )
    .unwrap();
    assert_eq!(weekly_after_short_retry.rate_limited_retry_after_secs, None);
    assert_eq!(weekly_after_short_retry.valid_until_unix, Some(3700));
}

#[test]
fn cancel_targets_table_selects_only_matching_launched_jobs() {
    let mut facts = ClaimFactsBuilder::t0();
    let make_launched = |mut job: thala_domain::job::Job, id: &str, model: AgentModel, current| {
        job.r#ref.job = JobId::from(id);
        job.agent_model = model;
        job.current = current;
        job.state = thala_domain::job::JobState::Launched(RuntimeEnvelope {
            runtime_instance_id: "runtime".into(),
            pid: 7,
            process_start_time: 8,
            process_group_id: 7,
            nonce: format!("nonce-{id}"),
        });
        job
    };
    let source = facts.jobs[0].clone();
    let current = make_launched(source.clone(), "cancel-current", model(), true);
    let stale = make_launched(source.clone(), "cancel-stale", model(), false);
    let gate = make_launched(source, "cancel-gate", AgentModel::local_gate(), true);
    let mut ready = current.clone();
    ready.r#ref.job = JobId::from("cancel-ready");
    ready.state = JobState::Ready;
    let mut terminal = stale.clone();
    terminal.r#ref.job = JobId::from("cancel-terminal");
    terminal.state = JobState::Terminal { collected: false };
    facts.jobs = vec![
        current.clone(),
        stale.clone(),
        gate.clone(),
        ready,
        terminal,
    ];

    assert_eq!(
        cancel_targets(&facts, CancelReason::Timeout, JobIsolation::UidSeparated,),
        Vec::<JobRef>::new(),
        "without a clock or launched timestamp the pure selector cannot prove timeout"
    );
    assert!(
        cancel_targets(
            &facts,
            CancelReason::ClaimRejected,
            JobIsolation::UidSeparated
        )
        .is_empty(),
        "ClaimRejected has no targets while the claim remains open"
    );
    assert_eq!(
        cancel_targets(
            &facts,
            CancelReason::StaleAttempt,
            JobIsolation::UidSeparated,
        ),
        vec![stale.r#ref.clone()]
    );

    facts.authorization.cancel_running_on_tighten = true;
    facts.authorization.allowed_agent_models.clear();
    assert_eq!(
        cancel_targets(
            &facts,
            CancelReason::AuthorizationTightened,
            JobIsolation::UidSeparated,
        ),
        vec![current.r#ref.clone(), stale.r#ref.clone()]
    );

    facts.claim.closure = Some(Closure::Reject {
        reason: NonEmptyString::new("rejected").unwrap(),
        decided_by: DecisionId::from("decision-cancel"),
    });
    let mut rejected_expected = vec![current.r#ref, stale.r#ref, gate.r#ref];
    rejected_expected.sort();
    assert_eq!(
        cancel_targets(
            &facts,
            CancelReason::ClaimRejected,
            JobIsolation::UidSeparated,
        ),
        rejected_expected
    );
}

#[test]
fn cancel_targets_includes_revoked_same_uid_opt_in() {
    let mut facts = ClaimFactsBuilder::t0();
    let mut launch_job = facts.jobs[0].clone();
    launch_job.r#ref.job = JobId::from("same-uid-running");
    launch_job.agent_model = model();
    launch_job.state = thala_domain::job::JobState::Launched(RuntimeEnvelope {
        runtime_instance_id: "runtime".into(),
        pid: 11,
        process_start_time: 12,
        process_group_id: 11,
        nonce: "same-uid-nonce".into(),
    });
    launch_job.last_runtime_envelope = match &launch_job.state {
        thala_domain::job::JobState::Launched(envelope) => Some(envelope.clone()),
        _ => unreachable!(),
    };
    launch_job.current = true;
    facts.jobs = vec![launch_job.clone()];
    facts.authorization.allowed_agent_models = vec![model()];
    facts.authorization.cancel_running_on_tighten = true;
    facts.authorization.same_uid_opt_in = true;
    facts.latest_authorization = Some(facts.authorization.clone());

    assert!(cancel_targets(
        &facts,
        CancelReason::AuthorizationTightened,
        JobIsolation::SameUidOptIn,
    )
    .is_empty());

    facts.latest_authorization.as_mut().unwrap().same_uid_opt_in = false;
    assert_eq!(
        cancel_targets(
            &facts,
            CancelReason::AuthorizationTightened,
            JobIsolation::SameUidOptIn,
        ),
        vec![launch_job.r#ref]
    );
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
                weekly_remaining_pct: Some(9),
                five_hour_exhausted: true,
                rate_limited_retry_after_secs: Some(30),
                weekly_reset_unix: Some(500),
                five_hour_reset_unix: Some(300),
            },
            130,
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

    let simultaneous_failures = SubscriptionAvailability {
        subscription: "codex-primary".into(),
        agent_model: model(),
        weekly_remaining_pct: Some(9),
        five_hour_exhausted: true,
        rate_limited_retry_after_secs: Some(30),
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: Some(500),
        five_hour_reset_unix: Some(300),
        observed_unix: Some(100),
        valid_until_unix: Some(130),
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
    };
    let expired = effective_availability(&simultaneous_failures, 130);
    assert_eq!(expired.weekly_remaining_pct, None);
    assert!(!expired.five_hour_exhausted);
    assert_eq!(expired.rate_limited_retry_after_secs, None);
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

    for path in ["src/gate-test", "targetx/bin/test", "."] {
        let mut outside_target = good.clone();
        outside_target.executed_artifacts.as_mut().unwrap()[0].path = path.into();
        assert_eq!(
            actual_build_from_location(&outside_target),
            None,
            "CargoTest artifacts must be under the target directory: {path}"
        );
    }
    let mut target_root = good.clone();
    target_root.executed_artifacts.as_mut().unwrap()[0].path = "target".into();
    assert!(actual_build_from_location(&target_root).is_some());

    for mutate in [
        |facts: &mut BuildLocationFacts| facts.cwd_in_worktree = false,
        |facts: &mut BuildLocationFacts| facts.worktree_fresh_at_launch = false,
        |facts: &mut BuildLocationFacts| facts.tracked_matches_baseline = false,
    ] {
        let mut rejected = good.clone();
        mutate(&mut rejected);
        assert_eq!(actual_build_from_location(&rejected), None);
    }

    let mut mutating_gate = good.clone();
    mutating_gate.mutating_job = true;
    mutating_gate.tracked_matches_baseline = false;
    mutating_gate.head_tree = Some(TreeId::from("changed-by-reviewer"));
    assert_eq!(actual_build_from_location(&mutating_gate), None);

    let mut mutating = good.clone();
    mutating.gate_job = false;
    mutating.mutating_job = true;
    mutating.tracked_matches_baseline = false;
    mutating.head_tree = Some(TreeId::from("changed-by-builder"));
    mutating.runner = None;
    mutating.executed_artifacts = None;
    mutating.gate_build_succeeded = None;
    mutating.artifacts_verified = None;
    assert_eq!(
        actual_build_from_location(&mutating),
        Some(BuildId::of_integration_tree(&TreeId::from(
            "candidate-tree"
        )))
    );

    let mut runner_missing = good.clone();
    runner_missing.runner = None;
    assert_eq!(actual_build_from_location(&runner_missing), None);
    let mut artifacts_missing = good.clone();
    artifacts_missing.executed_artifacts = None;
    assert_eq!(actual_build_from_location(&artifacts_missing), None);
    let mut empty_success = good.clone();
    empty_success.executed_artifacts = Some(Vec::new());
    assert_eq!(actual_build_from_location(&empty_success), None);
    let mut build_result_missing = good.clone();
    build_result_missing.gate_build_succeeded = None;
    assert_eq!(actual_build_from_location(&build_result_missing), None);
    let mut failed_with_artifact = good.clone();
    failed_with_artifact.gate_build_succeeded = Some(false);
    assert_eq!(actual_build_from_location(&failed_with_artifact), None);
    let mut same_uid_scan_hit = good.clone();
    same_uid_scan_hit.artifacts_verified = Some(false);
    assert_eq!(actual_build_from_location(&same_uid_scan_hit), None);

    let mut harness_with_gate_fields = good.clone();
    harness_with_gate_fields.gate_job = false;
    assert_eq!(actual_build_from_location(&harness_with_gate_fields), None);

    let mut no_candidate = good.clone();
    no_candidate.input = BuildInputKind::NoCandidate;
    assert_eq!(actual_build_from_location(&no_candidate), None);
    let mut ship_candidate = good.clone();
    ship_candidate.input = BuildInputKind::ShipCandidate;
    assert_eq!(
        actual_build_from_location(&ship_candidate),
        Some(BuildId::of_integration_tree(&TreeId::from(
            "candidate-tree"
        )))
    );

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
    let mut modified_entry = worktree_exec.clone();
    modified_entry.executed_artifacts.as_mut().unwrap()[0].unchanged_after_run = false;
    assert_eq!(actual_build_from_location(&modified_entry), None);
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
fn c4_gate_mutating_measurement_cannot_become_accepted_pass() {
    let mut gate = launch(LaunchKind::Gate {
        gate: GateIdentity(Digest([6; 32])),
        command: "cargo test".into(),
        required_environment: "".into(),
        runner: Some(GateRunnerKind::CargoTest),
    });
    let runtime = make_runtime_record(&gate);
    let mut result_job = ClaimFactsBuilder::t0().jobs.remove(0);
    result_job.r#ref = gate.job.clone();
    result_job.stage = gate.stage.clone();
    result_job.stage_contract_digest = gate.stage_contract_digest;
    result_job.agent_model = gate.agent_model.clone();
    result_job.input.expected_build = Some(BuildId::of_integration_tree(&TreeId::from(
        "candidate-tree",
    )));
    gate.input_manifest_digest = result_job.input.digest();
    result_job.state = JobState::Launched(runtime.envelope.clone());
    result_job.last_runtime_envelope = Some(runtime.envelope.clone());

    let mut terminal = terminal(&gate);
    let mut contradictory = build_location();
    contradictory.mutating_job = true;
    contradictory.tracked_matches_baseline = false;
    contradictory.head_tree = Some(TreeId::from("changed-by-reviewer"));
    terminal.build_location = Some(contradictory);

    let result = result_for(
        &gate,
        &runtime,
        Some(&terminal),
        None,
        &BTreeSet::new(),
        false,
        &[],
    );
    assert_eq!(
        result.outcome,
        JobOutcome::Failed(FailureClass::ContractViolation)
    );
    assert_eq!(result.binding.actual_build, None);
    assert_eq!(
        harvest_acceptance(&result_job, &result),
        thala_domain::job::ResultAcceptance::HistoryOnly(vec![
            thala_domain::job::BindingMismatch::BuildId
        ])
    );
    assert_eq!(
        gate_verdict_from_exit(result.terminal_exit, Vec::new()),
        EvidenceVerdict::Pass,
        "the exit-only verdict cannot be accepted when the result binding is rejected"
    );
}

proptest! {
    #[test]
    fn c4_1302_load_rule_never_substitutes_head_without_location(
        input in 0u8..3,
        gate_job in any::<bool>(),
        mutating_job in any::<bool>(),
        isolated_git in any::<bool>(),
        cwd_in_worktree in any::<bool>(),
        fresh_at_launch in any::<bool>(),
        tracked_matches in any::<bool>(),
        runner_present in any::<bool>(),
        artifacts_present in any::<bool>(),
        build_succeeded in 0u8..3,
        artifacts_verified in 0u8..3,
        head_present in any::<bool>(),
    ) {
        let mut facts = build_location();
        facts.input = match input {
            0 => BuildInputKind::CurrentCandidate,
            1 => BuildInputKind::ShipCandidate,
            _ => BuildInputKind::NoCandidate,
        };
        facts.gate_job = gate_job;
        facts.mutating_job = mutating_job;
        facts.measured_with_isolated_git = isolated_git;
        facts.cwd_in_worktree = cwd_in_worktree;
        facts.worktree_fresh_at_launch = fresh_at_launch;
        facts.tracked_matches_baseline = tracked_matches;
        facts.runner = runner_present.then_some(GateRunnerKind::CargoTest);
        facts.executed_artifacts = artifacts_present.then(|| vec![ExecutedArtifact {
            path: "target/debug/deps/gate-test".into(),
            digest: Digest([3; 32]),
            unchanged_after_run: true,
        }]);
        facts.gate_build_succeeded = match build_succeeded {
            0 => None,
            1 => Some(false),
            _ => Some(true),
        };
        facts.artifacts_verified = match artifacts_verified {
            0 => None,
            1 => Some(false),
            _ => Some(true),
        };
        facts.launch_tree = None;
        facts.head_tree = head_present.then(|| TreeId::from("head-without-launch-location"));

        prop_assert_eq!(
            actual_build_from_location(&facts),
            None,
            "HEAD is not a substitute for a measured launch tree"
        );
    }
}

#[test]
fn s17f_4_condition_with_exit_preserves_m2_impossible_liveness_case() {
    let mut facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("worktree-impossible-liveness-tree", "T0")
        .build();
    let candidate = facts.candidates.first().expect("fixture candidate exists");
    let thala_domain::candidate::CandidateOrigin::JobOutput(job_ref) = &candidate.lineage.origin
    else {
        panic!("fixture candidate must come from a builder job");
    };
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "previous-runtime".into(),
        pid: 41,
        process_start_time: 100,
        process_group_id: 41,
        nonce: "old-runtime-nonce".into(),
    };
    facts.current_runtime_instance_id = "current-runtime".into();
    let job = facts
        .jobs
        .iter_mut()
        .find(|job| job.r#ref == *job_ref)
        .expect("builder job exists");
    job.state = JobState::Launched(envelope.clone());
    job.last_runtime_envelope = Some(envelope);

    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .first()
        .expect("development fixture has a stage");
    let intent = thala_domain::worktree::worktree_intent_for(
        job_ref,
        stage,
        &facts.claim.id,
        None,
        "/tmp/m3-worktree-impossible-liveness",
    );
    let record = thala_domain::worktree::WorktreeRecord {
        intent,
        events: vec![
            (Seq(1), thala_domain::worktree::WorktreeEvent::Intended),
            (Seq(2), thala_domain::worktree::WorktreeEvent::Created),
        ],
    };

    let m2 = thala_domain::worktree::worktree_condition(&facts, &record);
    assert!(
        m2.process_exited,
        "M2 derives exit from Impossible liveness"
    );
    assert_eq!(
        thala_domain::worktree::worktree_condition_with_exit(&facts, &record),
        m2
    );
}

#[test]
fn c4_1302_load_rule_never_substitutes_head_without_location_example() {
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
    assert!(path_within(".", "tests/gate.py"));
    for path in [
        "C:/outside/gate.py",
        "C:gate.py",
        "\\\\server\\share\\gate.py",
    ] {
        assert!(!path_within(".", path), "path={path}");
        let mut worktree_exec = build_location();
        worktree_exec.runner = Some(GateRunnerKind::WorktreeExec);
        worktree_exec.executed_artifacts.as_mut().unwrap()[0].path = path.into();
        worktree_exec.gate_build_succeeded = None;
        assert_eq!(
            actual_build_from_location(&worktree_exec),
            None,
            "path={path}"
        );
    }
}

#[test]
fn job_result_unparseable_terminal_checked_before_timed_out() {
    let launch = launch(LaunchKind::Harness);
    let runtime = make_runtime_record(&launch);
    let mut terminal_record = terminal(&launch);
    terminal_record.timed_out = true;
    terminal_record.nonce = "wrong-nonce".into();
    let result = job_result_from_terminal(
        &launch,
        &runtime,
        Some(&terminal_record),
        None,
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

    for mutate in [
        |terminal: &mut TerminalRecord| terminal.format_version = 2,
        |terminal: &mut TerminalRecord| terminal.job.attempt += 1,
        |terminal: &mut TerminalRecord| terminal.runtime_instance_id.push_str("-wrong"),
        |terminal: &mut TerminalRecord| terminal.nonce.push_str("-wrong"),
    ] {
        let mut invalid = terminal(&launch);
        invalid.timed_out = true;
        mutate(&mut invalid);
        assert_eq!(
            result_for(
                &launch,
                &runtime,
                Some(&invalid),
                None,
                &BTreeSet::new(),
                true,
                &[]
            )
            .outcome,
            JobOutcome::Failed(FailureClass::OutputInvalid)
        );
    }

    let mut invalid_with_measurement = terminal(&launch);
    invalid_with_measurement.nonce = "wrong-nonce".into();
    invalid_with_measurement.build_location = Some(harness_build_location(&launch));
    assert!(
        actual_build_from_location(invalid_with_measurement.build_location.as_ref().unwrap())
            .is_some()
    );
    let invalid_result = result_for(
        &launch,
        &runtime,
        Some(&invalid_with_measurement),
        None,
        &BTreeSet::new(),
        false,
        &[],
    );
    assert_eq!(
        invalid_result.outcome,
        JobOutcome::Failed(FailureClass::OutputInvalid)
    );
    assert_eq!(invalid_result.binding.actual_build, None);
}

#[test]
fn s11_3_envelope_wire_round_trip_and_deny_unknown_fields() {
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "runtime-wire".into(),
        pid: 7,
        process_start_time: 11,
        process_group_id: 7,
        nonce: "nonce-wire".into(),
    };
    let wire = serde_json::to_value(&envelope).unwrap();
    assert_eq!(
        serde_json::from_value::<RuntimeEnvelope>(wire.clone()).unwrap(),
        envelope
    );
    let mut unknown = wire;
    unknown["unexpected"] = serde_json::json!(true);
    assert!(serde_json::from_value::<RuntimeEnvelope>(unknown).is_err());
}

fn assert_record_round_trip_and_reject_unknown<T>(record: &T)
where
    T: Serialize + DeserializeOwned + std::fmt::Debug + PartialEq,
{
    let wire = serde_json::to_value(record).unwrap();
    assert_eq!(serde_json::from_value::<T>(wire.clone()).unwrap(), *record);
    let mut unknown = wire;
    unknown["unexpected"] = serde_json::json!(true);
    assert!(serde_json::from_value::<T>(unknown).is_err());
}

#[test]
fn s11_3_m3_runtime_records_round_trip_and_deny_unknown_fields() {
    let harness_launch = launch(LaunchKind::Harness);
    assert_record_round_trip_and_reject_unknown(&harness_launch);

    let gate_launch = launch(LaunchKind::Gate {
        gate: GateIdentity(Digest([4; 32])),
        command: "cargo test".into(),
        required_environment: "RUST_BACKTRACE=1".into(),
        runner: Some(GateRunnerKind::CargoTest),
    });
    assert_record_round_trip_and_reject_unknown(&gate_launch);

    let mut runtime = make_runtime_record(&harness_launch);
    runtime.process_tree = ProcessTreeRef::JobObject {
        name: "runtime/job@1/nonce".into(),
    };
    runtime.isolation = JobIsolation::UidSeparated;
    assert_record_round_trip_and_reject_unknown(&runtime);

    let terminal_without_retry = terminal(&harness_launch);
    assert_eq!(
        serde_json::to_value(&terminal_without_retry)
            .unwrap()
            .get("rate_limit_retry_after_secs"),
        None
    );

    let mut terminal = terminal(&harness_launch);
    terminal.rate_limit_retry_after_secs = Some(30);
    terminal.build_location = Some(build_location());
    terminal.workspace_check = Some(WorkspaceCheckFacts {
        head_branch: None,
        head_commit: Some(CommitId::from("launch-commit")),
        head_descends_from_launch: true,
        registered_branch: None,
        worktrees_after: BTreeSet::from(["/tmp/worktree".into()]),
        seed_digests_after: BTreeMap::new(),
    });
    assert_record_round_trip_and_reject_unknown(&terminal);

    let mut legacy_terminal = serde_json::to_value(&terminal).unwrap();
    legacy_terminal
        .as_object_mut()
        .unwrap()
        .remove("rate_limit_retry_after_secs");
    let decoded_legacy: TerminalRecord = serde_json::from_value(legacy_terminal).unwrap();
    assert_eq!(decoded_legacy.rate_limit_retry_after_secs, None);

    assert_eq!(
        serde_json::to_value(thala_domain::projection::DoctorKind::CredentialNotCopied).unwrap(),
        serde_json::json!("credential_not_copied")
    );
}

#[test]
fn s15_notification_event_id_stable() {
    let id = notification_event_id(
        NotificationKind::LaunchRefused,
        Some(ClaimId::from("claim-notification")),
        Seq(12),
        3,
        MonitorCursor(90),
    );
    assert_eq!(
        id,
        notification_event_id(
            NotificationKind::LaunchRefused,
            Some(ClaimId::from("claim-notification")),
            Seq(12),
            3,
            MonitorCursor(90),
        )
    );
    assert_ne!(
        id,
        notification_event_id(
            NotificationKind::LaunchRefused,
            Some(ClaimId::from("claim-notification")),
            Seq(12),
            3,
            MonitorCursor(91),
        )
    );
    assert_eq!(
        id.len(),
        32,
        "event id is the first 32 digest hex characters"
    );
}

#[test]
fn s15_events_page_gapless_rule() {
    let event = |cursor| NotificationRecord {
        cursor: MonitorCursor(cursor),
        event_id: format!("event-{cursor}"),
        claim: None,
        kind: NotificationKind::NextStepChanged,
        facts_seq: Seq(cursor as u64),
        created_at_core: Some(cursor as u64),
        job: None,
    };
    assert!(events_page_is_gapless(
        MonitorCursor(10),
        &[event(12), event(20), event(34)]
    ));
    assert!(!events_page_is_gapless(
        MonitorCursor(10),
        &[event(12), event(12)]
    ));
    assert!(!events_page_is_gapless(MonitorCursor(12), &[event(12)]));
    assert!(!events_page_is_gapless(
        MonitorCursor(10),
        &[event(15), event(14)]
    ));
}

#[test]
fn derived_view_for_uses_effective_step_and_claim_facts() {
    let facts = ClaimFactsBuilder::t0();
    let git = facts_git_for_test(&facts);
    let derivation = derive_next_step(&facts, &git, &DeterministicFallback);
    let Derivation::Continue(step) = derivation else {
        panic!("fixture should remain open");
    };
    let view = derived_view_for(&step, &facts, &facts.workflow, 1234);
    assert_eq!(view.claim, facts.claim.id);
    assert_eq!(view.facts_seq, facts.observed_seq);
    assert_eq!(view.derived_unix, 1234);
    assert_eq!(view.closed, facts.claim.closure.is_some());
    assert_eq!(view.rendered.actions.len(), step.actions().len());

    let question = thala_domain::next_step::Question::JudgmentFallback(
        thala_domain::judgment::JudgmentPoint::AgentModelSelection,
    );
    let ask = thala_domain::next_step::NextStep::new(
        thala_domain::next_step::NextAction::AskMainAgent(question.clone()),
        Vec::new(),
        Vec::new(),
        step.trace.clone(),
    );
    let mut closed_facts = facts.clone();
    closed_facts.claim.closure = Some(Closure::Reject {
        reason: NonEmptyString::new("rejected").unwrap(),
        decided_by: DecisionId::from("closed-claim"),
    });
    let closed_view = derived_view_for(&ask, &closed_facts, &closed_facts.workflow, 1235);
    assert!(closed_view.closed);
    assert_eq!(closed_view.questions, vec![question]);
}

#[test]
fn derived_view_action_attempts_follow_ready_jobs_and_default_legacy_json() {
    use thala_domain::job::InputManifest;
    use thala_domain::next_step::{NextAction, ReadyJob, WaitingCondition};
    use thala_domain::projection::NextStepView;

    let facts = ClaimFactsBuilder::t0();
    let git = facts_git_for_test(&facts);
    let template = match derive_next_step(&facts, &git, &DeterministicFallback) {
        Derivation::Continue(step) => step,
        Derivation::Close(closure) => panic!("fixture should remain open: {closure:?}"),
    };
    let input = || InputManifest {
        skill_list_digest: Digest([1; 32]),
        required_skill_digests: BTreeSet::new(),
        seed_inputs: BTreeMap::new(),
        candidate_input: None,
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: None,
        child_inputs: BTreeMap::new(),
    };
    let ready = |stage: &str, attempt| {
        NextAction::ReadyJob(ReadyJob {
            stage: StageId::from(stage),
            persona: Persona::Builder,
            attempt,
            agent_model: model(),
            input: input(),
            stage_contract_digest: Digest([2; 32]),
            estimated_units: Units(1),
        })
    };
    let step = thala_domain::next_step::NextStep::new(
        ready("build", 7),
        vec![
            NextAction::Waiting(WaitingCondition::AgentCapacity),
            ready("review", 11),
        ],
        template.diagnostics.clone(),
        template.trace.clone(),
    );

    let view = derived_view_for(&step, &facts, &facts.workflow, 1236);
    let rendered = serde_json::to_value(view.rendered).unwrap();
    assert_eq!(
        rendered["action_attempts"],
        serde_json::json!([7, null, 11])
    );

    let legacy: NextStepView =
        serde_json::from_value(serde_json::json!({"actions": ["舊版下一步"]})).unwrap();
    let legacy = serde_json::to_value(legacy).unwrap();
    assert_eq!(legacy["action_attempts"], serde_json::json!([]));
}

#[test]
fn validate_submit_keeps_existing_domain_error_variant_for_invalid_values() {
    let facts = ClaimFactsBuilder::t0();
    let budget = Budget::new(
        BudgetId::from("submit-budget"),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(10),
    )
    .unwrap();
    let record = SubmitRecord {
        claim: facts.claim.id.clone(),
        issue: None,
        repo: facts.claim.repo.to_string(),
        target_branch: facts.claim.target_branch.to_string(),
        spec: facts.spec,
        authorization: facts.authorization,
        budget,
        workflow: facts.workflow.kind,
    };
    assert_eq!(validate_submit(&record), Ok(()));

    let mut empty_claim = record.clone();
    empty_claim.claim = ClaimId::from("");
    assert_eq!(
        validate_submit(&empty_claim),
        Err(thala_domain::ids::DomainError::EmptyString)
    );

    for path in ["claim/invalid", ".", ".."] {
        let mut invalid_claim = record.clone();
        invalid_claim.claim = ClaimId::from(path);
        assert_eq!(
            validate_submit(&invalid_claim),
            Err(thala_domain::ids::DomainError::EmptyString)
        );
    }

    let mut missing_acceptance = record;
    missing_acceptance.spec.acceptance_criteria.clear();
    assert_eq!(
        validate_submit(&missing_acceptance),
        Err(thala_domain::ids::DomainError::EmptyString)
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

    let mut descendant_commit = valid.clone();
    descendant_commit.head_commit = Some(CommitId::from("builder-commit"));
    descendant_commit.head_descends_from_launch = true;
    assert_eq!(
        workspace_violation(&builder, Some(&descendant_commit), &BTreeSet::new()),
        None,
        "a builder commit on detached HEAD is valid when it descends from launch"
    );

    let mut non_descendant_commit = valid.clone();
    non_descendant_commit.head_commit = Some(CommitId::from("unrelated-commit"));
    non_descendant_commit.head_descends_from_launch = false;
    assert_eq!(
        workspace_violation(&builder, Some(&non_descendant_commit), &BTreeSet::new()),
        Some(FailureClass::BranchMutation)
    );

    let mut missing_head_commit = valid.clone();
    missing_head_commit.head_commit = None;
    assert_eq!(
        workspace_violation(&builder, Some(&missing_head_commit), &BTreeSet::new()),
        Some(FailureClass::BranchMutation)
    );

    let mut branch_changed = valid.clone();
    branch_changed.head_branch = Some("other-branch".into());
    assert_eq!(
        workspace_violation(&builder, Some(&branch_changed), &BTreeSet::new()),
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
    let mut preexisting_worktree = valid.clone();
    preexisting_worktree
        .worktrees_after
        .insert("already-present".into());
    builder.worktrees_before.insert("already-present".into());
    assert_eq!(
        workspace_violation(&builder, Some(&preexisting_worktree), &BTreeSet::new()),
        None,
        "worktrees present before launch are not a new E7 violation"
    );
    builder.worktrees_before.clear();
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

    let reviewer_check = terminal(&builder).workspace_check.unwrap();
    let mut reviewer_worktree = reviewer_check.clone();
    reviewer_worktree
        .worktrees_after
        .insert("unregistered".into());
    assert_eq!(
        workspace_violation(&builder, Some(&reviewer_worktree), &BTreeSet::new()),
        Some(FailureClass::BranchMutation)
    );
    let mut reviewer_seed = reviewer_check;
    reviewer_seed
        .seed_digests_after
        .insert("config".into(), Digest([4; 32]));
    assert_eq!(
        workspace_violation(&builder, Some(&reviewer_seed), &BTreeSet::new()),
        Some(FailureClass::InputMutation)
    );

    let mut builder_gate = launch(LaunchKind::Gate {
        gate: GateIdentity(Digest([7; 32])),
        command: "cargo test".into(),
        required_environment: "".into(),
        runner: Some(GateRunnerKind::CargoTest),
    });
    builder_gate.persona = Persona::Builder;
    assert_eq!(
        workspace_violation(&builder_gate, None, &BTreeSet::new()),
        Some(FailureClass::BranchMutation),
        "a builder gate without its workspace check fails closed"
    );

    let mut gate_check = terminal(&builder_gate).workspace_check.unwrap();
    gate_check
        .worktrees_after
        .insert("unregistered-gate-tree".into());
    assert_eq!(
        workspace_violation(&builder_gate, Some(&gate_check), &BTreeSet::new()),
        Some(FailureClass::BranchMutation),
        "gate jobs are subject to the shared unregistered-worktree rule"
    );
    gate_check.worktrees_after.clear();
    gate_check
        .seed_digests_after
        .insert("seed".into(), Digest([8; 32]));
    assert_eq!(
        workspace_violation(&builder_gate, Some(&gate_check), &BTreeSet::new()),
        Some(FailureClass::InputMutation),
        "gate jobs are subject to the shared seed-integrity rule"
    );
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
fn snapshot_matches_feature_m3_core_m2_identity_golden() {
    // Captured by archiving feature/m3-core at c320feb and serializing Snapshot::new
    // before WP1. Keep the legacy JSON, canonical bytes, and identity fixed here.
    const CAPABILITY_JSON: &str = r#"{"id":"6bf6d557d2111f7ac3ae2a19ff4396bb1b93c83b8a2b98174999f1c612d7f1d5","kind":"agent_capability","observed_seq":17,"body":{"agent_capability":{"available":[{"harness":"codex","model":"model"}]}}}"#;
    const CAPABILITY_CANONICAL: &[u8] = br#"["agent_capability",17,{"agent_capability":{"available":[{"harness":"codex","model":"model"}]}}]"#;
    const QUOTA_JSON: &str = r#"{"id":"625f4d195d84d2a3d0ed290eeb985402dc95730d4510987a3e243f633a63d26e","kind":"quota","observed_seq":18,"body":{"quota":{"subscription":"s1","agent_model":{"harness":"cli","model":"m"},"weekly_remaining_pct":40,"five_hour_exhausted":false,"rate_limited_retry_after_secs":null,"credential_ok":true,"cli_present":true}}}"#;
    const QUOTA_CANONICAL: &[u8] = br#"["quota",18,{"quota":{"subscription":"s1","agent_model":{"harness":"cli","model":"m"},"weekly_remaining_pct":40,"five_hour_exhausted":false,"rate_limited_retry_after_secs":null,"credential_ok":true,"cli_present":true}}]"#;

    for (json, expected_id, expected_canonical) in [
        (
            CAPABILITY_JSON,
            "6bf6d557d2111f7ac3ae2a19ff4396bb1b93c83b8a2b98174999f1c612d7f1d5",
            CAPABILITY_CANONICAL,
        ),
        (
            QUOTA_JSON,
            "625f4d195d84d2a3d0ed290eeb985402dc95730d4510987a3e243f633a63d26e",
            QUOTA_CANONICAL,
        ),
    ] {
        let snapshot: Snapshot = serde_json::from_str(json).unwrap();
        assert_eq!(snapshot.id.0.to_string(), expected_id);
        assert_eq!(
            serde_json::to_vec(&(&snapshot.kind, snapshot.observed_seq, &snapshot.body)).unwrap(),
            expected_canonical
        );
        assert_eq!(serde_json::to_string(&snapshot).unwrap(), json);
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

    let gate = launch(LaunchKind::Gate {
        gate: GateIdentity(Digest([6; 32])),
        command: "cargo test".into(),
        required_environment: "".into(),
        runner: Some(GateRunnerKind::CargoTest),
    });
    let gate_runtime = make_runtime_record(&gate);
    let mut contradictory_gate = terminal(&gate);
    contradictory_gate.build_location = Some(BuildLocationFacts {
        gate_build_succeeded: Some(false),
        ..build_location()
    });
    assert_eq!(
        result_for(
            &gate,
            &gate_runtime,
            Some(&contradictory_gate),
            None,
            &empty,
            false,
            &[]
        )
        .outcome,
        JobOutcome::Failed(FailureClass::OutputInvalid)
    );

    let mut gate_timeout = terminal(&gate);
    gate_timeout.timed_out = true;
    assert_eq!(
        result_for(
            &gate,
            &gate_runtime,
            Some(&gate_timeout),
            None,
            &empty,
            false,
            &[]
        )
        .outcome,
        JobOutcome::Failed(FailureClass::Timeout)
    );

    let mut gate_unregistered_worktree = terminal(&gate);
    gate_unregistered_worktree
        .workspace_check
        .as_mut()
        .unwrap()
        .worktrees_after
        .insert("new-unregistered-gate-worktree".into());
    assert_eq!(
        result_for(
            &gate,
            &gate_runtime,
            Some(&gate_unregistered_worktree),
            None,
            &empty,
            false,
            &[]
        )
        .outcome,
        JobOutcome::Failed(FailureClass::BranchMutation)
    );

    let mut gate_seed_changed = terminal(&gate);
    gate_seed_changed
        .workspace_check
        .as_mut()
        .unwrap()
        .seed_digests_after
        .insert("seed".into(), Digest([8; 32]));
    assert_eq!(
        result_for(
            &gate,
            &gate_runtime,
            Some(&gate_seed_changed),
            None,
            &empty,
            false,
            &[]
        )
        .outcome,
        JobOutcome::Failed(FailureClass::InputMutation)
    );

    let mut mismatched_build = terminal(&harness);
    mismatched_build.build_location = Some(build_location());
    let mismatch = result_for(
        &harness,
        &runtime,
        Some(&mismatched_build),
        None,
        &empty,
        true,
        &[],
    );
    assert_eq!(
        mismatch.outcome,
        JobOutcome::Failed(FailureClass::ContractViolation)
    );
    assert_eq!(mismatch.binding.actual_build, None);

    let skill_digest = Digest([5; 32]);
    let mut skilled = launch(LaunchKind::Harness);
    skilled.materialized_skills = vec![("required-skill".into(), skill_digest)];
    let skilled_runtime = make_runtime_record(&skilled);
    let mut skilled_terminal = terminal(&skilled);
    skilled_terminal.skill_usage_reported = true;
    skilled_terminal.used_skills = skilled.materialized_skills.clone();
    let skilled_result = job_result_from_terminal(
        &skilled,
        &skilled_runtime,
        Some(&skilled_terminal),
        None,
        &BTreeSet::from([skill_digest]),
        true,
        &[],
        &BTreeSet::new(),
        Seq(2),
    );
    assert!(matches!(
        skilled_result.outcome,
        JobOutcome::Completed { .. }
    ));

    let mut gate_with_unreported_skill = terminal(&gate);
    gate_with_unreported_skill.skill_usage_reported = true;
    gate_with_unreported_skill.used_skills = vec![("not-materialized".into(), Digest([8; 32]))];
    assert!(matches!(
        result_for(
            &gate,
            &gate_runtime,
            Some(&gate_with_unreported_skill),
            None,
            &empty,
            false,
            &[]
        )
        .outcome,
        JobOutcome::Completed { .. }
    ));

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
        .head_descends_from_launch = false;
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
    let missing_workspace_result = result_for(
        &harness,
        &runtime,
        Some(&missing_workspace_check),
        None,
        &empty,
        true,
        &[],
    );
    assert_eq!(
        missing_workspace_result.outcome,
        JobOutcome::Failed(FailureClass::OutputInvalid)
    );

    let mut reviewer = launch(LaunchKind::Harness);
    reviewer.persona = Persona::Reviewer;
    let mut reviewer_missing_head_commit = terminal(&reviewer).workspace_check.unwrap();
    reviewer_missing_head_commit.head_commit = None;
    assert_eq!(
        workspace_violation(
            &reviewer,
            Some(&reviewer_missing_head_commit),
            &BTreeSet::new()
        ),
        None,
        "reviewers do not apply the builder-only missing HEAD check"
    );
    let mut reviewer_non_descendant = terminal(&reviewer).workspace_check.unwrap();
    reviewer_non_descendant.head_descends_from_launch = false;
    assert_eq!(
        workspace_violation(&reviewer, Some(&reviewer_non_descendant), &BTreeSet::new()),
        None,
        "HEAD ancestry is only checked for builders"
    );
    let reviewer_runtime = make_runtime_record(&reviewer);
    let mut missing_reviewer_check = terminal(&reviewer);
    missing_reviewer_check.workspace_check = None;
    assert_eq!(
        result_for(
            &reviewer,
            &reviewer_runtime,
            Some(&missing_reviewer_check),
            None,
            &BTreeSet::new(),
            true,
            &[],
        )
        .outcome,
        JobOutcome::Failed(FailureClass::OutputInvalid),
        "a reviewer with a worktree also requires workspace measurement"
    );
    let mut reviewer_unregistered_worktree = terminal(&reviewer);
    reviewer_unregistered_worktree
        .workspace_check
        .as_mut()
        .unwrap()
        .worktrees_after
        .insert("new-unregistered-reviewer-worktree".into());
    assert_eq!(
        result_for(
            &reviewer,
            &reviewer_runtime,
            Some(&reviewer_unregistered_worktree),
            None,
            &BTreeSet::new(),
            true,
            &[],
        )
        .outcome,
        JobOutcome::Failed(FailureClass::BranchMutation),
        "unregistered worktrees are forbidden for reviewers too"
    );
    let mut reviewer_seed_changed = terminal(&reviewer);
    reviewer_seed_changed
        .workspace_check
        .as_mut()
        .unwrap()
        .seed_digests_after
        .insert("seed".into(), Digest([8; 32]));
    assert_eq!(
        result_for(
            &reviewer,
            &reviewer_runtime,
            Some(&reviewer_seed_changed),
            None,
            &BTreeSet::new(),
            true,
            &[],
        )
        .outcome,
        JobOutcome::Failed(FailureClass::InputMutation),
        "seed changes are forbidden for reviewers too"
    );
    let mut gate_missing_head_commit = terminal(&launch(LaunchKind::Gate {
        gate: GateIdentity(Digest([6; 32])),
        command: "cargo test".into(),
        required_environment: String::new(),
        runner: Some(GateRunnerKind::CargoTest),
    }))
    .workspace_check
    .unwrap();
    gate_missing_head_commit.head_commit = None;
    let gate = launch(LaunchKind::Gate {
        gate: GateIdentity(Digest([6; 32])),
        command: "cargo test".into(),
        required_environment: String::new(),
        runner: Some(GateRunnerKind::CargoTest),
    });
    assert_eq!(
        workspace_violation(&gate, Some(&gate_missing_head_commit), &BTreeSet::new()),
        None,
        "gates do not apply the builder-only missing HEAD check"
    );
    let mut gate_non_descendant = terminal(&gate).workspace_check.unwrap();
    gate_non_descendant.head_descends_from_launch = false;
    assert_eq!(
        workspace_violation(&gate, Some(&gate_non_descendant), &BTreeSet::new()),
        None,
        "gate HEAD ancestry is not a builder invariant"
    );

    let mut planner = launch(LaunchKind::Harness);
    planner.worktree_path = None;
    let mut planner_terminal = terminal(&planner);
    planner_terminal.workspace_check = None;
    assert_eq!(
        result_for(
            &planner,
            &make_runtime_record(&planner),
            Some(&planner_terminal),
            None,
            &empty,
            false,
            &[],
        )
        .outcome,
        JobOutcome::Completed {
            payload: serde_json::Value::Null
        },
        "jobs without worktrees do not require workspace measurements"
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

    assert_eq!(
        result_for(
            &harness,
            &runtime,
            Some(&missing_identity),
            None,
            &empty,
            false,
            &[],
        )
        .outcome,
        JobOutcome::Failed(FailureClass::ContractViolation),
        "row 9 rejects missing native identity even when skill usage is undeclared"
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
    assert_eq!(
        result_for(
            &harness,
            &runtime,
            Some(&unreported_required),
            None,
            &required,
            false,
            &[],
        )
        .outcome,
        JobOutcome::Failed(FailureClass::ContractViolation),
        "row 10 rejects an unreported required digest even when reporting is undeclared"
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

    let used_required_digest = Digest([6; 32]);
    let mut harness_with_required_skill = launch(LaunchKind::Harness);
    harness_with_required_skill.materialized_skills =
        vec![("required-skill".into(), used_required_digest)];
    let required_runtime = make_runtime_record(&harness_with_required_skill);
    let mut required_used_but_unreported = terminal(&harness_with_required_skill);
    required_used_but_unreported.used_skills =
        harness_with_required_skill.materialized_skills.clone();
    assert_eq!(
        result_for(
            &harness_with_required_skill,
            &required_runtime,
            Some(&required_used_but_unreported),
            None,
            &BTreeSet::from([used_required_digest]),
            false,
            &[],
        )
        .outcome,
        JobOutcome::Failed(FailureClass::ContractViolation),
        "row 10 takes precedence over row 11 for nonempty unreported required usage"
    );

    let mut nonrequired_used_but_unreported = terminal(&harness_with_required_skill);
    nonrequired_used_but_unreported.used_skills =
        harness_with_required_skill.materialized_skills.clone();
    assert_eq!(
        result_for(
            &harness_with_required_skill,
            &required_runtime,
            Some(&nonrequired_used_but_unreported),
            None,
            &empty,
            false,
            &[],
        )
        .outcome,
        JobOutcome::Failed(FailureClass::OutputInvalid),
        "row 11 rejects unreported used skills when no required digest is involved"
    );

    let mut harness_with_gate_runner = terminal(&harness);
    let mut harness_gate_runner_location = harness_build_location(&harness);
    harness_gate_runner_location.runner = Some(GateRunnerKind::CargoTest);
    harness_with_gate_runner.build_location = Some(harness_gate_runner_location);
    let runner_mismatch = result_for(
        &harness,
        &runtime,
        Some(&harness_with_gate_runner),
        None,
        &empty,
        false,
        &[],
    );
    assert_eq!(
        runner_mismatch.outcome,
        JobOutcome::Failed(FailureClass::ContractViolation)
    );
    assert_eq!(runner_mismatch.binding.actual_build, None);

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
        false,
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
fn job_result_from_terminal_priority_rows_preserve_only_matching_actual_build() {
    let empty = BTreeSet::new();
    let mut builder = launch(LaunchKind::Harness);
    let runtime = make_runtime_record(&builder);
    let measured = harness_build_location(&builder);
    let expected_build = actual_build_from_location(&measured).unwrap();

    let no_terminal_timeout = result_for(
        &builder,
        &runtime,
        None,
        Some(&CancelIntent {
            job: builder.job.clone(),
            reason: CancelReason::Timeout,
            detail: NonEmptyString::new("timeout").unwrap(),
            origin: thala_domain::decision::DecisionOrigin::Core,
        }),
        &empty,
        true,
        &[],
    );
    assert_eq!(no_terminal_timeout.binding.actual_build, None, "row 1");
    assert_eq!(
        result_for(&builder, &runtime, None, None, &empty, true, &[])
            .binding
            .actual_build,
        None,
        "row 2"
    );

    let mut missing_workspace = terminal(&builder);
    missing_workspace.build_location = Some(measured.clone());
    missing_workspace.workspace_check = None;
    let row_3 = result_for(
        &builder,
        &runtime,
        Some(&missing_workspace),
        None,
        &empty,
        true,
        &[],
    );
    assert_eq!(
        row_3.outcome,
        JobOutcome::Failed(FailureClass::OutputInvalid)
    );
    assert_eq!(row_3.binding.actual_build, Some(expected_build));

    let mut timeout_without_workspace = terminal(&builder);
    timeout_without_workspace.build_location = Some(measured.clone());
    timeout_without_workspace.workspace_check = None;
    timeout_without_workspace.timed_out = true;
    let timeout_without_workspace = result_for(
        &builder,
        &runtime,
        Some(&timeout_without_workspace),
        None,
        &empty,
        true,
        &[],
    );
    assert_eq!(
        timeout_without_workspace.outcome,
        JobOutcome::Failed(FailureClass::OutputInvalid),
        "row 3 missing workspace measurement takes precedence over row 4 timeout"
    );
    assert_eq!(
        timeout_without_workspace.binding.actual_build,
        Some(expected_build)
    );

    let mut changed_skills_without_workspace = terminal(&builder);
    changed_skills_without_workspace.build_location = Some(measured.clone());
    changed_skills_without_workspace.workspace_check = None;
    changed_skills_without_workspace
        .skills_after
        .push(("changed".into(), Digest([9; 32])));
    let changed_skills_without_workspace = result_for(
        &builder,
        &runtime,
        Some(&changed_skills_without_workspace),
        None,
        &empty,
        true,
        &[],
    );
    assert_eq!(
        changed_skills_without_workspace.outcome,
        JobOutcome::Failed(FailureClass::OutputInvalid),
        "row 3 missing workspace measurement takes precedence over row 5 skill mutation"
    );
    assert_eq!(
        changed_skills_without_workspace.binding.actual_build,
        Some(expected_build)
    );

    let mut timeout = terminal(&builder);
    timeout.build_location = Some(measured.clone());
    timeout.timed_out = true;
    let row_4 = result_for(&builder, &runtime, Some(&timeout), None, &empty, true, &[]);
    assert_eq!(row_4.outcome, JobOutcome::Failed(FailureClass::Timeout));
    assert_eq!(row_4.binding.actual_build, Some(expected_build));

    let mut skills_changed = terminal(&builder);
    skills_changed.build_location = Some(measured.clone());
    skills_changed
        .skills_after
        .push(("changed".into(), Digest([9; 32])));
    let row_5 = result_for(
        &builder,
        &runtime,
        Some(&skills_changed),
        None,
        &empty,
        true,
        &[],
    );
    assert_eq!(
        row_5.outcome,
        JobOutcome::Failed(FailureClass::InputMutation)
    );
    assert_eq!(row_5.binding.actual_build, Some(expected_build));

    let mut workspace_changed = terminal(&builder);
    workspace_changed.build_location = Some(measured.clone());
    workspace_changed
        .workspace_check
        .as_mut()
        .unwrap()
        .head_descends_from_launch = false;
    let row_6 = result_for(
        &builder,
        &runtime,
        Some(&workspace_changed),
        None,
        &empty,
        true,
        &[],
    );
    assert_eq!(
        row_6.outcome,
        JobOutcome::Failed(FailureClass::BranchMutation)
    );
    assert_eq!(row_6.binding.actual_build, Some(expected_build));

    let gate = launch(LaunchKind::Gate {
        gate: GateIdentity(Digest([6; 32])),
        command: "cargo test --tests".into(),
        required_environment: String::new(),
        runner: Some(GateRunnerKind::CargoTest),
    });
    let gate_runtime = make_runtime_record(&gate);
    let mut gate_missing_workspace = terminal(&gate);
    gate_missing_workspace.workspace_check = None;
    assert_eq!(
        result_for(
            &gate,
            &gate_runtime,
            Some(&gate_missing_workspace),
            None,
            &empty,
            false,
            &[],
        )
        .outcome,
        JobOutcome::Failed(FailureClass::OutputInvalid),
        "a gate with a worktree also requires workspace measurement"
    );
    let mut gate_terminal = terminal(&gate);
    gate_terminal.build_location = Some(build_location());
    let row_7 = result_for(
        &gate,
        &gate_runtime,
        Some(&gate_terminal),
        None,
        &empty,
        false,
        &[],
    );
    assert_eq!(
        row_7.outcome,
        JobOutcome::Completed {
            payload: serde_json::Value::Null
        }
    );
    assert_eq!(
        row_7.binding.actual_build,
        actual_build_from_location(&build_location())
    );

    let mut auth_failure = terminal(&builder);
    auth_failure.build_location = Some(harness_build_location(&builder));
    auth_failure.exit_code = Some(1);
    auth_failure.failure_markers = BTreeSet::from([FailureMarker::AuthRequired]);
    let row_8 = result_for(
        &builder,
        &runtime,
        Some(&auth_failure),
        None,
        &empty,
        true,
        &[],
    );
    assert_eq!(row_8.outcome, JobOutcome::Failed(FailureClass::Auth));
    assert_eq!(row_8.binding.actual_build, Some(expected_build));

    let mut missing_identity = terminal(&builder);
    missing_identity.build_location = Some(harness_build_location(&builder));
    missing_identity.observed_agent_model = None;
    let row_9 = result_for(
        &builder,
        &runtime,
        Some(&missing_identity),
        None,
        &empty,
        true,
        &[],
    );
    assert_eq!(
        row_9.outcome,
        JobOutcome::Failed(FailureClass::ContractViolation)
    );
    assert_eq!(row_9.binding.actual_build, Some(expected_build));

    let mut missing_required = terminal(&builder);
    missing_required.build_location = Some(harness_build_location(&builder));
    missing_required.skill_usage_reported = true;
    let row_10 = result_for(
        &builder,
        &runtime,
        Some(&missing_required),
        None,
        &BTreeSet::from([Digest([4; 32])]),
        true,
        &[],
    );
    assert_eq!(
        row_10.outcome,
        JobOutcome::Failed(FailureClass::ContractViolation)
    );
    assert_eq!(row_10.binding.actual_build, Some(expected_build));

    let mut invalid_skill = terminal(&builder);
    invalid_skill.build_location = Some(harness_build_location(&builder));
    invalid_skill.used_skills = vec![("not-materialized".into(), Digest([8; 32]))];
    invalid_skill.skill_usage_reported = true;
    let row_11 = result_for(
        &builder,
        &runtime,
        Some(&invalid_skill),
        None,
        &empty,
        true,
        &[],
    );
    assert_eq!(
        row_11.outcome,
        JobOutcome::Failed(FailureClass::OutputInvalid)
    );
    assert_eq!(row_11.binding.actual_build, Some(expected_build));

    let mut successful_payload = terminal(&builder);
    successful_payload.build_location = Some(harness_build_location(&builder));
    successful_payload.payload = Some(serde_json::json!({"ok": true}));
    let row_12 = result_for(
        &builder,
        &runtime,
        Some(&successful_payload),
        None,
        &empty,
        false,
        &[],
    );
    assert_eq!(
        row_12.outcome,
        JobOutcome::Completed {
            payload: serde_json::json!({"ok": true})
        }
    );
    assert_eq!(row_12.binding.actual_build, Some(expected_build));

    let mut mismatched_measurement = measured;
    mismatched_measurement.mutating_job = false;
    let mut mismatch_timed_out = terminal(&builder);
    mismatch_timed_out.build_location = Some(mismatched_measurement.clone());
    mismatch_timed_out.timed_out = true;
    let mismatch_timeout = result_for(
        &builder,
        &runtime,
        Some(&mismatch_timed_out),
        None,
        &empty,
        true,
        &[],
    );
    assert_eq!(
        mismatch_timeout.outcome,
        JobOutcome::Failed(FailureClass::Timeout)
    );
    assert_eq!(mismatch_timeout.binding.actual_build, None);

    let mut mismatch_skills = terminal(&builder);
    mismatch_skills.build_location = Some(mismatched_measurement.clone());
    mismatch_skills
        .skills_after
        .push(("changed".into(), Digest([9; 32])));
    let mismatch_input = result_for(
        &builder,
        &runtime,
        Some(&mismatch_skills),
        None,
        &empty,
        true,
        &[],
    );
    assert_eq!(
        mismatch_input.outcome,
        JobOutcome::Failed(FailureClass::InputMutation)
    );
    assert_eq!(mismatch_input.binding.actual_build, None);

    let mut mismatch_workspace = terminal(&builder);
    mismatch_workspace.build_location = Some(mismatched_measurement);
    mismatch_workspace
        .workspace_check
        .as_mut()
        .unwrap()
        .head_descends_from_launch = false;
    let mismatch_branch = result_for(
        &builder,
        &runtime,
        Some(&mismatch_workspace),
        None,
        &empty,
        true,
        &[],
    );
    assert_eq!(
        mismatch_branch.outcome,
        JobOutcome::Failed(FailureClass::BranchMutation)
    );
    assert_eq!(mismatch_branch.binding.actual_build, None);

    let mut runner_mismatch = terminal(&gate);
    let mut changed_runner = build_location();
    changed_runner.runner = Some(GateRunnerKind::WorktreeExec);
    changed_runner.executed_artifacts = Some(vec![ExecutedArtifact {
        path: "tests/gate.py".into(),
        digest: Digest([7; 32]),
        unchanged_after_run: true,
    }]);
    changed_runner.gate_build_succeeded = None;
    runner_mismatch.build_location = Some(changed_runner);
    let runner_mismatch_result = result_for(
        &gate,
        &gate_runtime,
        Some(&runner_mismatch),
        None,
        &empty,
        false,
        &[],
    );
    assert_eq!(
        runner_mismatch_result.outcome,
        JobOutcome::Failed(FailureClass::ContractViolation)
    );
    assert_eq!(runner_mismatch_result.binding.actual_build, None);

    let mut gate_flag_mismatch = terminal(&gate);
    let mut changed_gate_kind = build_location();
    changed_gate_kind.gate_job = false;
    gate_flag_mismatch.build_location = Some(changed_gate_kind);
    let gate_flag_result = result_for(
        &gate,
        &gate_runtime,
        Some(&gate_flag_mismatch),
        None,
        &empty,
        false,
        &[],
    );
    assert_eq!(
        gate_flag_result.outcome,
        JobOutcome::Failed(FailureClass::ContractViolation)
    );
    assert_eq!(gate_flag_result.binding.actual_build, None);

    let mut harness_gate_flag_mismatch = terminal(&builder);
    let mut changed_harness_flag = harness_build_location(&builder);
    changed_harness_flag.gate_job = true;
    harness_gate_flag_mismatch.build_location = Some(changed_harness_flag);
    let harness_gate_flag_result = result_for(
        &builder,
        &runtime,
        Some(&harness_gate_flag_mismatch),
        None,
        &empty,
        true,
        &[],
    );
    assert_eq!(
        harness_gate_flag_result.outcome,
        JobOutcome::Failed(FailureClass::ContractViolation)
    );
    assert_eq!(harness_gate_flag_result.binding.actual_build, None);

    builder.persona = Persona::Reviewer;
    let mut reviewer_input = InputManifest {
        skill_list_digest: Digest([3; 32]),
        required_skill_digests: BTreeSet::new(),
        seed_inputs: BTreeMap::new(),
        candidate_input: None,
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: None,
        child_inputs: BTreeMap::new(),
    };
    let reviewer_location = harness_build_location(&builder);
    let reviewer_build = actual_build_from_location(&reviewer_location).unwrap();
    reviewer_input.expected_build = Some(reviewer_build);
    builder.input_manifest_digest = reviewer_input.digest();
    let reviewer_runtime = make_runtime_record(&builder);
    let mut reviewer_terminal = terminal(&builder);
    reviewer_terminal.build_location = Some(reviewer_location);
    reviewer_terminal.timed_out = true;
    let reviewer_timeout = result_for(
        &builder,
        &reviewer_runtime,
        Some(&reviewer_terminal),
        None,
        &empty,
        true,
        &[],
    );
    assert_eq!(
        reviewer_timeout.outcome,
        JobOutcome::Failed(FailureClass::Timeout)
    );
    assert_eq!(reviewer_timeout.binding.actual_build, Some(reviewer_build));
    let reviewer_job = Job {
        r#ref: builder.job.clone(),
        claim: builder.claim.clone(),
        stage: builder.stage.clone(),
        persona: builder.persona,
        agent_model: builder.agent_model.clone(),
        shell: builder.shell,
        stage_contract_digest: builder.stage_contract_digest,
        input: reviewer_input,
        reservation: ReservationId::from("reviewer-timeout-reservation"),
        generation: 0,
        state: JobState::Launched(reviewer_runtime.envelope.clone()),
        last_runtime_envelope: Some(reviewer_runtime.envelope.clone()),
        current: true,
    };
    assert_eq!(
        harvest_acceptance(&reviewer_job, &reviewer_timeout),
        thala_domain::job::ResultAcceptance::Applied,
        "a measured current reviewer timeout remains applicable for its expected build"
    );
}

#[test]
fn s9_6_declared_skill_usage_without_report_is_contract_violation() {
    let harness = launch(LaunchKind::Harness);
    let runtime = make_runtime_record(&harness);
    let empty = BTreeSet::new();

    let mut omitted_empty_usage = terminal(&harness);
    omitted_empty_usage.skill_usage_reported = false;
    omitted_empty_usage.used_skills.clear();
    assert_eq!(
        result_for(
            &harness,
            &runtime,
            Some(&omitted_empty_usage),
            None,
            &empty,
            true,
            &[],
        )
        .outcome,
        JobOutcome::Failed(FailureClass::ContractViolation)
    );

    let mut reported_empty_usage = terminal(&harness);
    reported_empty_usage.skill_usage_reported = true;
    assert!(matches!(
        result_for(
            &harness,
            &runtime,
            Some(&reported_empty_usage),
            None,
            &empty,
            true,
            &[],
        )
        .outcome,
        JobOutcome::Completed { .. }
    ));

    assert!(matches!(
        result_for(
            &harness,
            &runtime,
            Some(&terminal(&harness)),
            None,
            &empty,
            false,
            &[],
        )
        .outcome,
        JobOutcome::Completed { .. }
    ));

    let mut failed_and_unreported = terminal(&harness);
    failed_and_unreported.skill_usage_reported = false;
    failed_and_unreported.failure_markers = BTreeSet::from([FailureMarker::AuthRequired]);
    assert_eq!(
        result_for(
            &harness,
            &runtime,
            Some(&failed_and_unreported),
            None,
            &empty,
            true,
            &[],
        )
        .outcome,
        JobOutcome::Failed(FailureClass::Auth),
        "a real harness failure keeps its precedence over usage-report validation"
    );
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
    let selected = launch.agent_model.clone();
    assert!(thala_domain::agent::c5_model_matches(
        &selected,
        &AgentModel {
            harness: "codex".into(),
            model: "m-a-2026-10-01".into()
        },
        &aliases,
    ));
    assert!(!thala_domain::agent::c5_model_matches(
        &selected,
        &AgentModel {
            harness: "claude".into(),
            model: "m-a-2026-10-01".into()
        },
        &aliases,
    ));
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

#[test]
fn wp1_gate_stage_rule_requires_all_outputs_to_be_gate_evidence() {
    let mut stage = ClaimFactsBuilder::t0()
        .plan
        .unwrap()
        .stages
        .into_iter()
        .find(|stage| stage.id == StageId::from("unit-gate"))
        .unwrap();
    let gate_output = stage.outputs[0].clone();
    let cases = [
        ("all gate outputs", vec![gate_output.clone()], true),
        (
            "mixed gate and non-gate outputs",
            vec![gate_output, thala_domain::plan::StageOutput::Candidate],
            false,
        ),
        (
            "no gate outputs",
            vec![thala_domain::plan::StageOutput::Candidate],
            false,
        ),
    ];
    for (name, outputs, expected) in cases {
        stage.outputs = outputs;
        assert_eq!(is_gate_stage(&stage), expected, "{name}");
    }
}

#[test]
fn skill_invalid_text_matches_fixed_spec_strings() {
    use thala_domain::skill::SkillInvalidReason as R;
    let rows = [
        (R::MissingSkillMd, "缺 SKILL.md"),
        (R::MissingName, "缺名稱"),
        (R::MissingDescription, "缺說明"),
        (R::NameMismatch, "名稱與目錄不一致"),
        (R::DanglingSymlink, "symlink 目標不存在"),
        (R::TargetOutsideRoot, "symlink 指向 skill 目錄外"),
        (R::Unreadable, "無法讀取"),
    ];
    for (reason, expected) in rows {
        assert_eq!(thala_domain::skill::skill_invalid_text(reason), expected);
    }
}

#[test]
fn skill_content_digest_rejects_excluded_paths_and_includes_executable() {
    for path in [
        ".git/config",
        "pkg/__pycache__/module.py",
        "pkg/module.pyc",
        "pkg/.DS_Store",
    ] {
        let file = SkillFileFacts {
            path: path.into(),
            digest: Digest([1; 32]),
            executable: false,
        };
        assert!(
            std::panic::catch_unwind(|| thala_domain::skill::skill_content_digest(&[file]))
                .is_err(),
            "excluded path must be rejected: {path}"
        );
    }

    let file = SkillFileFacts {
        path: "bin/run.py".into(),
        digest: Digest([2; 32]),
        executable: false,
    };
    let mut executable = file.clone();
    executable.executable = true;
    assert_ne!(
        thala_domain::skill::skill_content_digest(&[file]),
        thala_domain::skill::skill_content_digest(&[executable])
    );
}

proptest! {
    #[test]
    fn s17f_4_condition_with_exit_matches_m2_on_234(exit_recorded in any::<bool>()) {
        let mut facts = ClaimFactsBuilder::development_m2()
            .accepted_candidate("worktree-exit-tree", "T0")
            .build();
        let candidate = facts.candidates.first().expect("fixture candidate exists");
        let thala_domain::candidate::CandidateOrigin::JobOutput(job_ref) =
            &candidate.lineage.origin else {
                panic!("fixture candidate must come from a builder job");
            };
        let stage = facts.plan.as_ref().unwrap().stages.first()
            .expect("development fixture has a stage");
        let intent = thala_domain::worktree::worktree_intent_for(
            job_ref,
            stage,
            &facts.claim.id,
            None,
            "/tmp/m3-worktree-condition-property",
        );
        let record = thala_domain::worktree::WorktreeRecord {
            intent,
            events: vec![
                (Seq(1), thala_domain::worktree::WorktreeEvent::Intended),
                (Seq(2), thala_domain::worktree::WorktreeEvent::Created),
            ],
        };
        if exit_recorded {
            facts.exited_process_trees.insert(job_ref.clone());
        }

        let m2 = thala_domain::worktree::worktree_condition(&facts, &record);
        let m3 = thala_domain::worktree::worktree_condition_with_exit(&facts, &record);
        prop_assert_eq!(m3.terminal_collected, m2.terminal_collected);
        prop_assert_eq!(m3.output_preserved, m2.output_preserved);
        prop_assert_eq!(m3.not_referenced, m2.not_referenced);
        if exit_recorded {
            prop_assert!(m3.process_exited);
        } else {
            prop_assert_eq!(m3, m2);
        }
    }
}
