use thala_domain::authorization::AgentModel;
use thala_domain::resource::{
    merge_free_quota_windows, QuotaSourceKind, QuotaWindowKind, QuotaWindowRecord,
    SubscriptionAvailability,
};

#[test]
fn free_quota_preserves_active_rate_limit_and_clears_expired() {
    let previous = SubscriptionAvailability {
        subscription: "copilot".into(),
        agent_model: AgentModel {
            harness: "copilot".into(),
            model: "synthetic".into(),
        },
        weekly_remaining_pct: None,
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: Some(100),
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: None,
        five_hour_reset_unix: None,
        observed_unix: None,
        valid_until_unix: Some(200),
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
    };
    let windows = [QuotaWindowRecord {
        window: QuotaWindowKind::Weekly,
        used_pct: Some(100),
        resets_at_unix: Some(1000),
        source: QuotaSourceKind::FreeCommand,
        observed_unix: 100,
    }];
    let active = merge_free_quota_windows(&previous, &windows, 100, 600);
    assert_eq!(active.valid_until_unix, Some(200));
    assert_eq!(active.rate_limited_retry_after_secs, Some(100));
    let expired = merge_free_quota_windows(&previous, &windows, 200, 600);
    assert_eq!(expired.valid_until_unix, Some(1000));
    assert_eq!(expired.rate_limited_retry_after_secs, None);
}

#[test]
fn free_quota_records_all_models_and_deduplicates() {
    use std::collections::BTreeSet;
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    let connection = thala_store::connection::open_in_memory().unwrap();
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Copilot,
        cli_present: true,
        version: None,
        available_models: vec!["one".into(), "two".into()],
        login: LoginState::Unknown,
        quota_readable: true,
        skill_support: SkillSupport::Unknown,
        signals: BTreeSet::new(),
        observed_unix: 100,
        login_failure_valid_until_unix: None,
        unavailable_reason: None,
    };
    let windows = [QuotaWindowRecord {
        window: QuotaWindowKind::Weekly,
        used_pct: Some(50),
        resets_at_unix: Some(10000),
        source: QuotaSourceKind::FreeCommand,
        observed_unix: 100,
    }];
    let count = || {
        connection
            .query_row(
                "SELECT count(*) FROM snapshots WHERE kind = 'quota'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap()
    };
    thala_store::write::record_free_quota_windows(&connection, &discovery, &[], 100, 600).unwrap();
    assert_eq!(count(), 0);
    thala_store::write::record_free_quota_windows(&connection, &discovery, &windows, 100, 600)
        .unwrap();
    assert_eq!(count(), 2);
    thala_store::write::record_free_quota_windows(&connection, &discovery, &windows, 200, 600)
        .unwrap();
    assert_eq!(count(), 2);
    let refreshed = [QuotaWindowRecord {
        observed_unix: 400,
        ..windows[0].clone()
    }];
    thala_store::write::record_free_quota_windows(&connection, &discovery, &refreshed, 400, 600)
        .unwrap();
    assert_eq!(count(), 4);
}

