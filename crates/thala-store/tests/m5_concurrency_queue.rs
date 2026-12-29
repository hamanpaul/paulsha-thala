//! M5 WP7（`m5-concurrency-queue`）的 store 層 fixture（規格 §12.2；§13.2 WP7 列；§8.2～§8.4）。
//!
//! 上限三處判定（store 派工交易、`*_within` 容量函式、next_step 資源段）、混合授權的派工順序無關、
//! 並行派工與並行 harvest 的預留對帳、並行時段的隔離違規認證。daemon 端（設定上限、per_provider、
//! approval wait、queue／P4／C7）在 `thala-daemon/src/core_loop.rs` 檔尾的 WP7 測試模組。

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Barrier};

use common::m3::dispatch_record;
use rusqlite::params;
use thala_domain::agent::{ApiEndpointKind, ApiProfileRecord};
use thala_domain::authorization::{AgentModel, ApiFallback};
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};
use thala_domain::digest::Digest;
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{BudgetId, BuildId, JobId, LedgerEntryId, Seq};
use thala_domain::intervention::{
    counted_intervention_kinds, JobCheckpointKind, WorktreeDigestRecord,
};
use thala_domain::job::{
    JobIsolation, JobOutcome, JobRef, JobResult, JobResultBinding, RuntimeEnvelope,
};
use thala_domain::measurement::{
    LaneKind, MeasurementFreezeRecord, RouteVersionKind, StatDefinitionKind, SuspensionClockKind,
    WallClockPolicyKind, TAXONOMY_REVISION,
};
use thala_domain::next_step::{Derivation, NextAction, WaitingCondition};
use thala_domain::ports::DeterministicFallback;
use thala_domain::trial::ProviderKind;
use thala_domain::trial::{
    EnvelopeLimitKind, HarnessEnvelopeRecord, IsolationProbeRecord, TrialEnvelopeRecord,
};
use thala_store::connection::{open_fixture_in_memory, Connection};
use thala_store::facts;
use thala_store::write::{
    self, begin_launch, dispatch_job, harvest_job_result_with_usage, launch_job, DispatchOutcome,
    DispatchRecord, HarvestOutcome, HarvestRecord,
};
use thala_testkit::builders::{facts_git_for_test, write_claim_facts_fixture, ClaimFactsBuilder};

// ---- 共用 ----

const WORKTREE_CAPACITY: u32 = 64;

/// 一張可派工的 claim（scaffold plan 有 build stage）與它自己的 claim budget。
fn install(
    conn: &Connection,
    name: &str,
    global: u32,
    per_subscription: u32,
) -> (ClaimFacts, Budget) {
    install_with_model(conn, name, global, per_subscription, None)
}

fn install_with_model(
    conn: &Connection,
    name: &str,
    global: u32,
    per_subscription: u32,
    model: Option<&thala_domain::authorization::AgentModel>,
) -> (ClaimFacts, Budget) {
    install_scoped(conn, name, None, global, per_subscription, model)
}

/// 同 `install_with_model`，可指定 claim 所屬 repo（`None` 沿用 fixture 預設）。
fn install_scoped(
    conn: &Connection,
    name: &str,
    repo: Option<&str>,
    global: u32,
    per_subscription: u32,
    model: Option<&thala_domain::authorization::AgentModel>,
) -> (ClaimFacts, Budget) {
    install_scoped_bound(conn, name, repo, global, per_subscription, model, None)
}

fn install_scoped_bound(
    conn: &Connection,
    name: &str,
    repo: Option<&str>,
    global: u32,
    per_subscription: u32,
    model: Option<&thala_domain::authorization::AgentModel>,
    binding: Option<&MeasurementFreezeRecord>,
) -> (ClaimFacts, Budget) {
    let mut facts = ClaimFactsBuilder::new(name).build();
    if let Some(binding) = binding {
        facts.authorization.measurement_freeze = Some(binding.freeze_digest);
        facts.claim.target_branch = binding.trial_branch.clone().into();
        for snapshot in facts.snapshots.values_mut() {
            if let thala_domain::snapshot::SnapshotBody::GitTargetTip(tip) = &mut snapshot.body {
                tip.branch = binding.trial_branch.clone().into();
                *snapshot = thala_domain::snapshot::Snapshot::new(
                    snapshot.kind,
                    snapshot.observed_seq,
                    snapshot.body.clone(),
                )
                .unwrap();
            }
        }
    }
    let repo = repo.or(binding.map(|freeze| freeze.target_repo.as_str()));
    if let Some(repo) = repo {
        facts.claim.repo = thala_domain::ids::RepoId::from(repo);
        // 目標分支 snapshot 的 key 含 repo；派工需要同 repo 的 tip。
        if let Some(snapshot) = facts
            .snapshots
            .get(&thala_domain::snapshot::SnapshotKind::GitTargetTip)
            .cloned()
        {
            let thala_domain::snapshot::SnapshotBody::GitTargetTip(mut tip) = snapshot.body else {
                panic!("target tip snapshot has wrong body");
            };
            tip.repo = facts.claim.repo.clone();
            facts.snapshots.insert(
                thala_domain::snapshot::SnapshotKind::GitTargetTip,
                thala_domain::snapshot::Snapshot::new(
                    thala_domain::snapshot::SnapshotKind::GitTargetTip,
                    snapshot.observed_seq,
                    thala_domain::snapshot::SnapshotBody::GitTargetTip(tip),
                )
                .unwrap(),
            );
        }
    }
    facts.authorization.max_concurrent_jobs_global = global;
    facts.authorization.max_concurrent_jobs_per_subscription = per_subscription;
    if let Some(model) = model {
        facts.authorization.allowed_agent_models = vec![model.clone()];
        if model.harness == "pi" {
            facts.authorization.api_fallback = ApiFallback::AllowedAfterSubscriptions;
        }
    }
    let budget = Budget::new(
        BudgetId::from(format!("{name}-budget")),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(10_000),
    )
    .unwrap();
    facts.budgets.push(budget.clone());
    let shared: i64 = conn
        .query_row("SELECT count(*) FROM snapshots", [], |row| row.get(0))
        .unwrap();
    if shared > 0 {
        // snapshot 是全域事實（target tip、agent 能力、skill 清單）；第一張 claim 已寫入同一批內容，
        // 後續 claim 以不同觀測 seq 重寫同內容，避免 snapshot_id 碰撞。
        for (offset, snapshot) in facts.snapshots.values_mut().enumerate() {
            *snapshot = thala_domain::snapshot::Snapshot::new(
                snapshot.kind,
                Seq(snapshot.observed_seq.0 + 100 * shared as u64 + offset as u64),
                snapshot.body.clone(),
            )
            .unwrap();
        }
    }
    write_claim_facts_fixture(conn, &facts).unwrap();
    if binding.is_some_and(|freeze| facts.claim.repo.as_ref() == freeze.target_repo.as_str()) {
        conn.execute("INSERT INTO claim_clock VALUES (?1, 1)", [name])
            .unwrap();
    }
    (facts, budget)
}

fn record(facts: &ClaimFacts, budget: &Budget, job: &str) -> DispatchRecord {
    dispatch_record(facts, budget, &format!("{}-{job}", facts.claim.id), 1)
}

fn record_with_model(
    facts: &ClaimFacts,
    budget: &Budget,
    job: &str,
    model: &thala_domain::authorization::AgentModel,
) -> DispatchRecord {
    let mut record = record(facts, budget, job);
    record.job.agent_model = model.clone();
    record
}

fn dispatch(conn: &Connection, record: &DispatchRecord) -> DispatchOutcome {
    dispatch_job(conn, record, WORKTREE_CAPACITY, 10).unwrap()
}

/// 與 daemon 同一份設定上限（`DaemonConfig` 的硬上限）傳入 store 派工交易。
fn dispatch_with_limits(
    conn: &Connection,
    record: &DispatchRecord,
    limits: &thala_domain::resource::ConcurrencyLimitRecord,
) -> DispatchOutcome {
    write::dispatch_job_with_reservations_and_trace_and_quota_ttl(
        conn,
        record,
        WORKTREE_CAPACITY,
        10,
        None,
        None,
        None,
        &BTreeMap::new(),
        None,
        21_600,
        Some(limits),
        &BTreeMap::new(),
    )
    .unwrap()
}

