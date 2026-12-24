#![cfg(feature = "test-support")]
//! M5 WP12（`m5-tier-selection`）tier 表載入、沿用與拒絕（規格 §10.1 第 2 點、I-TR3；F-TIER6）。
//!
//! 末尾兩個 `#[cfg(target_os = "linux")]` 測試是 F-TIER5 的端到端 fixture：一次真派工
//! （fake harness）後 `job_selection_traces.trace_json` 含 `tier` 鍵、`thala inspect job` 顯示
//! 「tier 表」；規則 Disabled 時則不含 `tier` 鍵。

mod common;

use std::path::Path;

use serde_json::json;
use thala_daemon::config::{runtime_paths_from, DaemonConfig};
use thala_daemon::tier_set::{
    active_tier_set, apply_tier_facts, authorization_tier_gap_entries, record_configured_tier_set,
    tier_set_doctor_entry,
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

#[cfg(target_os = "linux")]
fn selection_table(
    revision: &str,
    entries: &[(&AgentModel, CapabilityTierKind)],
) -> CapabilityTierSetRecord {
    CapabilityTierSetRecord {
        revision: revision.into(),
        entries: entries
            .iter()
            .map(|(agent_model, tier)| ModelCapabilityRecord {
                agent_model: (*agent_model).clone(),
                tier: *tier,
                evidence_source: CapabilityEvidenceKind::OwnerAssignment,
                evidence_revision: revision.into(),
            })
            .collect(),
    }
}

fn count(conn: &rusqlite::Connection) -> usize {
    load_capability_tier_sets(conn).unwrap().len()
}

fn seed_ready_claim(
    store: &rusqlite::Connection,
    models: Vec<AgentModel>,
) -> thala_domain::facts::ClaimFacts {
    let mut facts = ClaimFactsBuilder::development_m3().build();
    facts.authorization.allowed_agent_models = models;
    let mut job = common::worktree::job(None);
    job.claim = facts.claim.id.clone();
    job.input.skill_list_digest = facts.plan.as_ref().unwrap().skill_list_digest;
    facts.jobs.push(job);
    thala_testkit::builders::write_claim_facts_fixture(store, &facts).unwrap();
    facts
}

#[test]
fn m5_authorization_without_tier_gets_doctor_hint() {
    use thala_domain::capability::ReviewerTierRuleKind;
    use thala_domain::projection::DoctorKind;

    let model = |harness: &str, name: &str| AgentModel {
        harness: harness.into(),
        model: name.into(),
    };
    let dir = tempfile::tempdir().unwrap();
    let store = thala_store::connection::open_path(&dir.path().join("state.db")).unwrap();
    let mut config = config_in(dir.path());
    config.capability_tiers = Some(table("r", CapabilityTierKind::Tier1));
    config.reviewer_tier_rule = ReviewerTierRuleKind::ReviewerAboveBuilder;
    record_configured_tier_set(&store, &config, 1).unwrap();
    seed_ready_claim(
        &store,
        vec![
            model("claude", "claude-sonnet-5-5"),
            model("claude", "haiku"),
        ],
    );

    let entries = authorization_tier_gap_entries(&store, &config).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].kind, DoctorKind::TierUnresolved);
    assert!(entries[0].detail.contains("claude:haiku"));
    assert!(entries[0].detail.contains("revision r"));
    assert!(!entries[0].detail.contains("claude-sonnet-5-5"));

    config.reviewer_tier_rule = ReviewerTierRuleKind::Disabled;
    assert!(authorization_tier_gap_entries(&store, &config)
        .unwrap()
        .is_empty());
}

/// 不建 job、只寫一張未結案 claim 與授權（WP12 第二次審查 finding #2 的 (a)(b)(d)）。
///
/// 上一版的 SQL 只取有 ready／launched job 的 claim，被 tier 擋成 NoEligibleAgentModel 的 claim
/// 永遠不會有 job，故這裡故意不建 job。
fn seed_open_claim(
    store: &rusqlite::Connection,
    name: &str,
    models: Vec<AgentModel>,
    closure: Option<thala_domain::closure::Closure>,
) {
    let mut facts = ClaimFactsBuilder::new(name).build();
    facts.authorization.allowed_agent_models = models;
    facts.claim.closure = closure;
    thala_testkit::builders::write_claim_facts_fixture(store, &facts).unwrap();
}

/// finding #2（a）：claim 授權只有不在表內的 codex:gpt-6-luna、且沒有任何 job，
/// 規則啟用＋表已載入時仍出 TierUnresolved（上一版因為要求 job 而漏報）。
#[test]
fn m5_tier_gap_open_claim_without_job_outside_table_gets_doctor_hint() {
    use thala_domain::capability::ReviewerTierRuleKind;
    use thala_domain::projection::DoctorKind;

    let model = |harness: &str, name: &str| AgentModel {
        harness: harness.into(),
        model: name.into(),
    };
    let dir = tempfile::tempdir().unwrap();
    let store = thala_store::connection::open_path(&dir.path().join("state.db")).unwrap();
    let mut config = config_in(dir.path());
    config.capability_tiers = Some(table("r", CapabilityTierKind::Tier1));
    config.reviewer_tier_rule = ReviewerTierRuleKind::ReviewerAboveBuilder;
    record_configured_tier_set(&store, &config, 1).unwrap();
    // codex:gpt-6-luna 不在表內，且刻意不建 job。
    seed_open_claim(
        &store,
        "claim-tier-gap-codex",
        vec![model("codex", "gpt-6-luna")],
        None,
    );

    let entries = authorization_tier_gap_entries(&store, &config).unwrap();
    assert_eq!(entries.len(), 1, "{entries:#?}");
    assert_eq!(entries[0].kind, DoctorKind::TierUnresolved);
    assert!(entries[0].detail.contains("codex:gpt-6-luna"));
    assert!(entries[0].detail.contains("revision r"));
}

/// finding #2（b）：規則 ReviewerAboveBuilder、設定帶入但無 capability_tiers（生效表為 None）
/// 且存在未結案 claim → 出「沒有已載入的 tier 表」那條，不限定單一 model。
#[test]
fn m5_tier_gap_no_loaded_table_with_open_claim_gets_table_hint() {
    use thala_domain::capability::ReviewerTierRuleKind;
    use thala_domain::projection::DoctorKind;

    let dir = tempfile::tempdir().unwrap();
    let store = thala_store::connection::open_path(&dir.path().join("state.db")).unwrap();
    let mut config = config_in(dir.path());
    config.reviewer_tier_rule = ReviewerTierRuleKind::ReviewerAboveBuilder;
    // 不設定 capability_tiers → active_tier_set 為 None。
    seed_open_claim(
        &store,
        "claim-tier-gap-notable",
        vec![AgentModel {
            harness: "claude".into(),
            model: "claude-haiku-5-5".into(),
        }],
        None,
    );

    let entries = authorization_tier_gap_entries(&store, &config).unwrap();
    assert_eq!(entries.len(), 1, "{entries:#?}");
    assert_eq!(entries[0].kind, DoctorKind::TierUnresolved);
    assert!(
        entries[0]
            .detail
            .contains("reviewer_tier_rule 已啟用但沒有已載入的 tier 表"),
        "unexpected detail: {}",
        entries[0].detail
    );
}

/// finding #2（c）：規則 Disabled → 兩者皆無（無論有無表、有無未結案 claim）。
#[test]
fn m5_tier_gap_disabled_emits_nothing() {
    use thala_domain::capability::ReviewerTierRuleKind;
    let dir = tempfile::tempdir().unwrap();
    let store = thala_store::connection::open_path(&dir.path().join("state.db")).unwrap();
    let mut config = config_in(dir.path());
    config.reviewer_tier_rule = ReviewerTierRuleKind::Disabled;
    seed_open_claim(
        &store,
        "claim-tier-gap-disabled",
        vec![AgentModel {
            harness: "codex".into(),
            model: "gpt-6-luna".into(),
        }],
        None,
    );

    assert!(
        authorization_tier_gap_entries(&store, &config)
            .unwrap()
            .is_empty(),
        "Disabled rule must emit nothing"
    );
}

