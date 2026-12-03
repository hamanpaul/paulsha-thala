#[cfg(all(unix, feature = "test-support"))]
mod common;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};

use thala_daemon::config::ForgeAccessRecord;
use thala_daemon::github::{service_pending, ForgeError, ForgeFetchRecord, ForgePort};
use thala_domain::forge::{
    ForgeObjectKey, ForgeRefreshIntent, ForgeRefreshReason, ForgeResponseKind,
};
use thala_domain::ids::Seq;

const FORBIDDEN_LITERALS: &[&str] = &[
    "POST",
    "PATCH",
    "PUT",
    "DELETE",
    "--method",
    "-X",
    "-f",
    "-F",
    "--field",
    "--raw-field",
    "--input",
    "push",
    "create",
    "merge",
];

fn forge_write_violations(source: &str) -> Vec<String> {
    let production = source
        .split("#[cfg(test)]\nmod tests")
        .next()
        .unwrap_or(source);
    let mut violations = Vec::new();

    for literal in FORBIDDEN_LITERALS {
        let quoted = format!("\"{literal}\"");
        if production.contains(&quoted) {
            violations.push(format!("forbidden forge write literal {quoted}"));
        }
    }

    if let Some(body) = function_body(production, "fn command_for(") {
        for argument in string_arguments(body, ".arg(") {
            if !["api", "--include", "-H"].contains(&argument.as_str()) {
                violations.push(format!(
                    "command_for has disallowed string argument {argument:?}"
                ));
            }
        }
        for literal in format_literals(body) {
            if !literal.starts_with("If-None-Match:") {
                violations.push(format!("command_for formats disallowed header {literal:?}"));
            }
        }
    }

    let source_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for (relative_path, contents) in rust_sources(&source_root) {
        if relative_path == Path::new("github.rs") {
            continue;
        }
        if has_gh_command(&contents) {
            violations.push(format!(
                "{} starts gh outside the forge module",
                relative_path.display()
            ));
        }
    }

    violations
}

fn function_body<'a>(source: &'a str, signature: &str) -> Option<&'a str> {
    let start = source.find(signature)?;
    let open = source[start..].find('{')? + start;
    let bytes = source.as_bytes();
    let mut depth = 1usize;
    let mut index = open + 1;
    while index < bytes.len() {
        if bytes[index..].starts_with(b"//") {
            index = bytes[index..]
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(bytes.len(), |offset| index + offset + 1);
            continue;
        }
        if bytes[index..].starts_with(b"/*") {
            index = skip_block_comment(bytes, index);
            continue;
        }
        if bytes[index] == b'"' {
            index = skip_quoted_string(bytes, index);
            continue;
        }
        match bytes[index] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&source[open + 1..index]);
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}

fn skip_quoted_string(bytes: &[u8], quote: usize) -> usize {
    let mut index = quote + 1;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index = (index + 2).min(bytes.len()),
            b'"' => return index + 1,
            _ => index += 1,
        }
    }
    bytes.len()
}

fn skip_block_comment(bytes: &[u8], start: usize) -> usize {
    let mut depth = 1usize;
    let mut index = start + 2;
    while index < bytes.len() && depth > 0 {
        if bytes[index..].starts_with(b"/*") {
            depth += 1;
            index += 2;
        } else if bytes[index..].starts_with(b"*/") {
            depth -= 1;
            index += 2;
        } else {
            index += 1;
        }
    }
    index
}

fn string_arguments(body: &str, call: &str) -> Vec<String> {
    let bytes = body.as_bytes();
    let mut arguments = Vec::new();
    let mut cursor = 0;
    while let Some(offset) = body[cursor..].find(call) {
        cursor += offset + call.len();
        while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
            cursor += 1;
        }
        if bytes.get(cursor) != Some(&b'"') {
            continue;
        }
        let end = skip_quoted_string(bytes, cursor);
        if end <= cursor + 1 {
            continue;
        }
        arguments.push(body[cursor + 1..end - 1].to_owned());
        cursor = end;
    }
    arguments
}

fn format_literals(body: &str) -> Vec<String> {
    let mut literals = Vec::new();
    let mut cursor = 0;
    while let Some(offset) = body[cursor..].find("format!") {
        cursor += offset + "format!".len();
        let Some(open) = body[cursor..].find('(').map(|offset| cursor + offset + 1) else {
            continue;
        };
        let Some((literal, end)) = first_string_literal(&body[open..]) else {
            literals.push(String::new());
            continue;
        };
        literals.push(literal);
        cursor = open + end;
    }
    literals
}

