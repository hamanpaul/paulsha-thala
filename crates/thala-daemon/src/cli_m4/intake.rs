//! Intake gate controls (spec §5.7).

use std::collections::BTreeMap;
use std::path::Path;

use crate::cli::CliError;
use crate::config::DaemonConfig;
use thala_domain::release::{DispatchGateReason, SchemaRangeRecord};

/// `thala intake` arguments.
#[derive(Debug, clap::Args)]
pub(crate) struct IntakeArgs {
    #[command(subcommand)]
    command: IntakeCommand,
}

#[derive(Debug, clap::Subcommand)]
enum IntakeCommand {
    Open,
}

/// Open intake by closing the durable `IntakeClosed` gate.
pub(crate) fn run(
    args: &IntakeArgs,
    config: &DaemonConfig,
    _environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    match args.command {
        IntakeCommand::Open => {
            let range = SchemaRangeRecord {
                readable_min: 5,
                readable_max: 5,
                writable_min: 5,
                writable_max: 5,
                migrates_to: None,
            };
            let connection = thala_store::connection::open_checked(
                Path::new(&config.paths.state_db),
                &range,
                true,
            )
            .map_err(|_| CliError::Store)?;
            thala_store::write::set_dispatch_gate_checked(
                &connection,
                DispatchGateReason::IntakeClosed,
                "operator",
                "operator opened intake",
                false,
            )
            .map_err(|error| match error {
                thala_store::connection::StoreError::ReleaseSwitchInProgress => {
                    CliError::Rejected("維護中")
                }
                _ => CliError::Store,
            })?;
            Ok("intake 已開放".to_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use thala_domain::release::DispatchGateReason;

    fn test_config(root: &Path, database: &Path) -> DaemonConfig {
        let root = root.to_string_lossy().into_owned();
        let database = database.to_string_lossy().into_owned();
        serde_json::from_value(serde_json::json!({
            "paths": {
                "state_dir": root,
                "state_db": database,
                "runtime_root": root,
                "worktree_root": root,
                "isolation_root": root,
                "job_home_root": root,
                "skill_mount_root": root,
                "skills_root": root,
                "skill_cache_root": root,
                "credential_source_home": root,
                "monitor_endpoint": root
            },
            "repo_dir": root,
            "harness_tables": [],
            "persona_uids": {},
            "core_uid": null,
            "same_uid_execution_enabled": false,
            "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 3600,
            "job_timeout_secs": {},
            "gate_timeout_secs": 1,
            "straggler_grace_secs": 1,
            "kill_grace_secs": 1,
            "retention_secs": 1,
            "tick_interval_ms": 10,
            "worktree_capacity": 1,
            "job_git_identity": ["Test", "test@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {},
            "toolchain_executables": {}
        }))
        .expect("deserialize minimal daemon config")
    }

    #[test]
    fn s17c_9_intake_open_refused_during_release_switch() {
        let directory = tempfile::tempdir().expect("tempdir");
        let database = directory.path().join("state.sqlite");
        let connection = thala_store::connection::open_path(&database).expect("open database");
        thala_store::write::set_dispatch_gate(
            &connection,
            DispatchGateReason::ReleaseSwitch,
            "promotion",
            "switching release",
            true,
        )
        .expect("persist release switch gate");
        drop(connection);

        let error = run(
            &IntakeArgs {
                command: IntakeCommand::Open,
            },
            &test_config(directory.path(), &database),
            &BTreeMap::new(),
        )
        .expect_err("intake open must be refused during ReleaseSwitch");
        assert!(matches!(error, CliError::Rejected("維護中")));

        let connection = thala_store::connection::open_path(&database).expect("reopen database");
        let gate_count: i64 = connection
            .query_row("SELECT count(*) FROM dispatch_gates", [], |row| row.get(0))
            .expect("count gates");
        assert_eq!(gate_count, 1, "intake open must not close any gate");
    }
}
