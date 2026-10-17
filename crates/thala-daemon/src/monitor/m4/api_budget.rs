//! API budget、成本與 fallback 的 monitor 讀取呈現。
//!
//! 查詢已經在 snapshot transaction 裡。這裡只做 prepare／query，不再開交易，
//! 也不呼叫會 `unchecked_transaction` 的 facts 載入。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::OptionalExtension;
use thala_domain::authorization::{AgentModel, Authorization};
use thala_domain::budget::{pi_dispatchable_remaining, Units};
use thala_domain::projection::{
    ClaimStatusView, DoctorEntry, DoctorKind, MonitorReply, RuntimeStatusView,
};
use thala_domain::release::ApiBudgetStatusView;
use thala_domain::resource::{
    fallback_trace, merge_quota_windows, ResourceFacts, SubscriptionAvailability,
};
use thala_domain::snapshot::SnapshotBody;

const DEFAULT_WEEKLY_TTL_SECS: u64 = 21_600;

#[derive(Clone)]
struct ProfileReserve {
    profile: String,
    models: Vec<String>,
    reserve: Units,
}

#[derive(Clone)]
struct ConfiguredApiBudget {
    profiles: Vec<ProfileReserve>,
    weekly_ttl_secs: u64,
}

static API_BUDGETS: OnceLock<Mutex<BTreeMap<PathBuf, ConfiguredApiBudget>>> = OnceLock::new();

pub(crate) fn configure(config: &crate::config::DaemonConfig) {
    let mut configs = API_BUDGETS
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let path = PathBuf::from(&config.paths.state_dir);
    let profiles = config
        .api_profiles
        .iter()
        .filter(|profile| !profile.profile.is_empty())
        .map(|profile| ProfileReserve {
            profile: profile.profile.clone(),
            models: profile.models.clone(),
            reserve: profile.reserve_units_per_job,
        })
        .collect::<Vec<_>>();
    if profiles.is_empty() {
        configs.remove(&path);
    } else {
        configs.insert(
            path,
            ConfiguredApiBudget {
                profiles,
                weekly_ttl_secs: config.weekly_quota_ttl_secs,
            },
        );
    }
}

/// 在呼叫端既有的 SQLite 讀取 snapshot 內補 API budget、成本與 fallback。
pub(crate) fn augment_status(
    mut reply: MonitorReply,
    connection: &rusqlite::Connection,
    state_dir: &Path,
) -> MonitorReply {
    match &mut reply {
        MonitorReply::Status(status) => {
            if let Err(error) = fill_runtime_budgets(&mut status.runtime, connection) {
                eprintln!("API budget 狀態無法載入：{error}");
            }
            fill_claim_budget_views(&mut status.claims, connection, state_dir);
        }
        MonitorReply::RuntimeStatus(status) => {
            if let Err(error) = fill_runtime_budgets(status, connection) {
                eprintln!("API budget 狀態無法載入：{error}");
            }
        }
        MonitorReply::Doctor(view) => match doctor_entries(connection, state_dir) {
            Ok(entries) => view.entries.extend(entries),
            Err(error) => eprintln!("API budget doctor 無法載入：{error}"),
        },
        _ => {}
    }
    reply
}

fn configured_profiles(state_dir: &Path) -> Option<ConfiguredApiBudget> {
    let configs = API_BUDGETS.get()?;
    let guard = configs
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let configured = guard.get(state_dir)?;
    if configured.profiles.is_empty() {
        None
    } else {
        Some(configured.clone())
    }
}

fn fill_runtime_budgets(
    status: &mut RuntimeStatusView,
    connection: &rusqlite::Connection,
) -> Result<(), thala_store::connection::StoreError> {
    status.api_budgets = load_api_budget_views(connection)?;
    Ok(())
}

