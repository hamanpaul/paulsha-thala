#![cfg(feature = "test-support")]

mod common;

use std::fs;
use std::process::Output;

use common::monitor::Fixture;
use thala_daemon::config::{DaemonConfig, ForgeAccessRecord, RepoRegistrationRecord};
use thala_domain::forge::{ForgeEtagRecord, ForgeObjectKey, ForgeRefreshReason, ForgeResponseKind};
use thala_domain::release::RefreshKind;

fn site() -> (Fixture, DaemonConfig) {
    let fixture = Fixture::new();
    let mut config = common::cli::config(&fixture.runtime).unwrap();
    let root = fixture.runtime.root.path();
    config
        .inherited_env
        .insert("THALA_RUN_DIR".into(), root.to_string_lossy().into_owned());
    let beta = root.join("beta");
    fs::create_dir(&beta).unwrap();
    fixture
        .runtime
        .git_at(&beta, &["init", "-q", "-b", "main"])
        .unwrap();
    config.repos = [
        (
            "alpha",
            std::mem::take(&mut config.repo_dir),
            "org/alpha",
            10,
            3600,
        ),
        (
            "team/beta",
            beta.to_string_lossy().into_owned(),
            "org/beta",
            4,
            60,
        ),
    ]
    .into_iter()
    .map(
        |(id, repo_dir, slug, hourly_request_limit, periodic_secs)| RepoRegistrationRecord {
            repo_id: id.into(),
            repo_dir,
            target_branch: None,
            forge: Some(ForgeAccessRecord {
                repo_slug: slug.into(),
                token_file: "forge/nonexistent".into(),
                hourly_request_limit,
                periodic_secs,
            }),
        },
    )
    .collect();
    config.validate().unwrap();
    (fixture, config)
}

fn run(fixture: &Fixture, config: &DaemonConfig, args: &[&str], code: i32) -> Output {
    let output = common::cli::run(&fixture.runtime, config, args).unwrap();
    assert_eq!(output.status.code(), Some(code), "{args:?}: {output:?}");
    output
}

#[test]
fn m7_repo_health_observes_only_enabled_periodic_forge_refreshes() {
    let (fixture, mut config) = site();
    let _server = fixture.start_server();
    // 尚未留下刷新紀錄不代表過期。
    run(&fixture, &config, &["health"], 0);
    let db = fixture.open_database();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    // 共用 worker 剛刷新過 alpha，只有 beta 逾期。停用 beta 時保留原紀錄。
    for (repo, fetched_unix) in [("alpha", now), ("team/beta", now - 600)] {
        thala_store::write::record_forge_etag(
            &db,
            &ForgeEtagRecord {
                key: ForgeObjectKey("provider:github".into()).for_repo(repo),
                etag: None,
                last_response: ForgeResponseKind::Fresh,
                fetched_unix,
            },
            None,
        )
        .unwrap();
    }
    thala_store::write::record_refresh_freshness(&db, RefreshKind::ForgeRefresh, now, None)
        .unwrap();
    let stale = run(&fixture, &config, &["health"], 2);
    assert!(String::from_utf8_lossy(&stale.stderr).contains("刷新逾期"));
    config.repos[1].forge.as_mut().unwrap().periodic_secs = 0;
    run(&fixture, &config, &["health", "--quiet"], 0);
    config.repos[1].forge.as_mut().unwrap().periodic_secs = 60;
    config.repos[1].forge.as_mut().unwrap().repo_slug = "malformed".into();
    run(&fixture, &config, &["health"], 0);
    config.repos[1].forge = None;
    config.repos[0].forge.as_mut().unwrap().periodic_secs = 0;
    run(&fixture, &config, &["health"], 0);
}

