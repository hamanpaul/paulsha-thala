//! M4 forge worker（規格 §10.5）。

#[cfg(any(test, feature = "test-support"))]
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use thala_domain::forge::{
    ForgeEtagRecord, ForgeObjectKey, ForgeRefreshVerdict, ForgeResponseKind,
};
use thala_domain::ids::Seq;
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};

use crate::config::{DaemonConfig, ForgeAccessRecord};

pub trait ForgePort {
    fn fetch(
        &self,
        key: &ForgeObjectKey,
        etag: Option<&str>,
    ) -> Result<ForgeFetchRecord, ForgeError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForgeFetchRecord {
    pub response: ForgeResponseKind,
    pub etag: Option<String>,
    pub body: Option<SnapshotBody>,
}

#[derive(Debug, thiserror::Error)]
pub enum ForgeError {
    #[error("gh 無法啟動：{0}")]
    Spawn(String),
    #[error("gh 逾時")]
    Timeout,
}

const FORGE_WINDOW_SECS: u64 = 3_600;

struct GhCli {
    executable: PathBuf,
    token: String,
    path: Option<OsString>,
    #[cfg(any(test, feature = "test-support"))]
    fixture_environment: BTreeMap<OsString, OsString>,
    #[cfg(unix)]
    forge_uid: Option<(u32, u32)>,
}

impl GhCli {
    fn from_config(config: &DaemonConfig, access: &ForgeAccessRecord) -> Result<Self, ForgeError> {
        let token = read_token(
            Path::new(&config.paths.credential_source_dir),
            &access.token_file,
        )?;
        #[cfg(unix)]
        let forge_uid = config
            .forge_uid
            .ok_or_else(|| ForgeError::Spawn("forge 子程序需要獨立的 forge UID".to_owned()))?;
        Ok(Self {
            executable: PathBuf::from("gh"),
            token,
            path: config.inherited_env.get("PATH").map(OsString::from),
            #[cfg(any(test, feature = "test-support"))]
            fixture_environment: fake_gh_environment(&config.inherited_env),
            #[cfg(unix)]
            forge_uid: Some(forge_uid),
        })
    }

    #[cfg(all(test, unix))]
    fn for_test(
        executable: PathBuf,
        token: String,
        fixture_environment: BTreeMap<OsString, OsString>,
    ) -> Self {
        Self {
            executable,
            token,
            path: None,
            #[cfg(any(test, feature = "test-support"))]
            fixture_environment,
            #[cfg(unix)]
            forge_uid: None,
        }
    }

    fn command_for(&self, key: &ForgeObjectKey, etag: Option<&str>) -> Result<Command, ForgeError> {
        let endpoint = endpoint_for(key)?;
        let mut command = Command::new(&self.executable);
        command.arg("api").arg("--include");
        if let Some(etag) = etag {
            command.arg("-H").arg(format!("If-None-Match: {etag}"));
        }
        command
            .arg(endpoint)
            .env_clear()
            .env("GH_TOKEN", &self.token)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(any(test, feature = "test-support"))]
        command.envs(&self.fixture_environment);
        if let Some(path) = &self.path {
            command.env("PATH", path);
        }
        #[cfg(unix)]
        if let Some((uid, gid)) = self.forge_uid {
            use std::os::unix::process::CommandExt;
            command.uid(uid).gid(gid);
        }
        Ok(command)
    }
}

impl ForgePort for GhCli {
    fn fetch(
        &self,
        key: &ForgeObjectKey,
        etag: Option<&str>,
    ) -> Result<ForgeFetchRecord, ForgeError> {
        let output = self
            .command_for(key, etag)?
            .output()
            .map_err(|error| ForgeError::Spawn(error.to_string()))?;
        parse_gh_response(key, &output.stdout, output.status.success())
    }
}

#[cfg(any(test, feature = "test-support"))]
fn fake_gh_environment(inherited_env: &BTreeMap<String, String>) -> BTreeMap<OsString, OsString> {
    ["THALA_FAKE_GH_SCENARIO", "THALA_FAKE_GH_LOG"]
        .into_iter()
        .filter_map(|name| {
            inherited_env
                .get(name)
                .map(|value| (OsString::from(name), OsString::from(value)))
        })
        .collect()
}