fn first_string_literal(source: &str) -> Option<(String, usize)> {
    let leading = source.len() - source.trim_start().len();
    let bytes = source.as_bytes();
    let quote = leading;
    if bytes.get(quote) != Some(&b'"') {
        return None;
    }
    let end = skip_quoted_string(bytes, quote);
    (end > quote + 1).then(|| (source[quote + 1..end - 1].to_owned(), end))
}

fn has_gh_command(source: &str) -> bool {
    source.contains("Command::new(\"gh\")")
}

fn rust_sources(root: &Path) -> Vec<(PathBuf, String)> {
    fn collect(root: &Path, directory: &Path, sources: &mut Vec<(PathBuf, String)>) {
        for entry in fs::read_dir(directory).expect("read daemon source directory") {
            let path = entry.expect("read daemon source entry").path();
            if path.is_dir() {
                collect(root, &path, sources);
            } else if path.extension().and_then(|extension| extension.to_str()) == Some("rs") {
                let relative = path
                    .strip_prefix(root)
                    .expect("Rust source must be below daemon source root")
                    .to_path_buf();
                let contents = fs::read_to_string(&path).expect("read daemon Rust source");
                sources.push((relative, contents));
            }
        }
    }

    let mut sources = Vec::new();
    collect(root, root, &mut sources);
    sources.sort_by(|left, right| left.0.cmp(&right.0));
    sources
}

#[test]
fn s8_forge_never_attempts_write_endpoints_lint() {
    let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/github.rs"))
        .expect("read forge source");
    assert!(
        forge_write_violations(&source).is_empty(),
        "forge source contains write violations: {:#?}",
        forge_write_violations(&source)
    );

    let method_override = r#"
        fn command_for() {
            command.arg("api").arg("--method").arg("POST");
        }
    "#;
    assert!(
        forge_write_violations(method_override)
            .iter()
            .any(|violation| violation.contains("--method") && violation.contains("command_for")),
        "lint missed a write method override"
    );

    let gh_write_command = r#"Command::new("gh").arg("pr").arg("create")"#;
    assert!(
        !forge_write_violations(gh_write_command).is_empty(),
        "lint missed a gh write command"
    );
}

struct RecordingForgePort<'a> {
    connection: &'a rusqlite::Connection,
    calls: RefCell<Vec<(ForgeObjectKey, Option<String>)>>,
    responses: RefCell<VecDeque<ForgeFetchRecord>>,
}

impl ForgePort for RecordingForgePort<'_> {
    fn fetch(
        &self,
        key: &ForgeObjectKey,
        etag: Option<&str>,
    ) -> Result<ForgeFetchRecord, ForgeError> {
        let mut calls = self.calls.borrow_mut();
        calls.push((key.clone(), etag.map(str::to_owned)));
        let charged: usize = self
            .connection
            .query_row(
                "SELECT requests FROM forge_api_windows WHERE window_start_unix = 3600",
                [],
                |row| row.get(0),
            )
            .expect("request budget must be persisted before fetch");
        assert_eq!(charged, calls.len(), "D-30 requires charging before fetch");
        Ok(self
            .responses
            .borrow_mut()
            .pop_front()
            .expect("unexpected forge fetch: cached 304 must not retry unconditionally"))
    }
}

