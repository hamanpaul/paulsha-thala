//! Durable dispatch gates, read within the monitor's SQLite snapshot.
use thala_domain::projection::{MonitorError, MonitorReply};
pub(crate) fn augment_status(
    mut reply: MonitorReply,
    connection: &rusqlite::Connection,
) -> MonitorReply {
    let status = match &mut reply {
        MonitorReply::Status(s) => &mut s.runtime,
        MonitorReply::RuntimeStatus(s) => s,
        _ => return reply,
    };
    match thala_store::facts::load_dispatch_gates(connection) {
        Ok(gates) => status.gates = gates,
        Err(_) => return MonitorReply::Error(MonitorError::Malformed),
    }
    reply
}
