//! WP14d J8/J9 regressions, real isolated DB/CLI and production promotion driver.
#![cfg(all(unix, feature = "test-support"))]
mod common;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Child, Command},
    time::{Duration, Instant},
};
use thala_daemon::release;
use thala_domain::{digest::Digest, ids::BuildId, release::*};

struct Fixture {
    runtime: common::TestRuntime,
    config: thala_daemon::config::DaemonConfig,
    child: Option<Child>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        for entry in fs::read_dir(&self.config.paths.release_root)
            .unwrap()
            .flatten()
        {
            if entry.file_type().unwrap().is_dir() {
                fs::set_permissions(entry.path(), fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
    }
}
impl Fixture {
    fn new() -> Self {
        let runtime = common::TestRuntime::new().unwrap();
        let mut config = common::cli::config(&runtime).unwrap();
        config.paths.release_root = runtime
            .root
            .path()
            .join("releases")
            .to_str()
            .unwrap()
            .into();
        config.release_health_secs = 120;
        fs::create_dir_all(&config.paths.release_root).unwrap();
        drop(thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap());
        Self {
            runtime,
            config,
            child: None,
        }
    }
    fn install(&self, mode: &str) -> ReleaseManifestRecord {
        self.install_with_probe(mode, |binary| {
            Command::new(binary).arg("--release-manifest").output()
        })
    }

    fn install_with_probe(
        &self,
        mode: &str,
        mut probe: impl FnMut(&Path) -> std::io::Result<std::process::Output>,
    ) -> ReleaseManifestRecord {
        let binary = self.runtime.root.path().join(mode);
        release::write_fixture_release(Path::new(env!("CARGO_BIN_EXE_thala-core")), &binary, mode)
            .unwrap();
        let out = common::skills::retry_text_file_busy(|| probe(&binary)).unwrap();
        assert!(out.status.success(), "{out:?}");
        let m: ReleaseManifestRecord = serde_json::from_slice(&out.stdout).unwrap();
        let dir = Path::new(&self.config.paths.release_root).join(format!("build-{}", m.release.0));
        fs::create_dir(&dir).unwrap();
        let installed_binary = dir.join("thala-core");
        fs::copy(&binary, &installed_binary).unwrap();
        fs::write(dir.join("manifest.json"), serde_json::to_vec(&m).unwrap()).unwrap();
        let installed_out =
            common::skills::retry_text_file_busy(|| probe(&installed_binary)).unwrap();
        assert!(installed_out.status.success(), "{installed_out:?}");
        let installed_manifest: ReleaseManifestRecord =
            serde_json::from_slice(&installed_out.stdout).unwrap();
        assert_eq!(
            installed_manifest, m,
            "installed release manifest differs from source"
        );
        fs::set_permissions(&installed_binary, fs::Permissions::from_mode(0o555)).unwrap();
        fs::set_permissions(dir.join("manifest.json"), fs::Permissions::from_mode(0o444)).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
        let c = thala_store::connection::open_path(Path::new(&self.config.paths.state_db)).unwrap();
        thala_store::write::record_release_manifest(&c, &m).unwrap();
        m
    }
    fn cli(&self, args: &[&str]) -> std::process::Output {
        common::cli::run(&self.runtime, &self.config, args).unwrap()
    }
}
#[test]
fn s17c_9_release_install_recovers_from_transient_etxtbsy() {
    if crate::common::isolated_release_probe() {
        return;
    }
    let f = Fixture::new();
    let mut attempts = 0;
    let manifest = f.install_with_probe("healthy5", |binary| {
        attempts += 1;
        if attempts == 1 {
            return Err(std::io::Error::from_raw_os_error(libc::ETXTBSY));
        }
        Command::new(binary).arg("--release-manifest").output()
    });

    assert_eq!(
        attempts, 3,
        "source probe retries once and installed probe runs once"
    );
    let installed_binary = Path::new(&f.config.paths.release_root)
        .join(format!("build-{}", manifest.release.0))
        .join("thala-core");
    let output = Command::new(&installed_binary)
        .arg("--release-manifest")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let installed_manifest: ReleaseManifestRecord = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(installed_manifest, manifest);

    let connection =
        thala_store::connection::open_path(Path::new(&f.config.paths.state_db)).unwrap();
    assert_eq!(
        thala_store::facts::load_release_manifests(&connection).unwrap(),
        vec![manifest]
    );
}

#[test]
fn s17c_9_j9_installed_status_shows_compatibility_before_promote() {
    let f = Fixture::new();
    let a = f.install("healthy5");
    std::os::unix::fs::symlink(
        format!("build-{}", a.release.0),
        Path::new(&f.config.paths.release_root).join("current"),
    )
    .unwrap();
    let mut b = a.clone();
    b.release = ReleaseId("abcdef0123456789".into());
    b.daemon_protocol += 1;
    let c = thala_store::connection::open_path(Path::new(&f.config.paths.state_db)).unwrap();
    thala_store::write::record_release_manifest(&c, &b).unwrap();
    let mut needs_drain = a.clone();
    needs_drain.release = ReleaseId("1234567890abcdef".into());
    needs_drain.stage_contract += 1;
    thala_store::write::record_release_manifest(&c, &needs_drain).unwrap();
    let out = f.cli(&["release", "status"]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("hot_switch")
            && text.contains("drain_then_switch")
            && text.contains("requires_image_upgrade")
            && text.contains(&b.release.0),
        "{text}"
    );
}
#[test]
fn s17c_9_j9_promote_incompatible_release_refuses_synchronously_and_points_to_j8() {
    let f = Fixture::new();
    let mut m = f.install("healthy5");
    m.release = ReleaseId("abcdef0123456789".into());
    m.daemon_protocol += 1;
    let c = thala_store::connection::open_path(Path::new(&f.config.paths.state_db)).unwrap();
    thala_store::write::record_release_manifest(&c, &m).unwrap();
    let out = f.cli(&[
        "release",
        "promote",
        &m.release.0,
        "--approve-sha256",
        &m.binary_sha256.to_string(),
    ]);
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("J8"),
        "{out:?}"
    );
    assert!(thala_store::facts::load_release_requests(&c, false)
        .unwrap()
        .is_empty());
}
#[test]
fn s17c_9_j8_runtime_status_flag_exposes_runtime_and_release() {
    let f = Fixture::new();
    fs::write(
        Path::new(&f.config.paths.state_dir).join("daemon-ready.json"),
        r#"{"runtime_instance_id":"wp14d-runtime","isolation":"same_uid_opt_in"}"#,
    )
    .unwrap();
    fs::write(Path::new(&f.config.paths.state_dir).join("core-runtime.json"), r#"{"pid":4321,"process_start_time":1234,"nonce":"wp14d-core","runtime_instance_id":"wp14d-runtime"}"#).unwrap();
    let out = f.cli(&["status", "--runtime"]);
    assert!(out.status.success(), "{out:?}");
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["runtime_instance_id"], "wp14d-runtime");
    assert_eq!(value["core"]["pid"], 4321);
    assert!(value.get("gates").is_some() && value.get("release").is_some());
}
#[test]
fn s17c_9_j8_runtime_status_rejects_symlink_and_untrusted_fields_without_leaking() {
    let f = Fixture::new();
    fs::write(
        Path::new(&f.config.paths.state_dir).join("daemon-ready.json"),
        r#"{"runtime_instance_id":"wp14d-runtime","isolation":"same_uid_opt_in"}"#,
    )
    .unwrap();
    // 1. External sensitive JSON target outside state dir
    let sensitive_dir = tempfile::tempdir().unwrap();
    let sensitive_file = sensitive_dir.path().join("external_secret.json");
    fs::write(
        &sensitive_file,
        r#"{"secret_token":"SUPER_SECRET_LEAK_TOKEN_12345","admin":true}"#,
    )
    .unwrap();

    let core_runtime_path = Path::new(&f.config.paths.state_dir).join("core-runtime.json");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&sensitive_file, &core_runtime_path).unwrap();

