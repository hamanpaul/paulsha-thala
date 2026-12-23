#![cfg(all(feature = "test-support", unix))]

mod common;

use common::monitor::Fixture;
use thala_domain::{
    agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport},
    authorization::AgentModel,
    projection::{MonitorQuery, MonitorReply, RuntimeStatusView},
    resource::SubscriptionAvailability,
    snapshot::{SnapshotBody, SnapshotKind},
};
use thala_store::write::{insert_snapshot_if_changed, persist_discovery_batch};

fn seed(fixture: &Fixture) -> u64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let connection = fixture.open_database();
    let discovered = [
        (HarnessKind::Claude, vec!["known", "expired"]),
        (HarnessKind::Agy, vec!["model"]),
    ]
    .into_iter()
    .map(|(harness, models)| DiscoveryRecord {
        harness,
        cli_present: true,
        version: None,
        available_models: models.into_iter().map(String::from).collect(),
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::Unknown,
        signals: Default::default(),
        observed_unix: now,
        login_failure_valid_until_unix: None,
        unavailable_reason: None,
    })
    .collect();
    persist_discovery_batch(
        &connection,
        &SnapshotBody::AgentCapability {
            available: vec![],
            discovered,
        },
        None,
        now,
    )
    .unwrap();
    for (model, observed) in [("known", now), ("expired", now - 21_601)] {
        let quota = SubscriptionAvailability {
            subscription: "claude".into(),
            agent_model: AgentModel {
                harness: "claude".into(),
                model: model.into(),
            },
            weekly_remaining_pct: Some(63),
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: None,
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: Some(now + 100_000),
            five_hour_reset_unix: None,
            observed_unix: Some(observed),
            valid_until_unix: None,
            weekly_observed_unix: Some(observed),
            five_hour_observed_unix: None,
        };
        insert_snapshot_if_changed(
            &connection,
            SnapshotKind::Quota,
            SnapshotBody::Quota(quota),
            now,
        )
        .unwrap();
    }
    now
}
#[test]
fn monitor_quota_views_and_old_client_compatibility() {
    let fixture = Fixture::new();
    let now = seed(&fixture);
    let _server = fixture.start_server();
    let MonitorReply::RuntimeStatus(runtime) = fixture.request(MonitorQuery::RuntimeStatus) else {
        panic!("runtime")
    };
    let MonitorReply::Status(status) = fixture.request(MonitorQuery::Status { claim: None }) else {
        panic!("status")
    };
    assert_eq!(
        runtime.subscription_quotas,
        status.runtime.subscription_quotas
    );
    let mut json = serde_json::to_value(&runtime).unwrap();
    let quotas = json["subscription_quotas"].as_array().unwrap();
    let known = quotas
        .iter()
        .find(|q| q["agent_model"]["model"] == "known")
        .unwrap();
    assert_eq!(
        *known,
        serde_json::json!({"subscription":"claude", "agent_model":{"harness":"claude", "model":"known"}, "weekly_remaining_pct":63, "weekly_reset_unix":now+100_000, "weekly_observed_unix":now, "source":"real_job_event"})
    );
    let unknown = quotas
        .iter()
        .find(|q| q["subscription"] == "copilot")
        .unwrap();
    assert_eq!(
        *unknown,
        serde_json::json!({"subscription":"copilot", "agent_model":null, "weekly_remaining_pct":null, "weekly_reset_unix":null, "weekly_observed_unix":null, "source":null})
    );
    let agents = json["agents"].as_array().unwrap();
    assert!(!agents.is_empty());
    for agent in agents {
        let mut keys: Vec<_> = agent
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "agent_model",
                "decision",
                "discovery",
                "label",
                "observed_unix",
                "subscription",
                "verified"
            ]
        );
    }
    json.as_object_mut().unwrap().remove("subscription_quotas");
    let old: RuntimeStatusView = serde_json::from_value(json).unwrap();
    assert!(serde_json::to_value(old)
        .unwrap()
        .get("subscription_quotas")
        .is_none());
}

#[test]
fn cli_reports_quotas_online_and_degraded() {
    let fixture = Fixture::new();
    seed(&fixture);
    let config = common::cli::config(&fixture.runtime).unwrap();
    for online in [false, true] {
        let _server = online.then(|| fixture.start_server());
        for args in [
            &["status", "--json"][..],
            &["status", "--runtime"][..],
            &["status", "--text"][..],
            &["status", "--runtime", "--text"][..],
        ] {
            let output = common::cli::run(&fixture.runtime, &config, args).unwrap();
            assert!(output.status.success(), "{:?}", output);
            let text = String::from_utf8(output.stdout).unwrap();
            if args.contains(&"--text") {
                for fragment in [
                    "週額度 claude/known：剩餘 63%",
                    "週額度 claude/expired：未知（觀測已過期）",
                    "週額度 agy/model：未知（尚未觀測）",
                    "週額度 copilot：未知（尚未觀測）",
                ] {
                    assert!(text.contains(fragment), "missing {fragment}: {text}");
                }
            } else {
                let json: serde_json::Value = serde_json::from_str(&text).unwrap();
                let runtime = if args.contains(&"--runtime") {
                    &json
                } else {
                    assert_eq!(json["degraded"], !online);
                    &json["runtime"]
                };
                assert!(runtime["subscription_quotas"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|q| q["weekly_remaining_pct"] == 63));
            }
        }
    }
}
