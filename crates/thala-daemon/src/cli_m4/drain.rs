//! Durable dispatch drain controls (spec §5.7).

use std::collections::BTreeMap;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use crate::cli::CliError;
use crate::config::DaemonConfig;
use clap::ValueEnum;
use rusqlite::OptionalExtension;
use thala_domain::release::{DispatchGateReason, DispatchGateRecord};
use thala_store::connection::{open_checked, StoreConnectionReceipt};

/// `thala drain` flags and the read-only status subcommand.
#[derive(Debug, clap::Args)]
pub(crate) struct DrainArgs {
    #[arg(long, value_enum)]
    reason: Option<DrainReason>,
    #[arg(long)]
    wait: bool,
    #[arg(long, value_name = "SECS")]
    timeout: Option<u64>,
    #[arg(long, conflicts_with = "wait")]
    reopen: bool,
    #[arg(long, requires = "reopen")]
    expect_seq: Option<i64>,
    #[command(subcommand)]
    command: Option<DrainCommand>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum DrainReason {
    Upgrade,
    Release,
    Operator,
    HostDisk,
    Down,
}

impl DrainReason {
    fn gate(self) -> DispatchGateReason {
        match self {
            Self::HostDisk => DispatchGateReason::HostDiskLow,
            Self::Upgrade | Self::Release | Self::Operator | Self::Down => {
                DispatchGateReason::Drain
            }
        }
    }

    fn tag(self) -> &'static str {
        match self {
            Self::Upgrade => "upgrade",
            Self::Release => "release",
            Self::Operator => "operator",
            Self::HostDisk => "host-disk",
            Self::Down => "down",
        }
    }
}

#[derive(Debug, clap::Subcommand)]
enum DrainCommand {
    Status {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, serde::Serialize)]
struct DrainStatus {
    active_jobs: u64,
    pending_git_operations: u64,
    gates: Vec<DispatchGateRecord>,
}