/// 讓 job 不再占 slot（current Ready 被取代 = 該 claim 不再 active）。
fn retire(conn: &Connection, record: &DispatchRecord) {
    write::supersede_ready_job(conn, &record.job.r#ref, 11).unwrap();
}

fn slot_jobs(conn: &Connection) -> u32 {
    conn.query_row(
        "SELECT count(*) FROM jobs WHERE (state = 'ready' AND is_current = 1)
           OR (state = 'launched' AND terminal_collected = 0)",
        [],
        |row| row.get(0),
    )
    .unwrap()
}

/// 三處判定：store 派工交易之外的兩處——`dispatch_capacity_within`（以同一 facts 的實際上限）與
/// next_step 資源段（builder stage 是否推出 ReadyJob）。回傳 (within 允許, next_step 允許)。
fn domain_sites(
    conn: &Connection,
    facts: &ClaimFacts,
    model: &thala_domain::authorization::AgentModel,
    limits: Option<&thala_domain::resource::ConcurrencyLimitRecord>,
) -> (bool, bool) {
    domain_sites_with_profiles(conn, facts, model, limits, &[])
}

fn domain_sites_with_profiles(
    conn: &Connection,
    facts: &ClaimFacts,
    model: &AgentModel,
    limits: Option<&thala_domain::resource::ConcurrencyLimitRecord>,
    profiles: &[ApiProfileRecord],
) -> (bool, bool) {
    // Core 推導用的同一載入路徑（含 runtime 的占用計數）。
    let mut loaded =
        facts::load_claim_facts_with_runtime(conn, &facts.claim.id, "runtime", 10).unwrap();
    if let Some(limits) = limits {
        loaded.resources.concurrency_limits = Some(limits.clone());
    }
    loaded.resources.provider_of_model = pi_provider_map(profiles);
    let mut usage = facts::load_slot_usage(conn).unwrap();
    usage.pending_ready_per_provider.clear();
    usage.launched_per_provider.clear();
    let mut statement = conn
        .prepare(
            "SELECT agent_harness, agent_model, state FROM jobs
         WHERE (state = 'ready' AND is_current = 1)
            OR (state = 'launched' AND terminal_collected = 0)",
        )
        .unwrap();
    let rows = statement
        .query_map([], |row| {
            Ok((
                AgentModel {
                    harness: row.get(0)?,
                    model: row.get(1)?,
                },
                row.get::<_, String>(2)?,
            ))
        })
        .unwrap();
    for row in rows {
        let (occupied_model, state) = row.unwrap();
        if let Some(provider) = thala_domain::measurement::provider_of(&occupied_model, profiles)
            .and_then(thala_domain::measurement::ProviderClassKind::provider)
        {
            let counts = if state == "ready" {
                &mut usage.pending_ready_per_provider
            } else {
                &mut usage.launched_per_provider
            };
            *counts.entry(provider).or_default() += 1;
        }
    }
    loaded.resources.running_jobs_per_provider = usage.pending_ready_per_provider.clone();
    for (provider, count) in &usage.launched_per_provider {
        *loaded
            .resources
            .running_jobs_per_provider
            .entry(*provider)
            .or_default() += count;
    }
    let auth = loaded
        .latest_authorization
        .as_ref()
        .unwrap_or(&loaded.authorization);
    let provider = thala_domain::measurement::provider_of(model, profiles)
        .and_then(thala_domain::measurement::ProviderClassKind::provider);
    let (global, per_subscription, per_provider) =
        thala_domain::measurement::effective_concurrency_limit(
            &[auth],
            loaded.resources.concurrency_limits.as_ref(),
            Some(model.harness.as_str()),
            provider,
        );
    let within = thala_domain::measurement::dispatch_capacity_within(
        &usage,
        Some(model.harness.as_str()),
        provider,
        true,
        global,
        per_subscription,
        per_provider,
        WORKTREE_CAPACITY,
    );
    let git = facts_git_for_test(&loaded);
    let Derivation::Continue(step) =
        thala_domain::next_step::derive_next_step(&loaded, &git, &DeterministicFallback)
    else {
        panic!("claim 應仍開啟");
    };
    let ready = step.actions().iter().any(|action| {
        matches!(action, NextAction::ReadyJob(ready)
            if ready.stage == thala_domain::ids::StageId::from("build")
                && ready.agent_model == *model)
    });
    let waiting = step
        .actions()
        .iter()
        .any(|action| matches!(action, NextAction::Waiting(WaitingCondition::AgentCapacity)));
    assert_ne!(
        ready,
        waiting,
        "builder stage 只能是派工或等容量：{:?}",
        step.actions()
    );
    (within, ready)
}

// ---- F-LIM7、F-LIM2、F-LIM3（§8.2；I-CC1）----

#[test]
fn s12a_looser_claim_cannot_exceed_stricter_active_claim_limit() {
    // store 半邊（domain 半邊在 measurement.rs；設定 3 的那一維在 daemon 的 WP7 測試模組）：
    // A 授權全域 2、B 授權 5。A 運行中 B 派第 3 個 job → 不派；A 不再 active 後 B 可再派。
    let conn = open_fixture_in_memory().unwrap();
    let (a, a_budget) = install(&conn, "lim7-a", 2, 5);
    let (b, b_budget) = install(&conn, "lim7-b", 5, 5);
    let a1 = record(&a, &a_budget, "1");
    let a2 = record(&a, &a_budget, "2");
    assert_eq!(dispatch(&conn, &a1), DispatchOutcome::Dispatched);
    assert_eq!(dispatch(&conn, &a2), DispatchOutcome::Dispatched);
    let b1 = record(&b, &b_budget, "1");
    assert_eq!(
        dispatch(&conn, &b1),
        DispatchOutcome::CapacityFull,
        "較寬鬆的 B 不得把總數推過 active 的 A 的上限 2"
    );
    assert_eq!(slot_jobs(&conn), 2);
    retire(&conn, &a1);
    retire(&conn, &a2);
    assert_eq!(dispatch(&conn, &b1), DispatchOutcome::Dispatched);
    let b2 = record(&b, &b_budget, "2");
    let b3 = record(&b, &b_budget, "3");
    assert_eq!(dispatch(&conn, &b2), DispatchOutcome::Dispatched);
    assert_eq!(dispatch(&conn, &b3), DispatchOutcome::Dispatched);
    assert_eq!(slot_jobs(&conn), 3);
}

#[test]
fn s12a_three_sites_agree_store_domain_next_step() {
    // 同一份 facts：store 派工交易、`dispatch_capacity_within`、next_step 資源段給出同一結果。
    for (a_jobs, b_global, a_global, a_per_sub) in [
        (0, 5, 2, 5), // 無其他 active job：三處都可派
        (1, 5, 2, 5), // A 占 1、A 上限 2：可派（總數 2 ≤ 2）
        (2, 5, 2, 5), // A 占 2：三處都不可派（全域）
        (1, 5, 5, 1), // A 的逐訂閱上限 1 已滿：三處都不可派（per_subscription）
        (2, 1, 5, 5), // B 自己的上限 1：三處都不可派
        (2, 9, 9, 9), // 都寬鬆：可派
    ] {
        let conn = open_fixture_in_memory().unwrap();
        let (a, a_budget) = install(&conn, "lim2-a", a_global, a_per_sub);
        let (b, b_budget) = install(&conn, "lim2-b", b_global, 9);
        for index in 0..a_jobs {
            assert_eq!(
                dispatch(&conn, &record(&a, &a_budget, &index.to_string())),
                DispatchOutcome::Dispatched
            );
        }
        let model = thala_testkit::builders::builder_model();
        let (within, next_step) = domain_sites(&conn, &b, &model, None);
        let store = dispatch(&conn, &record(&b, &b_budget, "probe")) == DispatchOutcome::Dispatched;
        assert_eq!(
            (store, within, next_step),
            (store, store, store),
            "三處判定不一致：a_jobs={a_jobs} b_global={b_global} a_global={a_global} a_per_sub={a_per_sub}"
        );
        let expected = a_jobs < a_global.min(b_global) && a_jobs < a_per_sub;
        assert_eq!(store, expected, "a_jobs={a_jobs} a_global={a_global}");
    }

    // F-LIM2 per_provider：codex／claude 各一組，三處共用設定上限與同一批 provider 用量。
    // pi profiles 的三處一致性另由下方 F-LIM2／F-LIM6 fixture 涵蓋。
    let scenarios = [
        (
            thala_domain::authorization::AgentModel {
                harness: "codex".into(),
                model: "gpt-6-luna".into(),
            },
            thala_domain::trial::ProviderKind::OpenAi,
        ),
        (
            thala_domain::authorization::AgentModel {
                harness: "claude".into(),
                model: "haiku".into(),
            },
            thala_domain::trial::ProviderKind::Anthropic,
        ),
    ];
    let mut provider_outcomes = Vec::new();
    for (model, provider) in scenarios {
        let conn = open_fixture_in_memory().unwrap();
        let (active, active_budget) =
            install_with_model(&conn, "lim2-provider-active", 9, 9, Some(&model));
        let (candidate, candidate_budget) =
            install_with_model(&conn, "lim2-provider-candidate", 9, 9, Some(&model));
        assert_eq!(
            dispatch(
                &conn,
                &record_with_model(&active, &active_budget, "active", &model)
            ),
            DispatchOutcome::Dispatched
        );
        let limits = thala_domain::resource::ConcurrencyLimitRecord {
            global: 9,
            default_per_subscription: 9,
            per_subscription: BTreeMap::new(),
            per_provider: BTreeMap::from([(provider, 1)]),
        };
        let (within, next_step) = domain_sites(&conn, &candidate, &model, Some(&limits));
        let store = dispatch_with_limits(
            &conn,
            &record_with_model(&candidate, &candidate_budget, "probe", &model),
            &limits,
        ) == DispatchOutcome::Dispatched;
        provider_outcomes.push((model.harness, store, within, next_step));
    }
    assert_eq!(
        provider_outcomes,
        vec![
            ("codex".to_owned(), false, false, false),
            ("claude".to_owned(), false, false, false)
        ],
        "per_provider 上限滿額時 store、domain 與 next_step 應一致拒絕派工"
    );
}

fn pi_profiles() -> Vec<ApiProfileRecord> {
    [
        ("vertex", ApiEndpointKind::GoogleVertex, "gemini-4-argon"),
        ("anthropic", ApiEndpointKind::Anthropic, "claude-haiku-5-5"),
    ]
    .into_iter()
    .map(|(name, endpoint, model)| ApiProfileRecord {
        profile: name.into(),
        endpoint,
        base_url: "https://example.invalid".into(),
        models: vec![model.into()],
        key_file: format!("pi/{name}"),
        unit_kind: thala_domain::budget::BudgetUnitKind::KiloTokens,
        reserve_units_per_job: Units(10),
        budget_version: 1,
        provider_env: BTreeMap::new(),
    })
    .collect()
}

fn pi_provider_map(
    profiles: &[ApiProfileRecord],
) -> BTreeMap<AgentModel, thala_domain::measurement::ProviderClassKind> {
    profiles
        .iter()
        .flat_map(|profile| &profile.models)
        .filter_map(|model| {
            let model = AgentModel {
                harness: "pi".into(),
                model: model.clone(),
            };
            thala_domain::measurement::provider_of(&model, profiles)
                .map(|provider| (model, provider))
        })
        .collect()
}

fn install_pi_budgets(conn: &Connection) {
    for profile in pi_profiles() {
        let budget = Budget::new(
            BudgetId::from(format!("api:pi:{}:v1", profile.profile)),
            BudgetScope::Api,
            BudgetOwner::Api {
                provider: format!("pi:{}", profile.profile),
            },
            Units(10_000),
        )
        .unwrap();
        write::insert_budget(conn, &budget).unwrap();
    }
}

fn dispatch_pi(
    conn: &Connection,
    record: &DispatchRecord,
    limits: &thala_domain::resource::ConcurrencyLimitRecord,
    profiles: &[ApiProfileRecord],
) -> DispatchOutcome {
    let profile = profiles
        .iter()
        .find(|p| p.models.contains(&record.job.agent_model.model))
        .unwrap();
    write::dispatch_job_with_reservations_and_trace_and_quota_ttl(
        conn,
        record,
        WORKTREE_CAPACITY,
        10,
        Some(&profile.profile),
        Some(profile.reserve_units_per_job),
        None,
        &BTreeMap::new(),
        None,
        21_600,
        Some(limits),
        &pi_provider_map(profiles),
    )
    .unwrap()
}

fn vertex_limits() -> thala_domain::resource::ConcurrencyLimitRecord {
    thala_domain::resource::ConcurrencyLimitRecord {
        global: 9,
        default_per_subscription: 9,
        per_subscription: BTreeMap::new(),
        per_provider: BTreeMap::from([(ProviderKind::GoogleVertex, 2)]),
    }
}

// F-LIM2／F-LIM6：退化為忽略 pi provider 時，store 與 next_step 會錯派第 3 個 Vertex。
#[test]
fn s12a_three_sites_agree_store_domain_next_step_pi_profiles() {
    let vertex = AgentModel {
        harness: "pi".into(),
        model: "gemini-4-argon".into(),
    };
    let anthropic = AgentModel {
        harness: "pi".into(),
        model: "claude-haiku-5-5".into(),
    };
    for launched in [0, 1, 2] {
        let conn = open_fixture_in_memory().unwrap();
        install_pi_budgets(&conn);
        let (active, budget) = install_with_model(&conn, "pi-active", 9, 9, Some(&vertex));
        let (candidate, candidate_budget) =
            install_with_model(&conn, "pi-candidate", 9, 9, Some(&vertex));
        let profiles = pi_profiles();
        let limits = vertex_limits();
        let occupied: Vec<_> = (0..2)
            .map(|index| {
                let record = record_with_model(&active, &budget, &index.to_string(), &vertex);
                assert_eq!(
                    dispatch_pi(&conn, &record, &limits, &profiles),
                    DispatchOutcome::Dispatched
                );
                record
            })
            .collect();
        for record in occupied.iter().take(launched) {
            launched_harvest(&conn, record, &budget);
        }
        let (within, next_step) =
            domain_sites_with_profiles(&conn, &candidate, &vertex, Some(&limits), &profiles);
        let store = dispatch_pi(
            &conn,
            &record_with_model(&candidate, &candidate_budget, "probe", &vertex),
            &limits,
            &profiles,
        ) == DispatchOutcome::Dispatched;
        assert_eq!(
            (store, within, next_step),
            (false, false, false),
            "Vertex 額滿：launched={launched}"
        );
        let (other, other_budget) =
            install_with_model(&conn, "pi-anthropic", 9, 9, Some(&anthropic));
        let (within, next_step) =
            domain_sites_with_profiles(&conn, &other, &anthropic, Some(&limits), &profiles);
        let store = dispatch_pi(
            &conn,
            &record_with_model(&other, &other_budget, "probe", &anthropic),
            &limits,
            &profiles,
        ) == DispatchOutcome::Dispatched;
        assert_eq!(
            (store, within, next_step),
            (true, true, true),
            "Anthropic 不受 Vertex 名額影響"
        );
    }
}

// F-LIM6 交易反例：兩條連線競爭 Vertex 最後一格，只能一個成功；Anthropic 仍可派工。
#[test]
fn s12a_per_provider_limit_counts_pi_profiles_separately_concurrent_dispatch() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("pi-provider.sqlite");
    let setup = thala_store::connection::open_path(&path).unwrap();
    install_pi_budgets(&setup);
    let profiles = pi_profiles();
    let limits = vertex_limits();
    let vertex = AgentModel {
        harness: "pi".into(),
        model: "gemini-4-argon".into(),
    };
    let (active, budget) = install_with_model(&setup, "pi-occupied", 9, 9, Some(&vertex));
    assert_eq!(
        dispatch_pi(
            &setup,
            &record_with_model(&active, &budget, "occupied", &vertex),
            &limits,
            &profiles
        ),
        DispatchOutcome::Dispatched
    );
    let mut records = Vec::new();
    for (name, model) in [
        ("pi-race-a", vertex.clone()),
        ("pi-race-b", vertex),
        (
            "pi-race-other",
            AgentModel {
                harness: "pi".into(),
                model: "claude-haiku-5-5".into(),
            },
        ),
    ] {
        let (facts, budget) = install_with_model(&setup, name, 9, 9, Some(&model));
        records.push(record_with_model(&facts, &budget, "probe", &model));
    }
    drop(setup);
    let barrier = Arc::new(Barrier::new(records.len()));
    let handles: Vec<_> = records
        .iter()
        .cloned()
        .map(|record| {
            let (path, barrier, profiles, limits) = (
                path.clone(),
                Arc::clone(&barrier),
                profiles.clone(),
                limits.clone(),
            );
            std::thread::spawn(move || {
                let conn = thala_store::connection::open_path(&path).unwrap();
                barrier.wait();
                dispatch_pi(&conn, &record, &limits, &profiles)
            })
        })
        .collect();
    let outcomes: Vec<_> = handles
        .into_iter()
        .map(|handle| handle.join().unwrap())
        .collect();
    assert_eq!(
        outcomes[..2]
            .iter()
            .filter(|o| **o == DispatchOutcome::Dispatched)
            .count(),
        1,
        "{outcomes:?}"
    );
    assert_eq!(outcomes[2], DispatchOutcome::Dispatched);
    let conn = thala_store::connection::open_path(&path).unwrap();
    assert_eq!(slot_jobs(&conn), 3);
    for (record, outcome) in records.iter().zip(outcomes) {
        let reserves: u32 = conn
            .query_row(
                "SELECT count(*) FROM budget_ledger WHERE reservation_id = ?1 AND kind = 'reserve'",
                [record.job.reservation.as_ref()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            reserves,
            if outcome == DispatchOutcome::Dispatched {
                1
            } else {
                0
            }
        );
    }
}

// Missing target or occupied pi mappings must not silently bypass provider accounting.
#[test]
fn s12a_pi_provider_mapping_missing_fails_closed() {
    let conn = open_fixture_in_memory().unwrap();
    install_pi_budgets(&conn);
    let vertex = AgentModel {
        harness: "pi".into(),
        model: "gemini-4-argon".into(),
    };
    let (candidate, budget) = install_with_model(&conn, "pi-unmapped", 9, 9, Some(&vertex));
    let record = record_with_model(&candidate, &budget, "probe", &vertex);
    assert_eq!(
        write::dispatch_job_with_reservations_and_trace_and_quota_ttl(
            &conn,
            &record,
            WORKTREE_CAPACITY,
            10,
            Some("vertex"),
            Some(Units(10)),
            None,
            &BTreeMap::new(),
            None,
            21_600,
            Some(&vertex_limits()),
            &BTreeMap::new(),
        )
        .unwrap(),
        DispatchOutcome::CapacityFull
    );
    let (_, next_step) =
        domain_sites_with_profiles(&conn, &candidate, &vertex, Some(&vertex_limits()), &[]);
    assert!(!next_step, "next_step 缺 provider 對應不得派工");
    assert_eq!(slot_jobs(&conn), 0);
    let profiles = pi_profiles();
    assert_eq!(
        dispatch_pi(&conn, &record, &vertex_limits(), &profiles),
        DispatchOutcome::Dispatched
    );
    let anthropic = AgentModel {
        harness: "pi".into(),
        model: "claude-haiku-5-5".into(),
    };
    let (other, other_budget) =
        install_with_model(&conn, "pi-unmapped-active", 9, 9, Some(&anthropic));
    let next = record_with_model(&other, &other_budget, "probe", &anthropic);
    // The candidate has a mapping, but the occupied Vertex job does not.
    let partial = BTreeMap::from([(
        anthropic,
        thala_domain::measurement::ProviderClassKind::Classified(ProviderKind::Anthropic),
    )]);
    assert_eq!(
        write::dispatch_job_with_reservations_and_trace_and_quota_ttl(
            &conn,
            &next,
            WORKTREE_CAPACITY,
            10,
            Some("anthropic"),
            Some(Units(10)),
            None,
            &BTreeMap::new(),
            None,
            21_600,
            Some(&vertex_limits()),
            &partial,
        )
        .unwrap(),
        DispatchOutcome::CapacityFull
    );
    assert_eq!(slot_jobs(&conn), 1);
    let reserves: u32 = conn
        .query_row(
            "SELECT count(*) FROM budget_ledger WHERE reservation_id = ?1",
            [next.job.reservation.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(reserves, 0, "拒絕派工不得留下部分預留");
}

// F-LIM2／F-LIM6：合法 LiteLLM 無 provider 分類，仍受 global／每訂閱限制。
#[test]
fn s12a_litellm_store_and_domain_preserve_m4_capacity() {
    let lite = AgentModel {
        harness: "pi".into(),
        model: "litellm-model".into(),
    };
    let mut profiles = pi_profiles();
    let mut profile = profiles[0].clone();
    profile.profile = "litellm".into();
    profile.endpoint = ApiEndpointKind::LiteLlm;
    profile.models = vec![lite.model.clone()];
    profiles.push(profile);
    for configured in [false, true] {
        for launched in [false, true] {
            let conn = open_fixture_in_memory().unwrap();
            install_pi_budgets(&conn);
            write::insert_budget(
                &conn,
                &Budget::new(
                    BudgetId::from("api:pi:litellm:v1"),
                    BudgetScope::Api,
                    BudgetOwner::Api {
                        provider: "pi:litellm".into(),
                    },
                    Units(10_000),
                )
                .unwrap(),
            )
            .unwrap();
            let limits = vertex_limits();
            let optional = configured.then_some(&limits);
            let (active, budget) = install_with_model(&conn, "lite-active", 9, 9, Some(&lite));
            let job = record_with_model(&active, &budget, "active", &lite);
            let (within, next) =
                domain_sites_with_profiles(&conn, &active, &lite, optional, &profiles);
            assert_eq!(
                (within, next),
                (true, true),
                "Local={}: domain",
                !configured
            );
            let dispatch_lite = |record: &DispatchRecord| {
                write::dispatch_job_with_reservations_and_trace_and_quota_ttl(
                    &conn,
                    record,
                    WORKTREE_CAPACITY,
                    10,
                    Some("litellm"),
                    Some(Units(10)),
                    None,
                    &BTreeMap::new(),
                    None,
                    21_600,
                    optional,
                    &pi_provider_map(&profiles),
                )
                .unwrap()
            };
            assert_eq!(dispatch_lite(&job), DispatchOutcome::Dispatched);
            if launched {
                launched_harvest(&conn, &job, &budget);
            }
            let (candidate, candidate_budget) = install(&conn, "lite-other", 9, 9);
            let other = record(&candidate, &candidate_budget, "probe");
            let dispatched = write::dispatch_job_with_reservations_and_trace_and_quota_ttl(
                &conn,
                &other,
                WORKTREE_CAPACITY,
                10,
                None,
                None,
                None,
                &BTreeMap::new(),
                None,
                21_600,
                optional,
                &pi_provider_map(&profiles),
            )
            .unwrap();
            assert_eq!(
                dispatched,
                DispatchOutcome::Dispatched,
                "LiteLLM 不擋其他 job，launched={launched}"
            );
            assert_eq!(slot_jobs(&conn), 2);
            // The occupied LiteLLM job must still consume the pi subscription slot.
            let (strict, strict_budget) =
                install_with_model(&conn, "lite-subscription-full", 9, 1, Some(&lite));
            assert_eq!(
                domain_sites_with_profiles(&conn, &strict, &lite, optional, &profiles),
                (false, false)
            );
            assert_eq!(
                dispatch_lite(&record_with_model(&strict, &strict_budget, "probe", &lite)),
                DispatchOutcome::CapacityFull
            );
            // Both occupied jobs consume global capacity, including the unclassified one.
            let (global, global_budget) = install(&conn, "lite-global-full", 2, 9);
            let global_job = record(&global, &global_budget, "probe");
            assert_eq!(
                domain_sites_with_profiles(
                    &conn,
                    &global,
                    &global_job.job.agent_model,
                    optional,
                    &profiles
                ),
                (false, false)
            );
            assert_eq!(
                write::dispatch_job_with_reservations_and_trace_and_quota_ttl(
                    &conn,
                    &global_job,
                    WORKTREE_CAPACITY,
                    10,
                    None,
                    None,
                    None,
                    &BTreeMap::new(),
                    None,
                    21_600,
                    optional,
                    &pi_provider_map(&profiles)
                )
                .unwrap(),
                DispatchOutcome::CapacityFull
            );
            assert_eq!(slot_jobs(&conn), 2);
        }
    }
}

#[test]
fn s12a_provider_mapping_serialization_is_additive_and_round_trips() {
    let facts = ClaimFactsBuilder::new("provider-serde").build();
    let legacy = serde_json::to_value(&facts.resources).unwrap();
    assert!(legacy.get("provider_of_model").is_none());
    let mut resources: thala_domain::resource::ResourceFacts =
        serde_json::from_value(legacy.clone()).unwrap();
    assert!(resources.provider_of_model.is_empty());
    assert_eq!(serde_json::to_value(&resources).unwrap(), legacy);
    resources.provider_of_model = pi_provider_map(&pi_profiles());
    let encoded = serde_json::to_value(&resources).unwrap();
    assert_eq!(encoded["provider_of_model"].as_array().unwrap().len(), 2);
    assert_eq!(
        serde_json::from_value::<thala_domain::resource::ResourceFacts>(encoded.clone()).unwrap(),
        resources
    );
    // Classified entries preserve the legacy string representation.
    assert!(encoded["provider_of_model"]
        .as_array()
        .unwrap()
        .iter()
        .all(|pair| pair[1].is_string()));
    let lite = AgentModel {
        harness: "pi".into(),
        model: "lite-serde".into(),
    };
    resources.provider_of_model.insert(
        lite.clone(),
        thala_domain::measurement::ProviderClassKind::Unclassified,
    );
    let unclassified = serde_json::to_value(&resources).unwrap();
    let decoded: thala_domain::resource::ResourceFacts =
        serde_json::from_value(unclassified).unwrap();
    assert_eq!(decoded, resources);
    assert_eq!(
        decoded.provider_of_model[&lite],
        thala_domain::measurement::ProviderClassKind::Unclassified
    );
    let mut duplicate = encoded;
    let pair = duplicate["provider_of_model"][0].clone();
    duplicate["provider_of_model"]
        .as_array_mut()
        .unwrap()
        .push(pair);
    assert!(serde_json::from_value::<thala_domain::resource::ResourceFacts>(duplicate).is_err());
}

/// 決定性 PRNG（xorshift64*），避免為測試引入新依賴。
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }
}

#[test]
fn s12a_dispatch_order_independent_with_mixed_authorizations() {
    // 32 seed：三張授權值不同的 claim 隨機交錯派工與完成；任一時刻占 slot 的 job 數 ≤ 所有 active
    // claim 授權的最小值（全域與逐訂閱）。獨立模型逐次斷言應派與應拒，防止全部拒絕仍假綠；
    // 變異：派工只看派工那張的授權 → 寬鬆 claim 會超過嚴格者的上限。
    for seed in 1..=32_u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let conn = open_fixture_in_memory().unwrap();
        let mut claims = Vec::new();
        for name in ["lim3-a", "lim3-b", "lim3-c"] {
            let global = 1 + rng.below(4) as u32;
            let per_subscription = 1 + rng.below(4) as u32;
            let (facts, budget) = install(&conn, name, global, per_subscription);
            claims.push((
                facts,
                budget,
                global,
                per_subscription,
                Vec::<DispatchRecord>::new(),
            ));
        }
        let mut serial = 0_u32;
        // 每個 seed 先填滿一張 claim 的容量、再拒絕一次，完成一個 job 後必須恢復派工；
        // 接著隨機交錯三張 claim，不能依賴隨機機率才覆蓋上述三種情況。
        let capacity = claims[0].2.min(claims[0].3);
        let mut schedule = vec![(0, false); capacity as usize + 1];
        schedule.extend([(0, true), (0, false)]);
        schedule.extend((0..60).map(|_| (rng.below(3) as usize, rng.below(3) == 0)));
        let (mut dispatched, mut refused, mut resumed) = (0, 0, 0);
        let (mut blocked, mut completed_after_block) = (false, false);
        for (step, (pick, complete)) in schedule.into_iter().enumerate() {
            if complete && !claims[pick].4.is_empty() {
                let index = rng.below(claims[pick].4.len() as u64) as usize;
                let done = claims[pick].4.remove(index);
                let harvest = launched_harvest(&conn, &done, &claims[pick].1);
                harvest_job_result_with_usage(&conn, &harvest, None, 20).unwrap();
                completed_after_block |= blocked;
            } else {
                serial += 1;
                let next = record(&claims[pick].0, &claims[pick].1, &serial.to_string());
                // 所有 job 都用同一訂閱；只由模型中的占用與授權算預期，
                // 不讀 store 的計數或呼叫產品的 effective_concurrency_limit。
                let occupied: u32 = claims.iter().map(|claim| claim.4.len() as u32).sum();
                let (global, per_subscription) = claims
                    .iter()
                    .filter(|claim| !claim.4.is_empty())
                    .fold((claims[pick].2, claims[pick].3), |acc, claim| {
                        (acc.0.min(claim.2), acc.1.min(claim.3))
                    });
                let expected = if occupied < global && occupied < per_subscription {
                    DispatchOutcome::Dispatched
                } else {
                    DispatchOutcome::CapacityFull
                };
                let outcome = dispatch(&conn, &next);
                assert_eq!(
                    outcome, expected,
                    "seed {seed}, step {step}, claim {pick}: occupied={occupied}, global={global}, per_subscription={per_subscription}"
                );
                if outcome == DispatchOutcome::Dispatched {
                    claims[pick].4.push(next);
                    dispatched += 1;
                    if completed_after_block {
                        resumed += 1;
                        blocked = false;
                        completed_after_block = false;
                    }
                } else {
                    refused += 1;
                    blocked = true;
                }
            }
            let occupied: u32 = claims.iter().map(|claim| claim.4.len() as u32).sum();
            assert_eq!(occupied, slot_jobs(&conn), "seed {seed}");
            let active = claims.iter().filter(|claim| !claim.4.is_empty());
            let (global, per_subscription) = active.fold((u32::MAX, u32::MAX), |acc, claim| {
                (acc.0.min(claim.2), acc.1.min(claim.3))
            });
            assert!(
                occupied <= global && occupied <= per_subscription,
                "seed {seed}：占 {occupied} 超過 active 授權最小值 全域 {global}／逐訂閱 {per_subscription}"
            );
        }
        assert!(dispatched > 0, "seed {seed} 必須成功派工");
        assert!(refused > 0, "seed {seed} 必須遇到容量拒絕");
        assert!(resumed > 0, "seed {seed} 必須在完成後恢復派工");
    }
}