#[cfg(all(unix, feature = "test-support"))]
#[test]
fn s8_fake_gh_etag_reuse_304_budget_accounting() {
    // Catch a lost conditional header, a replacement snapshot on 304, an unconditional retry,
    // or a request charged after fetch / refunded after 304 (D-30, M5 SP4). This drives the real
    // `GhCli` through `thala-fake-gh`: the first response is 200 + ETag, the second is 304.
    use std::os::unix::fs::{symlink, MetadataExt};

    let root = tempfile::tempdir().expect("isolated forge fixture root");
    let bin = root.path().join("gh-bin");
    fs::create_dir(&bin).unwrap();
    symlink(env!("CARGO_BIN_EXE_thala-fake-gh"), bin.join("gh")).unwrap();
    let scenario = root.path().join("scenario.json");
    let log = root.path().join("calls.jsonl");
    fs::write(
        &scenario,
        serde_json::to_vec(&serde_json::json!({"responses": [
            {"status": 200, "etag": "W/\"e1\"", "body": {"resources": {}}},
            {"status": 304},
        ]}))
        .unwrap(),
    )
    .unwrap();
    let credentials = root.path().join("credentials");
    fs::create_dir_all(credentials.join("forge")).unwrap();
    fs::write(credentials.join("forge/token"), "fixture-token").unwrap();
    let owner = fs::metadata(&credentials).unwrap();
    let state = root.path().join("state");
    let config: thala_daemon::config::DaemonConfig = serde_json::from_value(serde_json::json!({
        "paths": {
            "state_dir": state,
            "state_db": state.join("state.db"),
            "runtime_root": root.path().join("runtime"),
            "worktree_root": root.path().join("worktrees"),
            "isolation_root": root.path().join("isolation"),
            "job_home_root": root.path().join("homes"),
            "skill_mount_root": root.path().join("skill-mounts"),
            "skills_root": root.path().join("skills"),
            "skill_cache_root": root.path().join("skill-cache"),
            "credential_source_home": root.path().join("credential-home"),
            "monitor_endpoint": state.join("monitor.sock"),
            "credential_source_dir": credentials,
        },
        "repo_dir": root.path().join("repo"),
        "harness_tables": [],
        "harness_executables": {},
        "persona_uids": {},
        "core_uid": null,
        "forge_uid": [owner.uid(), owner.gid()],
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
        "inherited_env": {
            "PATH": bin,
            "THALA_FAKE_GH_SCENARIO": scenario,
            "THALA_FAKE_GH_LOG": log,
        },
        "toolchain_executables": {},
        "forge": {
            "repo_slug": "example/thala",
            "token_file": "forge/token",
            "hourly_request_limit": 5,
            "periodic_secs": 0,
        },
    }))
    .expect("fake gh daemon config");

    let connection = thala_store::connection::open_in_memory().expect("open isolated forge store");
    let key = ForgeObjectKey("provider:github".into());
    let intent = ForgeRefreshIntent {
        key: key.clone(),
        reason: ForgeRefreshReason::Manual,
        claim: None,
        requested_seq: Seq(0),
    };
    let snapshot_count = || {
        connection
            .query_row("SELECT count(*) FROM snapshots", [], |row| {
                row.get::<_, u64>(0)
            })
            .expect("count persisted snapshots")
    };
    let cached_snapshot = || {
        connection
            .query_row(
                "SELECT etag, snapshot_id FROM forge_etags WHERE object_key = ?1",
                [&key.0],
                |row| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, String>(1)?)),
            )
            .expect("read cached provider ETag and snapshot")
    };
    let logged_calls = || -> Vec<serde_json::Value> {
        fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).expect("fake gh call record is JSON"))
            .collect()
    };

    let snapshots_before = snapshot_count();
    assert!(thala_store::write::request_forge_refresh(&connection, &intent).unwrap());
    thala_daemon::github::service_configured_pending(&connection, &config, 3_610)
        .expect("service initial provider refresh");
    assert_eq!(snapshot_count(), snapshots_before + 1);
    let cached_after_fresh = cached_snapshot();
    assert_eq!(cached_after_fresh.0.as_deref(), Some("W/\"e1\""));
    let calls = logged_calls();
    assert_eq!(calls.len(), 1);
    assert!(
        calls[0]["if_none_match"].is_null(),
        "the first request must be unconditional: {}",
        calls[0]
    );

    assert!(thala_store::write::request_forge_refresh(&connection, &intent).unwrap());
    thala_daemon::github::service_configured_pending(&connection, &config, 3_620)
        .expect("service conditional provider refresh");
    let calls = logged_calls();
    assert_eq!(
        calls.len(),
        2,
        "304 must not trigger an unconditional retry: {calls:#?}"
    );
    assert_eq!(
        calls[1]["if_none_match"].as_str(),
        Some("W/\"e1\""),
        "the second request must reuse the weak ETag: {}",
        calls[1]
    );
    let argv: Vec<&str> = calls[1]["args"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(serde_json::Value::as_str)
        .collect();
    assert!(
        argv.contains(&"If-None-Match: W/\"e1\""),
        "second argv must carry If-None-Match with the first ETag: {argv:?}"
    );
    assert_eq!(
        snapshot_count(),
        snapshots_before + 1,
        "304 must reuse the snapshot"
    );
    assert_eq!(
        cached_snapshot(),
        cached_after_fresh,
        "304 must retain ETag and snapshot identity"
    );
    let windows: Vec<(u64, u64, u64, u64)> = connection
        .prepare(
            "SELECT window_start_unix, requests, not_modified, consecutive_failures
             FROM forge_api_windows ORDER BY window_start_unix",
        )
        .unwrap()
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        windows,
        vec![(3_600, 2, 1, 0)],
        "Thala charges both requests, including 304"
    );
}