/// Run `thala drain`, `thala drain status`, or `thala drain --reopen`.
pub(crate) fn run(
    args: &DrainArgs,
    config: &DaemonConfig,
    _environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    if let Some(DrainCommand::Status { json }) = args.command {
        if args.reason.is_some()
            || args.wait
            || args.reopen
            || args.expect_seq.is_some()
            || args.timeout.is_some()
        {
            return Err(CliError::Input("drain status 不可搭配其他 drain 旗標"));
        }
        let connection = open_database(config)?;
        let status = drain_status(&connection)?;
        return if json {
            serde_json::to_string_pretty(&status).map_err(|_| CliError::Store)
        } else {
            Ok(render_status(&status))
        };
    }
    if args.command.is_some() {
        return Err(CliError::Input("未知的 drain 子命令"));
    }
    if args.timeout.is_some() && !args.wait {
        return Err(CliError::Input("--timeout 只能搭配 --wait"));
    }

    if args.expect_seq.is_some()
        && (!args.reopen || !matches!(args.reason, None | Some(DrainReason::Operator)))
    {
        return Err(CliError::Input("--expect-seq 僅可搭配預設 operator 重開"));
    }
    let reason = args.reason.unwrap_or(DrainReason::Operator);
    let connection = open_database(config)?;
    if args.reopen {
        ensure_reopen_ready(config, &connection)?;
        match reason {
            DrainReason::Down => {
                thala_store::write::close_dispatch_gate_origin(
                    &connection,
                    DispatchGateReason::Drain,
                    "down",
                    true,
                )
                .map_err(map_gate_error)?;
            }
            DrainReason::HostDisk => {
                thala_store::write::set_dispatch_gate_checked(
                    &connection,
                    DispatchGateReason::HostDiskLow,
                    "operator",
                    "operator reopen",
                    false,
                )
                .map_err(map_gate_error)?;
            }
            DrainReason::Operator if args.expect_seq.is_some() => {
                thala_store::write::close_drain_gate_checked_seq(
                    &connection,
                    args.expect_seq.unwrap(),
                )
                .map_err(|error| match error {
                    thala_store::connection::StoreError::InvalidData(message)
                        if message == "gate 身分不符" =>
                    {
                        CliError::Rejected("gate 身分不符")
                    }
                    thala_store::connection::StoreError::InvalidData(message)
                        if message.contains("trial envelope") =>
                    {
                        CliError::Input("包絡閘門須經 trial envelope resume 覆核")
                    }
                    thala_store::connection::StoreError::InvalidData(message)
                        if message.contains("origin=down") =>
                    {
                        CliError::Input("origin=down 的 Drain gate 必須以 --reason down 重開")
                    }
                    other => map_gate_error(other),
                })?;
            }
            DrainReason::Operator => {
                let origin: Option<String> = connection
                    .query_row(
                        "SELECT origin FROM dispatch_gates
                         WHERE reason = 'drain' AND closed_seq IS NULL",
                        [],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|_| CliError::Store)?;
                if origin.as_deref() == Some("trial_envelope") {
                    return Err(CliError::Input("包絡閘門須經 trial envelope resume 覆核"));
                }
                if origin.as_deref() == Some("down") {
                    return Err(CliError::Input(
                        "origin=down 的 Drain gate 必須以 --reason down 重開",
                    ));
                }
                thala_store::write::close_dispatch_gate_origin(
                    &connection,
                    DispatchGateReason::Drain,
                    origin.as_deref().unwrap_or(""),
                    true,
                )
                .map_err(map_gate_error)?;
            }
            DrainReason::Upgrade | DrainReason::Release => {
                return Err(CliError::Input(
                    "--reopen 僅接受 --reason host-disk 或 down",
                ))
            }
        }
        return Ok("已重新開放派工".to_owned());
    }

    let origin = reason.tag();
    let mut detail = format!("reason={origin}");
    if matches!(reason, DrainReason::Down) {
        let runtime = thala_store::facts::load_runtime_instance(&connection)
            .map_err(|_| CliError::Store)?
            .ok_or(CliError::Rejected("runtime instance 尚未就緒"))?;
        detail.push_str(&format!(
            ";runtime_instance_id={}",
            runtime.runtime_instance_id
        ));
    }
    let opened_seq = thala_store::write::set_dispatch_gate_checked_opened(
        &connection,
        reason.gate(),
        origin,
        &detail,
        true,
    )
    .map_err(map_gate_error)?;

    let opened = opened_seq.is_some();
    let sequence_line = opened_seq.map_or_else(String::new, |seq| format!("opened_seq={seq}\n"));
    if !args.wait {
        return Ok(format!(
            "opened={opened}\n{sequence_line}排空閘門：{origin}"
        ));
    }

    let started = Instant::now();
    loop {
        let status = drain_status(&connection)?;
        if status.active_jobs == 0 && status.pending_git_operations == 0 {
            return Ok(format!(
                "opened={opened}\n{sequence_line}排空完成：active_jobs=0、pending_git_operations=0"
            ));
        }
        if args
            .timeout
            .is_some_and(|timeout| started.elapsed() >= Duration::from_secs(timeout))
        {
            return Err(CliError::DrainTimeout {
                active_jobs: active_job_ids(&connection, None)?,
                pending_git_operations: pending_git_operation_ids(&connection, None)?,
            });
        }
        thread::sleep(Duration::from_millis(250));
    }
}

fn open_database(config: &DaemonConfig) -> Result<StoreConnectionReceipt, CliError> {
    let range = crate::cli::current_schema_range();
    open_checked(Path::new(&config.paths.state_db), &range, true).map_err(|_| CliError::Store)
}