/// Runs the configured `gh` port. The daemon schedule owner calls this once its config-aware tick
/// signature is available; tests and container wiring can use this function directly meanwhile.
pub fn service_configured_pending(
    connection: &rusqlite::Connection,
    config: &DaemonConfig,
    now_unix: u64,
) -> io::Result<()> {
    let Some(access) = config.forge.as_ref() else {
        return Ok(());
    };
    let Ok(port) = GhCli::from_config(config, access) else {
        // A missing or invalid credential must not take the daemon down. The daemon's doctor
        // owner turns this condition into ForgeDegraded; until then, dependency requests remain
        // pending and unrelated work can continue.
        return Ok(());
    };
    service_pending(connection, access, now_unix, &port)
}

/// 主迴圈經 `schedule::tick` 呼叫。WP0b：no-op。
pub fn tick() -> io::Result<()> {
    Ok(())
}

/// Service durable refresh intents with an injected forge port. The caller must pass a port whose
/// `fetch` performs the actual `gh` spawn; the request reservation below therefore always commits
/// before an external request can leave the process (D-30).
pub fn service_pending(
    connection: &rusqlite::Connection,
    access: &ForgeAccessRecord,
    now_unix: u64,
    port: &dyn ForgePort,
) -> io::Result<()> {
    let requests =
        thala_store::facts::load_forge_refresh_requests(connection, true).map_err(store_error)?;
    for request in requests {
        match thala_store::write::reserve_forge_api_request(
            connection,
            now_unix,
            access.hourly_request_limit,
            FORGE_WINDOW_SECS,
        )
        .map_err(store_error)?
        {
            ForgeRefreshVerdict::Allowed => {
                service_request(
                    connection,
                    &request.key,
                    request.requested_seq,
                    access,
                    now_unix,
                    port,
                )?;
            }
            ForgeRefreshVerdict::Deferred { .. } | ForgeRefreshVerdict::BudgetExhausted { .. } => {
                // All remaining requests share this configured forge window/backoff. Leave them
                // pending so only claims that depend on their observations remain Waiting.
                break;
            }
        }
    }
    Ok(())
}

fn service_request(
    connection: &rusqlite::Connection,
    key: &ForgeObjectKey,
    requested_seq: Seq,
    access: &ForgeAccessRecord,
    now_unix: u64,
    port: &dyn ForgePort,
) -> io::Result<()> {
    let previous = thala_store::facts::load_forge_etag(connection, key).map_err(store_error)?;
    let fetched = port.fetch(
        key,
        previous.as_ref().and_then(|record| record.etag.as_deref()),
    );
    let (mut response, response_etag, body) = match fetched {
        Ok(record) => (record.response, record.etag, record.body),
        Err(_) => (ForgeResponseKind::Transport, None, None),
    };

    let snapshot = if matches!(response, ForgeResponseKind::Fresh) {
        match body.and_then(|body| validated_snapshot(body, requested_seq)) {
            Some(snapshot) => {
                thala_store::write::insert_snapshot(connection, &snapshot).map_err(store_error)?;
                Some(snapshot.id)
            }
            None => {
                response = ForgeResponseKind::Malformed;
                None
            }
        }
    } else {
        None
    };
    let etag = if matches!(response, ForgeResponseKind::NotModified) {
        previous.and_then(|record| record.etag)
    } else {
        response_etag
    };
    let window_start = now_unix / FORGE_WINDOW_SECS * FORGE_WINDOW_SECS;
    thala_store::write::record_forge_api_response(
        connection,
        window_start,
        now_unix,
        access.hourly_request_limit,
        FORGE_WINDOW_SECS,
        &response,
    )
    .map_err(store_error)?;
    thala_store::write::record_forge_etag(
        connection,
        &ForgeEtagRecord {
            key: key.clone(),
            etag,
            last_response: response.clone(),
            fetched_unix: now_unix,
        },
        snapshot.as_ref(),
    )
    .map_err(store_error)?;
    if !matches!(
        response,
        ForgeResponseKind::Transport
            | ForgeResponseKind::Forbidden { .. }
            | ForgeResponseKind::TooManyRequests { .. }
    ) {
        thala_store::write::serve_forge_refresh(
            connection,
            key,
            requested_seq,
            response_name(&response),
        )
        .map_err(store_error)?;
    }
    Ok(())
}