// ---- per-provider 用量計數（§8.2 第 3 點；F-LIM6 store 半邊）----

#[test]
fn s12a_slot_usage_counts_per_provider_by_harness() {
    // codex 的 pending 計入 OpenAi、claude 的 pending 計入 Anthropic；pi 不計入 store 側（daemon 把關）。
    // 用量與全域、逐訂閱計數同一 SQL 謂詞（current Ready 與 launched 未收取）。
    let conn = open_fixture_in_memory().unwrap();
    let (codex, codex_budget) = install(&conn, "pp-codex", 9, 9);
    let (claude, claude_budget) = install(&conn, "pp-claude", 9, 9);
    let codex1 = record(&codex, &codex_budget, "1");
    let codex2 = record(&codex, &codex_budget, "2");
    let mut claude1 = record(&claude, &claude_budget, "1");
    claude1.job.agent_model = thala_domain::authorization::AgentModel {
        harness: "claude".into(),
        model: "claude-haiku-5-5".into(),
    };
    assert_eq!(dispatch(&conn, &codex1), DispatchOutcome::Dispatched);
    assert_eq!(dispatch(&conn, &codex2), DispatchOutcome::Dispatched);
    assert_eq!(dispatch(&conn, &claude1), DispatchOutcome::Dispatched);
    let usage = facts::load_slot_usage(&conn).unwrap();
    assert_eq!(usage.pending_ready_global, 3);
    assert_eq!(
        usage.pending_ready_per_provider,
        BTreeMap::from([
            (thala_domain::trial::ProviderKind::OpenAi, 2),
            (thala_domain::trial::ProviderKind::Anthropic, 1),
        ])
    );
    assert!(usage.launched_per_provider.is_empty());
    // 已 launch 的 codex job 改計入 launched_per_provider，pending 扣除。
    launched_harvest(&conn, &codex1, &codex_budget);
    let usage = facts::load_slot_usage(&conn).unwrap();
    assert_eq!(
        usage.launched_per_provider,
        BTreeMap::from([(thala_domain::trial::ProviderKind::OpenAi, 1)])
    );
    assert_eq!(
        usage.pending_ready_per_provider,
        BTreeMap::from([
            (thala_domain::trial::ProviderKind::OpenAi, 1),
            (thala_domain::trial::ProviderKind::Anthropic, 1),
        ])
    );
}