pub(crate) fn active_job_ids(
    connection: &rusqlite::Connection,
    repo: Option<&str>,
) -> Result<Vec<String>, CliError> {
    let mut statement = connection
        .prepare(
            "SELECT job_id, attempt FROM jobs
             WHERE ((state = 'launched' AND terminal_collected = 0)
                OR (state = 'ready' AND launch_pending_seq IS NOT NULL))
                AND (?1 IS NULL OR claim_id IN (SELECT claim_id FROM claims WHERE repo = ?1))
             ORDER BY job_id, attempt",
        )
        .map_err(|_| CliError::Store)?;
    let rows = statement
        .query_map([repo], |row| {
            Ok(format!(
                "{}@{}",
                row.get::<_, String>(0)?,
                row.get::<_, u32>(1)?
            ))
        })
        .map_err(|_| CliError::Store)?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|_| CliError::Store)
}

pub(crate) fn pending_git_operation_ids(
    connection: &rusqlite::Connection,
    repo: Option<&str>,
) -> Result<Vec<String>, CliError> {
    let mut statement = connection
        .prepare(
            "SELECT operation_id FROM git_operations WHERE result_kind IS NULL
             AND (?1 IS NULL OR claim_id IN (SELECT claim_id FROM claims WHERE repo = ?1))
             ORDER BY operation_id",
        )
        .map_err(|_| CliError::Store)?;
    let rows = statement
        .query_map([repo], |row| row.get::<_, String>(0))
        .map_err(|_| CliError::Store)?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|_| CliError::Store)
}

fn drain_status(connection: &rusqlite::Connection) -> Result<DrainStatus, CliError> {
    let active_jobs: i64 = connection
        .query_row(
            "SELECT count(*) FROM jobs
             WHERE (state = 'launched' AND terminal_collected = 0)
                OR (state = 'ready' AND launch_pending_seq IS NOT NULL)",
            [],
            |row| row.get(0),
        )
        .map_err(|_| CliError::Store)?;
    let pending_git_operations: i64 = connection
        .query_row(
            "SELECT count(*) FROM git_operations WHERE result_kind IS NULL",
            [],
            |row| row.get(0),
        )
        .map_err(|_| CliError::Store)?;
    let gates =
        thala_store::facts::load_open_dispatch_gates(connection).map_err(|_| CliError::Store)?;
    Ok(DrainStatus {
        active_jobs: u64::try_from(active_jobs).map_err(|_| CliError::Store)?,
        pending_git_operations: u64::try_from(pending_git_operations)
            .map_err(|_| CliError::Store)?,
        gates,
    })
}

fn render_status(status: &DrainStatus) -> String {
    let mut output = format!(
        "active_jobs={}\npending_git_operations={}",
        status.active_jobs, status.pending_git_operations
    );
    for gate in &status.gates {
        output.push_str(&format!("\ngate={:?}: {}", gate.reason, gate.detail));
    }
    output
}

fn ensure_reopen_ready(
    config: &DaemonConfig,
    connection: &rusqlite::Connection,
) -> Result<(), CliError> {
    if !crate::release::current_compatible(config) {
        return Err(CliError::Rejected("現役 release 與目前 daemon 不相容"));
    }
    let current = thala_store::facts::load_runtime_instance(connection)
        .map_err(|_| CliError::Store)?
        .ok_or(CliError::Rejected("runtime instance 尚未就緒"))?;
    let unresolved: bool = connection
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM jobs j
               WHERE j.state = 'launched' AND j.terminal_collected = 0
                 AND j.runtime_instance_id IS NOT NULL
                 AND j.runtime_instance_id <> ?1
                 AND NOT EXISTS (
                   SELECT 1 FROM process_tree_exits e
                   WHERE e.job_id = j.job_id AND e.attempt = j.attempt
                 )
             )",
            [&current.runtime_instance_id],
            |row| row.get(0),
        )
        .map_err(|_| CliError::Store)?;
    if unresolved {
        return Err(CliError::Rejected("runtime instance 閘門尚未通過"));
    }
    let core_path = Path::new(&config.paths.state_dir).join("core-runtime.json");
    let bytes = std::fs::read(core_path).map_err(|_| CliError::Rejected("Core 尚未就緒"))?;
    let identity: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| CliError::Rejected("Core 尚未就緒"))?;
    let runtime_id = identity
        .get("runtime_instance_id")
        .and_then(serde_json::Value::as_str);
    let pid = identity
        .get("pid")
        .and_then(serde_json::Value::as_u64)
        .and_then(|value| u32::try_from(value).ok());
    let start = identity
        .get("process_start_time")
        .and_then(serde_json::Value::as_u64);
    let core_alive = pid.zip(start).is_some_and(|(pid, start)| {
        crate::platform::process_start_time(pid).is_ok_and(|actual| actual == start)
    });
    if runtime_id != Some(current.runtime_instance_id.as_str()) || !core_alive {
        return Err(CliError::Rejected("Core 尚未就緒"));
    }
    Ok(())
}