#[test]
fn m5_thr5_github_throttle_response_classification() {
    use thala_domain::trial::ProviderKind;

    // Catch missing 429 events, a permission-only 403 counted as throttling, a dropped
    // reset-only 403, or truncation of Retry-After when converting to the store contract.
    let cases = [
        (
            ForgeResponseKind::Forbidden {
                retry_after_secs: Some(120),
                reset_unix: None,
            },
            Some(Some(120)),
        ),
        (
            ForgeResponseKind::Forbidden {
                retry_after_secs: None,
                reset_unix: Some(4_000),
            },
            Some(None),
        ),
        (
            ForgeResponseKind::Forbidden {
                retry_after_secs: Some(0),
                reset_unix: None,
            },
            Some(Some(0)),
        ),
        (
            ForgeResponseKind::Forbidden {
                retry_after_secs: None,
                reset_unix: None,
            },
            None,
        ),
        (
            ForgeResponseKind::TooManyRequests {
                retry_after_secs: None,
                reset_unix: None,
            },
            Some(None),
        ),
        (
            ForgeResponseKind::TooManyRequests {
                retry_after_secs: Some(u64::from(u32::MAX) + 1),
                reset_unix: None,
            },
            Some(Some(u32::MAX)),
        ),
        (ForgeResponseKind::Malformed, None),
        (ForgeResponseKind::Transport, None),
    ];
    for (response, expected_retry) in cases {
        let connection = thala_store::connection::open_in_memory().unwrap();
        let access = ForgeAccessRecord {
            repo_slug: "example/thala".into(),
            token_file: "forge/token".into(),
            hourly_request_limit: 20,
            periodic_secs: 0,
        };
        let key = ForgeObjectKey("provider:github".into());
        thala_store::write::request_forge_refresh(
            &connection,
            &ForgeRefreshIntent {
                key,
                reason: ForgeRefreshReason::Manual,
                claim: None,
                requested_seq: Seq(0),
            },
        )
        .unwrap();
        let port = RecordingForgePort {
            connection: &connection,
            calls: RefCell::new(Vec::new()),
            responses: RefCell::new(VecDeque::from([ForgeFetchRecord {
                response: response.clone(),
                etag: None,
                body: None,
                issue: None,
                rate_limited: expected_retry.is_some(),
            }])),
        };
        service_pending(&connection, &access, 3_610, &port).unwrap();
        let events = thala_store::facts::load_provider_throttle_events(&connection).unwrap();
        assert_eq!(
            events.len(),
            usize::from(expected_retry.is_some()),
            "{response:?}"
        );
        if let Some(retry) = expected_retry {
            assert!(events[0].id.starts_with("thr-"));
            assert_eq!(events[0].provider, ProviderKind::Github);
            assert_eq!(events[0].observed_unix, 3_610);
            assert_eq!(events[0].retry_after_secs, retry);
            assert_eq!(events[0].job, None);
        }
    }
}