// ---- F-PAR8（§8.4 第 3 點；RuntimeStatusView 並行度欄）----

#[test]
fn s12a_status_shows_concurrency_per_repo() {
    // 同 repo 三張 claim 各有一個 launched builder job，另一 repo 一張：status 逐 repo 顯示 claim 數與 job 數；
    // harvest 收取後歸零（無列）。
    let conn = open_fixture_in_memory().unwrap();
    let mut harvests = Vec::new();
    for (name, repo) in [
        ("ps-a1", "repo-a"),
        ("ps-a2", "repo-a"),
        ("ps-a3", "repo-a"),
        ("ps-b1", "repo-b"),
    ] {
        let (facts, budget) = install_scoped(&conn, name, Some(repo), 9, 9, None);
        let dispatched = record(&facts, &budget, "1");
        assert_eq!(dispatch(&conn, &dispatched), DispatchOutcome::Dispatched);
        harvests.push(launched_harvest(&conn, &dispatched, &budget));
    }
    let expected = BTreeMap::from([("repo-a".to_owned(), 3), ("repo-b".to_owned(), 1)]);
    let status = facts::load_runtime_status(&conn, 100).unwrap();
    assert_eq!(status.active_claims_per_repo, expected);
    assert_eq!(status.active_jobs_per_repo, expected);
    for harvest in &harvests {
        harvest_job_result_with_usage(&conn, harvest, None, 20).unwrap();
    }
    let status = facts::load_runtime_status(&conn, 100).unwrap();
    assert!(status.active_claims_per_repo.is_empty());
    assert!(status.active_jobs_per_repo.is_empty());
}