/// finding #2（d）：claim 已結案（closure_kind='done'）→ 不列其授權。
#[test]
fn m5_tier_gap_closed_claim_authorization_is_not_listed() {
    use thala_domain::capability::ReviewerTierRuleKind;
    use thala_domain::closure::{Closure, DoneRecord};
    use thala_domain::ids::{CommitId, OperationId, ShipCandidateId};

    let model = |harness: &str, name: &str| AgentModel {
        harness: harness.into(),
        model: name.into(),
    };
    let dir = tempfile::tempdir().unwrap();
    let store = thala_store::connection::open_path(&dir.path().join("state.db")).unwrap();
    let mut config = config_in(dir.path());
    config.capability_tiers = Some(table("r", CapabilityTierKind::Tier1));
    config.reviewer_tier_rule = ReviewerTierRuleKind::ReviewerAboveBuilder;
    record_configured_tier_set(&store, &config, 1).unwrap();
    // 一張已結案、授權不在表內的 claim → 不應被列出。
    seed_open_claim(
        &store,
        "claim-tier-gap-closed",
        vec![model("codex", "gpt-6-luna")],
        Some(Closure::Done(DoneRecord {
            ship_candidate: ShipCandidateId("ship".into()),
            merge_operation: OperationId("merge".into()),
            merge_commit: CommitId::from("commit"),
            closing_operations: Vec::new(),
        })),
    );

    assert!(
        authorization_tier_gap_entries(&store, &config)
            .unwrap()
            .is_empty(),
        "closed claim authorization must not be listed"
    );
}

#[test]
fn m5_authorization_all_with_tier_has_no_doctor_hint() {
    use thala_domain::capability::ReviewerTierRuleKind;

    let dir = tempfile::tempdir().unwrap();
    let store = thala_store::connection::open_path(&dir.path().join("state.db")).unwrap();
    let mut config = config_in(dir.path());
    config.capability_tiers = Some(table("r", CapabilityTierKind::Tier1));
    config.reviewer_tier_rule = ReviewerTierRuleKind::ReviewerAboveBuilder;
    record_configured_tier_set(&store, &config, 1).unwrap();
    seed_ready_claim(
        &store,
        vec![
            AgentModel {
                harness: "claude".into(),
                model: "claude-haiku-5-5".into(),
            },
            AgentModel {
                harness: "pi".into(),
                model: "gemini-4-argon".into(),
            },
        ],
    );
    assert!(authorization_tier_gap_entries(&store, &config)
        .unwrap()
        .is_empty());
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

/// I-TR3 與編排者裁決（第 18 輪 finding #4）：r1 載入、r2 載入後，設定改回先前已接受的 r1 但
/// 內容不同 → 被拒；生效表沿用 store 中同 revision 先前接受的那列（r1），不是 store 最後
/// 載入的一列（r2）。
#[test]
fn m5_tier_set_rejected_same_revision_reuses_previously_accepted_not_latest() {
    use thala_domain::projection::DoctorKind;

    let dir = tempfile::tempdir().unwrap();
    let store = thala_store::connection::open_path(&dir.path().join("state.db")).unwrap();
    let mut config = config_in(dir.path());

    let r1_a = table("r1", CapabilityTierKind::Tier1); // seq1：先前被接受
    let r2 = table("r2", CapabilityTierKind::Tier2); // seq2：r1 之後載入
    let r1_b = table("r1", CapabilityTierKind::Tier3); // 同 revision r1、內容不同

    config.capability_tiers = Some(r1_a.clone());
    record_configured_tier_set(&store, &config, 10).unwrap();
    config.capability_tiers = Some(r2.clone());
    record_configured_tier_set(&store, &config, 20).unwrap();
    assert_eq!(count(&store), 2);

    // 設定改回 r1 但內容不同 → 被拒。
    config.capability_tiers = Some(r1_b.clone());
    let entry = record_configured_tier_set(&store, &config, 30)
        .unwrap()
        .expect("同 revision 不同內容須被拒，回 TierSetRejected");
    assert_eq!(entry.kind, DoctorKind::TierSetRejected);
    assert!(entry.claim.is_none() && entry.job.is_none());

    // 生效表為先前接受的 r1（Tier1），不是 store 最後載入的 r2（Tier2）。
    let active = active_tier_set(&store, &config)
        .unwrap()
        .expect("有已載入列時不為 None");
    assert_eq!(active.revision, "r1");
    assert_eq!(active, r1_a);
    assert_ne!(active, r2);
}

/// 同 revision 衝突優先於跨 revision 的 entries digest 去重（WP12 第三次增量審查 #1）。
#[test]
fn m5_tier_set_same_revision_conflict_precedes_other_revision_digest_dedup() {
    use thala_domain::projection::DoctorKind;

    let dir = tempfile::tempdir().unwrap();
    let store = thala_store::connection::open_path(&dir.path().join("state.db")).unwrap();
    let mut config = config_in(dir.path());

    let r1_a = table("r1", CapabilityTierKind::Tier1);
    let r1_b = table("r1", CapabilityTierKind::Tier2);
    let mut r2_b = r1_b.clone();
    r2_b.revision = "r2".into();

    config.capability_tiers = Some(r1_a.clone());
    assert_eq!(
        record_configured_tier_set(&store, &config, 10).unwrap(),
        None
    );
    config.capability_tiers = Some(r2_b.clone());
    assert_eq!(
        record_configured_tier_set(&store, &config, 20).unwrap(),
        None
    );
    assert_eq!(count(&store), 2);

    config.capability_tiers = Some(r1_b);
    let record_rejection = record_configured_tier_set(&store, &config, 30).unwrap();
    assert_eq!(
        count(&store),
        2,
        "rejected r1 must not add or replace a row"
    );
    let active = active_tier_set(&store, &config).unwrap();
    let doctor = tier_set_doctor_entry(&store, &config).unwrap();

    let record_rejection = record_rejection.expect("same revision conflict must be rejected");
    assert_eq!(record_rejection.kind, DoctorKind::TierSetRejected);
    assert!(
        !record_rejection.detail.contains("r2"),
        "{record_rejection:?}"
    );
    assert_eq!(active, Some(r1_a));
    let doctor = doctor.expect("same revision conflict must be reported by doctor");
    assert_eq!(doctor.kind, DoctorKind::TierSetRejected);
    assert!(!doctor.detail.contains("r2"), "{doctor:?}");
}

/// finding #7：新 revision 的 entries 与既有某列相同（revision 不同）時，`body_digest` UNIQUE
/// 会撞約束；daemon 端直接既有列、不寫入、回 `TierSetRejected`（不讓 Core 進重啟循環）。
#[test]
fn m5_tier_set_new_revision_same_body_as_other_revision_is_reused_not_written() {
    use thala_domain::projection::DoctorKind;

    let dir = tempfile::tempdir().unwrap();
    let store = thala_store::connection::open_path(&dir.path().join("state.db")).unwrap();
    let mut config = config_in(dir.path());

    // 先用 r1 載入。
    config.capability_tiers = Some(table("r1", CapabilityTierKind::Tier1));
    record_configured_tier_set(&store, &config, 1).unwrap();
    assert_eq!(count(&store), 1);

    // 構造一個 revision＝r2、但 entries 與 r1 完全相同的表（僅顶层 revision 不同）。
    let mut r2 = table("r1", CapabilityTierKind::Tier1);
    let r1 = table("r1", CapabilityTierKind::Tier1);
    r2.revision = "r2".into();
    assert_ne!(r1.revision, r2.revision);
    assert_eq!(r1.entries, r2.entries);

    config.capability_tiers = Some(r2.clone());
    let entry = record_configured_tier_set(&store, &config, 2)
        .unwrap()
        .expect("新 revision 内容既有列相同須回 TierSetRejected");
    assert_eq!(entry.kind, DoctorKind::TierSetRejected);
    assert!(entry.claim.is_none() && entry.job.is_none());

    // 表內仍 1 列（未寫入 r2）。
    assert_eq!(count(&store), 1);

    // 生效表為 r1 列（r2 的 digest 相同但 revision 不同）。
    let active = active_tier_set(&store, &config)
        .unwrap()
        .expect("有已載入列時不為 None");
    assert_eq!(active, r1);
    assert_ne!(active, r2);

    // 唯讀判定也對這情況出同一條 doctor。
    let doctor = tier_set_doctor_entry(&store, &config).unwrap();
    assert_eq!(doctor.map(|e| e.kind), Some(DoctorKind::TierSetRejected));
}

/// Adopt an installed fixture plan so the real Core will dispatch the Ready builder job.
#[cfg(target_os = "linux")]
fn adopt_fixture_plan(
    connection: &thala_store::connection::Connection,
    facts: &thala_domain::facts::ClaimFacts,
    decision: &str,
) {
    use thala_domain::decision::{Decision, DecisionKind};
    use thala_domain::ids::{DecisionId, Seq};

    let plan = facts.plan.as_ref().expect("fixture has a plan to adopt");
    let next_seq: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .expect("read facts sequence");
    let decision_id = DecisionId::from(decision);
    thala_store::write::insert_decision(
        connection,
        &Decision {
            id: decision_id.clone(),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::PlanAdopted {
                plan: plan.id.clone(),
                revision: plan.revision,
                plan_review: None,
            },
            seq: Seq(u64::try_from(next_seq).expect("facts sequence is non-negative")),
        },
    )
    .expect("persist plan adoption decision");
    thala_store::write::adopt_plan(connection, &plan.id, plan.revision, &decision_id, &|_| true)
        .expect("adopt the fixture plan for Core dispatch");
}

/// The codex discovery record the fake harness path needs.
#[cfg(target_os = "linux")]
fn codex_discovery(model: &str) -> thala_domain::agent::DiscoveryRecord {
    use thala_domain::agent::{HarnessKind, LoginState, SkillSupport};
    thala_domain::agent::DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fake-codex".into()),
        available_models: vec![model.into()],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock after Unix epoch")
            .as_secs(),
        login_failure_valid_until_unix: None,
    }
}

