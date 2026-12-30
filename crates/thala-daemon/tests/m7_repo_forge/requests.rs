//! 同一份 SQLite 服務兩個合成 repo。只注入 forge port，不使用真實憑證或網路。
use super::*;
use rusqlite::Connection;
use std::cell::RefCell;
use thala_domain::git_operation::{GitOperation, GitOperationKind, GitOperationResult};
use thala_domain::job::JobIsolation;
use thala_domain::projection::DoctorKind;
use thala_domain::ship_candidate::TargetTip;
use thala_git::fixture::RepoFixture;
use thala_store::{facts, write};
use thala_testkit::builders::ClaimFactsBuilder;

struct Site {
    _root: tempfile::TempDir,
    _repos: [RepoFixture; 2],
    config: DaemonConfig,
}

impl Site {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let repos = [RepoFixture::init(false), RepoFixture::init(false)];
        let mut paths = crate::config::runtime_paths_from(root.path(), root.path());
        paths.credential_source_dir = root.path().to_string_lossy().into_owned();
        fs::create_dir_all(&paths.state_dir).unwrap();
        let repo = |id: &str, dir: &Path, limit: u32| {
            serde_json::json!({
                "repo_id": id, "repo_dir": dir, "forge": {
                    "repo_slug": format!("example/{id}"), "token_file": format!("access-{id}"),
                    "hourly_request_limit": limit, "periodic_secs": 0,
                }
            })
        };
        let raw = serde_json::json!({
            "paths": paths, "repos": [repo("alpha", repos[0].dir.path(), 4), repo("beta", repos[1].dir.path(), 7)],
            "harness_tables": [], "persona_uids": {}, "same_uid_execution_enabled":true,
            "discovery_concurrency":1, "launch_quota_max_age_secs":1, "job_timeout_secs":{},
            "gate_timeout_secs":1, "straggler_grace_secs":1, "kill_grace_secs":1,
            "retention_secs":1, "tick_interval_ms":1, "worktree_capacity":2,
            "job_git_identity":["fixture","fixture@example.invalid"], "powershell_bin":"pwsh",
            "inherited_env":{}, "toolchain_executables":{}
        });
        let file = root.path().join("daemon.json");
        fs::write(&file, raw.to_string()).unwrap();
        let config = crate::config::load_config(&file).unwrap();
        Self {
            _root: root,
            _repos: repos,
            config,
        }
    }

    fn connect(&self) -> thala_store::connection::StoreConnectionReceipt {
        thala_store::connection::open_path(Path::new(&self.config.paths.state_db)).unwrap()
    }
}

fn claim(db: &Connection, id: &str, number: u64) {
    let mut facts = ClaimFactsBuilder::new(id).build();
    facts.claim.repo = id.into();
    write::insert_spec(db, &facts.spec).unwrap();
    write::insert_workflow(db, &facts.workflow).unwrap();
    write::insert_claim_with_authorization_for_fixture(
        db,
        &facts.claim,
        &facts.authorization,
        None,
    )
    .unwrap();
    let tip = TargetTip {
        repo: facts.claim.repo.clone(),
        branch: facts.claim.target_branch.clone(),
        commit: facts.merge_queue.current_tip.clone(),
    };
    write::insert_snapshot(
        db,
        &Snapshot::new(
            SnapshotKind::GitTargetTip,
            Seq(1),
            SnapshotBody::GitTargetTip(tip),
        )
        .unwrap(),
    )
    .unwrap();
    write::insert_git_operation(
        db,
        &GitOperation {
            id: format!("pr-{id}").into(),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::CreatePullRequest,
            expected_source: None,
            expected_target: None,
            strategy: None,
            expected_result: None,
            ship_candidate: None,
            candidate: None,
            child_candidate: None,
            requested_seq: Seq(1),
            result: Some(GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: None,
                pr_number: Some(number),
                resync: None,
                archive: None,
                completed_seq: Seq(2),
            }),
        },
    )
    .unwrap();
}

fn request(db: &Connection, key: ForgeObjectKey) {
    assert!(write::request_forge_refresh(
        db,
        &ForgeRefreshIntent {
            key,
            reason: ForgeRefreshReason::Dependency,
            claim: None,
            requested_seq: Seq(0),
        }
    )
    .unwrap());
}

struct Offline<'a> {
    credential: String,
    calls: &'a RefCell<Vec<String>>,
}