// ---- F-RSV1、F-RSV2（§8.3；I-CC2）----

#[test]
fn m5_rsv1_parallel_three_dispatch_slot_and_cost_same_tx() {
    // 三條連線同時派工：上限 2 → 恰好兩個派出；每個派出的 job 都有同一交易寫入的 Reserve，
    // 未派出者沒有任何 ledger 列；budget 不超支。
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rsv1.sqlite");
    let setup = thala_store::connection::open_path(&path).unwrap();
    let mut records = Vec::new();
    for name in ["rsv1-a", "rsv1-b", "rsv1-c"] {
        let (facts, budget) = install(&setup, name, 2, 2);
        records.push(record(&facts, &budget, "1"));
    }
    drop(setup);
    let barrier = Arc::new(Barrier::new(records.len()));
    let handles = records
        .iter()
        .cloned()
        .map(|record| {
            let path = path.clone();
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                let conn = thala_store::connection::open_path(&path).unwrap();
                barrier.wait();
                dispatch_job(&conn, &record, WORKTREE_CAPACITY, 10).unwrap()
            })
        })
        .collect::<Vec<_>>();
    let outcomes = handles
        .into_iter()
        .map(|handle| handle.join().unwrap())
        .collect::<Vec<_>>();
    let conn = thala_store::connection::open_path(&path).unwrap();
    let dispatched = outcomes
        .iter()
        .filter(|outcome| **outcome == DispatchOutcome::Dispatched)
        .count();
    assert_eq!(dispatched, 2, "{outcomes:?}");
    assert_eq!(slot_jobs(&conn), 2);
    for (record, outcome) in records.iter().zip(&outcomes) {
        let reserves: i64 = conn
            .query_row(
                "SELECT count(*) FROM budget_ledger WHERE reservation_id = ?1 AND kind = 'reserve'",
                [record.job.reservation.as_ref()],
                |row| row.get(0),
            )
            .unwrap();
        let job_rows: i64 = conn
            .query_row(
                "SELECT count(*) FROM jobs WHERE job_id = ?1",
                [record.job.r#ref.job.as_ref()],
                |row| row.get(0),
            )
            .unwrap();
        let expected = i64::from(*outcome == DispatchOutcome::Dispatched);
        assert_eq!(
            (job_rows, reserves),
            (expected, expected),
            "slot 與 cost 必須同交易"
        );
    }
    let audit = facts::load_reservation_audit(&conn, 10).unwrap();
    assert!(audit
        .iter()
        .all(|view| view.budgets_over_limit.is_empty() && view.double_settled.is_empty()));
}