/// Poll one claim and stage so a planning or unrelated stage trace cannot satisfy an assertion.
#[cfg(target_os = "linux")]
fn tier_trace_for_claim_stage(
    connection: &thala_store::connection::Connection,
    runtime: &common::TestRuntime,
    daemon: &std::process::Child,
    claim_id: &str,
    stage_id: &str,
    revision: &str,
) -> (
    thala_domain::job::JobRef,
    thala_domain::resource::FallbackTrace,
) {
    use std::time::{Duration, Instant};

    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let rows: Vec<(String, u32, String)> = connection
            .prepare(
                "SELECT trace.job_id, trace.attempt, trace.trace_json
                 FROM job_selection_traces AS trace
                 JOIN jobs ON jobs.job_id = trace.job_id AND jobs.attempt = trace.attempt
                 WHERE jobs.claim_id = ?1 AND jobs.stage_id = ?2
                 ORDER BY jobs.created_seq, trace.job_id, trace.attempt",
            )
            .unwrap()
            .query_map([claim_id, stage_id], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for (job_id, attempt, trace_json) in rows {
            let Ok(trace) =
                serde_json::from_str::<thala_domain::resource::FallbackTrace>(&trace_json)
            else {
                continue;
            };
            if trace
                .tier
                .as_ref()
                .is_some_and(|tier| tier.tier_set_revision == revision)
            {
                return (
                    thala_domain::job::JobRef {
                        job: thala_domain::ids::JobId::from(job_id),
                        attempt,
                    },
                    trace,
                );
            }
        }
        assert!(
            Instant::now() < deadline,
            "tier trace for claim {claim_id} stage {stage_id} revision {revision} was not recorded; {}",
            job_debug_report(connection, claim_id, runtime, daemon)
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// F-TIER5（Linux）：一次真派工後 trace_json 含 tier 且 `thala inspect job` 顯示「tier 表」。
#[cfg(target_os = "linux")]
#[test]
fn s16_tier_trace_recorded_in_selection_trace() {
    use thala_daemon::tier_set::record_configured_tier_set;
    use thala_domain::candidate::Surface;
    use thala_domain::capability::{CapabilityTierKind, ReviewerTierRuleKind};
    use thala_domain::ids::CommitId;

    let high = AgentModel {
        harness: "codex".into(),
        model: "gpt-6-astra".into(),
    };
    let builder = AgentModel {
        harness: "codex".into(),
        model: "gpt-6-luna".into(),
    };
    let reviewer = AgentModel {
        harness: "codex".into(),
        model: "gpt-6.1-sol".into(),
    };

    let runtime = common::TestRuntime::new().expect("isolated runtime");
    let mut config = common::daemon_config(&runtime).expect("daemon config");
    config.tick_interval_ms = 10;
    config.reviewer_tier_rule = ReviewerTierRuleKind::ReviewerAboveBuilder;
    // This synthetic Codex matrix drives the fake harness through the tier rule; it is not the
    // m5-owner-63 production table (Codex is outside the owner trial).
    config.capability_tiers = Some(selection_table(
        "fixture-tier-selection",
        &[
            (&high, CapabilityTierKind::Tier3),
            (&builder, CapabilityTierKind::Tier1),
            (&reviewer, CapabilityTierKind::Tier2),
        ],
    ));
    let scenario = runtime
        .write_scenario(&serde_json::json!({
            "paid_call": false,
            "launch_sequence_state": runtime.root.path().join("tier-trace-sequence"),
            "launch_sequence": [
                {"status": "success", "model": builder.model, "payload": {},
                 "write_file": "m5-tier-selection-output.txt",
                 "write_content": "candidate for tier trace review\n",
                 "git_actions": [
                     ["add", "m5-tier-selection-output.txt"],
                     ["commit", "-m", "tier trace candidate"]
                 ]},
                {"status": "success", "model": reviewer.model, "payload": {"findings": []},
                 "write_file": null, "git_actions": []},
                {"status": "success", "model": reviewer.model, "payload": {"findings": []},
                 "write_file": null, "git_actions": []},
                {"status": "success", "model": reviewer.model, "payload": {"findings": []},
                 "write_file": null, "git_actions": []}
            ]
        }))
        .expect("fake harness scenario");
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime
            .fake_harness_env("codex", &scenario)
            .expect("fake harness env"),
    );

    let connection = common::launch::open_test_store(&runtime).expect("initialize store");
    let mut discovery = codex_discovery(&high.model);
    discovery.available_models = vec![
        high.model.clone(),
        builder.model.clone(),
        reviewer.model.clone(),
    ];

    let mut facts = thala_testkit::builders::ClaimFactsBuilder::new("claim-tier-trace").build();
    // The unit and integration gates run through the real worktree-exec runner with a command that
    // always succeeds; their definitions are committed so the plan's gate sources resolve to them.
    for gate in &mut facts.gates {
        gate.how_to_execute = "gate.py".into();
        gate.required_environment = "runner=worktree-exec\npackage=tier_candidate".into();
        gate.evidence_surfaces = if gate.id.as_ref() == "unit" {
            [Surface::WorkDiff, Surface::Spec].into()
        } else {
            [Surface::IntegrationTree, Surface::Base, Surface::Spec].into()
        };
        let directory = runtime.repo_dir.join(".thala/gates");
        std::fs::create_dir_all(&directory).expect("create gate definition directory");
        std::fs::write(
            directory.join(format!("{}.json", gate.id)),
            serde_json::to_vec(gate).expect("serialize gate definition"),
        )
        .expect("write gate definition");
    }
    std::fs::write(runtime.repo_dir.join("gate.py"), "import tier_candidate\n")
        .expect("write gate script");
    std::fs::write(
        runtime.repo_dir.join("tier_candidate.py"),
        "EXPECTED = 'tier'\n",
    )
    .expect("write gate package");
    runtime
        .git_fixture(&["add", ".thala", "gate.py", "tier_candidate.py"])
        .expect("stage gate definitions");
    runtime
        .git_fixture(&["commit", "-m", "tier trace gate definitions"])
        .expect("commit gate definitions");
    let head: CommitId = thala_git::cli::GitCli::open(&runtime.repo_dir)
        .expect("open injected repository")
        .head_commit(&runtime.repo_dir)
        .expect("repository has a head commit")
        .expect("test repository has a commit");
    // Plan validation checks gate sources against the live repository; placeholder commits make
    // the Core replan instead of dispatching the seeded build job.
    facts
        .gate_sources
        .values_mut()
        .for_each(|source| *source = head.clone());
    facts.authorization.same_uid_opt_in = true;
    facts.authorization.allowed_agent_models =
        vec![high.clone(), builder.clone(), reviewer.clone()];
    // The reviewer reads the candidate through its ref, which the Core creates only when the plan
    // lists CreateCandidateRef as a closing operation the authorization allows.
    {
        use thala_domain::git_operation::GitOperationKind;
        facts
            .authorization
            .allowed_git_operations
            .insert(GitOperationKind::CreateCandidateRef);
        let plan = facts.plan.as_mut().expect("builder fixture has a plan");
        plan.required_closing_operations
            .insert(GitOperationKind::CreateCandidateRef);
    }
    let job = common::wp7::install_ready_builder_claim(
        &connection,
        &mut facts,
        "job-tier-trace",
        "reservation-tier-trace",
        "budget-tier-trace",
        head,
        discovery,
        4,
        None,
    )
    .expect("seed one launchable Ready job");
    adopt_fixture_plan(&connection, &facts, "decision-tier-trace-adopt");
    // 預放的 Ready job 綁的是授權清單第一個 codex 模型，並非 tier 規則會選的模型。Core 的啟動工作
    // 與推導不在同一執行緒，負載高時預放 job 會先被啟動，假 harness 回報的模型與它不符而沒有
    // candidate，之後選模又因沿用同一模型被 tier 規則排除。這裡先取代它，讓第一次建置一定由
    // Core 自己派工。
    thala_store::write::supersede_ready_job(&connection, &job.r#ref, 1_800_000_001).unwrap();

    // Load the tier table into the store the way Core does at startup; the Core re-applies it on
    // every tick, so the dispatched selection sees the same revision the fixture configured.
    assert_eq!(
        record_configured_tier_set(&connection, &config, 100).unwrap(),
        None
    );

    let mut daemon = spawn_daemon_with_core_stderr(&runtime, &config)
        .expect("start real daemon with Core stderr log");
    let (job_ref, trace) = tier_trace_for_claim_stage(
        &connection,
        &runtime,
        &daemon,
        "claim-tier-trace",
        "build",
        "fixture-tier-selection",
    );
    let tier = trace
        .tier
        .clone()
        .expect("dispatch records a tier selection trace");
    assert_eq!(tier.tier_set_revision, "fixture-tier-selection");
    assert_eq!(tier.rule, ReviewerTierRuleKind::ReviewerAboveBuilder);
    assert_eq!(tier.downgraded_from.as_ref(), Some(&high));
    let claim_facts = thala_store::facts::load_claim_facts(
        &connection,
        &thala_domain::ids::ClaimId::from("claim-tier-trace"),
    )
    .expect("load dispatched claim facts");
    let job = claim_facts
        .jobs
        .iter()
        .find(|job| job.r#ref == job_ref)
        .expect("tier trace belongs to a persisted build job");
    assert_eq!(job.stage.as_ref(), "build");
    assert_eq!(job.agent_model, builder);
    let json: serde_json::Value = serde_json::to_value(&trace).expect("trace is serializable");
    assert!(
        json.as_object().expect("object trace").contains_key("tier"),
        "trace_json must carry the tier key: {json}"
    );

    // `thala inspect job` reaches the same trace through the real monitor/CLI path.
    let output = common::cli::run(
        &runtime,
        &config,
        &[
            "inspect",
            "--claim",
            "claim-tier-trace",
            &format!("{}@{}", job_ref.job, job_ref.attempt),
            "--text",
        ],
    )
    .expect("run thala inspect job");
    assert!(
        output.status.success(),
        "inspect job exited non-zero: {:?}",
        output
    );
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    // 精確斷言 header 片段（revision ＋ 規則名）；此片段同時把顯示內容綁定到本次派工 job
    let expected_header = "tier 表 fixture-tier-selection（規則 reviewer_above_builder）";
    assert!(
        text.contains(expected_header),
        "inspect job output must show the precise tier 表 line {expected_header}: {text}"
    );
    assert!(
        !text.contains("tier 表未載入"),
        "inspect job output must not report the table as unloaded: {text}"
    );

    let downgrade_line = "降級：跳過 codex/gpt-6-astra";
    assert!(
        text.contains(downgrade_line),
        "inspect job output must show the downgraded_from line {downgrade_line}: {text}"
    );

    // The fake builder writes a candidate, so the same claim reaches the real review stage.
    // Inspecting its dispatched reviewer job verifies that a useful tier verdict is rendered.
    let (review_ref, review_trace) = tier_trace_for_claim_stage(
        &connection,
        &runtime,
        &daemon,
        "claim-tier-trace",
        "review",
        "fixture-tier-selection",
    );
    let review_tier = review_trace
        .tier
        .as_ref()
        .expect("review dispatch records a tier selection trace");
    assert_eq!(review_tier.builder.as_ref(), Some(&builder));
    assert!(review_tier
        .verdict_per_candidate
        .iter()
        .any(|(model, verdict)| {
            model == &high
                && matches!(
                    verdict,
                    thala_domain::capability::ReviewerTierVerdict::Satisfied {
                        builder: CapabilityTierKind::Tier1,
                        reviewer: CapabilityTierKind::Tier3,
                    }
                )
        }));
    let output = common::cli::run(
        &runtime,
        &config,
        &[
            "inspect",
            "--claim",
            "claim-tier-trace",
            &format!("{}@{}", review_ref.job, review_ref.attempt),
            "--text",
        ],
    )
    .expect("inspect dispatched reviewer job");
    assert!(
        output.status.success(),
        "inspect reviewer job exited non-zero: {output:?}"
    );
    let review_text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let verdict_line = "tier codex/gpt-6-astra：合格 Tier3>Tier1";
    assert!(
        review_text.contains(verdict_line),
        "inspect job output must show the reviewer verdict line {verdict_line}: {review_text}"
    );

    let _ = daemon.kill();
    let _ = daemon.wait();
}

/// F-TIER5 反例（Linux）：規則啟用但 tier 表未載入時，派工後的 `thala inspect job`
/// 顯示「tier 表未載入」且不含任何 revision。
#[cfg(target_os = "linux")]
#[test]
fn s16_tier_trace_not_loaded_shows_not_loaded_in_inspect() {
    use thala_domain::capability::ReviewerTierRuleKind;
    use thala_domain::ids::CommitId;

    let runtime = common::TestRuntime::new().expect("isolated runtime");
    let mut config = common::daemon_config(&runtime).expect("daemon config");
    config.tick_interval_ms = 10;
    config.reviewer_tier_rule = ReviewerTierRuleKind::ReviewerAboveBuilder;
    config.capability_tiers = None; // 未載入任何 tier 表
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .expect("fake harness scenario");
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime
            .fake_harness_env("codex", &scenario)
            .expect("fake harness env"),
    );

    let head: CommitId = thala_git::cli::GitCli::open(&runtime.repo_dir)
        .expect("open injected repository")
        .head_commit(&runtime.repo_dir)
        .expect("repository has a head commit")
        .expect("test repository has a commit");
    let connection = common::launch::open_test_store(&runtime).expect("initialize store");
    let model = thala_testkit::builders::ClaimFactsBuilder::new("claim-tier-model")
        .build()
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .expect("fixture authorizes codex")
        .model
        .clone();
    let discovery = codex_discovery(&model);

    let mut facts = thala_testkit::builders::ClaimFactsBuilder::new("claim-tier-counter").build();
    facts.authorization.same_uid_opt_in = true;
    let _job = common::wp7::install_ready_builder_claim(
        &connection,
        &mut facts,
        "job-tier-counter",
        "reservation-tier-counter",
        "budget-tier-counter",
        head,
        discovery,
        2,
        None,
    )
    .expect("seed one launchable Ready job");
    adopt_fixture_plan(&connection, &facts, "decision-tier-counter-adopt");

    // 不載入任何 tier 表，使生效表保持未載入（空 revision）→ 顯示「tier 表未載入」。

    let mut daemon = common::daemon::spawn_daemon(&runtime, &config).expect("start real daemon");
    // 空 revision 的 tier trace（builder stage）會以「tier 表未載入」顯示。
    let (job_id, attempt) =
        tier_trace_recorded(&connection, &runtime, &daemon, "claim-tier-counter", "");
    let job_ref = thala_domain::job::JobRef {
        job: thala_domain::ids::JobId::from(job_id),
        attempt,
    };

    let output = common::cli::run(
        &runtime,
        &config,
        &[
            "inspect",
            "--claim",
            "claim-tier-counter",
            &format!("{}@{}", job_ref.job, job_ref.attempt),
            "--text",
        ],
    )
    .expect("run thala inspect job");
    assert!(
        output.status.success(),
        "inspect job exited non-zero: {:?}",
        output
    );
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        text.contains("tier 表未載入"),
        "inspect job output must report the tier 表 as unloaded: {text}"
    );
    // 未載入時不得出現任何 revision 標記。
    assert!(
        !text.contains("m5-owner-63") && !text.contains("（規則"),
        "inspect job output must not carry a revision when the table is unloaded: {text}"
    );

    let _ = daemon.kill();
    let _ = daemon.wait();
}
#[cfg(target_os = "linux")]
fn tier_trace_recorded(
    connection: &thala_store::connection::Connection,
    runtime: &common::TestRuntime,
    daemon: &std::process::Child,
    claim_id: &str,
    revision: &str,
) -> (String, u32) {
    use thala_domain::resource::FallbackTrace;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let mut stmt = connection
            .prepare(
                "SELECT job_id, attempt, trace_json FROM job_selection_traces
                 ORDER BY job_id, attempt",
            )
            .unwrap();
        let rows: Vec<(String, u32, String)> = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, u32>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for (job_id, attempt, trace_json) in rows {
            if let Ok(trace) = serde_json::from_str::<FallbackTrace>(&trace_json) {
                if let Some(tier) = &trace.tier {
                    if tier.tier_set_revision == revision {
                        return (job_id, attempt);
                    }
                }
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "selection trace for revision {revision} never recorded; {debug}",
            debug = job_debug_report(connection, claim_id, runtime, daemon)
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// F-TIER5 反例（Linux）：規則 Disabled 時派工後的 trace_json 不含 `tier` 鍵。
#[cfg(target_os = "linux")]
#[test]
fn m5_tier_trace_absent_when_rule_disabled_end_to_end() {
    use thala_domain::capability::ReviewerTierRuleKind;
    use thala_domain::ids::CommitId;

    let runtime = common::TestRuntime::new().expect("isolated runtime");
    let mut config = common::daemon_config(&runtime).expect("daemon config");
    config.tick_interval_ms = 10;
    config.reviewer_tier_rule = ReviewerTierRuleKind::Disabled;
    config.capability_tiers = None;
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .expect("fake harness scenario");
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime
            .fake_harness_env("codex", &scenario)
            .expect("fake harness env"),
    );

    let head: CommitId = thala_git::cli::GitCli::open(&runtime.repo_dir)
        .expect("open injected repository")
        .head_commit(&runtime.repo_dir)
        .expect("repository has a head commit")
        .expect("test repository has a commit");
    let connection = common::launch::open_test_store(&runtime).expect("initialize store");
    let model = thala_testkit::builders::ClaimFactsBuilder::new("claim-tier-model")
        .build()
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .expect("fixture authorizes codex")
        .model
        .clone();
    let discovery = codex_discovery(&model);

    let mut facts = thala_testkit::builders::ClaimFactsBuilder::new("claim-tier-disabled").build();
    facts.authorization.same_uid_opt_in = true;
    let job = common::wp7::install_ready_builder_claim(
        &connection,
        &mut facts,
        "job-tier-disabled",
        "reservation-tier-disabled",
        "budget-tier-disabled",
        head,
        discovery,
        2,
        None,
    )
    .expect("seed one launchable Ready job");
    adopt_fixture_plan(&connection, &facts, "decision-tier-disabled-adopt");

    let mut daemon = common::daemon::spawn_daemon(&runtime, &config).expect("start real daemon");
    // Scan every durable selection trace: with the rule Disabled none of them may carry a `tier`
    // key. The Core dispatches its own job id, so collect across all rows.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let mut stmt = connection
            .prepare("SELECT trace_json FROM job_selection_traces ORDER BY job_id, attempt")
            .unwrap();
        let traces: Vec<thala_domain::resource::FallbackTrace> = stmt
            .query_map([], |row| {
                let text: String = row.get(0)?;
                serde_json::from_str::<thala_domain::resource::FallbackTrace>(&text).map_err(
                    |error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            0,
                            rusqlite::types::Type::Text,
                            Box::new(error),
                        )
                    },
                )
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for trace in &traces {
            let json: serde_json::Value =
                serde_json::to_value(trace).expect("trace is serializable");
            let keys: Vec<&String> = json.as_object().expect("object trace").keys().collect();
            assert!(
                !keys.iter().any(|key| *key == "tier"),
                "Disabled rule must not emit a tier key: {keys:?}"
            );
        }
        if !traces.is_empty() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "selection trace never recorded; jobs: {}",
            job_debug_report(&connection, job.claim.as_ref(), &runtime, &daemon)
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    let _ = daemon.kill();
    let _ = daemon.wait();
}

/// 診斷契約：terminal job 無 candidate 時仍要保留結束原因、launch 拒絕與程序 stderr。
/// 只使用暫存資料庫與合成文字，不需要啟動 daemon、Core 或真實 harness。
#[cfg(target_os = "linux")]
#[test]
fn s16_tier_trace_diagnostic_reports_terminal_job_without_candidate() {
    use thala_domain::job::{
        FailureClass, JobOutcome, JobResult, JobResultBinding, JobState, LaunchRefusal,
        RuntimeEnvelope,
    };

    let directory = tempfile::tempdir().unwrap();
    let connection =
        thala_store::connection::open_path(&directory.path().join("state.db")).unwrap();
    let mut facts = ClaimFactsBuilder::development_m3().build();
    facts.jobs.clear();
    facts.pending_results.clear();
    let mut job = common::worktree::job(None);
    job.claim = facts.claim.id.clone();
    job.input.skill_list_digest = facts.plan.as_ref().unwrap().skill_list_digest;
    job.r#ref.job = "job-terminal-without-candidate".into();
    let runtime = RuntimeEnvelope {
        runtime_instance_id: "runtime-tier-diagnostic".into(),
        pid: 100,
        process_start_time: 101,
        process_group_id: 102,
        nonce: "nonce-tier-diagnostic".into(),
    };
    job.state = JobState::Terminal { collected: true };
    job.last_runtime_envelope = Some(runtime.clone());
    let result = JobResult {
        binding: JobResultBinding {
            job: job.r#ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            runtime_instance_id: runtime.runtime_instance_id,
            resolved_agent_model: job.agent_model.clone(),
            actual_build: None,
        },
        outcome: JobOutcome::Failed(FailureClass::OutputInvalid),
        used_skills: Vec::new(),
        result_seq: thala_domain::ids::Seq(facts.observed_seq.0 + 1),
        terminal_exit: Some(17),
    };
    facts.jobs.push(job.clone());
    facts.pending_results.push(result);
    facts.observed_seq = thala_domain::ids::Seq(facts.observed_seq.0 + 1);
    thala_testkit::builders::write_claim_facts_fixture(&connection, &facts).unwrap();
    thala_store::write::record_launch_refusals(
        &connection,
        &job.r#ref,
        &[LaunchRefusal::AgentModelIneligible],
    )
    .unwrap();

    let report = job_debug_report_with_logs(
        &connection,
        facts.claim.id.as_ref(),
        "daemon safe line\ntoken=fixture-secret",
        &format!(
            "Core failed to open {}\nprivate home hint /home/fixture/.cache\nCore safe tail",
            directory.path().join("state.db").display()
        ),
        &[directory.path()],
    );

    assert!(
        report.contains("job-terminal-without-candidate@1/terminal"),
        "{report}"
    );
    assert!(
        report.contains("result=failed/reason=output_invalid"),
        "{report}"
    );
    assert!(report.contains("terminal_exit=17"), "{report}");
    assert!(
        report.contains("launch_refused=true/reasons=[agent_model_ineligible]"),
        "{report}"
    );
    assert!(report.contains("candidates=0"), "{report}");
    assert!(
        report.contains("daemon stderr tail:\ndaemon safe line"),
        "{report}"
    );
    assert!(report.contains("Core stderr tail:"), "{report}");
    assert!(report.contains("Core safe tail"), "{report}");
    assert!(!report.contains("fixture-secret"), "{report}");
    assert!(!report.contains("/home/fixture"), "{report}");
    assert!(
        !report.contains(&directory.path().display().to_string()),
        "{report}"
    );

    // Missing Core logs must not prevent the remaining diagnostics from being assembled.
    let missing_core_log = directory.path().join("missing-core.log");
    let missing_core_stderr = read_core_stderr(&missing_core_log);
    let missing_core_report = job_debug_report_with_logs(
        &connection,
        facts.claim.id.as_ref(),
        "daemon diagnostic tail",
        &missing_core_stderr,
        &[directory.path()],
    );
    assert!(
        missing_core_report.contains("result=failed/reason=output_invalid"),
        "{missing_core_report}"
    );
    assert!(
        missing_core_report.contains("launch_refused=true/reasons=[agent_model_ineligible]"),
        "{missing_core_report}"
    );
    assert!(
        missing_core_report.contains("daemon stderr tail:\ndaemon diagnostic tail"),
        "{missing_core_report}"
    );
    assert!(
        missing_core_report.contains("Core stderr tail:"),
        "{missing_core_report}"
    );
    assert!(
        missing_core_report.contains("Core stderr 不可讀取"),
        "{missing_core_report}"
    );

    // Scrub complete stderr lines before truncating the diagnostic tail. If the
    // tail starts inside a sensitive line, the marker can otherwise be cut off.
    let long_sensitive_line = format!("token={}\nfinal safe line", "x".repeat(5000));
    let scrubbed_tail = diagnostic_tail(&scrub_diagnostic(&long_sensitive_line, &[]));
    assert!(
        !scrubbed_tail.contains(&"x".repeat(32)),
        "sensitive value leaked from a truncated line: {scrubbed_tail}"
    );
    assert!(
        scrubbed_tail.ends_with("final safe line"),
        "{scrubbed_tail}"
    );

    let long_private_path = format!(
        "{} {} suffix\nfinal safe line",
        "p".repeat(5000),
        directory.path().display()
    );
    let scrubbed_path_tail =
        diagnostic_tail(&scrub_diagnostic(&long_private_path, &[directory.path()]));
    assert!(
        !scrubbed_path_tail.contains(&directory.path().display().to_string()),
        "private path leaked from a truncated line: {scrubbed_path_tail}"
    );
}

/// Job/dispatch diagnostics for failure messages (Linux fixture only).
#[cfg(target_os = "linux")]
fn job_debug_report(
    connection: &thala_store::connection::Connection,
    claim_id: &str,
    runtime: &common::TestRuntime,
    daemon: &std::process::Child,
) -> String {
    let daemon_stderr = common::daemon::stderr_text(daemon);
    let core_log = Path::new(&runtime.paths.state_dir).join("core.log");
    let core_stderr = read_core_stderr(&core_log);
    job_debug_report_with_logs(
        connection,
        claim_id,
        &daemon_stderr,
        &core_stderr,
        &[
            runtime.root.path(),
            Path::new(&runtime.paths.state_dir),
            Path::new(&runtime.paths.runtime_root),
            &runtime.repo_dir,
        ],
    )
}

#[cfg(target_os = "linux")]
fn read_core_stderr(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|error| format!("<Core stderr 不可讀取：{error}>"))
}

/// 啟動此測試專用 daemon 時安裝 stderr tee，Core 才會把實際 stderr 寫入 state_dir/core.log。
#[cfg(target_os = "linux")]
fn spawn_daemon_with_core_stderr(
    runtime: &common::TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
) -> std::io::Result<common::daemon::DaemonProcess> {
    use std::process::{Command, Stdio};

    common::initialize_test_store(config)?;
    let config_path = runtime.root.path().join("tier-trace-daemon-config.json");
    std::fs::write(&config_path, serde_json::to_vec(config)?)?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_thala-daemon"));
    command
        .args(["--config", &config_path.to_string_lossy()])
        .args([
            "--log-file",
            &Path::new(&config.paths.state_dir)
                .join("daemon.log")
                .to_string_lossy(),
        ])
        .env_clear()
        .envs(&config.inherited_env)
        .env("THALA_RUNTIME_INSTANCE_ID", "ri-wp7-test")
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    common::add_git_to_command_path(&mut command);
    for table in &config.harness_tables {
        let executable = config
            .harness_executables
            .get(&table.harness)
            .ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::NotFound, "fake harness is unresolved")
            })?;
        command.env(&table.executable_env, executable);
    }
    let child = common::daemon::spawn_with_stderr_log(&mut command, runtime)?;
    Ok(common::daemon::DaemonProcess::new(
        child,
        Path::new(&config.paths.state_dir),
    ))
}

