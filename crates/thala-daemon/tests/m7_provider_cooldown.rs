//! 用同一個 Core 派工入口與暫存資料庫核對限流、額度及持久化的選模紀錄。
#![cfg(all(unix, feature = "test-support"))]

mod common;

use thala_domain::agent::{availability_inputs, HarnessKind};
use thala_domain::authorization::AgentModel;
use thala_domain::ids::NonEmptyString;
use thala_domain::resource::FallbackTrace;
use thala_domain::scheduling::{
    ProfileNameKind, SchedulingPolicyRecord, SelectionReasonKind as Kind,
};
use thala_domain::snapshot::SnapshotBody;
use thala_domain::trial::{ProviderKind, ProviderThrottleRecord};
use thala_store::{facts, write};

const START: u64 = 1_800_000_010;

fn dispatch(elapsed: u64, five_hour_exhausted: bool) -> FallbackTrace {
    let (runtime, config, db, seed) = common::worktree_cleanup::ready_builder_fixture();
    let mut git = thala_git::cli::GitCli::open(&runtime.repo_dir).unwrap();
    let mut auth = facts::load_claim_facts(&db, &seed.claim)
        .unwrap()
        .authorization;
    let claude = AgentModel {
        harness: "claude".into(),
        model: "claude-haiku-5-5".into(),
    };
    auth.version += 1;
    auth.allowed_agent_models = vec![claude.clone(), thala_testkit::builders::builder_model()];
    write::insert_authorization_version(&db, &seed.claim, auth.version, &auth).unwrap();
    write::supersede_ready_job(&db, &seed.r#ref, START).unwrap();

    let mut codex = facts::load_runtime_agent_observations(&db)
        .unwrap()
        .0
        .into_iter()
        .find(|agent| agent.harness == HarnessKind::Codex)
        .unwrap();
    codex.observed_unix = START;
    let mut other = codex.clone();
    other.harness = HarnessKind::Claude;
    other.available_models = vec![claude.model.clone()];
    let mut quota = availability_inputs(&other, "claude", &claude.model, None);
    quota.weekly_remaining_pct = Some(80);
    quota.five_hour_exhausted = five_hour_exhausted;
    quota.five_hour_observed_unix = Some(START);
    quota.five_hour_reset_unix = Some(START + 3600);
    write::persist_discovery_batch(
        &db,
        &SnapshotBody::AgentCapability {
            available: auth.allowed_agent_models.clone(),
            discovered: vec![other, codex],
        },
        Some(&quota),
        START,
    )
    .unwrap();
    let policy =
        SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    write::record_scheduling_policy_version(&db, &policy, START).unwrap();
    write::activate_scheduling_policy(
        &db,
        &policy.revision,
        ProfileNameKind::Balanced,
        None,
        &NonEmptyString::new("測試").unwrap(),
        START,
    )
    .unwrap();

    let mut tick = |now| {
        thala_daemon::core_loop::process_claim_with_supersede_hook_for_test(
            &db,
            &config,
            &mut git,
            &seed.claim,
            now,
            |_, _| {},
        )
        .unwrap();
        let current: Vec<_> = facts::load_jobs(&db, &seed.claim)
            .unwrap()
            .into_iter()
            .filter(|job| job.current)
            .collect();
        assert_eq!(current.len(), 1, "{current:?}");
        let job = &current[0];
        let trace = facts::load_job_selection_trace(&db, &job.r#ref)
            .unwrap()
            .unwrap();
        assert_eq!(trace.selected.as_ref(), Some(&job.agent_model));
        trace
    };
    if elapsed < 120 && !five_hour_exhausted {
        // 先預留 claude，冷卻後仍應沿用既有的改選行為。
        assert_eq!(tick(START).selected, Some(claude));
    }
    write::record_provider_throttle(
        &db,
        &ProviderThrottleRecord {
            id: String::new(),
            provider: ProviderKind::Anthropic,
            observed_unix: START,
            retry_after_secs: Some(120),
            job: None,
        },
    )
    .unwrap();
    let selected = tick(START + elapsed);
    assert!(facts::load_runtime_agent_observations(&db)
        .unwrap()
        .1
        .contains(&quota));
    selected
}

fn has_reason(trace: &FallbackTrace, kind: Kind) -> bool {
    trace
        .scheduling
        .as_ref()
        .unwrap()
        .reasons
        .iter()
        .any(|reason| {
            reason
                .agent_model
                .as_ref()
                .is_some_and(|model| model.harness == "claude")
                && reason.kind == kind
        })
}

#[test]
fn provider_cooldown_reselects_ready_job_and_records_rate_limit() {
    let trace = dispatch(119, false);
    assert_eq!(
        trace.selected,
        Some(thala_testkit::builders::builder_model())
    );
    assert!(has_reason(&trace, Kind::RateLimited), "{trace:?}");
    assert!(!has_reason(&trace, Kind::FiveHourExhausted));
    assert!(!trace.excluded.iter().any(|(_, text)| text.contains("5h")));
}

#[test]
fn provider_returns_at_deadline_unless_actual_quota_is_exhausted() {
    let recovered = dispatch(120, false);
    assert_eq!(recovered.selected.as_ref().unwrap().harness, "claude");
    assert!(!has_reason(&recovered, Kind::RateLimited));
    assert!(!has_reason(&recovered, Kind::FiveHourExhausted));
    // 實際額度已耗盡時，重疊的冷卻不能蓋掉額度紀錄。
    for elapsed in [119, 120] {
        let exhausted = dispatch(elapsed, true);
        assert_eq!(
            exhausted.selected,
            Some(thala_testkit::builders::builder_model())
        );
        assert!(has_reason(&exhausted, Kind::FiveHourExhausted));
        assert!(!has_reason(&exhausted, Kind::RateLimited));
    }
}
