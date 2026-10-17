//! Local forge status for monitor queries (§4.10).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

// Publish only the non-secret limit from the daemon's loaded configuration. Monitor queries
// never reopen a config or credential file, and cannot accidentally observe an unapplied edit.
static FORGE_LIMITS: OnceLock<Mutex<BTreeMap<PathBuf, u32>>> = OnceLock::new();

pub(crate) fn configure(config: &crate::config::DaemonConfig) {
    let mut limits = FORGE_LIMITS
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let path = PathBuf::from(&config.paths.state_dir);
    if let Some(access) = &config.forge {
        limits.insert(path, access.hourly_request_limit);
    } else {
        limits.remove(&path);
    }
}

/// Add the local budget within the caller's existing SQLite read snapshot.
pub(crate) fn augment_status(
    mut reply: thala_domain::projection::MonitorReply,
    connection: &rusqlite::Connection,
    state_dir: &Path,
) -> thala_domain::projection::MonitorReply {
    use thala_domain::projection::{MonitorError, MonitorReply};
    let status = match &mut reply {
        MonitorReply::Status(status) => &mut status.runtime,
        MonitorReply::RuntimeStatus(status) => status,
        _ => return reply,
    };
    let limit = FORGE_LIMITS.get().and_then(|limits| {
        limits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(state_dir)
            .copied()
    });
    if let Some(limit) = limit {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_secs());
        match load_status(connection, now, limit) {
            Ok(forge) => status.forge = Some(forge),
            Err(_) => return MonitorReply::Error(MonitorError::Malformed),
        }
    }
    reply
}

/// Rebuild the forge view from local SQLite only. It deliberately takes no worker or network
/// dependency, which keeps monitor/status queries outside the forge refresh path (F-GH1).
pub(crate) fn load_status(
    connection: &rusqlite::Connection,
    now_unix: u64,
    hourly_request_limit: u32,
) -> Result<thala_domain::forge::ExternalApiBudgetFacts, thala_store::connection::StoreError> {
    thala_store::facts::load_external_api_budget(connection, now_unix, hourly_request_limit, 3_600)
}

#[cfg(test)]
mod tests {
    use super::load_status;

    #[test]
    fn x8_monitor_forge_status_is_local_and_starts_with_an_empty_window() {
        let connection = thala_store::connection::open_in_memory().unwrap();
        let status = load_status(&connection, 500, 7).unwrap();
        assert_eq!(status.window_start_unix, 0);
        assert_eq!(status.used_requests, 0);
        assert_eq!(status.limit_requests, 7);
    }

    #[test]
    fn x8_formal_monitor_queries_include_configured_forge_budget() {
        use thala_domain::projection::{MonitorQuery, MonitorReply};
        let directory = tempfile::tempdir().unwrap();
        let db = directory.path().join("state.db");
        let connection = thala_store::connection::open_path(&db).unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        thala_store::write::reserve_forge_api_request(&connection, now, 7, 3_600).unwrap();
        thala_store::write::record_forge_api_response(
            &connection,
            now / 3_600 * 3_600,
            now,
            7,
            3_600,
            &thala_domain::forge::ForgeResponseKind::Forbidden {
                retry_after_secs: Some(120),
                reset_unix: None,
            },
        )
        .unwrap();
        let config = serde_json::json!({
            "paths": {"state_dir": directory.path(), "state_db": db, "runtime_root": directory.path(), "worktree_root": directory.path(), "isolation_root": directory.path(), "job_home_root": directory.path(), "skill_mount_root": directory.path(), "skills_root": directory.path(), "skill_cache_root": directory.path(), "credential_source_home": directory.path(), "monitor_endpoint": "unused"},
            "repo_dir": directory.path(), "harness_tables": [], "harness_executables": {}, "persona_uids": {}, "core_uid": null,
            "same_uid_execution_enabled": true, "discovery_concurrency": 1, "launch_quota_max_age_secs": 1, "job_timeout_secs": {}, "gate_timeout_secs": 1, "straggler_grace_secs": 1, "kill_grace_secs": 1, "retention_secs": 1, "tick_interval_ms": 1, "worktree_capacity": 1, "job_git_identity": ["test", "test@example.invalid"], "powershell_bin": "pwsh", "inherited_env": {}, "toolchain_executables": {},
            "forge": {"repo_slug": "example/thala", "token_file": "forge/token", "hourly_request_limit": 7, "periodic_secs": 600}
        });
        let config: crate::config::DaemonConfig = serde_json::from_value(config).unwrap();
        super::configure(&config);
        for query in [
            MonitorQuery::RuntimeStatus,
            MonitorQuery::Status { claim: None },
        ] {
            let reply = crate::monitor::server::query(
                &connection,
                &query,
                directory.path(),
                directory.path(),
            );
            let status = match reply {
                MonitorReply::RuntimeStatus(view) => view,
                MonitorReply::Status(view) => view.runtime,
                other => panic!("unexpected reply: {other:?}"),
            };
            let forge = status
                .forge
                .expect("formal monitor must include configured forge state");
            assert_eq!(forge.used_requests, 1);
            assert_eq!(forge.limit_requests, 7);
            assert!(forge.backoff_until_unix.is_some());
        }
        // Removing forge configuration immediately removes the runtime field too.
        let config = crate::config::DaemonConfig {
            forge: None,
            ..config
        };
        super::configure(&config);
        let reply = crate::monitor::server::query(
            &connection,
            &MonitorQuery::RuntimeStatus,
            directory.path(),
            directory.path(),
        );
        assert!(matches!(reply, MonitorReply::RuntimeStatus(status) if status.forge.is_none()));
    }
}
