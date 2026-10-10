use std::collections::BTreeSet;

use thala_domain::agent::{
    launch_recheck_for, DiscoveryRecord, DiscoverySignalKind, HarnessKind, LoginState, SkillSupport,
};
use thala_domain::authorization::AgentModel;
use thala_domain::digest::Digest;
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{JobId, ReservationId, Seq, StageId};
use thala_domain::job::{InputManifest, Job, JobRef, JobState, Shell};
use thala_domain::persona::Persona;
use thala_domain::resource::SubscriptionAvailability;
use thala_domain::skill::{SkillListEntry, SkillListSnapshot, SkillValidation};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_testkit::builders::ClaimFactsBuilder;

fn agent(harness: &str, model: &str) -> AgentModel {
    AgentModel {
        harness: harness.into(),
        model: model.into(),
    }
}

fn discovery(harness: HarnessKind, models: &[&str], login: LoginState) -> DiscoveryRecord {
    DiscoveryRecord {
        harness,
        cli_present: true,
        version: Some("test".into()),
        available_models: models.iter().map(|model| (*model).into()).collect(),
        login,
        quota_readable: true,
        skill_support: SkillSupport::Unknown,
        signals: BTreeSet::from([DiscoverySignalKind::CliVersion]),
        observed_unix: 10,
        login_failure_valid_until_unix: None,
    }
}

fn subscription(model: AgentModel) -> SubscriptionAvailability {
    SubscriptionAvailability {
        subscription: format!("{}-sub", model.harness),
        agent_model: model,
        weekly_remaining_pct: Some(50),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: None,
        five_hour_reset_unix: None,
        observed_unix: Some(10),
        valid_until_unix: None,
    }
}

fn facts_for(models: &[AgentModel]) -> ClaimFacts {
    let mut facts = ClaimFactsBuilder::new("claim-launch-recheck").build();
    facts.authorization.allowed_agent_models = models.to_vec();
    facts.resources.subscriptions = models.iter().cloned().map(subscription).collect();
    let mut discovered = Vec::new();
    if models.iter().any(|model| model.harness == "codex") {
        let available = models
            .iter()
            .filter(|model| model.harness == "codex")
            .map(|model| model.model.as_str())
            .collect::<Vec<_>>();
        discovered.push(discovery(
            HarnessKind::Codex,
            &available,
            LoginState::LoggedIn,
        ));
    }
    if models.iter().any(|model| model.harness == "claude") {
        let available = models
            .iter()
            .filter(|model| model.harness == "claude")
            .map(|model| model.model.as_str())
            .collect::<Vec<_>>();
        discovered.push(discovery(
            HarnessKind::Claude,
            &available,
            LoginState::LoggedIn,
        ));
    }
    facts.snapshots.insert(
        SnapshotKind::AgentCapability,
        Snapshot::new(
            SnapshotKind::AgentCapability,
            Seq(20),
            SnapshotBody::AgentCapability {
                available: models.to_vec(),
                discovered,
            },
        )
        .unwrap(),
    );
    if let Some(model) = models.last() {
        facts.snapshots.insert(
            SnapshotKind::Quota,
            Snapshot::new(
                SnapshotKind::Quota,
                Seq(21),
                SnapshotBody::Quota(subscription(model.clone())),
            )
            .unwrap(),
        );
    }
    facts
}

fn ready_job(facts: &ClaimFacts, model: AgentModel, required: BTreeSet<Digest>) -> Job {
    let list = match &facts.snapshots[&SnapshotKind::SkillList].body {
        SnapshotBody::SkillList(list) => list,
        _ => unreachable!(),
    };
    Job {
        r#ref: JobRef {
            job: JobId::from("job-launch-recheck"),
            attempt: 1,
        },
        claim: facts.claim.id.clone(),
        stage: StageId::from("review"),
        persona: Persona::Reviewer,
        agent_model: model,
        shell: Shell::Bash,
        stage_contract_digest: Digest([1; 32]),
        input: InputManifest {
            skill_list_digest: list.list_digest(),
            required_skill_digests: required,
            seed_inputs: Default::default(),
            candidate_input: None,
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
        },
        reservation: ReservationId::from("reservation-launch-recheck"),
        generation: 1,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: true,
    }
}