        // JSON mode must refuse to follow symlink and not leak contents
        let out = f.cli(&["status", "--runtime"]);
        assert!(out.status.success(), "{out:?}");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            !text.contains("SUPER_SECRET_LEAK_TOKEN_12345"),
            "must not leak secret: {text}"
        );
        let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(value["core"], serde_json::Value::Null);

        // Text mode must also refuse to follow symlink and not leak contents
        let out_text = f.cli(&["status", "--runtime", "--text"]);
        assert!(out_text.status.success(), "{out_text:?}");
        let text_content = String::from_utf8_lossy(&out_text.stdout);
        assert!(
            !text_content.contains("SUPER_SECRET_LEAK_TOKEN_12345"),
            "text mode must not leak: {text_content}"
        );
        assert!(text_content.contains("Core：未知"), "{text_content}");

        fs::remove_file(&core_runtime_path).unwrap();
    }

    // 2. Regular file with untrusted extra fields must also be rejected by strict schema
    fs::write(&core_runtime_path, r#"{"pid":4321,"process_start_time":1234,"nonce":"wp14d-core","secret_field":"UNTRUSTED_INJECTED"}"#).unwrap();
    let out = f.cli(&["status", "--runtime"]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        !text.contains("UNTRUSTED_INJECTED"),
        "must not leak untrusted field: {text}"
    );
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["core"], serde_json::Value::Null);
}
#[test]
fn s17c_9_j9_release_help_describes_implemented_commands() {
    let out = Command::new(env!("CARGO_BIN_EXE_thala"))
        .args(["release", "--help"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(!text.contains("尚未實作"), "{text}");
    assert!(text.contains("promote") && text.contains("status"));
}
#[test]
fn s17c_9_j8_restored_database_unregistered_current_readopts_builtin_and_becomes_healthy() {
    let mut f = Fixture::new();
    let a = f.install("healthy5");
    let image = BuildId(Digest([1; 32]));
    let c = thala_store::connection::open_path(Path::new(&f.config.paths.state_db)).unwrap();
    thala_store::write::record_image_adoption(&c, &image, &a.release, None).unwrap();
    let backup = f.runtime.root.path().join("before.sqlite");
    // The pre-upgrade snapshot has A only; filesystem still has B after restoration.
    drop(c);
    release::backup_database(Path::new(&f.config.paths.state_db), &backup).unwrap();
    let b = f.install("healthy5-b");
    release::restore_database(
        Path::new(&f.config.paths.state_db),
        &backup,
        None,
        true,
        "wp14d",
        Duration::from_secs(1),
    )
    .unwrap();
    std::os::unix::fs::symlink(
        format!("build-{}", b.release.0),
        Path::new(&f.config.paths.release_root).join("current"),
    )
    .unwrap();
    let mut c =
        Some(thala_store::connection::open_path(Path::new(&f.config.paths.state_db)).unwrap());
    release::consider_fixture_image(c.as_ref().unwrap(), &f.config, &a, image).unwrap();
    assert!(
        release::owns_core(c.as_ref().unwrap()).unwrap(),
        "unregistered current must enter adoption rather than spawn"
    );
    let path = f.runtime.root.path().join("daemon.json");
    fs::write(&path, serde_json::to_vec(&f.config).unwrap()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        let result = release::tick(
            &f.config,
            &path,
            &mut c,
            &mut f.child,
            "same_uid_opt_in",
            "wp14d-runtime",
        );
        assert!(
            result.is_ok(),
            "{result:?}; promotions={:?}; runtime={:?}; current={:?}",
            thala_store::facts::load_release_promotions(c.as_ref().unwrap()).unwrap(),
            fs::read_to_string(Path::new(&f.config.paths.state_dir).join("core-runtime.json")),
            fs::read_link(Path::new(&f.config.paths.release_root).join("current"))
        );
        let ps = thala_store::facts::load_release_promotions(c.as_ref().unwrap()).unwrap();
        if ps
            .last()
            .is_some_and(|p| p.state == PromotionStateKind::Healthy)
        {
            break;
        }
        assert!(Instant::now() < deadline, "{ps:?}");
        std::thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(
        fs::read_link(Path::new(&f.config.paths.release_root).join("current")).unwrap(),
        std::path::PathBuf::from(format!("build-{}", a.release.0))
    );
    release::validate_current_for_spawn(&f.config).unwrap();
}

#[test]
fn s17c_9_j9_accepted_promote_reports_pending_judgment() {
    let f = Fixture::new();
    let m = f.install("healthy5");
    let worker_config = f.config.clone();
    std::thread::scope(|scope| {
        let worker = scope.spawn(move || {
            let c = thala_store::connection::open_path(Path::new(&worker_config.paths.state_db))
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                if !thala_store::facts::load_release_requests(&c, true)
                    .unwrap()
                    .is_empty()
                {
                    release::process_requests(&c, &worker_config).unwrap();
                    break;
                }
                assert!(Instant::now() < deadline, "CLI did not enqueue promotion");
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let out = f.cli(&[
            "release",
            "promote",
            &m.release.0,
            "--approve-sha256",
            &m.binary_sha256.to_string(),
        ]);
        worker.join().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("待判定，看 release status"),
            "{out:?}"
        );
    });
}

#[test]
fn s17c_9_j9_invalid_approval_is_usage_error_even_when_release_is_incompatible() {
    let f = Fixture::new();
    let mut m = f.install("healthy5");
    m.release = ReleaseId("abcdef0123456789".into());
    m.daemon_protocol += 1;
    let c = thala_store::connection::open_path(Path::new(&f.config.paths.state_db)).unwrap();
    thala_store::write::record_release_manifest(&c, &m).unwrap();
    let out = f.cli(&[
        "release",
        "promote",
        &m.release.0,
        "--approve-sha256",
        "invalid",
    ]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(thala_store::facts::load_release_requests(&c, false)
        .unwrap()
        .is_empty());
}
#[test]
fn s17c_9_trial_hot_release_needing_migration_refused() {
    let f = Fixture::new();
    let a = f.install("healthy5");
    std::os::unix::fs::symlink(
        format!("build-{}", a.release.0),
        Path::new(&f.config.paths.release_root).join("current"),
    )
    .unwrap();
    // 需要 migration 的 release（schema 7 > 目前資料庫的 6）。
    let b = f.install("healthy7");
    let c = thala_store::connection::open_path(Path::new(&f.config.paths.state_db)).unwrap();
    let promote = |release: &ReleaseManifestRecord| {
        f.cli(&[
            "release",
            "promote",
            &release.release.0,
            "--approve-sha256",
            &release.binary_sha256.to_string(),
        ])
    };
    // 沒有量測凍結：不擋；凍結有效但目標 schema 不比資料庫新（無 migration）：不擋。
    assert!(!release::trial_freeze_blocks_migration(&c, b.schema_version).unwrap());
    // 凍結有效：同一個需 migration 的 release 同步 REFUSED（退出 3），且不新增 release 請求。
    let requests_before = thala_store::facts::load_release_requests(&c, false)
        .unwrap()
        .len();
    c.execute_batch(
        "INSERT INTO measurement_freezes(freeze_digest, rc_build_id, taxonomy_revision, price_table_digest, target_repo,
            trial_branch, inject_branch, base_commit, content_json, installed_unix, installed_seq)
         VALUES ('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'rc1', 'm5-tax-1',
            'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'org/repo', 'm5-trial', 'm5-inject',
            'cccccccccccccccccccccccccccccccccccccccc', '{}', 1, 1)",
    )
    .unwrap();
    assert!(release::trial_freeze_blocks_migration(&c, b.schema_version).unwrap());
    assert!(!release::trial_freeze_blocks_migration(&c, a.schema_version).unwrap());
    let out = promote(&b);
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("REFUSED"),
        "{out:?}"
    );
    assert_eq!(
        thala_store::facts::load_release_requests(&c, false)
            .unwrap()
            .len(),
        requests_before
    );
}

const FREEZE_SQL: &str = "INSERT INTO measurement_freezes(freeze_digest, rc_build_id, taxonomy_revision, price_table_digest, target_repo,
        trial_branch, inject_branch, base_commit, content_json, installed_unix, installed_seq)
     VALUES ('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'rc1', 'm5-tax-1',
        'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'org/repo', 'm5-trial', 'm5-inject',
        'cccccccccccccccccccccccccccccccccccccccc', '{}', 1, 1)";

fn enqueue_promote(c: &rusqlite::Connection, m: &ReleaseManifestRecord) {
    thala_store::write::insert_release_request(
        c,
        &ReleaseRequestRecord {
            kind: ReleaseRequestKind::Promote,
            release: Some(m.release.clone()),
            source_path: None,
            expect_source_tree: None,
            approved_sha256: Some(m.binary_sha256),
            origin: "fixture-operator".into(),
            requested_seq: thala_domain::ids::Seq(0),
        },
        1,
    )
    .unwrap();
}

fn user_version(c: &rusqlite::Connection) -> u32 {
    c.pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap()
}

#[test]
fn s17c_9_daemon_process_requests_refuses_migration_under_freeze_without_stale_promotion() {
    let f = Fixture::new();
    let a = f.install("healthy5");
    std::os::unix::fs::symlink(
        format!("build-{}", a.release.0),
        Path::new(&f.config.paths.release_root).join("current"),
    )
    .unwrap();
    let b = f.install("healthy7");
    let c = thala_store::connection::open_path(Path::new(&f.config.paths.state_db)).unwrap();
    c.execute_batch(FREEZE_SQL).unwrap();
    let db_version = user_version(&c);
    // 繞過 CLI 同步檢查，直接入佇列：daemon 端必須自己 fail-closed。
    enqueue_promote(&c, &b);
    release::process_requests(&c, &f.config).unwrap();
    let promotions = thala_store::facts::load_release_promotions(&c).unwrap();
    assert!(
        promotions.iter().all(|p| matches!(
            p.state,
            PromotionStateKind::Healthy
                | PromotionStateKind::RolledBack
                | PromotionStateKind::Refused
        )),
        "拒絕路徑不得留下非終態 promotion: {promotions:?}"
    );
    assert!(
        thala_store::facts::load_release_requests(&c, true)
            .unwrap()
            .is_empty(),
        "請求必須已處理（refused），不得卡住佇列"
    );
    assert_eq!(user_version(&c), db_version, "不得執行 migration");
    // 後續請求不被卡住：同一個 daemon 繼續處理下一筆。
    enqueue_promote(&c, &a);
    release::process_requests(&c, &f.config).unwrap();
    assert!(
        thala_store::facts::load_release_requests(&c, true)
            .unwrap()
            .is_empty(),
        "後續請求應被處理"
    );
}

#[test]
fn s17c_9_daemon_tick_refuses_existing_migration_promotion_under_freeze() {
    let mut f = Fixture::new();
    let a = f.install("healthy5");
    std::os::unix::fs::symlink(
        format!("build-{}", a.release.0),
        Path::new(&f.config.paths.release_root).join("current"),
    )
    .unwrap();
    let b = f.install("healthy7");
    let c = thala_store::connection::open_path(Path::new(&f.config.paths.state_db)).unwrap();
    // 凍結生效前就已存在的需 migration promotion（Requested）。
    thala_store::write::insert_release_promotion(
        &c,
        &ReleasePromotionRecord {
            id: PromotionId("promotion-pre-freeze".into()),
            from: Some(a.release.clone()),
            to: b.release.clone(),
            approved_sha256: b.binary_sha256,
            origin: "fixture-operator".into(),
            state: PromotionStateKind::Requested,
            backup: None,
            backup_sha256: None,
            reason: None,
            requested_seq: thala_domain::ids::Seq(0),
            updated_seq: thala_domain::ids::Seq(0),
        },
    )
    .unwrap();
    c.execute_batch(FREEZE_SQL).unwrap();
    let db_version = user_version(&c);
    let path = f.runtime.root.path().join("daemon.json");
    fs::write(&path, serde_json::to_vec(&f.config).unwrap()).unwrap();
    let mut conn = Some(c);
    let result = release::tick(
        &f.config,
        &path,
        &mut conn,
        &mut f.child,
        "same_uid_opt_in",
        "wp14d-freeze",
    );
    assert!(result.is_ok(), "{result:?}");
    let c = conn.as_ref().unwrap();
    let promotions = thala_store::facts::load_release_promotions(c).unwrap();
    assert_eq!(promotions.len(), 1, "{promotions:?}");
    assert_eq!(
        promotions[0].state,
        PromotionStateKind::Refused,
        "{promotions:?}"
    );
    assert_eq!(user_version(c), db_version, "不得執行 migration");
    assert!(
        !release::owns_core(c).unwrap(),
        "拒絕後 release 不得再持有 Core"
    );
    // 後續 tick 不再卡在殘留 promotion 上。
    enqueue_promote(c, &a);
    let result = release::tick(
        &f.config,
        &path,
        &mut conn,
        &mut f.child,
        "same_uid_opt_in",
        "wp14d-freeze",
    );
    assert!(result.is_ok(), "{result:?}");
}
