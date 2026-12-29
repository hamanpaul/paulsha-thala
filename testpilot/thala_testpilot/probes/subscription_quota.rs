use std::collections::BTreeSet;
use thala_domain::{
    agent::{availability_inputs, DiscoveryRecord, HarnessKind, LoginState, SkillSupport},
    ids::Seq,
    resource::share_subscription_quota,
    snapshot::{Snapshot, SnapshotBody, SnapshotKind},
};
fn main() {
    let db = thala_store::connection::open_in_memory().unwrap();
    let mut observed = 0u64;
    let mut rows = vec![];
    for (provider, harness) in [
        HarnessKind::Codex,
        HarnessKind::Agy,
        HarnessKind::Claude,
        HarnessKind::Pi,
        HarnessKind::Copilot,
    ]
    .into_iter()
    .enumerate()
    {
        let record = DiscoveryRecord {
            harness,
            unavailable_reason: None,
            cli_present: provider % 2 == 0,
            version: Some("試用版".to_owned()),
            available_models: vec!["a".into(), "b".into(), "a".into(), "c".into()],
            login: if provider % 2 == 0 {
                LoginState::Unknown
            } else {
                LoginState::LoggedOut
            },
            quota_readable: false,
            skill_support: SkillSupport::Unknown,
            signals: BTreeSet::new(),
            observed_unix: 100,
            login_failure_valid_until_unix: None,
        };
        observed += 1;
        thala_store::write::insert_snapshot(
            &db,
            &Snapshot::new(
                SnapshotKind::AgentCapability,
                Seq(observed),
                SnapshotBody::AgentCapability {
                    available: vec![],
                    discovered: vec![record.clone()],
                },
            )
            .unwrap(),
        )
        .unwrap();
        for mask in 0u16..512 {
            let name = if mask == 0 {
                ["codex", "agy", "claude", "pi", "copilot"][provider].to_owned()
            } else {
                format!("team-{}-{}", provider, mask / 3)
            };
            let mut row =
                availability_inputs(&record, &name, ["a", "b", "c"][(mask % 3) as usize], None);
            row.weekly_remaining_pct = (mask & 1 != 0).then_some((mask % 100) as u8);
            row.five_hour_exhausted = mask & 2 != 0;
            row.weekly_observed_unix = (mask & 4 != 0).then_some(100);
            row.five_hour_observed_unix = (mask & 8 != 0).then_some(100);
            row.observed_unix = (mask & 16 != 0).then_some(99);
            row.weekly_reset_unix = (mask & 32 != 0).then_some(104);
            row.five_hour_reset_unix = (mask & 64 != 0).then_some(101);
            row.rate_limited_retry_after_secs = (mask & 128 != 0).then_some(15);
            row.valid_until_unix = (mask & 256 != 0).then_some(100);
            observed += 1;
            let snapshot = Snapshot::new(
                SnapshotKind::Quota,
                Seq(observed),
                SnapshotBody::Quota(row.clone()),
            )
            .unwrap();
            thala_store::write::insert_snapshot(&db, &snapshot).unwrap();
            rows.push(row);
        }
    }
    for i in 0..2 {
        if i == 1 {
            rows.reverse();
        }
        let mut shared = rows.clone();
        share_subscription_quota(&mut shared);
        println!("{}", serde_json::to_string(&shared).unwrap());
    }
    for t in [
        0,
        98,
        99,
        100,
        101,
        103,
        104,
        105,
        18099,
        18100,
        21699,
        21700,
        u64::MAX,
    ] {
        let tx = db.unchecked_transaction().unwrap();
        let view = thala_store::facts::load_runtime_status(&tx, t).unwrap();
        assert_eq!(view.agents.len(), 2570);
        println!("{}", serde_json::to_string(&view).unwrap());
        tx.commit().unwrap();
    }
}