fn launched_harvest(conn: &Connection, record: &DispatchRecord, budget: &Budget) -> HarvestRecord {
    assert!(begin_launch(conn, &record.job.r#ref, JobIsolation::UidSeparated).unwrap());
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "rsv-runtime".into(),
        pid: 301,
        process_start_time: 302,
        process_group_id: 303,
        nonce: format!("nonce-{}", record.job.r#ref.job),
    };
    launch_job(conn, &record.job.r#ref, &envelope, 12).unwrap();
    let job = record.job.r#ref.clone();
    HarvestRecord {
        quality: None,
        job: job.clone(),
        result: JobResult {
            binding: JobResultBinding {
                job: job.clone(),
                stage_contract_digest: record.job.stage_contract_digest,
                input_manifest_digest: record.job.input.digest(),
                runtime_instance_id: envelope.runtime_instance_id,
                resolved_agent_model: record.job.agent_model.clone(),
                actual_build: None,
            },
            outcome: JobOutcome::Completed {
                payload: serde_json::json!({"status": "ok"}),
            },
            used_skills: Vec::new(),
            result_seq: Seq(0),
            terminal_exit: Some(0),
        },
        isolation: JobIsolation::UidSeparated,
        candidate: None,
        evidence: None,
        settle: Some(LedgerEntry {
            id: LedgerEntryId::from(format!("settle-{}", job.job)),
            budget: budget.id.clone(),
            reservation: record.job.reservation.clone(),
            kind: LedgerKind::Settle,
            amount: Units(4),
            job: Some(job.clone()),
            settlement_key: Some(thala_domain::budget::SettlementKey::new(format!(
                "{}:{}:terminal",
                job.job, job.attempt
            ))),
            seq: Seq(0),
        }),
        release: Some(LedgerEntry {
            id: LedgerEntryId::from(format!("release-{}", job.job)),
            budget: budget.id.clone(),
            reservation: record.job.reservation.clone(),
            kind: LedgerKind::Release,
            amount: Units(6),
            job: None,
            settlement_key: None,
            seq: Seq(0),
        }),
        quota: None,
    }
}

#[test]
fn m5_rsv2_settle_idempotent_under_concurrent_harvest() {
    // 同一個 job 的 harvest 由兩條連線同時送達（重複 harvest）→ 恰好一筆 Settle、一筆 Release；
    // 對帳無 double settle、無孤兒預留。
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rsv2.sqlite");
    let setup = thala_store::connection::open_path(&path).unwrap();
    let (facts, budget) = install(&setup, "rsv2", 3, 3);
    let dispatched = record(&facts, &budget, "1");
    let mut record = dispatched.clone();
    record.estimate.amount = Units(10);
    record.reserve.amount = Units(10);
    assert_eq!(dispatch(&setup, &record), DispatchOutcome::Dispatched);
    let harvest = launched_harvest(&setup, &record, &budget);
    drop(setup);
    let barrier = Arc::new(Barrier::new(3));
    let handles = (0..3)
        .map(|_| {
            let path = path.clone();
            let harvest = harvest.clone();
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                let conn = thala_store::connection::open_path(&path).unwrap();
                barrier.wait();
                harvest_job_result_with_usage(&conn, &harvest, None, 20).unwrap()
            })
        })
        .collect::<Vec<_>>();
    let outcomes = handles
        .into_iter()
        .map(|handle| handle.join().unwrap())
        .collect::<Vec<_>>();
    assert!(
        outcomes
            .iter()
            .filter(|outcome| matches!(outcome, HarvestOutcome::Collected(_)))
            .count()
            >= 1,
        "{outcomes:?}"
    );
    let conn = thala_store::connection::open_path(&path).unwrap();
    let kinds: Vec<(String, i64)> = conn
        .prepare(
            "SELECT kind, count(*) FROM budget_ledger WHERE reservation_id = ?1 GROUP BY kind ORDER BY kind",
        )
        .unwrap()
        .query_map([record.job.reservation.as_ref()], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for (kind, count) in &kinds {
        assert_eq!(*count, 1, "ledger kind {kind} 重複：{kinds:?}");
    }
    assert!(kinds.iter().any(|(kind, _)| kind == "settle"), "{kinds:?}");
    let audit = facts::load_reservation_audit(&conn, 100).unwrap();
    assert!(
        audit
            .iter()
            .all(|view| view.double_settled.is_empty() && view.orphan_reservations.is_empty()),
        "{audit:?}"
    );
}

// ---- F-PAR6（§8.4 第 2 點）----

fn freeze() -> MeasurementFreezeRecord {
    let mut value = MeasurementFreezeRecord {
        measurement_input: None,
        freeze_digest: Digest([0; 32]),
        schema_version: 1,
        source_repo: "owner/repo".into(),
        rc_build_id: BuildId(Digest([9; 32])),
        target_repo: "org/repo".into(),
        trial_branch: "m5-trial".into(),
        inject_branch: "m5-inject".into(),
        evidence_branch: "m5-evidence".into(),
        base_commit: "a".repeat(40),
        issue_registry_digest: Digest([1; 32]),
        taxonomy_revision: TAXONOMY_REVISION.into(),
        counted_kinds: counted_intervention_kinds(),
        min_cohort_items: 8,
        wall_limit_secs: 172_800,
        wall_clock_policy: WallClockPolicyKind::ExcludeFinalApprovalWait,
        suspension_clock: SuspensionClockKind::ExcludeSuspended,
        approval_wait_cap_secs: 43_200,
        deduction_total_cap_secs: 86_400,
        mean_intervention_max_milli: 1_000,
        zero_intervention_min_milli: 750,
        cost_ratio_max_milli: 1_500,
        statistic: StatDefinitionKind::NearestRank,
        regression_window_secs: 604_800,
        parallel_window_secs: 1_800,
        parallel_min_active_claims: 3,
        parallel_gap_tolerance_secs: 300,
        price_table_digest: Digest([2; 32]),
        control_group_schema_revision: "m5-control-1".into(),
        size_rule_revision: "m5-size-1".into(),
        route_version: RouteVersionKind::Full,
        tier_set_revision: "tier-1".into(),
        tier_set_digest: Digest([3; 32]),
        command_map: Vec::new(),
        envelope: TrialEnvelopeRecord {
            tokens_per_job_p90: None,
            tokens_per_job_p90_by_route: None,
            per_harness: vec![HarnessEnvelopeRecord {
                harness: thala_domain::agent::HarnessKind::Pi,
                model: Some("gemini-4-argon".into()),
                profile: Some("vertex".into()),
                limit: EnvelopeLimitKind::KiloTokens(10_000),
                share_basis_points: None,
            }],
            per_claim_job_max: 24,
            warn_basis_points: 8_000,
            suspend_basis_points: 10_000,
            max_consecutive_429: 6,
            cooldown_secs: 300,
            throttle_suspend_secs: 7_200,
            claude_kilo_tokens_per_basis_point: Default::default(),
        },
        lane_caps: BTreeMap::from([(LaneKind::Coverage, 6), (LaneKind::FaultInjection, 14)]),
        skip_cap: 1,
        break_glass_readiness_threshold: 2,
        rc_subset_fixtures: vec!["F-RC1".into()],
        follow_up_issue_authors: BTreeSet::from(["owner".to_owned()]),
        follow_up_check_max_age_secs: 86_400,
        break_glass_event_gap_secs: 1_800,
        child_allowance_cap: None,
        judgment_outbound_revision: "m5-outbound-1".into(),
    };
    thala_testkit::m5_input::attach_basic_claim(&mut value);
    value.freeze_digest = thala_domain::measurement::freeze_digest(&value);
    value
}

/// 三張 claim 各一個 31 分鐘的 active job；`violation` 指定第一張 claim 的 job 缺什麼。
fn window_with(violation: Option<&str>) -> thala_domain::measurement::ParallelWindowView {
    only_window(&window_fixture(violation, "build", true), 100_000)
}

fn window_fixture(violation: Option<&str>, stage: &str, with_worktree: bool) -> Connection {
    let conn = open_fixture_in_memory().unwrap();
    write::install_measurement_freeze(&conn, &freeze(), 1).unwrap();
    conn.execute_batch(
        "INSERT INTO specs(spec_id, version, content_json, content_digest, created_seq) VALUES ('par-spec', 1, '{}', 'd', 1);
         INSERT INTO workflows(workflow_identity, kind, version, definition_json) VALUES ('par-wf', 'classify_children', 1, '{}');",
    )
    .unwrap();
    for (index, claim) in ["par6-a", "par6-b", "par6-c"].into_iter().enumerate() {
        conn.execute(
            "INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, issue_ref, repo, target_branch, spec_id,
               spec_version, workflow_identity, authorization_version, created_seq)
             VALUES (?1, ?1, NULL, NULL, 'org/repo', 'm5-trial', 'par-spec', 1, 'par-wf', 1, 2)",
            [claim],
        )
        .unwrap();
        conn.execute("INSERT INTO authorization(claim_id,version,content_json,content_digest,created_seq) VALUES (?1,1,?2,'fixture',3)", params![claim, serde_json::json!({"measurement_freeze":freeze().freeze_digest}).to_string()]).unwrap();
        conn.execute("INSERT INTO claim_clock VALUES (?1,1)", [claim])
            .unwrap();
        let job_id = format!("{claim}-job");
        conn.execute(
            "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model, shell,
               stage_contract_digest, input_manifest_digest, input_manifest_json, skill_list_digest, reservation_id,
               generation, state, is_current, terminal_collected, created_seq, launched_unix)
             VALUES (?1, 1, ?2, ?3, ?4, 'claude', 'haiku', 'bash', 'd', 'd', '{}', 'd', 'r', 0, 'terminal', 1, 0, 3, 1000)",
            params![job_id, claim, stage, if stage == "planning" { "planner" } else { "builder" }],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO job_result_clock(job_id, attempt, terminal_unix) VALUES (?1, 1, ?2)",
            params![job_id, 1_000 + 31 * 60],
        )
        .unwrap();
        let job = JobRef {
            job: JobId::from(job_id),
            attempt: 1,
        };
        if with_worktree {
            let intent = thala_domain::worktree::WorktreeIntent {
                id: thala_domain::ids::WorktreeId(format!("{}@1", job.job)),
                job: job.clone(),
                claim: claim.into(),
                path: format!("/fixture/worktrees/{}", job.job),
                branch: None,
                temp_ref: None,
            };
            write::insert_worktree_intent(&conn, &intent).unwrap();
            write::append_worktree_event(
                &conn,
                &intent.id,
                &thala_domain::worktree::WorktreeEvent::Created,
            )
            .unwrap();
        }
        let first = index == 0;
        for checkpoint in [
            JobCheckpointKind::BeforeAgent,
            JobCheckpointKind::AgentExited,
        ] {
            if first && violation == Some("missing") && checkpoint == JobCheckpointKind::AgentExited
            {
                continue;
            }
            let leaked = if first && violation == Some("leak") {
                vec!["/peer/home/secret".to_owned()]
            } else {
                Vec::new()
            };
            write::record_isolation_probe(
                &conn,
                &IsolationProbeRecord {
                    job: job.clone(),
                    checkpoint,
                    uid: 23_001 + index as u32,
                    attempts: 4,
                    denied: 4,
                    leaked,
                    residue_found: 0,
                },
            )
            .unwrap();
        }
        for checkpoint in [
            JobCheckpointKind::AgentExited,
            JobCheckpointKind::BeforeHarvest,
        ] {
            if !with_worktree
                || first && violation == Some("missing_digests")
                || first
                    && violation == Some("missing_harvest")
                    && checkpoint == JobCheckpointKind::BeforeHarvest
            {
                continue;
            }
            let tree = if first
                && violation == Some("worktree_changed")
                && checkpoint == JobCheckpointKind::BeforeHarvest
            {
                "b".repeat(64)
            } else {
                "a".repeat(64)
            };
            write::record_worktree_digest(
                &conn,
                &WorktreeDigestRecord {
                    job: job.clone(),
                    checkpoint,
                    head_commit: "c".repeat(40),
                    tree_digest: tree,
                    recorded_unix: 1_000 + 31 * 60,
                    recorded_seq: Seq(0),
                },
            )
            .unwrap();
        }
    }
    conn
}