#[test]
fn free_quota_changed_and_older_observations() {
    use std::collections::BTreeSet;
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    let db = thala_store::connection::open_in_memory().unwrap();
    let mut discovery = DiscoveryRecord {
        harness: HarnessKind::Copilot,
        cli_present: true,
        version: None,
        available_models: vec!["one".into()],
        login: LoginState::Unknown,
        quota_readable: true,
        skill_support: SkillSupport::Unknown,
        signals: BTreeSet::new(),
        observed_unix: 100,
        login_failure_valid_until_unix: None,
        unavailable_reason: None,
    };
    let window = QuotaWindowRecord {
        window: QuotaWindowKind::Weekly,
        used_pct: Some(50),
        resets_at_unix: Some(10000),
        source: QuotaSourceKind::FreeCommand,
        observed_unix: 100,
    };
    let count = || {
        db.query_row(
            "SELECT count(*) FROM snapshots WHERE kind = 'quota'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
    };
    thala_store::write::record_free_quota_windows(
        &db,
        &discovery,
        std::slice::from_ref(&window),
        100,
        600,
    )
    .unwrap();
    discovery.available_models.push("two".into());
    thala_store::write::record_free_quota_windows(
        &db,
        &discovery,
        std::slice::from_ref(&window),
        200,
        600,
    )
    .unwrap();
    assert_eq!(count(), 2);
    let older = QuotaWindowRecord {
        used_pct: Some(100),
        observed_unix: 99,
        ..window.clone()
    };
    thala_store::write::record_free_quota_windows(&db, &discovery, &[older], 201, 600).unwrap();
    assert_eq!(count(), 2);
    let changed = QuotaWindowRecord {
        used_pct: Some(100),
        observed_unix: 202,
        ..window
    };
    thala_store::write::record_free_quota_windows(&db, &discovery, &[changed], 202, 600).unwrap();
    assert_eq!(count(), 4);
}

#[test]
fn free_quota_preserves_limit_when_quota_expires_first() {
    let previous = SubscriptionAvailability {
        subscription: "copilot".into(),
        agent_model: AgentModel {
            harness: "copilot".into(),
            model: "synthetic".into(),
        },
        weekly_remaining_pct: None,
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: Some(43200),
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: None,
        five_hour_reset_unix: None,
        observed_unix: None,
        valid_until_unix: Some(43300),
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
    };
    let windows = [QuotaWindowRecord {
        window: QuotaWindowKind::Weekly,
        used_pct: Some(50),
        resets_at_unix: Some(100000),
        source: QuotaSourceKind::FreeCommand,
        observed_unix: 100,
    }];
    let merged = merge_free_quota_windows(&previous, &windows, 100, 21600);
    assert_eq!(merged.valid_until_unix, Some(43300));
    assert_eq!(merged.rate_limited_retry_after_secs, Some(43200));
}

#[test]
fn free_quota_saved_availability_boundaries() {
    use std::collections::BTreeSet;
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_domain::resource::AvailabilityDecision;
    use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
    for (used, reset, at, expected) in [
        (100, Some(50000), 49999, AvailabilityDecision::SkipToNext),
        (
            100,
            Some(50000),
            50000,
            AvailabilityDecision::AvailableQuotaUnknown,
        ),
        (91, Some(50000), 21700, AvailabilityDecision::SkipToNext),
        (
            100,
            None,
            21700,
            AvailabilityDecision::AvailableQuotaUnknown,
        ),
        (50, Some(50000), 21699, AvailabilityDecision::Available),
        (
            50,
            Some(50000),
            21700,
            AvailabilityDecision::AvailableQuotaUnknown,
        ),
        (90, Some(50000), 100, AvailabilityDecision::Available),
    ] {
        let db = thala_store::connection::open_in_memory().unwrap();
        let discovery = DiscoveryRecord {
            harness: HarnessKind::Copilot,
            cli_present: true,
            version: None,
            available_models: vec!["one".into()],
            login: LoginState::Unknown,
            quota_readable: true,
            skill_support: SkillSupport::Unknown,
            signals: BTreeSet::new(),
            observed_unix: 100,
            login_failure_valid_until_unix: None,
            unavailable_reason: None,
        };
        let model = AgentModel {
            harness: "copilot".into(),
            model: "one".into(),
        };
        thala_store::write::insert_snapshot_if_changed(
            &db,
            SnapshotKind::AgentCapability,
            SnapshotBody::AgentCapability {
                available: vec![model],
                discovered: vec![discovery.clone()],
            },
            100,
        )
        .unwrap();
        let window = QuotaWindowRecord {
            window: QuotaWindowKind::Weekly,
            used_pct: Some(used),
            resets_at_unix: reset,
            source: QuotaSourceKind::FreeCommand,
            observed_unix: 100,
        };
        thala_store::write::record_free_quota_windows(&db, &discovery, &[window], 100, 21600)
            .unwrap();
        let status = thala_store::facts::load_runtime_status(&db, at).unwrap();
        assert_eq!(
            status.agents[0].decision, expected,
            "used={used} reset={reset:?} at={at}"
        );
    }
}

#[test]
fn free_quota_saved_preserves_and_expires_rate_limit() {
    use std::collections::BTreeSet;
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
    for (used, reset) in [(50, Some(100000)), (100, Some(100000))] {
        let db = thala_store::connection::open_in_memory().unwrap();
        let discovery = DiscoveryRecord {
            harness: HarnessKind::Copilot,
            cli_present: true,
            version: None,
            available_models: vec!["one".into()],
            login: LoginState::Unknown,
            quota_readable: true,
            skill_support: SkillSupport::Unknown,
            signals: BTreeSet::new(),
            observed_unix: 100,
            login_failure_valid_until_unix: None,
            unavailable_reason: None,
        };
        let initial = SubscriptionAvailability {
            subscription: "copilot".into(),
            agent_model: AgentModel {
                harness: "copilot".into(),
                model: "one".into(),
            },
            weekly_remaining_pct: None,
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: Some(43200),
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: None,
            five_hour_reset_unix: None,
            observed_unix: None,
            valid_until_unix: Some(43300),
            weekly_observed_unix: None,
            five_hour_observed_unix: None,
        };
        thala_store::write::insert_snapshot_if_changed(
            &db,
            SnapshotKind::Quota,
            SnapshotBody::Quota(initial),
            100,
        )
        .unwrap();
        let window = QuotaWindowRecord {
            window: QuotaWindowKind::Weekly,
            used_pct: Some(used),
            resets_at_unix: reset,
            source: QuotaSourceKind::FreeCommand,
            observed_unix: 100,
        };
        thala_store::write::record_free_quota_windows(&db, &discovery, &[window], 100, 21600)
            .unwrap();
        let (_, quotas) = thala_store::facts::load_runtime_agent_observations(&db).unwrap();
        assert_eq!(quotas[0].valid_until_unix, Some(43300));
        assert_eq!(quotas[0].rate_limited_retry_after_secs, Some(43200));
        let exhausted = QuotaWindowRecord {
            window: QuotaWindowKind::Weekly,
            used_pct: Some(100),
            resets_at_unix: Some(100000),
            source: QuotaSourceKind::FreeCommand,
            observed_unix: 43300,
        };
        thala_store::write::record_free_quota_windows(&db, &discovery, &[exhausted], 43300, 21600)
            .unwrap();
        let (_, quotas) = thala_store::facts::load_runtime_agent_observations(&db).unwrap();
        assert_eq!(quotas[0].valid_until_unix, Some(100000));
        assert_eq!(quotas[0].rate_limited_retry_after_secs, None);
    }
}