fn fill_claim_budget_views(
    claims: &mut [ClaimStatusView],
    connection: &rusqlite::Connection,
    state_dir: &Path,
) {
    let configured = configured_profiles(state_dir);
    let ttl = configured
        .as_ref()
        .map_or(DEFAULT_WEEKLY_TTL_SECS, |config| config.weekly_ttl_secs);
    let now = unix_now();
    let subscriptions = match merged_subscriptions(connection, now, ttl) {
        Ok(subscriptions) => Some(subscriptions),
        Err(error) => {
            eprintln!("fallback 訂閱觀測無法載入：{error}");
            None
        }
    };
    let remaining = match dispatchable_remaining(connection, configured.as_ref()) {
        Ok(remaining) => remaining,
        Err(error) => {
            eprintln!("API budget 剩餘無法載入：{error}");
            Units(0)
        }
    };
    for claim in claims.iter_mut() {
        match thala_store::facts::load_cost_view(connection, &claim.claim) {
            Ok(cost) => claim.cost = Some(cost),
            Err(error) => eprintln!("成本視圖無法載入：{error}"),
        }
        let Some(subscriptions) = subscriptions.as_deref() else {
            continue;
        };
        match fallback_for_claim(
            connection,
            &claim.claim,
            subscriptions,
            remaining,
            configured.as_ref(),
        ) {
            Ok(Some(trace)) => claim.fallback = Some(trace),
            Ok(None) => {}
            Err(error) => eprintln!("fallback trace 無法載入：{error}"),
        }
    }
}

fn doctor_entries(
    connection: &rusqlite::Connection,
    state_dir: &Path,
) -> Result<Vec<DoctorEntry>, thala_store::connection::StoreError> {
    let Some(configured) = configured_profiles(state_dir) else {
        return Ok(Vec::new());
    };
    let views = load_api_budget_views(connection)?;
    let mut entries = Vec::new();
    for profile in &configured.profiles {
        let Some(view) = views.iter().find(|view| view.profile == profile.profile) else {
            continue;
        };
        if pi_dispatchable_remaining(view.remaining, profile.reserve).0 == 0 {
            entries.push(DoctorEntry {
                kind: DoctorKind::ApiBudgetExhausted,
                claim: None,
                job: None,
                detail: format!("API budget 不足：profile {}", profile.profile),
            });
        }
    }
    Ok(entries)
}

fn fallback_for_claim(
    connection: &rusqlite::Connection,
    claim: &thala_domain::ids::ClaimId,
    subscriptions: &[SubscriptionAvailability],
    api_budget_remaining: Units,
    configured: Option<&ConfiguredApiBudget>,
) -> Result<Option<thala_domain::resource::FallbackTrace>, thala_store::connection::StoreError> {
    let json: Option<String> = connection
        .query_row(
            "SELECT content_json FROM authorization WHERE claim_id = ?1 ORDER BY version DESC LIMIT 1",
            [claim.as_ref()],
            |row| row.get(0),
        )
        .optional()?;
    let Some(json) = json else {
        return Ok(None);
    };
    let authorization: Authorization = serde_json::from_str(&json)?;
    let resources = ResourceFacts {
        subscriptions: subscriptions.to_vec(),
        api_budget_remaining,
        running_jobs_global: 0,
        running_jobs_per_subscription: BTreeMap::new(),
        workspace_capacity: 0,
        subscription_reservations: Vec::new(),
    };
    Ok(Some(fallback_trace(
        &authorization.allowed_agent_models,
        &resources,
        authorization.api_fallback,
        api_estimate(configured, &authorization.allowed_agent_models),
    )))
}

fn dispatchable_remaining(
    connection: &rusqlite::Connection,
    configured: Option<&ConfiguredApiBudget>,
) -> Result<Units, thala_store::connection::StoreError> {
    let raw = thala_store::facts::load_api_budget_remaining_by_profile(connection)?;
    let Some(configured) = configured else {
        return Ok(Units(raw.values().fold(0_u64, |total, remaining| {
            total.saturating_add(remaining.0)
        })));
    };
    Ok(Units(configured.profiles.iter().fold(
        0_u64,
        |total, profile| {
            let remaining = raw.get(&profile.profile).copied().unwrap_or(Units(0));
            total.saturating_add(pi_dispatchable_remaining(remaining, profile.reserve).0)
        },
    )))
}

fn api_estimate(configured: Option<&ConfiguredApiBudget>, order: &[AgentModel]) -> Units {
    let Some(configured) = configured else {
        return Units(1);
    };
    for model in order {
        if model.harness != "pi" {
            continue;
        }
        if let Some(profile) = configured.profiles.iter().find(|profile| {
            profile
                .models
                .iter()
                .any(|candidate| candidate == &model.model)
        }) {
            return profile.reserve;
        }
    }
    configured
        .profiles
        .first()
        .map_or(Units(1), |profile| profile.reserve)
}

