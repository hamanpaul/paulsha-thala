//! M4 CLI 子命令 `forge`（規格 §13.3 預切檔）。WP0b：參數與執行函式皆為 stub。
//! 實作的包只改本檔；`mod.rs` 的 match 與 cli.rs 分派已寫定。

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::cli::CliError;
use crate::config::DaemonConfig;
use thala_domain::forge::ExternalApiBudgetFacts;

/// `thala forge` 的參數（WP0b：尚無欄位）。
#[derive(Debug, clap::Args)]
pub(crate) struct ForgeArgs {}

/// 顯示 forge 的本機持久狀態；不會觸發外部 refresh。
pub(crate) fn run(
    _args: &ForgeArgs,
    config: &DaemonConfig,
    _environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    let Some(access) = config.forge.as_ref() else {
        return Ok(render_status(None, 0));
    };
    let connection = thala_store::connection::open_checked(
        Path::new(&config.paths.state_db),
        &crate::cli::current_schema_range(),
        false,
    )
    .map_err(|_| CliError::Store)?;
    let pending = thala_store::facts::load_forge_refresh_requests(&connection, true)
        .map_err(|_| CliError::Store)?
        .len();
    let budget = thala_store::facts::load_external_api_budget(
        &connection,
        unix_now(),
        access.hourly_request_limit,
        3_600,
    )
    .map_err(|_| CliError::Store)?;
    Ok(render_status(Some(&budget), pending))
}

fn render_status(budget: Option<&ExternalApiBudgetFacts>, pending: usize) -> String {
    match budget {
        None => format!("forge: disabled\npending requests: {pending}"),
        Some(budget) => format!(
            "forge: enabled\nwindow requests: {}/{}\nbackoff until: {}\npending requests: {pending}",
            budget.used_requests,
            budget.limit_requests,
            budget
                .backoff_until_unix
                .map_or_else(|| "none".into(), |until| until.to_string())
        ),
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

#[cfg(test)]
mod tests {
    use super::render_status;

    #[test]
    fn forge_status_without_configuration_is_explicitly_disabled() {
        assert_eq!(
            render_status(None, 0),
            "forge: disabled\npending requests: 0"
        );
    }

    #[cfg(unix)]
    #[test]
    fn forge_status_opens_an_existing_database_read_only() {
        use std::os::unix::fs::PermissionsExt;

        use super::{run, ForgeArgs};

        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("state.db");
        drop(thala_store::connection::open_for_migration(&database, None, None).unwrap());
        let mut permissions = std::fs::metadata(&database).unwrap().permissions();
        permissions.set_mode(0o400);
        std::fs::set_permissions(&database, permissions).unwrap();
        let config: crate::config::DaemonConfig = serde_json::from_value(serde_json::json!({
            "paths": {
                "state_dir": directory.path(),
                "state_db": database,
                "runtime_root": "/tmp/runtime",
                "worktree_root": "/tmp/worktree",
                "isolation_root": "/tmp/isolation",
                "job_home_root": "/tmp/home",
                "skill_mount_root": "/tmp/skill-mount",
                "skills_root": "/tmp/skills",
                "skill_cache_root": "/tmp/skill-cache",
                "credential_source_home": "/tmp/credentials",
                "monitor_endpoint": "/tmp/monitor.sock"
            },
            "repo_dir": "/tmp/repo",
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
            "forge": {
                "repo_slug": "example/thala",
                "token_file": "forge/token",
                "hourly_request_limit": 5,
                "periodic_secs": 600
            }
        }))
        .unwrap();

        assert!(run(&ForgeArgs {}, &config, &Default::default()).is_ok());
    }
}