impl ForgePort for Offline<'_> {
    fn fetch(
        &self,
        key: &ForgeObjectKey,
        etag: Option<&str>,
    ) -> Result<ForgeFetchRecord, ForgeError> {
        let endpoint = endpoint_for(key)?;
        self.calls
            .borrow_mut()
            .push(format!("{} {endpoint}", self.credential));
        let current = format!("etag-{}-{endpoint}", self.credential);
        if let Some(etag) = etag {
            assert_eq!(etag, current, "條件請求不可串用其他 repo 的 ETag");
            return parse_gh_response(key, b"HTTP/1.1 304 Not Modified\r\n\r\n", true);
        }
        let body = serde_json::json!({"number":42,"head":{"sha": self.credential},"state":"open"});
        parse_gh_response(
            key,
            format!("HTTP/1.1 200 OK\r\nETag: {current}\r\n\r\n{body}").as_bytes(),
            true,
        )
    }
}

fn serve(
    db: &Connection,
    config: &DaemonConfig,
    now: u64,
    unavailable: Option<&str>,
    calls: &RefCell<Vec<String>>,
) {
    repos::service(
        db,
        config,
        || now,
        |access| {
            if unavailable == Some(access.repo_slug.as_str()) {
                return Err(ForgeError::Spawn("測試憑證暫時不可用".into()));
            }
            Ok(Offline {
                credential: access.token_file.clone(),
                calls,
            })
        },
    )
    .unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn m7_repo_reload_observes_new_github_pr_without_restarting() {
    let site = Site::new();
    let db = site.connect();
    let path = site._root.path().join("daemon.json");
    let mut running = site.config.clone();
    running.repos.truncate(1);
    let publish =
        |config: &DaemonConfig| crate::envelope_io::write_json_atomic(&path, config).unwrap();
    publish(&running);
    running.watch_repos(&path).unwrap();
    assert!(!running.reload_repos());
    let mut changed = site.config.clone();
    changed.worktree_capacity += 1;
    publish(&changed);
    assert!(!running.reload_repos());
    assert_eq!(running.repos.len(), 1);
    assert_eq!(running.worktree_capacity, site.config.worktree_capacity);
    publish(&site.config);
    assert!(running.reload_repos());
    assert!(!running.reload_repos());
    claim(&db, "beta", 42);
    request(
        &db,
        ForgeObjectKey("pr:example/beta#42".into()).for_repo("beta"),
    );
    let calls = RefCell::new(Vec::new());
    serve(&db, &running, 10, None, &calls);
    assert_eq!(*calls.borrow(), ["access-beta repos/example/beta/pulls/42"]);
    let facts = facts::load_claim_facts(&db, &"beta".into()).unwrap();
    assert!(matches!(&facts.snapshots[&SnapshotKind::PullRequest].body,
        SnapshotBody::PullRequest { number: 42, head, .. } if head.as_ref() == "access-beta"));
}

#[test]
fn m7_repo_forge_same_number_separates_cache_and_shares_budget_after_restart() {
    let site = Site::new();
    let db = site.connect();
    let calls = RefCell::new(Vec::new());
    let queue = |db: &Connection| {
        for id in ["alpha", "beta"] {
            request(
                db,
                ForgeObjectKey(format!("pr:example/{id}#42")).for_repo(id),
            );
        }
    };
    for id in ["alpha", "beta"] {
        claim(&db, id, 42);
    }
    queue(&db);
    serve(&db, &site.config, 10, None, &calls);
    assert_eq!(
        *calls.borrow(),
        [
            "access-alpha repos/example/alpha/pulls/42",
            "access-beta repos/example/beta/pulls/42"
        ]
    );
    let assert_heads = |db: &Connection| {
        for id in ["alpha", "beta"] {
            let facts = facts::load_claim_facts(db, &id.into()).unwrap();
            assert!(
                matches!(&facts.snapshots[&SnapshotKind::PullRequest].body, SnapshotBody::PullRequest {number:42,head,..} if head.as_ref()==format!("access-{id}"))
            );
        }
    };
    assert_heads(&db);
    queue(&db);
    serve(&db, &site.config, 20, None, &calls);
    assert_eq!(calls.borrow().len(), 4);
    assert_heads(&db);
    for id in ["alpha", "beta"] {
        let key = ForgeObjectKey(format!("pr:example/{id}#42")).for_repo(id);
        let cache = facts::load_forge_etag(&db, &key).unwrap().unwrap();
        assert_eq!(cache.last_response, ForgeResponseKind::NotModified);
    }
    assert_eq!(request_manual_refresh(&db, &site.config).unwrap(), 2);
    assert_eq!(request_manual_refresh(&db, &site.config).unwrap(), 0);
    drop(db);
    let db = site.connect();
    serve(&db, &site.config, 30, None, &calls);
    assert_eq!(calls.borrow().len(), 4);
    assert_eq!(
        facts::load_forge_refresh_requests(&db, true).unwrap().len(),
        2
    );
    assert_eq!(
        facts::load_external_api_budget(&db, 30, 4, 3600)
            .unwrap()
            .used_requests,
        4
    );
    serve(&db, &site.config, 3601, None, &calls);
    assert_eq!(
        &calls.borrow()[4..],
        ["access-alpha rate_limit", "access-beta rate_limit"]
    );
    let provider = |id: &str| {
        facts::load_claim_facts(&db, &id.into()).unwrap().snapshots[&SnapshotKind::ProviderStatus]
            .id
            .clone()
    };
    assert_ne!(provider("alpha"), provider("beta"));
}

#[test]
fn m7_repo_forge_credential_failure_and_mismatched_target_are_isolated() {
    let mut site = Site::new();
    let db = site.connect();
    let calls = RefCell::new(Vec::new());
    request(
        &db,
        ForgeObjectKey("pr:example/beta#42".into()).for_repo("alpha"),
    );
    request_manual_refresh(&db, &site.config).unwrap();
    serve(&db, &site.config, 10, Some("example/alpha"), &calls);
    assert_eq!(*calls.borrow(), ["access-beta rate_limit"]);
    serve(&db, &site.config, 20, None, &calls);
    assert_eq!(
        *calls.borrow(),
        ["access-beta rate_limit", "access-alpha rate_limit"]
    );
    assert_eq!(
        facts::load_external_api_budget(&db, 20, 4, 3600)
            .unwrap()
            .used_requests,
        2
    );
    site.config.repos[0].forge.as_mut().unwrap().repo_slug = "invalid".into();
    let entries = doctor_entries(&db, &site.config, Some(JobIsolation::SameUidOptIn), 20);
    assert!(entries
        .iter()
        .any(|entry| entry.detail.contains("repo alpha") && entry.detail.contains("設定無效")));
    request_manual_refresh(&db, &site.config).unwrap();
    serve(&db, &site.config, 30, None, &calls);
    assert_eq!(&calls.borrow()[2..], ["access-beta rate_limit"]);
}

#[test]
fn m7_repo_forge_missing_credentials_still_degrade_when_queries_apply() {
    use crate::config::DeploymentKind::{Container, Local};
    use JobIsolation::{SameUidOptIn, UidSeparated};

    let site = Site::new();
    let db = site.connect();
    let mut config = site.config.for_repo("alpha").unwrap().into_owned();
    for (deployment, isolation, forge_uid) in [
        (Local, Some(UidSeparated), None),
        (Local, None, None),
        (Container, Some(UidSeparated), None),
        (Local, Some(SameUidOptIn), Some((23_011, 23_011))),
    ] {
        config.deployment = deployment;
        config.forge_uid = forge_uid;
        let entries = doctor_entries(&db, &config, isolation, 20);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].kind, DoctorKind::ForgeDegraded);
    }
}

