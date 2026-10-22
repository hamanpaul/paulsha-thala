//! Release status uses local SQLite only; it never probes an executable.
use thala_domain::projection::{MonitorError, MonitorReply};
use thala_domain::release::{PromotionStateKind, ReleaseStatusView};
pub(crate) fn augment_status(
    mut reply: MonitorReply,
    connection: &rusqlite::Connection,
) -> MonitorReply {
    let status = match &mut reply {
        MonitorReply::Status(s) => &mut s.runtime,
        MonitorReply::RuntimeStatus(s) => s,
        _ => return reply,
    };
    match load(connection) {
        Ok(release) => status.release = Some(release),
        Err(_) => return MonitorReply::Error(MonitorError::Malformed),
    }
    reply
}
pub(crate) fn load(
    connection: &rusqlite::Connection,
) -> Result<ReleaseStatusView, thala_store::connection::StoreError> {
    let promotions = thala_store::facts::load_release_promotions(connection)?;
    let manifests = thala_store::facts::load_release_manifests(connection)?;
    let last = promotions.last();
    let current = last
        .and_then(|p| match p.state {
            PromotionStateKind::Switched | PromotionStateKind::Healthy => Some(p.to.clone()),
            _ => p.from.clone(),
        })
        .or_else(|| {
            thala_store::facts::load_image_adoptions(connection)
                .ok()?
                .last()
                .map(|v| v.2.clone())
        });
    let digest = current
        .as_ref()
        .and_then(|id| manifests.iter().find(|m| &m.release == id))
        .map_or(String::new(), |m| {
            m.binary_sha256.to_string()[..16].to_owned()
        });
    Ok(ReleaseStatusView {
        current,
        previous: last.and_then(|p| {
            // After rollback, `from` is current again; retain the withdrawn release.
            if p.state == PromotionStateKind::RolledBack {
                Some(p.to.clone())
            } else {
                p.from.clone()
            }
        }),
        current_sha256_prefix: digest,
        schema_version: connection.pragma_query_value(None, "user_version", |r| r.get(0))?,
        monitor_wire: crate::release::MONITOR_WIRE,
        promotion: last.map(|p| p.state),
    })
}
