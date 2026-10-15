//! Durable dispatch gates and the external-effect gate (spec §5.7).

use std::io;

use rusqlite::Connection;
use std::time::{SystemTime, UNIX_EPOCH};
use thala_domain::release::{git_effects_allowed, launch_allowed, DispatchGateReason};
use thala_store::{facts, write};

/// Startup step 9: read persisted gates. A down-origin drain is closed later by
/// `dispatch_open`, after the current runtime has reconciled and Core is running.
pub fn load(connection: &Connection) -> io::Result<()> {
    facts::load_dispatch_gates(connection)
        .map(|_| ())
        .map_err(store_io)
}

/// Core's dispatch precheck. `begin_launch` repeats the authoritative check in its
/// write transaction, so a gate committed after this read still blocks the launch.
pub fn dispatch_open(connection: &Connection) -> io::Result<bool> {
    close_reconciled_down_gate(connection)?;
    facts::load_dispatch_gates(connection)
        .map(|gates| launch_allowed(&gates))
        .map_err(store_io)
}

/// Guard all externally visible Git operations while a release switch is open.
pub fn git_effects_open(connection: &Connection) -> io::Result<bool> {
    facts::load_dispatch_gates(connection)
        .map(|gates| git_effects_allowed(&gates))
        .map_err(store_io)
}

/// Open or close one persisted gate by its domain name. Daemon-owned gates use the
/// stable `daemon` origin; the drain CLI supplies its own origin and detail directly.
pub fn set_gate(connection: &Connection, gate: &str, open: bool) -> io::Result<()> {
    let reason = match gate {
        "Drain" => DispatchGateReason::Drain,
        "DiskCritical" => DispatchGateReason::DiskCritical,
        "ReleaseSwitch" => DispatchGateReason::ReleaseSwitch,
        "IntakeClosed" => DispatchGateReason::IntakeClosed,
        "HostDiskLow" => DispatchGateReason::HostDiskLow,
        "DockerApiReachable" => DispatchGateReason::DockerApiReachable,
        _ => serde_json::from_str(&format!("\"{gate}\"")).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "unknown dispatch gate reason")
        })?,
    };
    write::set_dispatch_gate(connection, reason, "daemon", "daemon gate update", open)
        .map_err(store_io)?;
    if reason == DispatchGateReason::DockerApiReachable {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(store_io)?
            .as_secs();
        write::record_refresh_freshness(
            connection,
            thala_domain::release::RefreshKind::DockerApiProbe,
            now,
            None,
        )
        .map_err(store_io)?;
    }
    Ok(())
}

fn close_reconciled_down_gate(connection: &Connection) -> io::Result<()> {
    let Some(runtime) = facts::load_runtime_instance(connection).map_err(store_io)? else {
        return Ok(());
    };
    let gate: Option<String> = connection
        .query_row(
            "SELECT detail FROM dispatch_gates
             WHERE reason = 'drain' AND origin = 'down' AND closed_seq IS NULL",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(store_io)?;
    let Some(detail) = gate else {
        return Ok(());
    };
    let Some(previous_runtime) = detail
        .split(';')
        .find_map(|part| part.strip_prefix("runtime_instance_id="))
    else {
        return Ok(());
    };
    if previous_runtime == runtime.runtime_instance_id {
        return Ok(());
    }

    // `record_runtime_instance` only advances after old-instance processes have been
    // reconciled. Keep the gate closed if a legacy unresolved attempt is still visible.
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
            [&runtime.runtime_instance_id],
            |row| row.get(0),
        )
        .map_err(store_io)?;
    if !unresolved {
        write::close_dispatch_gate_origin(connection, DispatchGateReason::Drain, "down", false)
            .map_err(store_io)?;
    }
    Ok(())
}

fn store_io(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}

use rusqlite::OptionalExtension;