fn load_api_budget_views(
    connection: &rusqlite::Connection,
) -> Result<Vec<ApiBudgetStatusView>, thala_store::connection::StoreError> {
    use thala_domain::budget::api_profile_remaining;
    use thala_domain::ids::BudgetId;

    let mut statement = connection.prepare(
        "SELECT provider, budget_id, limit_units FROM budgets
         WHERE scope = 'api' AND provider LIKE 'pi:%' AND unit_kind = 'kilo_tokens'
         ORDER BY provider, budget_id",
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    drop(statement);

    let mut profiles: BTreeMap<String, (u32, String, u64)> = BTreeMap::new();
    for (provider, budget_id, limit) in rows {
        let Some(profile) = provider.strip_prefix("pi:") else {
            continue;
        };
        let Some(version) = budget_version(&budget_id) else {
            eprintln!("忽略格式錯誤的 API budget id：{budget_id}");
            continue;
        };
        let limit = u64::try_from(limit).map_err(|_| {
            thala_store::connection::StoreError::InvalidData("API budget limit 為負值".into())
        })?;
        let replace = match profiles.get(profile) {
            None => true,
            Some((current, _, _)) => version > *current,
        };
        if replace {
            profiles.insert(profile.to_owned(), (version, budget_id, limit));
        }
    }

    let mut views = Vec::new();
    for (profile, (_, budget_id, limit)) in profiles {
        let (reserved, settled, consumed) = ledger_totals(connection, &profile)?;
        let overrun = overrun_total(connection, &profile)?;
        views.push(ApiBudgetStatusView {
            profile,
            budget: BudgetId::from(budget_id),
            limit: Units(limit),
            reserved: Units(reserved),
            settled: Units(settled),
            overrun: Units(overrun),
            remaining: api_profile_remaining(Units(limit), Units(consumed), Units(overrun)),
        });
    }
    Ok(views)
}

fn ledger_totals(
    connection: &rusqlite::Connection,
    profile: &str,
) -> Result<(u64, u64, u64), thala_store::connection::StoreError> {
    let provider = thala_domain::budget::api_budget_provider(profile);
    let (reserve, settle, release): (i64, i64, i64) = connection.query_row(
        "SELECT
            coalesce(sum(CASE kind WHEN 'reserve' THEN amount ELSE 0 END), 0),
            coalesce(sum(CASE kind WHEN 'settle' THEN amount ELSE 0 END), 0),
            coalesce(sum(CASE kind WHEN 'release' THEN amount ELSE 0 END), 0)
         FROM budget_ledger WHERE budget_id IN (
           SELECT budget_id FROM budgets
           WHERE scope = 'api' AND provider = ?1 AND unit_kind = 'kilo_tokens'
         )",
        [provider],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let reserve = nonneg(reserve, "API reserve")?;
    let settle = nonneg(settle, "API settle")?;
    let release = nonneg(release, "API release")?;
    let reserved = reserve.saturating_sub(settle).saturating_sub(release);
    let consumed = reserve.saturating_sub(release);
    Ok((reserved, settle, consumed))
}

fn overrun_total(
    connection: &rusqlite::Connection,
    profile: &str,
) -> Result<u64, thala_store::connection::StoreError> {
    let overrun: i64 = connection.query_row(
        "SELECT coalesce(sum(u.overrun_units), 0)
         FROM job_usage u JOIN job_api_reservations r USING(job_id, attempt)
         WHERE r.profile = ?1",
        [profile],
        |row| row.get(0),
    )?;
    nonneg(overrun, "API overrun")
}

fn nonneg(value: i64, label: &str) -> Result<u64, thala_store::connection::StoreError> {
    u64::try_from(value.max(0))
        .map_err(|_| thala_store::connection::StoreError::InvalidData(format!("{label} 超出範圍")))
}

fn budget_version(budget_id: &str) -> Option<u32> {
    let version = budget_id
        .rsplit_once(":v")
        .and_then(|(_, suffix)| suffix.parse::<u32>().ok())?;
    (version > 0).then_some(version)
}

fn merged_subscriptions(
    connection: &rusqlite::Connection,
    now: u64,
    weekly_ttl_secs: u64,
) -> Result<Vec<SubscriptionAvailability>, thala_store::connection::StoreError> {
    let mut statement = connection.prepare(
        "SELECT snapshot_id FROM snapshots
         WHERE kind = 'quota' AND NOT EXISTS (
           SELECT 1 FROM isolated_snapshots i WHERE i.snapshot_id = snapshots.snapshot_id
         )
         ORDER BY observed_seq, snapshot_id",
    )?;
    let ids = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(statement);
    let mut quotas = BTreeMap::<(String, AgentModel), SubscriptionAvailability>::new();
    for id in ids {
        let snapshot = thala_store::facts::load_snapshot(
            connection,
            &thala_domain::ids::SnapshotId::from(id),
        )?;
        if let SnapshotBody::Quota(value) = snapshot.body {
            quotas.insert(
                (value.subscription.clone(), value.agent_model.clone()),
                value,
            );
        }
    }
    Ok(quotas
        .into_values()
        .map(|stored| merge_quota_windows(&stored, &[], now, weekly_ttl_secs))
        .collect())
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

#[cfg(test)]
mod tests {
    use super::{configure, doctor_entries};
    use thala_domain::authorization::ApiFallback;
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
    use thala_domain::ids::{BudgetId, Seq};
    use thala_domain::projection::{
        DoctorKind, MonitorQuery, MonitorReply, NextStepView, WorkflowProgress,
    };
    use thala_domain::resource::AvailabilityDecision;
    use thala_domain::resource::SubscriptionAvailability;
    use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
    use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

    fn daemon_config(directory: &std::path::Path, reserve: u64) -> crate::config::DaemonConfig {
        serde_json::from_value(serde_json::json!({
            "paths": {
                "state_dir": directory,
                "state_db": directory.join("state.db"),
                "runtime_root": directory,
                "worktree_root": directory,
                "isolation_root": directory,
                "job_home_root": directory,
                "skill_mount_root": directory,
                "skills_root": directory,
                "skill_cache_root": directory,
                "credential_source_home": directory,
                "monitor_endpoint": directory.join("monitor.sock")
            },
            "repo_dir": directory,
            "harness_tables": [],
            "harness_executables": {},
            "persona_uids": {},
            "core_uid": null,
            "same_uid_execution_enabled": true,
            "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 1,
            "job_timeout_secs": {},
            "gate_timeout_secs": 1,
            "straggler_grace_secs": 1,
            "kill_grace_secs": 1,
            "retention_secs": 1,
            "tick_interval_ms": 1,
            "worktree_capacity": 1,
            "job_git_identity": ["test", "test@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {},
            "toolchain_executables": {},
            "api_profiles": [{
                "profile": "p",
                "endpoint": "azure_open_ai",
                "base_url": "https://example.invalid",
                "models": ["model"],
                "key_file": "key",
                "unit_kind": "kilo_tokens",
                "reserve_units_per_job": reserve,
                "budget_version": 1
            }]
        }))
        .unwrap()
    }

    fn insert_api_budget(connection: &rusqlite::Connection, limit: u64) {
        let budget = Budget::new(
            BudgetId::from("api:pi:p:v1"),
            BudgetScope::Api,
            BudgetOwner::Api {
                provider: "pi:p".into(),
            },
            Units(limit),
        )
        .unwrap();
        thala_store::write::insert_budget(connection, &budget).unwrap();
    }

    #[test]
    fn s17_2_pi_refused_when_api_budget_insufficient() {
        let directory = tempfile::tempdir().unwrap();
        let connection = thala_store::connection::open_in_memory().unwrap();
        insert_api_budget(&connection, 40);
        configure(&daemon_config(directory.path(), 100));
        let entries = doctor_entries(&connection, directory.path()).unwrap();
        assert!(
            entries.iter().any(|entry| {
                entry.kind == DoctorKind::ApiBudgetExhausted
                    && entry.detail == "API budget 不足：profile p"
            }),
            "{entries:?}"
        );

        let reply = crate::monitor::server::query(
            &connection,
            &MonitorQuery::Doctor,
            directory.path(),
            directory.path(),
        );
        let MonitorReply::Doctor(view) = reply else {
            panic!("doctor query returned {reply:?}");
        };
        assert!(view.entries.iter().any(|entry| {
            entry.kind == DoctorKind::ApiBudgetExhausted
                && entry.detail == "API budget 不足：profile p"
        }));

        let bare = tempfile::tempdir().unwrap();
        let unconfigured = doctor_entries(&connection, bare.path()).unwrap();
        assert!(
            unconfigured
                .iter()
                .all(|entry| entry.kind != DoctorKind::ApiBudgetExhausted),
            "未 configure 不覆寫 doctor"
        );
    }

    #[test]
    fn s17_1_fallback_trace_explains_skip_and_pi() {
        let directory = tempfile::tempdir().unwrap();
        let connection = thala_store::connection::open_in_memory().unwrap();
        let facts = ClaimFactsBuilder::development_m3().build();
        write_claim_facts_fixture(&connection, &facts).unwrap();
        let now = super::unix_now();
        let weekly = thala_domain::authorization::AgentModel {
            harness: "claude".into(),
            model: "opus".into(),
        };
        let five_hour = thala_domain::authorization::AgentModel {
            harness: "claude".into(),
            model: "sonnet".into(),
        };
        let logged_out = thala_domain::authorization::AgentModel {
            harness: "codex".into(),
            model: "gpt".into(),
        };
        let pi = thala_domain::authorization::AgentModel {
            harness: "pi".into(),
            model: "model".into(),
        };
        let mut authorization = facts.authorization.clone();
        authorization.version = 2;
        authorization.api_fallback = ApiFallback::AllowedAfterSubscriptions;
        authorization.allowed_agent_models = vec![
            weekly.clone(),
            five_hour.clone(),
            logged_out.clone(),
            pi.clone(),
        ];
        thala_store::write::insert_authorization_version(
            &connection,
            &facts.claim.id,
            2,
            &authorization,
        )
        .unwrap();
        insert_quota(&connection, "claude", &weekly, Some(7), false, true, now);
        insert_quota(&connection, "claude", &five_hour, Some(80), true, true, now);
        insert_quota(
            &connection,
            "codex",
            &logged_out,
            Some(90),
            false,
            false,
            now,
        );
        insert_api_budget(&connection, 1_000);
        thala_store::write::persist_derived_view(
            &connection,
            &thala_domain::projection::DerivedViewRecord {
                claim: facts.claim.id.clone(),
                facts_seq: Seq(1),
                rendered: NextStepView {
                    actions: Vec::new(),
                    action_attempts: Vec::new(),
                },
                questions: Vec::new(),
                progress: WorkflowProgress::Criteria {
                    satisfied: 0,
                    total: 0,
                },
                closed: false,
                derived_unix: now,
            },
        )
        .unwrap();
        configure(&daemon_config(directory.path(), 100));
        let reply = crate::monitor::server::query(
            &connection,
            &MonitorQuery::Status { claim: None },
            directory.path(),
            directory.path(),
        );
        let MonitorReply::Status(status) = reply else {
            panic!("status query returned {reply:?}");
        };
        let claim = status
            .claims
            .iter()
            .find(|claim| claim.claim == facts.claim.id)
            .expect("claim status");
        let trace = claim.fallback.as_ref().expect("fallback trace");
        assert_eq!(trace.skipped.len(), 3);
        assert_eq!(trace.skipped[0].decision, AvailabilityDecision::SkipToNext);
        assert_eq!(
            trace.skipped[1].decision,
            AvailabilityDecision::TemporarilyUnavailable
        );
        assert_eq!(
            trace.skipped[2].decision,
            AvailabilityDecision::UnavailableDoctor
        );
        assert_eq!(trace.selected.as_ref(), Some(&pi));
        assert!(trace.entered_api);
        assert!(claim.cost.is_some());
        assert!(status
            .runtime
            .api_budgets
            .iter()
            .any(|budget| budget.profile == "p" && budget.limit == Units(1_000)));
    }

    fn insert_quota(
        connection: &rusqlite::Connection,
        subscription: &str,
        model: &thala_domain::authorization::AgentModel,
        weekly_remaining_pct: Option<u8>,
        five_hour_exhausted: bool,
        credential_ok: bool,
        now: u64,
    ) {
        let quota = SubscriptionAvailability {
            subscription: subscription.to_owned(),
            agent_model: model.clone(),
            weekly_remaining_pct,
            five_hour_exhausted,
            rate_limited_retry_after_secs: None,
            credential_ok,
            cli_present: true,
            weekly_reset_unix: Some(now.saturating_add(100_000)),
            five_hour_reset_unix: Some(now.saturating_add(10_000)),
            observed_unix: Some(now),
            valid_until_unix: None,
            weekly_observed_unix: Some(now),
            five_hour_observed_unix: Some(now),
        };
        let snapshot =
            Snapshot::new(SnapshotKind::Quota, Seq(now), SnapshotBody::Quota(quota)).unwrap();
        thala_store::write::insert_snapshot(connection, &snapshot).unwrap();
    }
}