#[test]
fn m5_r22_planner_without_worktree_window_can_be_certified() {
    // Stage 不是判定來源：同樣的乾淨探針也允許沒有 worktree 的 build job。
    for stage in ["planning", "build"] {
        let conn = window_fixture(None, stage, false);
        assert_eq!(facts::load_worktree_digests(&conn, None).unwrap().len(), 0);
        let window = only_window(&conn, 100_000);
        assert_eq!(window.isolation_violations, 0, "{stage}: {window:?}");
        assert!(window.certified, "{stage}: {window:?}");
        for violation in ["missing", "leak"] {
            let dirty = window_fixture(Some(violation), stage, false);
            let window = only_window(&dirty, 100_000);
            assert_eq!(window.isolation_violations, 1, "{stage}: {window:?}");
            assert!(!window.certified, "無 worktree 仍須通過探針：{window:?}");
        }
    }
}

#[test]
fn m5_r22_worktree_without_digest_window_remains_invalid() {
    // 即使 stage 是 planning，實際持有 worktree 仍須完整摘要。
    for stage in ["planning", "build"] {
        for violation in ["missing_digests", "missing_harvest"] {
            let conn = window_fixture(Some(violation), stage, true);
            let window = only_window(&conn, 100_000);
            assert_eq!(
                window.isolation_violations, 1,
                "{stage}/{violation}: {window:?}"
            );
            assert!(!window.certified, "{stage}/{violation}: {window:?}");
        }
    }
}

#[test]
fn m5_r22_worktree_dirty_digest_window_remains_invalid() {
    for stage in ["planning", "build"] {
        let conn = window_fixture(Some("worktree_changed"), stage, true);
        let window = only_window(&conn, 100_000);
        assert_eq!(window.isolation_violations, 1, "{stage}: {window:?}");
        assert!(!window.certified, "{stage}: {window:?}");
    }
}