fn check(
    job: &Job,
    facts: &ClaimFacts,
    materialized: bool,
    skill_support: SkillSupport,
    dispatch_enabled: bool,
    usage_reporting: bool,
    now_unix: u64,
) -> thala_domain::job::LaunchRecheck {
    launch_recheck_for(
        job,
        facts,
        true,
        materialized,
        skill_support,
        dispatch_enabled,
        usage_reporting,
        now_unix,
    )
}

#[test]
fn s7_5_non_gate_launch_recheck_fails_closed_for_each_input() {
    let selected = agent("codex", "model-a");
    let mut facts = facts_for(std::slice::from_ref(&selected));
    let job = ready_job(&facts, selected.clone(), BTreeSet::new());
    let success = check(&job, &facts, true, SkillSupport::Unknown, true, false, 50);
    assert_eq!(success.may_launch(), Ok(()));

    facts.authorization.allowed_agent_models.clear();
    assert!(
        !check(&job, &facts, true, SkillSupport::Unknown, true, false, 50).authorization_applies
    );
    facts.authorization.allowed_agent_models = vec![selected.clone()];
    assert!(
        !check(&job, &facts, true, SkillSupport::Unknown, false, false, 50).agent_model_eligible
    );

    let mut unavailable_facts = facts.clone();
    unavailable_facts.resources.subscriptions[0].credential_ok = false;
    assert!(
        !check(
            &job,
            &unavailable_facts,
            true,
            SkillSupport::Unknown,
            true,
            false,
            50
        )
        .agent_model_eligible
    );

    let with_skill = ready_job(&facts, selected.clone(), BTreeSet::from([Digest([8; 32])]));
    assert!(
        !check(
            &with_skill,
            &facts,
            true,
            SkillSupport::Unsupported,
            true,
            true,
            50
        )
        .agent_model_eligible
    );
    assert!(
        !check(
            &with_skill,
            &facts,
            true,
            SkillSupport::MaterializedDirectory,
            true,
            false,
            50
        )
        .agent_model_eligible
    );
    assert_eq!(
        check(
            &with_skill,
            &facts,
            false,
            SkillSupport::MaterializedDirectory,
            true,
            true,
            50
        )
        .may_launch(),
        Err(vec![
            thala_domain::job::LaunchRefusal::PinnedSnapshotMissing
        ])
    );

    let mut stale = job.clone();
    stale.current = false;
    assert!(!check(&stale, &facts, true, SkillSupport::Unknown, true, false, 50).job_current);
    let mut superseded = facts.clone();
    let mut newer = job.clone();
    newer.r#ref.attempt = 2;
    superseded.jobs.push(newer);
    assert!(
        !check(
            &job,
            &superseded,
            true,
            SkillSupport::Unknown,
            true,
            false,
            50
        )
        .job_current
    );
    assert!(
        !launch_recheck_for(
            &job,
            &facts,
            false,
            true,
            SkillSupport::Unknown,
            true,
            false,
            50
        )
        .reservation_valid
    );
}

#[test]
fn s7_5_gate_and_harness_both_require_verified_materialization() {
    let codex = agent("codex", "model-a");
    let facts = facts_for(std::slice::from_ref(&codex));
    let empty = BTreeSet::new();
    let required = BTreeSet::from([Digest([8; 32])]);
    for model in [AgentModel::local_gate(), codex.clone()] {
        for skills in [&empty, &required] {
            let job = ready_job(&facts, model.clone(), skills.clone());
            let support = if skills.is_empty() {
                SkillSupport::Unknown
            } else {
                SkillSupport::MaterializedDirectory
            };
            let reporting = !skills.is_empty();
            assert!(
                check(&job, &facts, true, support, true, reporting, 50).pinned_snapshots_present
            );
            assert_eq!(
                check(&job, &facts, false, support, true, reporting, 50).may_launch(),
                Err(vec![
                    thala_domain::job::LaunchRefusal::PinnedSnapshotMissing
                ])
            );
        }
    }
}

