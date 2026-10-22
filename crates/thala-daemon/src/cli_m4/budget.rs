//! M4 CLI 子命令 `budget`。
//! 實作的包只改本檔；`mod.rs` 的 match 與 cli.rs 分派已寫定。

use std::collections::BTreeMap;
use std::path::Path;

use crate::cli::CliError;
use crate::config::DaemonConfig;
use thala_domain::budget::{
    api_budget_id, api_budget_provider, Budget, BudgetOwner, BudgetScope, Units,
};

/// `thala budget` 的參數。
#[derive(Debug, clap::Args)]
pub(crate) struct BudgetArgs {
    #[command(subcommand)]
    command: BudgetCommand,
}

#[derive(Debug, clap::Subcommand)]
enum BudgetCommand {
    /// 建立或檢視 pi API budget。
    Api(ApiBudgetArgs),
}

#[derive(Debug, clap::Args)]
struct ApiBudgetArgs {
    #[command(subcommand)]
    command: ApiBudgetCommand,
}

#[derive(Debug, clap::Subcommand)]
enum ApiBudgetCommand {
    /// 為 profile 追加下一版總上限。
    Create {
        #[arg(long)]
        profile: String,
        #[arg(long)]
        limit: u64,
    },
}

/// 執行 `thala budget`。
pub(crate) fn run(
    args: &BudgetArgs,
    config: &DaemonConfig,
    _environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    match &args.command {
        BudgetCommand::Api(api) => match &api.command {
            ApiBudgetCommand::Create { profile, limit } => {
                create_api_budget(config, profile, *limit)
            }
        },
    }
}

fn create_api_budget(config: &DaemonConfig, profile: &str, limit: u64) -> Result<String, CliError> {
    if profile.trim().is_empty() {
        return Err(CliError::Input("profile 不可為空"));
    }
    let connection = thala_store::connection::open_checked(
        Path::new(&config.paths.state_db),
        &crate::cli::current_schema_range(),
        true,
    )
    .map_err(|_| CliError::Store)?;
    let version = next_version(&connection, profile)?;
    let (consumed, overrun) = usage_totals(&connection, profile)?;
    let id = api_budget_id(profile, version);
    let budget = Budget::new(
        id,
        BudgetScope::Api,
        BudgetOwner::Api {
            provider: api_budget_provider(profile),
        },
        Units(limit),
    )
    .map_err(|_| CliError::Store)?;
    match thala_store::write::insert_budget(&connection, &budget) {
        Ok(()) => {}
        Err(thala_store::connection::StoreError::ReleaseSwitchInProgress) => {
            return Err(CliError::Rejected("維護中"));
        }
        Err(_) => return Err(CliError::Store),
    }
    Ok(render_api_budget_create(
        profile, version, limit, consumed, overrun,
    ))
}

fn next_version(connection: &rusqlite::Connection, profile: &str) -> Result<u32, CliError> {
    let provider = api_budget_provider(profile);
    let mut statement = connection
        .prepare(
            "SELECT budget_id FROM budgets
             WHERE scope = 'api' AND provider = ?1 AND unit_kind = 'kilo_tokens'",
        )
        .map_err(|_| CliError::Store)?;
    let ids = statement
        .query_map([provider], |row| row.get::<_, String>(0))
        .map_err(|_| CliError::Store)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| CliError::Store)?;
    drop(statement);
    let mut latest = 0_u32;
    for id in ids {
        if let Some(version) = budget_version(&id) {
            latest = latest.max(version);
        }
    }
    latest.checked_add(1).ok_or(CliError::Store)
}

fn usage_totals(connection: &rusqlite::Connection, profile: &str) -> Result<(u64, u64), CliError> {
    let provider = api_budget_provider(profile);
    let consumed: i64 = connection
        .query_row(
            "SELECT coalesce(sum(CASE kind WHEN 'reserve' THEN amount WHEN 'release' THEN -amount ELSE 0 END), 0)
             FROM budget_ledger WHERE budget_id IN (
               SELECT budget_id FROM budgets
               WHERE scope = 'api' AND provider = ?1 AND unit_kind = 'kilo_tokens'
             )",
            [provider],
            |row| row.get(0),
        )
        .map_err(|_| CliError::Store)?;
    let overrun: i64 = connection
        .query_row(
            "SELECT coalesce(sum(u.overrun_units), 0)
             FROM job_usage u JOIN job_api_reservations r USING(job_id, attempt)
             WHERE r.profile = ?1",
            [profile],
            |row| row.get(0),
        )
        .map_err(|_| CliError::Store)?;
    let consumed = u64::try_from(consumed.max(0)).map_err(|_| CliError::Store)?;
    let overrun = u64::try_from(overrun.max(0)).map_err(|_| CliError::Store)?;
    Ok((consumed, overrun))
}

fn budget_version(budget_id: &str) -> Option<u32> {
    let version = budget_id
        .rsplit_once(":v")
        .and_then(|(_, suffix)| suffix.parse::<u32>().ok())?;
    (version > 0).then_some(version)
}

