#![cfg(feature = "test-support")]
//! M5 WP12（`m5-tier-selection`）tier 表載入、沿用與拒絕（規格 §10.1 第 2 點、I-TR3；F-TIER6）。

use std::path::Path;

use serde_json::json;
use thala_daemon::config::{runtime_paths_from, DaemonConfig};
use thala_daemon::tier_set::{
    active_tier_set, apply_tier_facts, record_configured_tier_set, tier_set_doctor_entry,
};
use thala_domain::authorization::AgentModel;
use thala_domain::capability::{
    CapabilityEvidenceKind, CapabilityTierKind, CapabilityTierSetRecord, ModelCapabilityRecord,
};
use thala_store::facts::load_capability_tier_sets;
use thala_testkit::builders::ClaimFactsBuilder;

fn config_in(root: &Path) -> DaemonConfig {
    serde_json::from_value(json!({
        "paths": runtime_paths_from(&root.join("home"), &root.join("data")),
        "repo_dir": root.join("repo"),
        "harness_tables": [],
        "persona_uids": {},
        "same_uid_execution_enabled": false,
        "discovery_concurrency": 1,
        "launch_quota_max_age_secs": 3600,
        "job_timeout_secs": {},
        "gate_timeout_secs": 60,
        "straggler_grace_secs": 1,
        "kill_grace_secs": 1,
        "retention_secs": 3600,
        "tick_interval_ms": 100,
        "worktree_capacity": 2,
        "job_git_identity": ["Test Agent", "agent@example.invalid"],
        "powershell_bin": "pwsh",
        "inherited_env": {},
        "toolchain_executables": {}
    }))
    .unwrap()
}

fn table(revision: &str, haiku_tier: CapabilityTierKind) -> CapabilityTierSetRecord {
    let entry = |harness: &str, model: &str, tier| ModelCapabilityRecord {
        agent_model: AgentModel {
            harness: harness.into(),
            model: model.into(),
        },
        tier,
        evidence_source: CapabilityEvidenceKind::OwnerAssignment,
        evidence_revision: revision.into(),
    };
    CapabilityTierSetRecord {
        revision: revision.into(),
        entries: vec![
            entry("claude", "claude-haiku-5-5", haiku_tier),
            entry("pi", "gemini-4-argon", CapabilityTierKind::Tier2),
            entry("claude", "claude-sonnet-5-5", CapabilityTierKind::Tier3),
        ],
    }
}

fn count(conn: &rusqlite::Connection) -> usize {
    load_capability_tier_sets(conn).unwrap().len()
}

#[cfg(target_os = "linux")]
#[test]
fn s16_same_revision_different_body_rejected() {
    use thala_domain::capability::ReviewerTierRuleKind;
    use thala_domain::projection::DoctorKind;

    let dir = tempfile::tempdir().unwrap();
    let store = thala_store::connection::open_path(&dir.path().join("state.db")).unwrap();
    let mut config = config_in(dir.path());
    config.reviewer_tier_rule = ReviewerTierRuleKind::ReviewerAboveBuilder;

    let a = table("r", CapabilityTierKind::Tier1);
    let b = table("r", CapabilityTierKind::Tier2);
    config.capability_tiers = Some(a.clone());
    assert_eq!(
        record_configured_tier_set(&store, &config, 100).unwrap(),
        None
    );

    config.capability_tiers = Some(b.clone());
    let entry = record_configured_tier_set(&store, &config, 200)
        .unwrap()
        .expect("同 revision 不同內容須回 TierSetRejected");
    assert_eq!(entry.kind, DoctorKind::TierSetRejected);
    assert!(entry.claim.is_none() && entry.job.is_none());
    assert!(entry.detail.contains("r"));
    assert!(!entry.detail.contains("claude-haiku-5-5"));
    assert_eq!(count(&store), 1);

    assert_eq!(active_tier_set(&store, &config).unwrap(), Some(a.clone()));
    let doctor = tier_set_doctor_entry(&store, &config).unwrap();
    assert_eq!(doctor.map(|e| e.kind), Some(DoctorKind::TierSetRejected));

    let mut facts = ClaimFactsBuilder::new("claim-tier").build();
    apply_tier_facts(&store, &mut facts, &config).unwrap();
    assert_eq!(facts.resources.capability_tiers, Some(a));
    assert_ne!(facts.resources.capability_tiers, Some(b));
    assert_eq!(
        facts.resources.reviewer_tier_rule,
        ReviewerTierRuleKind::ReviewerAboveBuilder
    );
}

#[test]
fn m5_tier_set_never_loaded_is_none() {
    let dir = tempfile::tempdir().unwrap();
    let store = thala_store::connection::open_path(&dir.path().join("state.db")).unwrap();
    let config = config_in(dir.path());
    assert_eq!(
        record_configured_tier_set(&store, &config, 1).unwrap(),
        None
    );
    assert_eq!(active_tier_set(&store, &config).unwrap(), None);
    assert_eq!(tier_set_doctor_entry(&store, &config).unwrap(), None);
    let mut facts = ClaimFactsBuilder::new("claim-tier").build();
    apply_tier_facts(&store, &mut facts, &config).unwrap();
    assert_eq!(facts.resources.capability_tiers, None);
}

#[test]
fn m5_tier_set_same_body_reload_is_reused() {
    let dir = tempfile::tempdir().unwrap();
    let store = thala_store::connection::open_path(&dir.path().join("state.db")).unwrap();
    let mut config = config_in(dir.path());
    config.capability_tiers = Some(table("r", CapabilityTierKind::Tier1));
    for now in 0..3 {
        assert_eq!(
            record_configured_tier_set(&store, &config, now).unwrap(),
            None
        );
        assert_eq!(tier_set_doctor_entry(&store, &config).unwrap(), None);
    }
    assert_eq!(count(&store), 1);
    assert_eq!(
        active_tier_set(&store, &config).unwrap(),
        config.capability_tiers
    );
}

#[test]
fn m5_tier_set_new_revision_becomes_active_and_removed_config_keeps_last() {
    let dir = tempfile::tempdir().unwrap();
    let store = thala_store::connection::open_path(&dir.path().join("state.db")).unwrap();
    let mut config = config_in(dir.path());
    config.capability_tiers = Some(table("r1", CapabilityTierKind::Tier1));
    record_configured_tier_set(&store, &config, 1).unwrap();
    let second = table("r2", CapabilityTierKind::Tier2);
    config.capability_tiers = Some(second.clone());
    record_configured_tier_set(&store, &config, 2).unwrap();
    assert_eq!(count(&store), 2);
    assert_eq!(
        active_tier_set(&store, &config).unwrap(),
        Some(second.clone())
    );
    config.capability_tiers = None;
    assert_eq!(active_tier_set(&store, &config).unwrap(), Some(second));
}