#[test]
fn m7_repo_forge_periodic_refresh_only_uses_own_active_dependencies() {
    let mut site = Site::new();
    let db = site.connect();
    claim(&db, "alpha", 42);
    claim(&db, "beta", 67);
    for repo in &mut site.config.repos {
        let access = repo.forge.as_mut().unwrap();
        access.periodic_secs = 600;
        for number in [42, 67] {
            write::record_forge_etag(
                &db,
                &thala_domain::forge::ForgeEtagRecord {
                    key: ForgeObjectKey(format!("pr:{}#{number}", access.repo_slug))
                        .for_repo(&repo.repo_id),
                    etag: None,
                    last_response: ForgeResponseKind::Fresh,
                    fetched_unix: 0,
                },
                None,
            )
            .unwrap();
        }
        schedule_periodic_for(&db, access, Some(&repo.repo_id), 3600).unwrap();
    }
    let keys = facts::load_forge_refresh_requests(&db, true)
        .unwrap()
        .into_iter()
        .map(|intent| intent.key.0)
        .collect::<Vec<_>>();
    assert_eq!(
        keys,
        [
            "repo:alpha:provider:github",
            "repo:alpha:pr:example/alpha#42",
            "repo:beta:provider:github",
            "repo:beta:pr:example/beta#67"
        ]
    );
}

#[cfg(unix)]
#[path = "health.rs"]
mod health;