#[cfg(unix)]
#[test]
fn m7_repo_health_and_runtime_skip_only_inapplicable_forge_refreshes() {
    use thala_domain::job::JobIsolation::{SameUidOptIn, UidSeparated};

    let (fixture, mut config) = site();
    config.managed_release = true;
    config.docker_probe_secs = 60;
    let single = config.for_repo("team/beta").unwrap();
    let db = fixture.open_database();
    let stale = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        - 600;
    // 單 repo 用共用紀錄，清單模式則依各 repo 的 provider 判定。
    thala_store::write::record_refresh_freshness(&db, RefreshKind::ForgeRefresh, stale, None)
        .unwrap();
    thala_store::write::record_forge_etag(
        &db,
        &ForgeEtagRecord {
            key: ForgeObjectKey("provider:github".into()).for_repo("team/beta"),
            etag: None,
            last_response: ForgeResponseKind::Fresh,
            fetched_unix: stale,
        },
        None,
    )
    .unwrap();
    let _server = fixture.start_server();
    let check = |isolation, exit, stale_probe| {
        fs::write(
            std::path::Path::new(&config.paths.state_dir).join("daemon-ready.json"),
            serde_json::json!({"runtime_instance_id":"health", "isolation": isolation}).to_string(),
        )
        .unwrap();
        for config in [single.as_ref(), &config] {
            let health = run(&fixture, config, &["health"], exit);
            if exit == 2 {
                assert!(String::from_utf8_lossy(&health.stderr).contains("刷新逾期"));
            }
            let output = run(&fixture, config, &["status", "--runtime"], 0);
            let runtime: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            let refresh = runtime["refresh"].as_array().unwrap();
            let has = |kind: &str| refresh.iter().any(|entry| entry["kind"] == kind);
            assert_eq!(has("forge_refresh"), isolation == UidSeparated, "{runtime}");
            assert_eq!(has("docker_api_probe"), stale_probe, "{runtime}");
        }
    };
    check(SameUidOptIn, 0, false);
    check(UidSeparated, 2, false);
    thala_store::write::record_refresh_freshness(&db, RefreshKind::DockerApiProbe, stale, None)
        .unwrap();
    check(SameUidOptIn, 2, true);
}

#[test]
fn m7_repo_health_manual_requests_keep_separate_keys_and_one_api_window() {
    let (fixture, mut config) = site();
    let db = fixture.open_database();
    let count_snapshots = || {
        db.query_row("SELECT count(*) FROM snapshots", [], |row| {
            row.get::<_, u64>(0)
        })
        .unwrap()
    };
    let before = count_snapshots();
    for expected in [2, 0] {
        let output = run(&fixture, &config, &["refresh", "--forge", "--json"], 0);
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["forge請求數"], expected);
    }
    let requests = thala_store::facts::load_forge_refresh_requests(&db, true).unwrap();
    assert_eq!(requests.len(), 2);
    for repo in ["alpha", "team/beta"] {
        let key = ForgeObjectKey("provider:github".into()).for_repo(repo);
        assert!(requests
            .iter()
            .any(|r| r.key == key && r.reason == ForgeRefreshReason::Manual));
    }
    let status = String::from_utf8(run(&fixture, &config, &["forge"], 0).stdout).unwrap();
    assert_eq!(
        status.matches("window requests: 0/4").count(),
        1,
        "{status}"
    );
    for repo in ["alpha", "team/beta"] {
        assert!(
            status
                .lines()
                .any(|line| line.contains(&format!("repo {repo}"))
                    && line.contains("待處理請求 1 筆")),
            "{status}"
        );
    }
    config.repos[1].forge = None;
    let status = String::from_utf8(run(&fixture, &config, &["forge"], 0).stdout).unwrap();
    assert!(status.contains("repo team/beta，forge 未設定"), "{status}");
    assert!(
        status.contains("無法對應 repo 的待處理請求 1 筆"),
        "{status}"
    );
    assert_eq!(
        thala_store::facts::load_forge_refresh_requests(&db, true).unwrap(),
        requests
    );
    assert_eq!(count_snapshots(), before);
}

#[test]
fn m7_repo_health_single_checkout_maintenance_never_uses_the_current_directory() {
    let (fixture, config) = site();
    // 讓命令的工作目錄也是 Git checkout，錯用空路徑不能恰巧得到正確結果。
    let root = fixture.runtime.root.path();
    fixture
        .runtime
        .git_at(root, &["init", "-q", "-b", "main"])
        .unwrap();
    run(&fixture, &config, &["admin", "check-config"], 0);
    run(&fixture, &config, &["admin", "claims"], 0);
    for args in [
        &["admin", "init-layout", "--repair"][..],
        &["admin", "retire-inventory"],
        &["admin", "post-install-facts", "--target-branch", "main"],
        &[
            "report",
            "--cohort",
            "--bypass-audit",
            "--target-ref",
            "main",
        ],
    ] {
        let error = run(&fixture, &config, args, 3);
        assert!(
            String::from_utf8_lossy(&error.stderr).contains("repo"),
            "{error:?}"
        );
    }
}
