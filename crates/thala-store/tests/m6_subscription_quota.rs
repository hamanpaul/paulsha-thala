use thala_domain::{
    agent::{
        availability_inputs, DiscoveryRecord, HarnessKind, LoginState, SkillSupport,
        UnavailableReasonKind,
    },
    authorization::AgentModel,
    projection::SubscriptionQuotaView,
    resource::{QuotaSourceKind, SubscriptionAvailability},
    snapshot::{SnapshotBody, SnapshotKind},
};
use thala_store::{
    connection::open_in_memory,
    facts::load_runtime_status,
    write::{insert_snapshot_if_changed, persist_discovery_batch},
};

fn discovery(harness: HarnessKind, models: &[&str]) -> DiscoveryRecord {
    DiscoveryRecord {
        harness,
        cli_present: harness != HarnessKind::Copilot,
        version: None,
        available_models: models.iter().map(|m| (*m).into()).collect(),
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::Unknown,
        signals: Default::default(),
        observed_unix: 1000,
        login_failure_valid_until_unix: None,
        unavailable_reason: (harness == HarnessKind::Copilot)
            .then_some(UnavailableReasonKind::OwnerDisabled),
    }
}
fn view(
    subscription: &str,
    model: Option<&str>,
    remaining: Option<u8>,
    observed: Option<u64>,
) -> SubscriptionQuotaView {
    SubscriptionQuotaView {
        subscription: subscription.into(),
        agent_model: model.map(|model| AgentModel {
            harness: subscription.into(),
            model: model.into(),
        }),
        weekly_remaining_pct: remaining,
        weekly_reset_unix: observed.map(|_| 100_000),
        weekly_observed_unix: observed,
        source: observed.map(|_| QuotaSourceKind::RealJobEvent),
    }
}
#[test]
fn stored_quota_is_projected_and_expires_without_jobs() {
    let connection = open_in_memory().unwrap();
    let records = vec![
        discovery(HarnessKind::Claude, &["a", "b"]),
        discovery(HarnessKind::Codex, &["c"]),
        discovery(HarnessKind::Agy, &["d"]),
        discovery(HarnessKind::Pi, &["e"]),
        discovery(HarnessKind::Copilot, &[]),
    ];
    let agy = availability_inputs(&records[2], "agy", "d", None);
    let body = SnapshotBody::AgentCapability {
        available: vec![],
        discovered: records,
    };
    persist_discovery_batch(&connection, &body, Some(&agy), 1000).unwrap();
    for (name, model, remaining) in [("claude", "a", 63), ("codex", "c", 5)] {
        let quota = SubscriptionAvailability {
            subscription: name.into(),
            agent_model: AgentModel {
                harness: name.into(),
                model: model.into(),
            },
            weekly_remaining_pct: Some(remaining),
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: None,
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: Some(100_000),
            five_hour_reset_unix: None,
            observed_unix: Some(1000),
            valid_until_unix: None,
            weekly_observed_unix: Some(1000),
            five_hour_observed_unix: None,
        };
        insert_snapshot_if_changed(
            &connection,
            SnapshotKind::Quota,
            SnapshotBody::Quota(quota),
            1000,
        )
        .unwrap();
    }
    let current = load_runtime_status(&connection, 1000).unwrap();
    let expected = vec![
        view("agy", Some("d"), None, None),
        view("claude", Some("a"), Some(63), Some(1000)),
        view("claude", Some("b"), Some(63), Some(1000)),
        view("codex", Some("c"), Some(5), Some(1000)),
        view("copilot", None, None, None),
    ];
    assert_eq!(current.subscription_quotas, expected);
    assert!(!current
        .agents
        .iter()
        .any(|a| a.agent_model.harness == "copilot"));
    assert!(current.agents.iter().any(|a| a.agent_model.harness == "pi"));
    let mut expired = expected;
    expired[1].weekly_remaining_pct = None;
    expired[2].weekly_remaining_pct = None;
    assert_eq!(
        load_runtime_status(&connection, 22_600)
            .unwrap()
            .subscription_quotas,
        expired
    );
}
