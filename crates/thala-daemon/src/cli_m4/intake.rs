//! Intake gate controls (spec §5.7).

use std::collections::BTreeMap;
use std::path::Path;

use crate::cli::CliError;
use crate::config::DaemonConfig;
use thala_domain::release::DispatchGateReason;

/// `thala intake` arguments.
#[derive(Debug, clap::Args)]
pub(crate) struct IntakeArgs {
    #[command(subcommand)]
    command: IntakeCommand,
}

#[derive(Debug, clap::Subcommand)]
enum IntakeCommand {
    Open,
    Close,
}

/// Open intake by closing the durable `IntakeClosed` gate.
pub(crate) fn run(
    args: &IntakeArgs,
    config: &DaemonConfig,
    _environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    match args.command {
        IntakeCommand::Close => {
            let range = crate::cli::current_schema_range();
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
                "operator closed intake",
                true,
            )
            .map_err(|error| match error {
                thala_store::connection::StoreError::ReleaseSwitchInProgress => {
                    CliError::Rejected("維護中")
                }
                _ => CliError::Store,
            })?;
            Ok("intake 已關閉".to_owned())
        }
        IntakeCommand::Open => {
            let range = crate::cli::current_schema_range();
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
                thala_store::connection::StoreError::InvalidData(_) => {
                    CliError::Input("包絡閘門須經 trial envelope resume 覆核")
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
    #[test]
    fn close_is_idempotent_and_rejected_during_release_switch() {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("state.sqlite");
        let connection = thala_store::connection::open_path(&database).unwrap();
        let config = test_config(directory.path(), &database);
        let args = IntakeArgs {
            command: IntakeCommand::Close,
        };
        run(&args, &config, &BTreeMap::new()).unwrap();
        let before: (String, String, i64) = connection
            .query_row(
                "SELECT origin, detail, opened_seq FROM dispatch_gates WHERE closed_seq IS NULL",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        run(&args, &config, &BTreeMap::new()).unwrap();
        let after: (String, String, i64) = connection
            .query_row(
                "SELECT origin, detail, opened_seq FROM dispatch_gates WHERE closed_seq IS NULL",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(before, after);
        thala_store::write::set_dispatch_gate(
            &connection,
            DispatchGateReason::ReleaseSwitch,
            "test",
            "switch",
            true,
        )
        .unwrap();
        assert!(matches!(
            run(&args, &config, &BTreeMap::new()),
            Err(CliError::Rejected("維護中"))
        ));
    }

    #[test]
    fn close_rejects_new_claim_submission() {
        use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
        use thala_domain::ids::BudgetId;
        use thala_domain::projection::SubmitRecord;
        use thala_testkit::builders::ClaimFactsBuilder;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sqlite");
        let db = thala_store::connection::open_path(&path).unwrap();
        run(
            &IntakeArgs {
                command: IntakeCommand::Close,
            },
            &test_config(dir.path(), &path),
            &BTreeMap::new(),
        )
        .unwrap();
        let facts = ClaimFactsBuilder::development_m3().build();
        let record = SubmitRecord {
            claim: facts.claim.id.clone(),
            issue: None,
            repo: facts.claim.repo.to_string(),
            target_branch: facts.claim.target_branch.to_string(),
            spec: facts.spec.clone(),
            authorization: facts.authorization.clone(),
            budget: Budget::new(
                BudgetId::from("submit-budget"),
                BudgetScope::Claim,
                BudgetOwner::Claim(facts.claim.id.clone()),
                Units(20),
            )
            .unwrap(),
            workflow: facts.workflow.kind,
        };
        assert!(matches!(
            thala_store::write::submit_claim(&db, &record, &facts.workflow),
            Err(thala_store::connection::StoreError::IntakeClosed)
        ));
    }
}