fn validated_snapshot(body: SnapshotBody, observed_seq: Seq) -> Option<Snapshot> {
    let kind = match body {
        SnapshotBody::PullRequest { .. } => SnapshotKind::PullRequest,
        SnapshotBody::ProviderStatus { .. } => SnapshotKind::ProviderStatus,
        _ => return None,
    };
    Snapshot::new(kind, observed_seq, body).ok()
}

fn response_name(response: &ForgeResponseKind) -> &'static str {
    match response {
        ForgeResponseKind::Fresh => "fresh",
        ForgeResponseKind::NotModified => "not_modified",
        ForgeResponseKind::Forbidden { .. } => "forbidden",
        ForgeResponseKind::TooManyRequests { .. } => "too_many_requests",
        ForgeResponseKind::NotFound => "not_found",
        ForgeResponseKind::Malformed => "malformed",
        ForgeResponseKind::Transport => "transport",
    }
}

fn store_error(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}

fn read_token(root: &Path, token_file: &str) -> Result<String, ForgeError> {
    let relative = Path::new(token_file);
    if relative.is_absolute()
        || relative.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(ForgeError::Spawn(
            "forge token 路徑必須在憑證來源目錄內".into(),
        ));
    }
    let path = root.join(relative);
    let metadata = fs::symlink_metadata(&path)
        .map_err(|error| ForgeError::Spawn(format!("無法讀取 forge token：{error}")))?;
    if !metadata.file_type().is_file() {
        return Err(ForgeError::Spawn("forge token 不是一般檔案".into()));
    }
    let token = fs::read_to_string(path)
        .map_err(|error| ForgeError::Spawn(format!("無法讀取 forge token：{error}")))?;
    let token = token.trim().to_owned();
    if token.is_empty() {
        return Err(ForgeError::Spawn("forge token 為空".into()));
    }
    Ok(token)
}

fn endpoint_for(key: &ForgeObjectKey) -> Result<String, ForgeError> {
    if key.0 == "provider:github" {
        return Ok("rate_limit".into());
    }
    let Some(value) = key.0.strip_prefix("pr:") else {
        return Err(ForgeError::Spawn("未知的 forge 物件 key".into()));
    };
    let Some((repo, number)) = value.rsplit_once('#') else {
        return Err(ForgeError::Spawn("PR forge key 缺少號碼".into()));
    };
    let number = number
        .parse::<u64>()
        .map_err(|_| ForgeError::Spawn("PR forge key 號碼不合法".into()))?;
    if repo.is_empty()
        || repo.split('/').count() != 2
        || repo
            .split('/')
            .any(|segment| segment.is_empty() || segment.contains(".."))
    {
        return Err(ForgeError::Spawn("PR forge key repo 不合法".into()));
    }
    Ok(format!("repos/{repo}/pulls/{number}"))
}

fn parse_gh_response(
    key: &ForgeObjectKey,
    output: &[u8],
    success: bool,
) -> Result<ForgeFetchRecord, ForgeError> {
    let text =
        std::str::from_utf8(output).map_err(|_| ForgeError::Spawn("gh 回應不是 UTF-8".into()))?;
    let (header, body) = text
        .split_once("\r\n\r\n")
        .or_else(|| text.split_once("\n\n"))
        .ok_or_else(|| ForgeError::Spawn("gh 回應缺少 HTTP headers".into()))?;
    let mut lines = header.lines();
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|status| status.parse::<u16>().ok())
        .ok_or_else(|| ForgeError::Spawn("gh 回應沒有合法 HTTP status".into()))?;
    let header_value = |name: &str| {
        lines.clone().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name)
                .then(|| value.trim().to_owned())
        })
    };
    let etag = header_value("etag");
    let retry_after_secs = header_value("retry-after").and_then(|value| value.parse().ok());
    let reset_unix = header_value("x-ratelimit-reset").and_then(|value| value.parse().ok());
    let response = match status {
        200 if success => ForgeResponseKind::Fresh,
        304 => ForgeResponseKind::NotModified,
        403 => ForgeResponseKind::Forbidden {
            retry_after_secs,
            reset_unix,
        },
        429 => ForgeResponseKind::TooManyRequests {
            retry_after_secs,
            reset_unix,
        },
        404 => ForgeResponseKind::NotFound,
        _ => ForgeResponseKind::Transport,
    };
    let body = if matches!(response, ForgeResponseKind::Fresh) {
        parse_snapshot_body(key, body).ok()
    } else {
        None
    };
    let response = if matches!(response, ForgeResponseKind::Fresh) && body.is_none() {
        ForgeResponseKind::Malformed
    } else {
        response
    };
    Ok(ForgeFetchRecord {
        response,
        etag,
        body,
    })
}