#[cfg(target_os = "linux")]
fn job_debug_report_with_logs(
    connection: &thala_store::connection::Connection,
    claim_id: &str,
    daemon_stderr: &str,
    core_stderr: &str,
    private_roots: &[&Path],
) -> String {
    let mut out = String::new();
    let plan_adopted: i64 = connection
        .query_row(
            "SELECT count(*) FROM plans WHERE claim_id = ?1 AND adopted_decision_id IS NOT NULL",
            [claim_id],
            |row| row.get(0),
        )
        .unwrap_or(0);
    out.push_str(&format!("plans_adopted={plan_adopted} "));
    let jobs: Vec<String> = connection
        .prepare(
            "SELECT j.job_id, j.attempt, j.state, j.terminal_collected, j.is_current, j.stage_id,
                    r.outcome, r.failure_class, r.terminal_exit, l.refusals_json
             FROM jobs AS j
             LEFT JOIN job_results AS r USING(job_id, attempt)
             LEFT JOIN launch_refusals AS l USING(job_id, attempt)
             WHERE j.claim_id = ?1
             ORDER BY j.created_seq, j.job_id, j.attempt",
        )
        .unwrap()
        .query_map([claim_id], |row| {
            let outcome: Option<String> = row.get(6)?;
            let failure: Option<String> = row.get(7)?;
            let terminal_exit: Option<i64> = row.get(8)?;
            let refusal_json: Option<String> = row.get(9)?;
            let result = outcome.as_deref().map_or_else(
                || "result=missing/reason=-/terminal_exit=-".to_owned(),
                |kind| {
                    format!(
                        "result={kind}/reason={}/terminal_exit={}",
                        failure.as_deref().unwrap_or("-"),
                        terminal_exit
                            .map(|value| value.to_string())
                            .unwrap_or_else(|| "-".to_owned())
                    )
                },
            );
            let launch = refusal_json.as_deref().map_or_else(
                || "launch_refused=false/reasons=[]".to_owned(),
                |json| {
                    let reasons = serde_json::from_str::<Vec<String>>(json)
                        .map(|values| values.join(","))
                        .unwrap_or_else(|_| "unreadable".to_owned());
                    format!("launch_refused=true/reasons=[{reasons}]")
                },
            );
            Ok(format!(
                "{}@{}/{}/terminal_collected={}/current={}/stage={} {result} {launch}",
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, String>(5)?,
            ))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    out.push_str(&format!("jobs={jobs:?} "));
    let traces: i64 = connection
        .query_row(
            "SELECT count(*) FROM job_selection_traces AS trace
             JOIN jobs USING(job_id, attempt) WHERE jobs.claim_id = ?1",
            [claim_id],
            |row| row.get(0),
        )
        .unwrap_or(0);
    out.push_str(&format!("trace_rows={traces} "));
    let operations: Option<String> = connection
        .query_row(
            "SELECT group_concat(kind || '/' || ifnull(result_kind, '-') || '/' || ifnull(failure_json, '-'), ' | ')
             FROM git_operations WHERE claim_id = ?1",
            [claim_id],
            |row| row.get(0),
        )
        .unwrap_or(None);
    let view: String = connection
        .query_row(
            "SELECT view_json FROM derived_views WHERE claim_id = ?1",
            [claim_id],
            |row| row.get(0),
        )
        .unwrap_or_else(|error| format!("<view unreadable: {error}>"));
    let candidates: i64 = connection
        .query_row(
            "SELECT count(*) FROM candidates WHERE claim_id = ?1",
            [claim_id],
            |row| row.get(0),
        )
        .unwrap_or(-1);
    out.push_str(&format!("candidates={candidates} "));
    out.push_str(&format!(
        "git_operations=[{}] view={view}\ndaemon stderr tail:\n{}\nCore stderr tail:\n{}",
        operations.unwrap_or_default(),
        diagnostic_tail(&scrub_diagnostic(daemon_stderr, private_roots)),
        diagnostic_tail(&scrub_diagnostic(core_stderr, private_roots)),
    ));
    scrub_diagnostic(&out, private_roots)
}

#[cfg(target_os = "linux")]
fn diagnostic_tail(text: &str) -> String {
    let mut start = text.len().saturating_sub(4096);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_owned()
}

#[cfg(target_os = "linux")]
fn scrub_diagnostic(text: &str, private_roots: &[&Path]) -> String {
    text.lines()
        .map(|line| {
            let lower = line.to_ascii_lowercase();
            if [
                "token",
                "api_key",
                "api-key",
                "access_key",
                "secret",
                "password",
                "authorization",
                "cookie",
                "bearer",
                "credential",
            ]
            .iter()
            .any(|marker| lower.contains(marker))
            {
                return "<含憑證或祕密的診斷行已遮蔽>".to_owned();
            }
            let mut scrubbed = line.to_owned();
            let mut roots: Vec<String> = private_roots
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect();
            roots.sort_by_key(|root| std::cmp::Reverse(root.len()));
            for root in roots {
                scrubbed = scrubbed.replace(&root, "<暫存路徑>");
            }
            scrubbed
                .split_whitespace()
                .map(|word| {
                    if ["/home/", "/root/", "/Users/", "\\Users\\"]
                        .iter()
                        .any(|prefix| word.contains(prefix))
                    {
                        "<家目錄路徑已遮蔽>"
                    } else {
                        word
                    }
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// WP12-10（規格 §10.1 第 1 點、m5-owner-63）：容器預設設定帶 owner 定案的 tier 表與
/// ReviewerAboveBuilder；codex 不在表內（m5-owner-62）。
#[cfg(target_os = "linux")]
#[test]
fn m5_container_default_config_has_owner_tier_table() {
    use std::process::Command;
    use thala_domain::authorization::IndependenceRequirement;
    use thala_domain::capability::{tier_coverage_gaps, ReviewerTierRuleKind};

    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("daemon.json");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let result = Command::new("python3")
        .arg(root.join("docker/generate-default-config.py"))
        .arg(root.join("crates/thala-daemon/harness"))
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let config = thala_daemon::config::load_config(&output).expect("default config loads");
    assert_eq!(
        config.reviewer_tier_rule,
        ReviewerTierRuleKind::ReviewerAboveBuilder
    );

    // tier 表由 config/scheduling.json（owner-2026-12-07-r1）推導；不在此寫死第二份名單。
    let policy: serde_json::Value =
        serde_json::from_str(include_str!("../../../config/scheduling.json")).unwrap();
    let tier_of = |t: &str| match t {
        "tier1" => CapabilityTierKind::Tier1,
        "tier2" => CapabilityTierKind::Tier2,
        "tier3" => CapabilityTierKind::Tier3,
        other => panic!("unexpected tier {other}"),
    };
    let expected = CapabilityTierSetRecord {
        revision: policy["revision"].as_str().unwrap().into(),
        entries: policy["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| ModelCapabilityRecord {
                agent_model: AgentModel {
                    harness: m["agent_model"]["harness"].as_str().unwrap().into(),
                    model: m["agent_model"]["model"].as_str().unwrap().into(),
                },
                tier: tier_of(m["tier"].as_str().unwrap()),
                evidence_source: CapabilityEvidenceKind::OwnerAssignment,
                evidence_revision: m["evidence_revision"].as_str().unwrap().into(),
            })
            .collect(),
    };
    assert_eq!(expected.revision, "owner-2026-12-07-r1");
    let set = config.capability_tiers.clone().expect("tier table present");
    assert_eq!(set, expected);

    let am = |h: &str, m: &str| AgentModel {
        harness: h.into(),
        model: m.into(),
    };
    let builders = [
        am("claude", "claude-haiku-5-5"),
        am("copilot", "mai-code-2"),
        am("agy", "gemini-4-neon-high"),
    ];
    let reviewers = [
        am("agy", "gemini-4-neon-high"),
        am("claude", "claude-opus-5-5"),
    ];
    let rule = config.reviewer_tier_rule;
    assert!(tier_coverage_gaps(
        rule,
        &set,
        &builders,
        &reviewers,
        &IndependenceRequirement::DifferentHarness
    )
    .is_empty());

    // 反例：缺 tier3 時 neon（tier2）沒有更高一級的 reviewer。
    let mut without_tier3 = set.clone();
    without_tier3
        .entries
        .retain(|e| e.tier != CapabilityTierKind::Tier3);
    let gaps = tier_coverage_gaps(
        rule,
        &without_tier3,
        &builders,
        &[am("agy", "gemini-4-neon-high")],
        &IndependenceRequirement::DifferentHarness,
    );
    assert!(gaps.contains(&am("agy", "gemini-4-neon-high")), "{gaps:?}");
}

/// F-TIER10（Linux）：copilot 不可用、raw 照走時不寫介入紀錄。
///
/// m5-owner-39 裁決：copilot 不可用（停用／額度耗盡／429 冷卻）不算介入，wall clock（raw）照
/// 走。授權順序讓 copilot 原本可先選；耗盡時實際改派 codex，並把 copilot 記在 fallback skipped。
#[cfg(target_os = "linux")]
#[test]
fn s16_copilot_outage_does_not_record_intervention() {
    use thala_daemon::tier_set::record_configured_tier_set;
    use thala_domain::capability::{CapabilityTierKind, ReviewerTierRuleKind};
    use thala_domain::ids::CommitId;
    use thala_domain::resource::SubscriptionAvailability;
    use thala_store::facts::load_interventions;

    let copilot = AgentModel {
        harness: "copilot".into(),
        model: "mai-code-1.1-flash".into(),
    };
    let codex = AgentModel {
        harness: "codex".into(),
        model: "gpt-6-luna".into(),
    };
    let argon = AgentModel {
        harness: "pi".into(),
        model: "gemini-4-argon".into(),
    };
    let sonnet = AgentModel {
        harness: "claude".into(),
        model: "claude-sonnet-5-5".into(),
    };

    let runtime = common::TestRuntime::new().expect("isolated runtime");
    let mut config = common::daemon_config(&runtime).expect("daemon config");
    config.tick_interval_ms = 10;
    config.reviewer_tier_rule = ReviewerTierRuleKind::ReviewerAboveBuilder;
    // Codex is intentionally fixture-only here so the exhausted Copilot can fall back to it.
    config.capability_tiers = Some(selection_table(
        "fixture-tier-selection",
        &[
            (&copilot, CapabilityTierKind::Tier1),
            (&codex, CapabilityTierKind::Tier1),
            (&argon, CapabilityTierKind::Tier2),
            (&sonnet, CapabilityTierKind::Tier3),
        ],
    ));
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .expect("fake harness scenario");
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime
            .fake_harness_env("codex", &scenario)
            .expect("fake harness env"),
    );

    let head: CommitId = thala_git::cli::GitCli::open(&runtime.repo_dir)
        .expect("open injected repository")
        .head_commit(&runtime.repo_dir)
        .expect("repository has a head commit")
        .expect("test repository has a commit");
    let connection = common::launch::open_test_store(&runtime).expect("initialize store");
    let discovery = codex_discovery("gpt-6-luna");

    let mut facts =
        thala_testkit::builders::ClaimFactsBuilder::new("claim-tier-copilot-outage").build();
    // Plan validation checks gate sources against the live repository; placeholder commits make
    // the Core replan instead of dispatching the seeded build job.
    facts
        .gate_sources
        .values_mut()
        .for_each(|source| *source = head.clone());
    facts.authorization.same_uid_opt_in = true;
    // copilot 優先、tier 合格但額度耗盡；argon 是可用的更高 tier reviewer，使 codex builder
    // 仍合格。耗盡時 fallback 應跳過 copilot 並派 codex。
    // 預放的 Ready row 綁第一個 Codex 模型，不在 tier 表內；啟動 daemon 前先以
    // supersede_ready_job 取代它，讓第一次建置一定由 Core 重新選模（跳過 copilot、選 codex）。
    let seed_model = AgentModel {
        harness: "codex".into(),
        model: "gpt-6-seeded-row".into(),
    };
    facts.authorization.allowed_agent_models =
        vec![seed_model, copilot.clone(), codex.clone(), argon, sonnet];
    facts.resources.subscriptions = vec![SubscriptionAvailability {
        subscription: "copilot".into(),
        agent_model: copilot.clone(),
        weekly_remaining_pct: Some(0),
        five_hour_exhausted: true,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: None,
        five_hour_reset_unix: None,
        observed_unix: None,
        valid_until_unix: None,
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
    }];
    let job = common::wp7::install_ready_builder_claim(
        &connection,
        &mut facts,
        "job-tier-copilot-outage",
        "reservation-tier-copilot-outage",
        "budget-tier-copilot-outage",
        head,
        discovery,
        2,
        None,
    )
    .expect("seed one launchable Ready job");
    adopt_fixture_plan(&connection, &facts, "decision-tier-copilot-outage-adopt");
    thala_store::write::supersede_ready_job(&connection, &job.r#ref, 1_800_000_001).unwrap();

    // The subscription key must equal the harness name: daemon discovery derives an availability
    // row keyed `copilot`, and a differently keyed exhausted row would race with it (flaky).
    // The Core rebuilds quota from persisted snapshots each tick, so the exhausted Copilot window
    // must be a durable Quota snapshot rather than only a field on the seeded facts.
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock after Unix epoch")
        .as_secs();
    thala_store::write::insert_snapshot_if_changed(
        &connection,
        thala_domain::snapshot::SnapshotKind::Quota,
        thala_domain::snapshot::SnapshotBody::Quota(SubscriptionAvailability {
            subscription: "copilot".into(),
            agent_model: copilot.clone(),
            weekly_remaining_pct: Some(0),
            five_hour_exhausted: true,
            rate_limited_retry_after_secs: None,
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: Some(now_unix + 3600),
            five_hour_reset_unix: Some(now_unix + 3600),
            observed_unix: Some(now_unix),
            valid_until_unix: Some(now_unix + 3600),
            weekly_observed_unix: Some(now_unix),
            five_hour_observed_unix: Some(now_unix),
        }),
        now_unix,
    )
    .expect("persist exhausted Copilot quota snapshot");

    assert_eq!(
        record_configured_tier_set(&connection, &config, 100).unwrap(),
        None
    );

    let mut daemon = common::daemon::spawn_daemon(&runtime, &config).expect("start real daemon");
    let (job_ref, trace) = tier_trace_for_claim_stage(
        &connection,
        &runtime,
        &daemon,
        "claim-tier-copilot-outage",
        "build",
        "fixture-tier-selection",
    );
    let facts = thala_store::facts::load_claim_facts(
        &connection,
        &thala_domain::ids::ClaimId::from("claim-tier-copilot-outage"),
    )
    .expect("load dispatched claim facts");
    let job = facts
        .jobs
        .iter()
        .find(|job| job.r#ref == job_ref)
        .expect("tier trace belongs to a persisted job");
    assert_eq!(
        job.agent_model, codex,
        "fallback should dispatch codex; {job:?} {trace:?}"
    );
    assert_eq!(trace.selected.as_ref(), Some(&codex));
    assert_eq!(trace.candidates.first(), Some(&copilot), "{trace:?}");
    assert!(
        trace.skipped.iter().any(|skip| skip.agent_model == copilot),
        "exhausted copilot must appear in FallbackTrace.skipped: {trace:?}"
    );

    // m5-owner-39：copilot 不可用不算介入。
    assert!(
        load_interventions(&connection).unwrap().is_empty(),
        "copilot outage must not record an intervention after raw dispatch; {report}",
        report = job_debug_report(&connection, "claim-tier-copilot-outage", &runtime, &daemon)
    );

    let _ = daemon.kill();
    let _ = daemon.wait();
}

/// 接線驗收（審查流程規則 3）：真 daemon 啟動時由 Core 自行載入 tier 表（測試不預先寫入），
/// 且授權含表外模型時，live doctor 與 daemon 停止後的 `thala doctor` 都出 TierUnresolved。
#[test]
fn m5_daemon_startup_loads_tier_table_and_reports_tier_unresolved() {
    use std::time::Duration;
    use thala_domain::capability::ReviewerTierRuleKind;
    use thala_domain::projection::{
        DoctorKind, MonitorProtocolVersion, MonitorQuery, MonitorReply, MonitorRequest,
    };

    let runtime = common::TestRuntime::new().expect("isolated runtime");
    let mut config = common::daemon_config(&runtime).expect("daemon config");
    config.reviewer_tier_rule = ReviewerTierRuleKind::ReviewerAboveBuilder;
    config.capability_tiers = Some(table("wiring-tier", CapabilityTierKind::Tier1));
    common::initialize_test_store(&config).expect("initialize store");
    let connection =
        thala_store::connection::open_path(Path::new(&config.paths.state_db)).expect("open store");
    // codex:gpt-6-luna 不在表內；刻意不呼叫 record_configured_tier_set，載入須由 daemon 完成。
    seed_open_claim(
        &connection,
        "claim-wiring-tier",
        vec![AgentModel {
            harness: "codex".into(),
            model: "gpt-6-luna".into(),
        }],
        None,
    );
    assert_eq!(count(&connection), 0, "fixture must not pre-load the table");

    let mut daemon = common::daemon::spawn_daemon(&runtime, &config).expect("start real daemon");
    let mut last = None;
    let seen = common::poll_until(Duration::from_secs(30), || {
        last = thala_daemon::monitor::client::request(
            &config.paths.monitor_endpoint,
            &MonitorRequest {
                protocol: MonitorProtocolVersion(3),
                query: MonitorQuery::Doctor,
            },
        )
        .ok();
        matches!(&last, Some(MonitorReply::Doctor(view)) if view.entries.iter().any(|entry|
            entry.kind == DoctorKind::TierUnresolved && entry.detail.contains("codex:gpt-6-luna")))
    });
    assert!(
        seen,
        "live doctor: {last:?}; {}",
        common::daemon::stderr_text(&daemon)
    );
    let sets = load_capability_tier_sets(&connection).expect("load tier sets");
    assert_eq!(
        sets.len(),
        1,
        "daemon startup must load the configured table"
    );
    assert_eq!(sets[0].revision, "wiring-tier");

    daemon.kill().unwrap();
    daemon.wait().unwrap();
    let output = common::cli::run(&runtime, &config, &["doctor", "--json"]).unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("tier_unresolved"), "{text}");
}