#[test]
fn m5_par6_window_invalidated_by_isolation_violation() {
    let clean = window_with(None);
    assert_eq!(
        clean.claims,
        ["par6-a", "par6-b", "par6-c"]
            .into_iter()
            .map(thala_domain::ids::ClaimId::from)
            .collect::<BTreeSet<_>>()
    );
    assert_eq!(clean.isolation_violations, 0);
    assert!(clean.certified, "探針與摘要齊全且乾淨的時段必須 certified");
    for violation in ["leak", "missing", "worktree_changed"] {
        let window = window_with(Some(violation));
        assert!(
            !window.certified && window.isolation_violations > 0,
            "{violation} 的時段不得 certified：{window:?}"
        );
    }
}

// ---- ISO-5：並行視窗失效改用隔離事故來源 ----

/// 開窗 job 的乾淨取證：兩個 checkpoint 的探針與 worktree 摘要齊全且一致。
fn record_clean_isolation_evidence(conn: &Connection, job: &JobRef, uid: u32) {
    for checkpoint in [
        JobCheckpointKind::BeforeAgent,
        JobCheckpointKind::AgentExited,
    ] {
        write::record_isolation_probe(
            conn,
            &IsolationProbeRecord {
                job: job.clone(),
                checkpoint,
                uid,
                attempts: 4,
                denied: 4,
                leaked: Vec::new(),
                residue_found: 0,
            },
        )
        .unwrap();
    }
    for checkpoint in [
        JobCheckpointKind::AgentExited,
        JobCheckpointKind::BeforeHarvest,
    ] {
        write::record_worktree_digest(
            conn,
            &WorktreeDigestRecord {
                job: job.clone(),
                checkpoint,
                head_commit: "c".repeat(40),
                tree_digest: "a".repeat(64),
                recorded_unix: 12,
                recorded_seq: Seq(0),
            },
        )
        .unwrap();
    }
}

fn record_incident(conn: &Connection, record: &DispatchRecord, phase: &str, unix: u64) -> String {
    write::record_isolation_incident(
        conn,
        &record.job.r#ref,
        &record.job.claim,
        phase,
        "lease_unsafe",
        "UID 租約狀態不安全",
        unix,
    )
    .unwrap()
}

fn dispatched(conn: &Connection, name: &str, repo: Option<&str>) -> (DispatchRecord, Budget) {
    let binding = freeze();
    if facts::load_active_measurement_freeze(conn)
        .unwrap()
        .is_none()
    {
        write::install_measurement_freeze(conn, &binding, 1).unwrap();
        // R105-F6：凍結期間 launch 授權要求近期的包絡觀測（授權以真實時間判定）；補一列現在的觀測，
        // 原有的歷史 launch 時間與 seq 端點設定不變。
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock after UNIX_EPOCH")
            .as_secs();
        write::record_fresh_envelope_observation_for_test(conn, now).unwrap();
    }
    let (facts, budget) = install_scoped_bound(conn, name, repo, 8, 8, None, Some(&binding));
    let record = record(&facts, &budget, "1");
    assert_eq!(dispatch(conn, &record), DispatchOutcome::Dispatched);
    (record, budget)
}

/// 三張同 repo claim 的開窗 job 以 store API launch（launched_unix=12）並寫入乾淨取證；回傳 harvest 紀錄。
fn open_three_claim_window(
    conn: &Connection,
    window: &[(DispatchRecord, Budget)],
) -> Vec<HarvestRecord> {
    window
        .iter()
        .enumerate()
        .map(|(index, (record, budget))| {
            let harvest = launched_harvest(conn, record, budget);
            record_clean_isolation_evidence(conn, &record.job.r#ref, 23_001 + index as u32);
            harvest
        })
        .collect()
}

fn only_window(conn: &Connection, now_unix: u64) -> thala_domain::measurement::ParallelWindowView {
    let windows = facts::load_parallel_windows(conn, &freeze(), now_unix).unwrap();
    assert_eq!(windows.len(), 1, "{windows:?}");
    windows.into_iter().next().unwrap()
}

fn claim_set(names: &[&str]) -> BTreeSet<thala_domain::ids::ClaimId> {
    names
        .iter()
        .map(|name| thala_domain::ids::ClaimId::from(*name))
        .collect()
}

/// ISO-5：第四張同 repo、從未 launch 的 claim 在視窗期間發生事故 → 既有三 claim 視窗失效（事故 claim 不必在
/// 視窗 claims 內、事故 job 不必 launch、同一事故只計一次）；owner 裁決後該視窗仍失效。
/// 反例：開窗前（同秒但 seq 較早）偵測的同 repo 事故、他 repo 的事故都不計入。
#[test]
fn m5_iso5_unlaunched_fourth_claim_incident_invalidates_window() {
    let conn = open_fixture_in_memory().unwrap();
    let window: Vec<_> = ["iso5-a", "iso5-b", "iso5-c"]
        .into_iter()
        .map(|name| dispatched(&conn, name, None))
        .collect();
    let (fourth, _) = dispatched(&conn, "iso5-d", None);
    let (early, _) = dispatched(&conn, "iso5-early", None);
    let (other, _) = dispatched(&conn, "iso5-other", Some("other/repo"));
    // 與視窗起點同一秒，但 seq 早於所有開窗 job 的 launch。
    record_incident(&conn, &early, "launch_prepare", 12);
    open_three_claim_window(&conn, &window);
    record_incident(&conn, &other, "launch_prepare", 20);

    let now = 12 + 31 * 60;
    let clean = only_window(&conn, now);
    assert_eq!(clean.claims, claim_set(&["iso5-a", "iso5-b", "iso5-c"]));
    assert_eq!(
        clean.isolation_violations, 0,
        "開窗前與他 repo 的事故不屬於該視窗：{clean:?}"
    );
    assert!(clean.certified, "{clean:?}");

    let incident = record_incident(&conn, &fourth, "launch_prepare", 20);
    let tainted = only_window(&conn, now);
    assert_eq!(
        tainted.claims, clean.claims,
        "未 launch 的事故 claim 不進入視窗 claims"
    );
    assert_eq!(
        tainted.isolation_violations, 1,
        "同 repo、落在視窗 seq 範圍內的事故恰計一次：{tainted:?}"
    );
    assert!(!tainted.certified, "{tainted:?}");
    assert_eq!(only_window(&conn, now), tainted, "重算結果相同");

    write::resolve_isolation_incident(&conn, &incident, "retry", "owner 確認後重試", 30, 0)
        .unwrap();
    let resolved = only_window(&conn, now);
    assert_eq!(resolved.isolation_violations, 1, "{resolved:?}");
    assert!(
        !resolved.certified,
        "owner 裁決不讓舊視窗恢復有效：{resolved:?}"
    );
}

/// ISO-5：視窗終點以 seq 定義——三個開窗 job 都 terminal 後才偵測的他 claim 事故（detected_unix 與終點同秒）不計入；
/// 開窗 job 本身的事故不論偵測先後都計入。
#[test]
fn m5_iso5_window_incident_endpoints_are_seq_ordered() {
    let conn = open_fixture_in_memory().unwrap();
    let window: Vec<_> = ["iso5-e", "iso5-f", "iso5-g"]
        .into_iter()
        .map(|name| dispatched(&conn, name, None))
        .collect();
    let (late, _) = dispatched(&conn, "iso5-late", None);
    for harvest in open_three_claim_window(&conn, &window) {
        let outcome = harvest_job_result_with_usage(&conn, &harvest, None, 20).unwrap();
        assert!(
            matches!(outcome, HarvestOutcome::Collected(_)),
            "{outcome:?}"
        );
    }
    let last_terminal: i64 = conn
        .query_row(
            "SELECT max(terminal_unix) FROM job_result_clock",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let now = u64::try_from(last_terminal).unwrap() + 60;
    let closed = only_window(&conn, now);
    assert!(closed.certified, "{closed:?}");

    record_incident(&conn, &late, "launch_prepare", closed.end_unix);
    let after = only_window(&conn, now);
    assert_eq!(
        after.isolation_violations, 0,
        "關窗後（同秒、seq 較晚）偵測的他 claim 事故不屬於該視窗：{after:?}"
    );
    assert!(after.certified, "{after:?}");

    record_incident(&conn, &window[0].0, "before_harvest", closed.end_unix);
    let own = only_window(&conn, now);
    assert_eq!(
        own.isolation_violations, 1,
        "開窗 job 自身的事故計入：{own:?}"
    );
    assert!(!own.certified, "{own:?}");
}