fn map_gate_error(error: thala_store::connection::StoreError) -> CliError {
    match error {
        thala_store::connection::StoreError::ReleaseSwitchInProgress => {
            CliError::Rejected("維護中")
        }
        _ => CliError::Store,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::thread;
    use std::time::Instant;
    use thala_domain::release::DispatchGateReason;
    use thala_store::connection::open_path;
    use thala_store::write::{set_dispatch_gate, set_dispatch_gate_checked};
    use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

    #[test]
    fn drain_open_reports_its_sequence() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let db = crate::migrated_store::open(&path);
        let config = test_config(dir.path(), &path);
        let args = DrainArgs {
            reason: None,
            wait: false,
            timeout: None,
            reopen: false,
            expect_seq: None,
            command: None,
        };
        let output = run(&args, &config, &BTreeMap::new()).unwrap();
        let seq: i64 = db
            .query_row(
                "SELECT opened_seq FROM dispatch_gates WHERE reason='drain' AND closed_seq IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(output.starts_with(&format!("opened=true\nopened_seq={seq}\n")));
        let second = run(&args, &config, &BTreeMap::new()).unwrap();
        assert!(second.starts_with("opened=false\n"));
        assert!(!second.contains("opened_seq="));
    }

    #[test]
    fn drain_expect_seq_rejects_other_reasons() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let config = test_config(dir.path(), &path);
        for reason in [DrainReason::Down, DrainReason::HostDisk] {
            let args = DrainArgs {
                reason: Some(reason),
                wait: false,
                timeout: None,
                reopen: true,
                expect_seq: Some(1),
                command: None,
            };
            assert!(matches!(
                run(&args, &config, &BTreeMap::new()),
                Err(CliError::Input(_))
            ));
        }
    }

    #[test]
    fn drain_wait_keeps_original_sequence_after_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let claim = seed_database(&path);
        let db = open_path(&path).unwrap();
        insert_active_job(&db, &claim, "runtime-drain");
        drop(db);
        let updater_path = path.clone();
        let updater = thread::spawn(move || {
            let db = open_path(&updater_path).unwrap();
            let first = loop {
                let seq: Option<i64> = db.query_row("SELECT opened_seq FROM dispatch_gates WHERE reason='drain' AND closed_seq IS NULL", [], |r| r.get(0)).optional().unwrap();
                if let Some(seq) = seq {
                    break seq;
                }
                thread::sleep(Duration::from_millis(10));
            };
            set_dispatch_gate(&db, DispatchGateReason::Drain, "operator", "test", false).unwrap();
            set_dispatch_gate(&db, DispatchGateReason::Drain, "operator", "test", true).unwrap();
            let second: i64 = db.query_row("SELECT opened_seq FROM dispatch_gates WHERE reason='drain' AND closed_seq IS NULL", [], |r| r.get(0)).unwrap();
            assert_ne!(first, second);
            db.execute(
                "UPDATE jobs SET state='terminal' WHERE job_id='drain-running' AND attempt=1",
                [],
            )
            .unwrap();
            first
        });
        let args = DrainArgs {
            reason: None,
            wait: true,
            timeout: Some(5),
            reopen: false,
            expect_seq: None,
            command: None,
        };
        let output = run(&args, &test_config(dir.path(), &path), &BTreeMap::new()).unwrap();
        let first = updater.join().unwrap();
        assert!(output.starts_with(&format!("opened=true\nopened_seq={first}\n")));
    }

    #[test]
    fn drain_reopen_checks_sequence() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        seed_database(&path);
        let db = open_path(&path).unwrap();
        let pid = std::process::id();
        let start = crate::platform::process_start_time(pid).unwrap();
        db.execute("INSERT INTO runtime_instances(runtime_instance_id, source, epoch, created_unix, created_seq) VALUES ('runtime-current', 'injected', 'epoch-current', 1, 100)", []).unwrap();
        let seq = thala_store::write::set_dispatch_gate_checked_opened(
            &db,
            DispatchGateReason::Drain,
            "operator",
            "test",
            true,
        )
        .unwrap()
        .unwrap();
        std::fs::write(dir.path().join("core-runtime.json"), serde_json::json!({"runtime_instance_id":"runtime-current", "pid":pid, "process_start_time":start}).to_string()).unwrap();
        let config = test_config(dir.path(), &path);
        let mut args = DrainArgs {
            reason: None,
            wait: false,
            timeout: None,
            reopen: true,
            expect_seq: Some(seq + 1),
            command: None,
        };
        assert!(matches!(
            run(&args, &config, &BTreeMap::new()),
            Err(CliError::Rejected("gate 身分不符"))
        ));
        let count: i64 = db
            .query_row(
                "SELECT count(*) FROM dispatch_gates WHERE closed_seq IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
        args.expect_seq = Some(seq);
        run(&args, &config, &BTreeMap::new()).unwrap();
        assert!(matches!(
            run(&args, &config, &BTreeMap::new()),
            Err(CliError::Rejected("gate 身分不符"))
        ));
    }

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

    fn seed_database(path: &Path) -> String {
        let connection = crate::migrated_store::open(path);
        let facts = ClaimFactsBuilder::development_m3().build();
        write_claim_facts_fixture(&connection, &facts).expect("write claim fixture");
        facts.claim.id.to_string()
    }

    fn insert_active_job(connection: &rusqlite::Connection, claim: &str, runtime: &str) {
        connection
            .execute(
                "INSERT INTO jobs(
                   job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model,
                   shell, stage_contract_digest, input_manifest_digest, input_manifest_json,
                   skill_list_digest, reservation_id, generation, state, is_current,
                   terminal_collected, runtime_instance_id, pid, process_start_time,
                   process_group_id, nonce, created_seq, launched_unix, launch_pending_seq,
                   expected_build_id
                 ) VALUES ('drain-running', 1, ?1, 'build', 'builder', 'codex', 'model',
                   'bash', 'stage-digest', 'input-digest', '{\"expected_build\":null}',
                   'skill-digest', 'drain-reservation', 1, 'launched', 1, 0, ?2, 101, 202,
                   303, 'drain-nonce', 100, 100, NULL, NULL)",
                rusqlite::params![claim, runtime],
            )
            .expect("insert active job fixture");
    }

    fn insert_pending_merge(connection: &rusqlite::Connection, claim: &str) {
        connection
            .execute(
                "INSERT INTO candidates(candidate_id, claim_id, kind, tree_id, base_commit,
                   work_diff_id, spec_version, lineage_json, created_seq)
                 VALUES ('drain-candidate', ?1, 'git', 'tree-drain', 'base-drain',
                   'diff-drain', 1, '{}', 1)",
                [claim],
            )
            .expect("insert source candidate");
        connection
            .execute(
                "INSERT INTO ship_candidates(ship_candidate_id, claim_id, source_candidate_id,
                   repo, target_branch, expected_target_commit, strategy, result_tree, created_seq)
                 VALUES ('drain-ship', ?1, 'drain-candidate', 'owner/repo', 'main',
                   'target-drain', 'merge_commit', 'tree-result', 2)",
                [claim],
            )
            .expect("insert ship candidate");
        connection
            .execute(
                "INSERT INTO git_operations(operation_id, claim_id, kind,
                   expected_source_commit, expected_target_commit, strategy,
                   expected_result_kind, expected_result_id, ship_candidate_id, requested_seq)
                 VALUES ('drain-merge', ?1, 'merge', 'source-drain', 'target-drain',
                   'merge_commit', 'merge_commit', 'commit-result', 'drain-ship', 3)",
                [claim],
            )
            .expect("insert pending merge");
    }

    #[test]
    fn s17c_10_drain_wait_counts_pending_git_operations() {
        let directory = tempfile::tempdir().expect("tempdir");
        let database = directory.path().join("state.sqlite");
        let claim = seed_database(&database);
        let connection = open_path(&database).expect("open fixture database");
        insert_active_job(&connection, &claim, "runtime-drain");
        insert_pending_merge(&connection, &claim);
        drop(connection);

        let updater_path = database.clone();
        let updater = thread::spawn(move || {
            thread::sleep(Duration::from_millis(250));
            let connection = open_path(&updater_path).expect("open job updater");
            connection
                .execute(
                    "UPDATE jobs SET state = 'terminal' WHERE job_id = 'drain-running' AND attempt = 1",
                    [],
                )
                .expect("finish active job fixture");
            drop(connection);
            thread::sleep(Duration::from_millis(250));
            let connection = open_path(&updater_path).expect("open merge updater");
            connection
                .execute(
                    "UPDATE git_operations SET result_kind = 'failed', failure_json = '{}',
                     completed_seq = 4 WHERE operation_id = 'drain-merge'",
                    [],
                )
                .expect("finish pending merge fixture");
        });

        let config = test_config(directory.path(), &database);
        let started = Instant::now();
        let result = run(
            &DrainArgs {
                reason: Some(DrainReason::Operator),
                wait: true,
                timeout: Some(5),
                reopen: false,
                expect_seq: None,
                command: None,
            },
            &config,
            &BTreeMap::new(),
        )
        .expect("drain should wait until jobs and Git operations finish");
        updater.join().expect("join fixture updater");

        assert!(result.starts_with("opened=true\nopened_seq="));
        assert!(result.ends_with("排空完成：active_jobs=0、pending_git_operations=0"));
        assert!(started.elapsed() >= Duration::from_millis(450));
    }

    #[test]
    fn s17c_10_drain_timeout_reports_active_jobs_and_keeps_gate_open() {
        let directory = tempfile::tempdir().expect("tempdir");
        let database = directory.path().join("state.sqlite");
        let claim = seed_database(&database);
        let connection = open_path(&database).expect("open fixture database");
        insert_active_job(&connection, &claim, "runtime-drain-timeout");
        drop(connection);

        let error = run(
            &DrainArgs {
                reason: Some(DrainReason::Operator),
                wait: true,
                timeout: Some(0),
                reopen: false,
                expect_seq: None,
                command: None,
            },
            &test_config(directory.path(), &database),
            &BTreeMap::new(),
        )
        .expect_err("timeout should be a distinct CLI error");
        match error {
            CliError::DrainTimeout {
                active_jobs,
                pending_git_operations,
            } => {
                assert_eq!(active_jobs, vec!["drain-running@1"]);
                assert!(pending_git_operations.is_empty());
            }
            other => panic!("unexpected timeout error: {other:?}"),
        }

        let connection = open_path(&database).expect("reopen fixture database");
        let gates = thala_store::facts::load_dispatch_gates(&connection).unwrap();
        assert!(gates
            .iter()
            .any(|gate| { gate.reason == DispatchGateReason::Drain && gate.closed_seq.is_none() }));
    }

    #[test]
    fn s17c_10_drain_reports_if_this_call_opened_the_gate() {
        let directory = tempfile::tempdir().expect("tempdir");
        let database = directory.path().join("state.sqlite");
        seed_database(&database);
        let config = test_config(directory.path(), &database);
        let first = run(
            &DrainArgs {
                reason: Some(DrainReason::Operator),
                wait: false,
                timeout: None,
                reopen: false,
                expect_seq: None,
                command: None,
            },
            &config,
            &BTreeMap::new(),
        )
        .unwrap();
        assert!(first.starts_with("opened=true\n"));

        let second = run(
            &DrainArgs {
                reason: Some(DrainReason::Upgrade),
                wait: false,
                timeout: None,
                reopen: false,
                expect_seq: None,
                command: None,
            },
            &config,
            &BTreeMap::new(),
        )
        .unwrap();
        assert!(second.starts_with("opened=false\n"));
        let connection = open_path(&database).unwrap();
        let gate: (String, String) = connection
            .query_row(
                "SELECT origin, detail FROM dispatch_gates
                 WHERE reason = 'drain' AND closed_seq IS NULL",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(gate, ("operator".into(), "reason=operator".into()));
    }

    #[test]
    fn s17c_10_drain_reopen_refused_before_reconcile() {
        let directory = tempfile::tempdir().expect("tempdir");
        let database = directory.path().join("state.sqlite");
        let claim = seed_database(&database);
        let connection = open_path(&database).expect("open fixture database");
        insert_active_job(&connection, &claim, "runtime-old");
        connection
            .execute(
                "INSERT INTO runtime_instances(runtime_instance_id, source, epoch,
                   created_unix, created_seq)
                 VALUES ('runtime-current', 'injected', 'epoch-current', 1, 100)",
                [],
            )
            .expect("insert current runtime instance");
        set_dispatch_gate_checked(
            &connection,
            DispatchGateReason::Drain,
            "down",
            "reason=down;runtime_instance_id=runtime-old",
            true,
        )
        .expect("persist down gate");
        drop(connection);

        let config = test_config(directory.path(), &database);
        let error = run(
            &DrainArgs {
                reason: Some(DrainReason::Down),
                wait: false,
                timeout: None,
                reopen: true,
                expect_seq: None,
                command: None,
            },
            &config,
            &BTreeMap::new(),
        )
        .expect_err("unresolved old-runtime job must refuse reopen");
        assert!(matches!(
            error,
            CliError::Rejected("runtime instance 閘門尚未通過")
        ));

        let connection = open_path(&database).expect("reopen fixture database");
        let gate_open: bool = connection
            .query_row(
                "SELECT closed_seq IS NULL FROM dispatch_gates
                 WHERE reason = 'drain' AND origin = 'down'",
                [],
                |row| row.get(0),
            )
            .expect("read durable down gate");
        assert!(gate_open, "refused reopen must leave the down gate closed");
    }

    #[test]
    fn s17c_10_drain_reopen_without_reason_closes_operator_drain() {
        let directory = tempfile::tempdir().expect("tempdir");
        let database = directory.path().join("state.sqlite");
        seed_database(&database);
        let connection = open_path(&database).expect("open fixture database");
        let pid = std::process::id();
        let process_start_time =
            crate::platform::process_start_time(pid).expect("current process start time");
        connection
            .execute(
                "INSERT INTO runtime_instances(runtime_instance_id, source, epoch,
                   created_unix, created_seq)
                 VALUES ('runtime-current', 'injected', 'epoch-current', 1, 100)",
                [],
            )
            .expect("insert current runtime instance");
        set_dispatch_gate_checked(
            &connection,
            DispatchGateReason::Drain,
            "operator",
            "reason=operator",
            true,
        )
        .expect("persist operator drain gate");
        drop(connection);
        std::fs::write(
            directory.path().join("core-runtime.json"),
            serde_json::json!({
                "runtime_instance_id": "runtime-current",
                "pid": pid,
                "process_start_time": process_start_time
            })
            .to_string(),
        )
        .expect("write ready core identity");

        let config = test_config(directory.path(), &database);
        run(
            &DrainArgs {
                reason: None,
                wait: false,
                timeout: None,
                reopen: true,
                expect_seq: None,
                command: None,
            },
            &config,
            &BTreeMap::new(),
        )
        .expect("default reopen should close operator drain");

        let connection = open_path(&database).expect("reopen fixture database");
        let gate_open: bool = connection
            .query_row(
                "SELECT closed_seq IS NULL FROM dispatch_gates
                 WHERE reason = 'drain' AND origin = 'operator'",
                [],
                |row| row.get(0),
            )
            .expect("read operator drain gate");
        assert!(!gate_open, "manual reopen must close the operator gate");
    }

    #[test]
    fn s17c_9_drain_reopen_without_drain_still_checks_release_switch() {
        let directory = tempfile::tempdir().expect("tempdir");
        let database = directory.path().join("state.sqlite");
        seed_database(&database);
        let connection = open_path(&database).expect("open fixture database");
        let pid = std::process::id();
        let process_start_time =
            crate::platform::process_start_time(pid).expect("current process start time");
        connection
            .execute(
                "INSERT INTO runtime_instances(runtime_instance_id, source, epoch,
                   created_unix, created_seq)
                 VALUES ('runtime-current', 'injected', 'epoch-current', 1, 100)",
                [],
            )
            .expect("insert current runtime instance");
        set_dispatch_gate(
            &connection,
            DispatchGateReason::ReleaseSwitch,
            "promotion",
            "switching release",
            true,
        )
        .expect("persist release switch gate");
        drop(connection);
        std::fs::write(
            directory.path().join("core-runtime.json"),
            serde_json::json!({
                "runtime_instance_id": "runtime-current",
                "pid": pid,
                "process_start_time": process_start_time
            })
            .to_string(),
        )
        .expect("write ready core identity");

        let config = test_config(directory.path(), &database);
        let error = run(
            &DrainArgs {
                reason: None,
                wait: false,
                timeout: None,
                reopen: true,
                expect_seq: None,
                command: None,
            },
            &config,
            &BTreeMap::new(),
        )
        .expect_err("reopen must check ReleaseSwitch even when no Drain is open");
        assert!(matches!(error, CliError::Rejected("維護中")));
    }

    #[test]
    fn s17c_9_drain_write_refused_during_release_switch() {
        let directory = tempfile::tempdir().expect("tempdir");
        let database = directory.path().join("state.sqlite");
        seed_database(&database);
        let connection = open_path(&database).expect("open fixture database");
        set_dispatch_gate(
            &connection,
            DispatchGateReason::ReleaseSwitch,
            "promotion",
            "switching release",
            true,
        )
        .expect("persist release switch gate");
        drop(connection);

        let config = test_config(directory.path(), &database);
        let error = run(
            &DrainArgs {
                reason: Some(DrainReason::Operator),
                wait: false,
                timeout: None,
                reopen: false,
                expect_seq: None,
                command: None,
            },
            &config,
            &BTreeMap::new(),
        )
        .expect_err("drain write must be refused while release switch is open");
        assert!(matches!(error, CliError::Rejected("維護中")));

        let connection = open_path(&database).expect("reopen fixture database");
        let gates: i64 = connection
            .query_row("SELECT count(*) FROM dispatch_gates", [], |row| row.get(0))
            .expect("count gate writes");
        assert_eq!(gates, 1, "the rejected drain gate must not be written");
    }
}