fn render_api_budget_create(
    profile: &str,
    version: u32,
    limit: u64,
    consumed: u64,
    overrun: u64,
) -> String {
    let used = consumed.saturating_add(overrun);
    let remaining = limit.saturating_sub(consumed).saturating_sub(overrun);
    let mut text = format!("已用量（含 overrun）：{used}\n新上限：{limit}\n剩餘：{remaining}\n");
    if limit < used {
        text.push_str("警告：新上限低於已用量，剩餘為 0\n");
    }
    text.push_str(&format!("已建立 {}\n", api_budget_id(profile, version)));
    text
}

#[cfg(test)]
mod tests {
    use super::{
        render_api_budget_create, run, ApiBudgetArgs, ApiBudgetCommand, BudgetArgs, BudgetCommand,
    };
    use std::collections::BTreeMap;
    use thala_domain::release::DispatchGateReason;
    use thala_store::write::set_dispatch_gate;

    fn config(
        directory: &std::path::Path,
        database: &std::path::Path,
    ) -> crate::config::DaemonConfig {
        serde_json::from_value(serde_json::json!({
            "paths": {
                "state_dir": directory,
                "state_db": database,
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
            "toolchain_executables": {}
        }))
        .unwrap()
    }

    fn create(profile: &str, limit: u64) -> BudgetArgs {
        BudgetArgs {
            command: BudgetCommand::Api(ApiBudgetArgs {
                command: ApiBudgetCommand::Create {
                    profile: profile.to_owned(),
                    limit,
                },
            }),
        }
    }

    #[test]
    fn s12_api_budget_created_from_config_versioned_cli_warns_below_usage() {
        let equal = render_api_budget_create("p", 2, 150, 100, 50);
        assert!(equal.contains("已用量（含 overrun）：150"));
        assert!(equal.contains("新上限：150"));
        assert!(equal.contains("剩餘：0"));
        assert!(!equal.contains("警告"), "{equal}");
        assert!(equal.contains("已建立 api:pi:p:v2"));

        let below = render_api_budget_create("p", 3, 140, 100, 50);
        assert!(below.contains("剩餘：0"));
        assert!(
            below.contains("警告：新上限低於已用量，剩餘為 0"),
            "{below}"
        );

        let above = render_api_budget_create("p", 4, 200, 100, 50);
        assert!(above.contains("剩餘：50"));
        assert!(!above.contains("警告"), "{above}");
    }

    #[test]
    fn s17c_9_cli_writes_refused_during_release_switch() {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("state.db");
        let connection = thala_store::connection::open_path(&database).unwrap();
        let config = config(directory.path(), &database);
        set_dispatch_gate(
            &connection,
            DispatchGateReason::ReleaseSwitch,
            "test",
            "blocked",
            true,
        )
        .unwrap();
        let refused = run(&create("p", 1000), &config, &BTreeMap::new());
        assert!(
            matches!(refused, Err(crate::cli::CliError::Rejected("維護中"))),
            "{refused:?}"
        );
        let count: i64 = connection
            .query_row(
                "SELECT count(*) FROM budgets WHERE scope = 'api'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);

        set_dispatch_gate(
            &connection,
            DispatchGateReason::ReleaseSwitch,
            "test",
            "closed",
            false,
        )
        .unwrap();
        drop(connection);
        let created = run(&create("p", 1000), &config, &BTreeMap::new()).unwrap();
        assert!(created.contains("已建立 api:pi:p:v1"), "{created}");
        assert!(created.contains("已用量（含 overrun）：0"), "{created}");
        assert!(created.contains("剩餘：1000"), "{created}");
        let connection = thala_store::connection::open_path(&database).unwrap();
        connection
            .execute(
                "INSERT INTO budget_ledger(entry_id, budget_id, reservation_id, kind, amount, seq)
                 VALUES ('reserve-p', 'api:pi:p:v1', 'r-p', 'reserve', 500, 1)",
                [],
            )
            .unwrap();
        drop(connection);
        let warned = run(&create("p", 100), &config, &BTreeMap::new()).unwrap();
        assert!(warned.contains("已用量（含 overrun）：500"), "{warned}");
        assert!(
            warned.contains("警告：新上限低於已用量，剩餘為 0"),
            "{warned}"
        );
        assert!(warned.contains("已建立 api:pi:p:v2"), "{warned}");
        let connection = thala_store::connection::open_path(&database).unwrap();
        let (limit, remaining_rows): (i64, i64) = connection
            .query_row(
                "SELECT limit_units, (SELECT count(*) FROM budgets WHERE budget_id = 'api:pi:p:v2')
                 FROM budgets WHERE budget_id = 'api:pi:p:v2'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((limit, remaining_rows), (100, 1));

        let empty = run(&create("  ", 1), &config, &BTreeMap::new());
        assert!(matches!(
            empty,
            Err(crate::cli::CliError::Input("profile 不可為空"))
        ));
    }
}