fn parse_snapshot_body(key: &ForgeObjectKey, body: &str) -> Result<SnapshotBody, ForgeError> {
    let value: serde_json::Value =
        serde_json::from_str(body).map_err(|_| ForgeError::Spawn("gh JSON 無法解析".into()))?;
    if key.0 == "provider:github" {
        return Ok(SnapshotBody::ProviderStatus {
            provider: "github".into(),
            healthy: true,
        });
    }
    let number = value
        .get("number")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| ForgeError::Spawn("PR JSON 缺少 number".into()))?;
    let head = value
        .pointer("/head/sha")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ForgeError::Spawn("PR JSON 缺少 head.sha".into()))?;
    let state = value
        .get("state")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ForgeError::Spawn("PR JSON 缺少 state".into()))?;
    Ok(SnapshotBody::PullRequest {
        number,
        head: thala_domain::ids::CommitId::from(head),
        reviews: Vec::new(),
        comments: Vec::new(),
        state: state.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::collections::BTreeMap;
    use std::collections::VecDeque;
    #[cfg(unix)]
    use std::ffi::OsString;
    #[cfg(unix)]
    use std::path::PathBuf;
    use std::sync::Mutex;

    use thala_domain::forge::{
        ForgeObjectKey, ForgeRefreshIntent, ForgeRefreshReason, ForgeResponseKind,
    };
    use thala_domain::ids::Seq;
    use thala_domain::snapshot::SnapshotBody;

    #[cfg(unix)]
    use crate::config::DaemonConfig;
    use crate::config::ForgeAccessRecord;

    #[cfg(unix)]
    use super::parse_gh_response;
    #[cfg(unix)]
    use super::service_configured_pending;
    use super::{service_pending, ForgeError, ForgeFetchRecord, ForgePort};

    struct ScriptedForgePort {
        responses: Mutex<VecDeque<ForgeFetchRecord>>,
        seen_etags: Mutex<Vec<Option<String>>>,
    }

    impl ScriptedForgePort {
        fn new(responses: impl IntoIterator<Item = ForgeFetchRecord>) -> Self {
            Self {
                responses: Mutex::new(responses.into_iter().collect()),
                seen_etags: Mutex::new(Vec::new()),
            }
        }
    }

    impl ForgePort for ScriptedForgePort {
        fn fetch(
            &self,
            _key: &ForgeObjectKey,
            etag: Option<&str>,
        ) -> Result<ForgeFetchRecord, ForgeError> {
            self.seen_etags
                .lock()
                .unwrap()
                .push(etag.map(str::to_owned));
            self.responses
                .lock()
                .unwrap()
                .pop_front()
                .ok_or_else(|| ForgeError::Spawn("missing fixture".into()))
        }
    }

    fn access(limit: u32) -> ForgeAccessRecord {
        ForgeAccessRecord {
            repo_slug: "example/thala".into(),
            token_file: "github-token".into(),
            hourly_request_limit: limit,
            periodic_secs: 600,
        }
    }

    #[cfg(unix)]
    fn configured_daemon(credential_source_dir: &std::path::Path) -> DaemonConfig {
        let config = serde_json::json!({
            "paths": {
                "state_dir": "/tmp/thala-state",
                "state_db": "/tmp/thala-state/state.db",
                "runtime_root": "/tmp/thala-runtime",
                "worktree_root": "/tmp/thala-worktrees",
                "isolation_root": "/tmp/thala-isolation",
                "job_home_root": "/tmp/thala-homes",
                "skill_mount_root": "/tmp/thala-skill-mounts",
                "skills_root": "/tmp/thala-skills",
                "skill_cache_root": "/tmp/thala-skill-cache",
                "credential_source_home": "/tmp/thala-credentials",
                "monitor_endpoint": "/tmp/thala-state/monitor.sock",
                "credential_source_dir": credential_source_dir,
            },
            "repo_dir": "/tmp/thala-repo",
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
                "periodic_secs": 600,
            },
        });
        serde_json::from_value(config).unwrap()
    }

    fn request(connection: &rusqlite::Connection, key: &str) {
        thala_store::write::request_forge_refresh(
            connection,
            &ForgeRefreshIntent {
                key: ForgeObjectKey(key.into()),
                reason: ForgeRefreshReason::Dependency,
                claim: None,
                requested_seq: Seq(0),
            },
        )
        .unwrap();
    }

    #[test]
    fn x8_conditional_refresh_304_reuses_snapshot() {
        let connection = thala_store::connection::open_in_memory().unwrap();
        let key = ForgeObjectKey("provider:github".into());
        request(&connection, &key.0);
        let port = ScriptedForgePort::new([
            ForgeFetchRecord {
                response: ForgeResponseKind::Fresh,
                etag: Some("etag-one".into()),
                body: Some(SnapshotBody::ProviderStatus {
                    provider: "github".into(),
                    healthy: true,
                }),
            },
            ForgeFetchRecord {
                response: ForgeResponseKind::NotModified,
                etag: None,
                body: None,
            },
        ]);

        service_pending(&connection, &access(3), 10, &port).unwrap();
        request(&connection, &key.0);
        service_pending(&connection, &access(3), 11, &port).unwrap();

        let etag = thala_store::facts::load_forge_etag(&connection, &key)
            .unwrap()
            .expect("worker preserves conditional request state");
        assert_eq!(etag.etag.as_deref(), Some("etag-one"));
        assert_eq!(etag.last_response, ForgeResponseKind::NotModified);
        assert_eq!(
            port.seen_etags.lock().unwrap().as_slice(),
            &[None, Some("etag-one".into())]
        );
        assert_eq!(
            thala_store::facts::load_external_api_budget(&connection, 11, 3, 3_600)
                .unwrap()
                .used_requests,
            2,
            "304 is still charged to the local forge window"
        );
        let snapshots: u64 = connection
            .query_row("SELECT COUNT(*) FROM snapshots", [], |row| row.get(0))
            .unwrap();
        assert_eq!(
            snapshots, 1,
            "304 must reuse rather than rewrite the snapshot"
        );
    }

    #[test]
    fn x8_forge_budget_exhausted_defers_only_dependent() {
        let connection = thala_store::connection::open_in_memory().unwrap();
        for index in 0..5 {
            request(&connection, &format!("provider:github-{index}"));
        }
        let port = ScriptedForgePort::new((0..3).map(|_| ForgeFetchRecord {
            response: ForgeResponseKind::Fresh,
            etag: None,
            body: Some(SnapshotBody::ProviderStatus {
                provider: "github".into(),
                healthy: true,
            }),
        }));

        service_pending(&connection, &access(3), 99, &port).unwrap();

        assert_eq!(port.seen_etags.lock().unwrap().len(), 3);
        assert_eq!(
            thala_store::facts::load_forge_refresh_requests(&connection, true)
                .unwrap()
                .len(),
            2,
            "requests beyond the window remain pending instead of exceeding the budget"
        );
    }

    #[test]
    fn x8_request_is_reserved_before_the_port_is_called() {
        struct ObservingPort<'a> {
            connection: &'a rusqlite::Connection,
        }

        impl ForgePort for ObservingPort<'_> {
            fn fetch(
                &self,
                _key: &ForgeObjectKey,
                _etag: Option<&str>,
            ) -> Result<ForgeFetchRecord, ForgeError> {
                let budget =
                    thala_store::facts::load_external_api_budget(self.connection, 123, 5, 3_600)
                        .map_err(|error| ForgeError::Spawn(error.to_string()))?;
                assert_eq!(budget.used_requests, 1, "D-30 reserves before gh spawn");
                Ok(ForgeFetchRecord {
                    response: ForgeResponseKind::Transport,
                    etag: None,
                    body: None,
                })
            }
        }

        let connection = thala_store::connection::open_in_memory().unwrap();
        request(&connection, "provider:github");
        service_pending(
            &connection,
            &access(5),
            123,
            &ObservingPort {
                connection: &connection,
            },
        )
        .unwrap();
        let etag = thala_store::facts::load_forge_etag(
            &connection,
            &ForgeObjectKey("provider:github".into()),
        )
        .unwrap()
        .expect("transport result is durable after the pre-spawn reservation");
        assert_eq!(etag.last_response, ForgeResponseKind::Transport);
    }

    #[test]
    fn x8_backoff_preserves_the_pending_request_without_a_second_spawn() {
        let connection = thala_store::connection::open_in_memory().unwrap();
        request(&connection, "provider:github");
        let port = ScriptedForgePort::new([ForgeFetchRecord {
            response: ForgeResponseKind::TooManyRequests {
                retry_after_secs: Some(120),
                reset_unix: None,
            },
            etag: None,
            body: None,
        }]);

        service_pending(&connection, &access(5), 200, &port).unwrap();
        service_pending(&connection, &access(5), 201, &port).unwrap();

        assert_eq!(port.seen_etags.lock().unwrap().len(), 1);
        assert_eq!(
            thala_store::facts::load_external_api_budget(&connection, 201, 5, 3_600)
                .unwrap()
                .backoff_until_unix,
            Some(320)
        );
        assert_eq!(
            thala_store::facts::load_forge_refresh_requests(&connection, true)
                .unwrap()
                .len(),
            1
        );
    }

    #[cfg(unix)]
    #[test]
    fn x8_forge_port_refuses_to_run_without_a_dedicated_forge_uid() {
        use super::GhCli;

        let directory = tempfile::tempdir().unwrap();
        let token_directory = directory.path().join("forge");
        std::fs::create_dir(&token_directory).unwrap();
        std::fs::write(token_directory.join("token"), "unit-test-token").unwrap();
        let config = configured_daemon(directory.path());
        let access = config.forge.as_ref().unwrap();

        assert!(
            GhCli::from_config(&config, access).is_err(),
            "a configured forge must never fall back to the daemon UID"
        );
    }

    #[cfg(unix)]
    #[test]
    fn x8_no_token_degrades_only_dependent() {
        use std::os::unix::fs::MetadataExt;

        let directory = tempfile::tempdir().unwrap();
        let mut config = configured_daemon(directory.path());
        let owner = std::fs::metadata(directory.path()).unwrap();
        config.forge_uid = Some((owner.uid(), owner.gid()));
        let connection = thala_store::connection::open_in_memory().unwrap();
        request(&connection, "pr:example/thala#42");

        service_configured_pending(&connection, &config, 55).unwrap();

        assert_eq!(
            thala_store::facts::load_forge_refresh_requests(&connection, true)
                .unwrap()
                .len(),
            1,
            "a missing token leaves only the dependent forge request pending"
        );
    }

    #[cfg(unix)]
    #[test]
    fn x8_configured_fake_gh_uses_only_inherited_fixture_environment() {
        use std::os::unix::fs::MetadataExt;

        use super::GhCli;

        let directory = tempfile::tempdir().unwrap();
        let token_directory = directory.path().join("forge");
        std::fs::create_dir(&token_directory).unwrap();
        std::fs::write(token_directory.join("token"), "unit-test-token").unwrap();

        let mut config = configured_daemon(directory.path());
        let owner = std::fs::metadata(directory.path()).unwrap();
        config.forge_uid = Some((owner.uid(), owner.gid()));
        config.inherited_env = BTreeMap::from([
            (
                "PATH".into(),
                directory.path().to_string_lossy().into_owned(),
            ),
            ("THALA_FAKE_GH_SCENARIO".into(), "fixture-scenario".into()),
            ("THALA_FAKE_GH_LOG".into(), "fixture-log".into()),
        ]);
        let access = config.forge.as_ref().unwrap();

        let port = GhCli::from_config(&config, access).unwrap();
        let command = port
            .command_for(&ForgeObjectKey("provider:github".into()), None)
            .unwrap();
        let environment = command
            .get_envs()
            .map(|(name, value)| (name.to_os_string(), value.map(OsString::from)))
            .collect::<BTreeMap<_, _>>();

        assert_eq!(
            environment,
            BTreeMap::from([
                (
                    OsString::from("GH_TOKEN"),
                    Some(OsString::from("unit-test-token"))
                ),
                (
                    OsString::from("PATH"),
                    Some(OsString::from(
                        directory.path().to_string_lossy().into_owned()
                    )),
                ),
                (
                    OsString::from("THALA_FAKE_GH_LOG"),
                    Some(OsString::from("fixture-log")),
                ),
                (
                    OsString::from("THALA_FAKE_GH_SCENARIO"),
                    Some(OsString::from("fixture-scenario")),
                ),
            ]),
            "the child receives only the credential, configured PATH, and explicit fixture paths"
        );
    }

    #[cfg(unix)]
    #[test]
    fn x8_gh_port_passes_the_etag_and_token_only_to_the_child() {
        use super::GhCli;

        let port = GhCli::for_test(
            PathBuf::from("fake-gh"),
            "unit-test-token".into(),
            BTreeMap::new(),
        );
        let command = port
            .command_for(
                &ForgeObjectKey("provider:github".into()),
                Some("\"etag-one\""),
            )
            .unwrap();
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            [
                std::ffi::OsStr::new("api"),
                std::ffi::OsStr::new("--include"),
                std::ffi::OsStr::new("-H"),
                std::ffi::OsStr::new("If-None-Match: \"etag-one\""),
                std::ffi::OsStr::new("rate_limit"),
            ]
        );
        assert_eq!(
            command
                .get_envs()
                .find(|(name, _)| *name == std::ffi::OsStr::new("GH_TOKEN"))
                .and_then(|(_, value)| value),
            Some(std::ffi::OsStr::new("unit-test-token"))
        );
        let response = parse_gh_response(
            &ForgeObjectKey("provider:github".into()),
            b"HTTP/2 304 Not Modified\r\nETag: \"etag-two\"\r\n\r\n",
            true,
        )
        .unwrap();
        assert_eq!(response.response, ForgeResponseKind::NotModified);
        assert_eq!(response.etag.as_deref(), Some("\"etag-two\""));
    }

    #[cfg(unix)]
    #[test]
    fn x8_fake_gh_fixture_environment_reaches_only_the_child() {
        use super::GhCli;

        let port = GhCli::for_test(
            PathBuf::from("fake-gh"),
            "unit-test-token".into(),
            BTreeMap::from([
                ("THALA_FAKE_GH_SCENARIO".into(), "fixture-scenario".into()),
                ("THALA_FAKE_GH_LOG".into(), "fixture-log".into()),
            ]),
        );
        let command = port
            .command_for(&ForgeObjectKey("provider:github".into()), None)
            .unwrap();

        assert_eq!(
            command
                .get_envs()
                .filter_map(|(name, value)| {
                    value.map(|value| (name.to_os_string(), value.to_os_string()))
                })
                .collect::<BTreeMap<_, _>>(),
            BTreeMap::from([
                (
                    OsString::from("GH_TOKEN"),
                    OsString::from("unit-test-token")
                ),
                (
                    OsString::from("THALA_FAKE_GH_LOG"),
                    OsString::from("fixture-log"),
                ),
                (
                    OsString::from("THALA_FAKE_GH_SCENARIO"),
                    OsString::from("fixture-scenario"),
                ),
            ]),
            "the fake-gh fixture needs its scenario and append-only log paths"
        );
    }

    #[test]
    fn x8_monitor_module_does_not_reference_forge_lint() {
        assert!(
            !monitor_references_forge(include_str!("monitor/m4/forge.rs")),
            "monitor status must use local SQLite rather than the forge worker"
        );
        assert!(
            monitor_references_forge("use crate::github::ForgePort;"),
            "the lint has a concrete forbidden-reference counterexample"
        );
    }

    fn monitor_references_forge(source: &str) -> bool {
        source.contains("crate::github") || source.contains("github::")
    }
}
