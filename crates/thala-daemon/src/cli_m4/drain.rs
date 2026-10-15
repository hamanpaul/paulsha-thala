//! Durable dispatch drain controls (spec §5.7).

use std::collections::BTreeMap;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use crate::cli::CliError;
use crate::config::DaemonConfig;
use clap::ValueEnum;
use thala_domain::release::{DispatchGateReason, DispatchGateRecord, SchemaRangeRecord};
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
        if args.reason.is_some() || args.wait || args.reopen || args.timeout.is_some() {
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
            _ => return Err(CliError::Input("--reopen 僅接受 --reason host-disk 或 down")),
        }
        return Ok("已重新開放派工".to_owned());
    }

    let origin = reason.tag();
    let mut detail = format!("reason={origin}");
    if matches!(reason, DrainReason::Down) {
        let runtime = thala_store::facts::load_runtime_instance(&connection)
            .map_err(|_| CliError::Store)?
            .ok_or(CliError::Rejected("runtime instance 尚未就緒"))?;
        detail.push_str(&format!(";runtime_instance_id={}", runtime.runtime_instance_id));
    }
    thala_store::write::set_dispatch_gate_checked(
        &connection,
        reason.gate(),
        origin,
        &detail,
        true,
    )
    .map_err(map_gate_error)?;

    if !args.wait {
        return Ok(format!("排空閘門已開啟：{origin}"));
    }

    let started = Instant::now();
    loop {
        let status = drain_status(&connection)?;
        if status.active_jobs == 0 && status.pending_git_operations == 0 {
            return Ok("排空完成：active_jobs=0、pending_git_operations=0".to_owned());
        }
        if args
            .timeout
            .is_some_and(|timeout| started.elapsed() >= Duration::from_secs(timeout))
        {
            // The frozen CLI error contract currently maps errors to exit 2/3/4. Keep the
            // pending gate open and report the outstanding work; the spec requires exit 5.
            return Err(CliError::Rejected("排空逾時；閘門保持開啟"));
        }
        thread::sleep(Duration::from_millis(250));
    }
}

fn open_database(config: &DaemonConfig) -> Result<StoreConnectionReceipt, CliError> {
    let range = SchemaRangeRecord {
        readable_min: 5,
        readable_max: 5,
        writable_min: 5,
        writable_max: 5,
        migrates_to: None,
    };
    open_checked(Path::new(&config.paths.state_db), &range, true).map_err(|_| CliError::Store)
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
    let gates = thala_store::facts::load_dispatch_gates(connection)
        .map_err(|_| CliError::Store)?
        .into_iter()
        .filter(|gate| gate.closed_seq.is_none())
        .collect();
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
    if !crate::release::current_compatible() {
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
    let core_alive = pid
        .zip(start)
        .is_some_and(|(pid, start)| {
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