#[test]
fn s7_5_launch_recheck_uses_matching_subscription_not_latest_quota() {
    let codex_a = agent("codex", "model-a");
    let codex_b = agent("codex", "model-b");
    let claude = agent("claude", "sonnet");
    let all = vec![codex_a.clone(), codex_b.clone(), claude.clone()];
    let mut facts = facts_for(&all);
    for latest in [&codex_a, &claude] {
        facts.snapshots.insert(
            SnapshotKind::Quota,
            Snapshot::new(
                SnapshotKind::Quota,
                Seq(30),
                SnapshotBody::Quota(subscription(latest.clone())),
            )
            .unwrap(),
        );
        for model in [&codex_a, &codex_b, &claude] {
            let job = ready_job(&facts, model.clone(), BTreeSet::new());
            assert!(
                check(&job, &facts, true, SkillSupport::Unknown, true, false, 50)
                    .agent_model_eligible
            );
        }
    }
}

#[test]
fn s7_5_launch_recheck_uses_adopted_skill_snapshot_and_expires_login_failure() {
    let model = agent("codex", "model-a");
    let mut facts = facts_for(std::slice::from_ref(&model));
    let old = SkillListSnapshot {
        entries: vec![SkillListEntry {
            name: "old-skill".into(),
            description: "old pinned list".into(),
            digest: Digest([1; 32]),
            validation: SkillValidation::Valid,
        }],
        scanned_seq: Seq(10),
    };
    let latest = SkillListSnapshot {
        entries: vec![SkillListEntry {
            name: "new-skill".into(),
            description: "new current list".into(),
            digest: Digest([2; 32]),
            validation: SkillValidation::Valid,
        }],
        scanned_seq: Seq(11),
    };
    facts.adopted_skill_list = Some(old.clone());
    facts.snapshots.insert(
        SnapshotKind::SkillList,
        Snapshot::new(
            SnapshotKind::SkillList,
            Seq(11),
            SnapshotBody::SkillList(latest),
        )
        .unwrap(),
    );
    let mut job = ready_job(&facts, model.clone(), BTreeSet::new());
    job.input.skill_list_digest = old.list_digest();
    assert!(
        check(&job, &facts, true, SkillSupport::Unknown, true, false, 50).pinned_snapshots_present
    );
    facts.adopted_skill_list = None;
    assert!(
        !check(&job, &facts, true, SkillSupport::Unknown, true, false, 50).pinned_snapshots_present
    );

    let capability = facts.snapshots.get(&SnapshotKind::AgentCapability).unwrap();
    let SnapshotBody::AgentCapability {
        available,
        discovered,
    } = capability.body.clone()
    else {
        unreachable!();
    };
    let mut logged_out = discovered;
    logged_out[0].login = LoginState::LoggedOut;
    logged_out[0].login_failure_valid_until_unix = Some(100);
    facts.snapshots.insert(
        SnapshotKind::AgentCapability,
        Snapshot::new(
            SnapshotKind::AgentCapability,
            Seq(31),
            SnapshotBody::AgentCapability {
                available,
                discovered: logged_out,
            },
        )
        .unwrap(),
    );
    facts.resources.subscriptions[0].credential_ok = false;
    facts.resources.subscriptions[0].valid_until_unix = Some(100);
    assert!(
        !check(&job, &facts, true, SkillSupport::Unknown, true, false, 99).agent_model_eligible
    );
    assert!(
        check(&job, &facts, true, SkillSupport::Unknown, true, false, 100).agent_model_eligible
    );
}