#[cfg(all(unix, feature = "test-support"))]
#[test]
fn m5_thr5_github_secondary_limit_recorded_and_backoff() {
    use thala_daemon::github::service_configured_pending;
    use thala_domain::trial::ProviderKind;

    // F-THR5: use the real configured forge worker and fake only the external gh process.
    // Removing event recording or bypassing the existing Retry-After must fail this fixture.
    for secondary_limit in [true, false] {
        let runtime = common::TestRuntime::new().unwrap();
        let mut config = common::daemon_config(&runtime).unwrap();
        let response = if secondary_limit {
            serde_json::json!({
                "status": 403,
                "retry_after_secs": 120,
                "body": {"message": "You have exceeded a secondary rate limit"}
            })
        } else {
            // GitHub attaches x-ratelimit-reset to authenticated 403s too; a permission error
            // carrying it must still be neither a throttle event nor a reset-length backoff.
            serde_json::json!({
                "status": 403,
                "reset_unix": 4_000,
                "body": {"message": "Resource not accessible by integration"}
            })
        };
        let log = configure_fake_gh(runtime.root.path(), &mut config, response);
        let connection = thala_store::connection::open_in_memory().unwrap();
        thala_store::write::request_forge_refresh(
            &connection,
            &ForgeRefreshIntent {
                key: ForgeObjectKey("provider:github".into()),
                reason: ForgeRefreshReason::Manual,
                claim: None,
                requested_seq: Seq(0),
            },
        )
        .unwrap();
        let calls = || fs::read_to_string(&log).unwrap().lines().count();

        service_configured_pending(&connection, &config, 1_000).unwrap();
        assert_eq!(calls(), 1, "the configured worker must reach fake gh");
        let events = thala_store::facts::load_provider_throttle_events(&connection).unwrap();
        if !secondary_limit {
            assert!(events.is_empty(), "permission-only 403 is not a throttle");
            // M4 behavior: a permission 403 carrying x-ratelimit-reset backs off until that
            // reset time (4000), without being recorded as a throttle event.
            for now in [1_001, 3_999] {
                service_configured_pending(&connection, &config, now).unwrap();
                assert_eq!(calls(), 1, "permission 403 must wait until reset at {now}");
            }
            service_configured_pending(&connection, &config, 4_000).unwrap();
            assert_eq!(
                calls(),
                2,
                "permission 403 retries once x-ratelimit-reset has passed"
            );
            assert!(
                thala_store::facts::load_provider_throttle_events(&connection)
                    .unwrap()
                    .is_empty()
            );
            continue;
        }
        assert_eq!(
            events.len(),
            1,
            "secondary limit must persist a throttle event"
        );
        assert!(events[0].id.starts_with("thr-"));
        assert_eq!(events[0].provider, ProviderKind::Github);
        assert_eq!(events[0].observed_unix, 1_000);
        assert_eq!(events[0].retry_after_secs, Some(120));
        assert_eq!(events[0].job, None);

        for now in [1_001, 1_119] {
            service_configured_pending(&connection, &config, now).unwrap();
            assert_eq!(calls(), 1, "must respect Retry-After at {now}");
            assert_eq!(
                thala_store::facts::load_provider_throttle_events(&connection).unwrap(),
                events,
                "a deferred tick must not create another throttle event"
            );
        }
        service_configured_pending(&connection, &config, 1_121).unwrap();
        assert_eq!(calls(), 2, "must retry after the 120-second backoff");
        let retried = thala_store::facts::load_provider_throttle_events(&connection).unwrap();
        assert_eq!(retried.len(), 2);
        assert_ne!(retried[0].id, retried[1].id);
        assert_eq!(retried[1].observed_unix, 1_121);
        assert_eq!(retried[1].provider, ProviderKind::Github);
        assert_eq!(retried[1].retry_after_secs, Some(120));
        assert_eq!(retried[1].job, None);
    }
}

#[cfg(all(unix, feature = "test-support"))]
fn configure_fake_gh(
    root: &Path,
    config: &mut thala_daemon::config::DaemonConfig,
    response: serde_json::Value,
) -> PathBuf {
    use std::os::unix::fs::{symlink, MetadataExt};

    let bin = root.join("fake-gh-bin");
    fs::create_dir(&bin).unwrap();
    symlink(env!("CARGO_BIN_EXE_thala-fake-gh"), bin.join("gh")).unwrap();
    let scenario = root.join("gh-scenario.json");
    let log = root.join("gh-calls.jsonl");
    fs::write(
        &scenario,
        serde_json::to_vec(&serde_json::json!({"responses": [response]})).unwrap(),
    )
    .unwrap();
    let credentials = root.join("forge-credentials");
    fs::create_dir_all(credentials.join("forge")).unwrap();
    fs::write(credentials.join("forge/token"), "fixture-token").unwrap();
    let owner = fs::metadata(&credentials).unwrap();
    config.paths.credential_source_dir = credentials.to_string_lossy().into_owned();
    config.forge_uid = Some((owner.uid(), owner.gid()));
    config.forge = Some(ForgeAccessRecord {
        repo_slug: "example/thala".into(),
        token_file: "forge/token".into(),
        hourly_request_limit: 20,
        periodic_secs: 0,
    });
    let path = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(
        config.inherited_env.get("PATH").unwrap(),
    )))
    .unwrap();
    config
        .inherited_env
        .insert("PATH".into(), path.to_string_lossy().into_owned());
    config.inherited_env.insert(
        "THALA_FAKE_GH_SCENARIO".into(),
        scenario.to_string_lossy().into_owned(),
    );
    config.inherited_env.insert(
        "THALA_FAKE_GH_LOG".into(),
        log.to_string_lossy().into_owned(),
    );
    log
}
