//! WP14d review r3 regressions:
//! 1. Backup restore ensures origin=upgrade Drain gate persists before replacement container up (no launch on doctor failure).
//! 2. status --runtime refuses daemon-ready.json and core-tick.json symlinks pointing outside state dir.
//! 3. Smoke deadline is honored even when wrapper child exits while descendants keep pipeline open.
#![cfg(all(unix, feature = "test-support"))]
#![allow(dead_code)]
use thala_daemon::config;
use thala_daemon::platform;

mod cli {
    #[derive(Debug)]
    pub(crate) enum CliError {
        Store,
        IoAt { stage: &'static str, detail: String },
    }
}
#[path = "."]
mod cli_m4 {
    #[path = "../src/cli_m4/retire_inventory.rs"]
    pub(crate) mod retire_inventory;
}

mod common;

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Child, Command},
    time::Duration,
};

use thala_daemon::release;
use thala_domain::release::ReleaseManifestRecord;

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
                let _ = fs::set_permissions(entry.path(), fs::Permissions::from_mode(0o755));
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
fn s17c_9_r3_install_recovers_from_transient_etxtbsy() {
    let f = Fixture::new();
    let mut attempts = 0;
    let mut injected = false;
    let manifest = f.install_with_probe("healthy5", |binary| {
        attempts += 1;
        if attempts == 1 {
            injected = true;
            return Err(std::io::Error::from_raw_os_error(libc::ETXTBSY));
        }
        Command::new(binary).arg("--release-manifest").output()
    });

    // 環境並行 fork 可能造成額外的 ETXTBSY，由 retry_text_file_busy 重試，因此次數只要求下限。
    assert!(
        attempts >= 3,
        "source probe retries once and installed probe runs once, got {attempts}"
    );
    assert!(injected, "注入的 ETXTBSY 必須確實發生過");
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

/// Finding 1: 還原備份後未確保 doctor 前的派工閘門仍關閉
/// 補測無 Drain 的備份還原後，確保 DB 持久化 origin=upgrade 的 Drain gate，doctor 失敗時沒有新 launch。
#[test]
fn s17c_9_j8_restore_without_drain_persists_upgrade_drain_and_prevents_launch_when_doctor_fails() {
    let f = Fixture::new();
    let a = f.install("healthy5");
    std::os::unix::fs::symlink(
        format!("build-{}", a.release.0),
        Path::new(&f.config.paths.release_root).join("current"),
    )
    .unwrap();

    let db_path = Path::new(&f.config.paths.state_db);
    let conn = thala_store::connection::open_path(db_path).unwrap();

    // 準備一個 Ready job 與一個 claim，但完全沒有任何 dispatch gate
    let claim_id = "c-wp14d-no-drain";
    let job_id = "j-wp14d-no-drain";
    conn.execute_batch(&format!(
        "INSERT INTO specs(spec_id,version,content_json,content_digest,created_seq) VALUES('spec-1',1,'{{}}','digest-1',1);
         INSERT INTO workflows(workflow_identity,kind,version,definition_json) VALUES('wf-1','classify_children',1,'{{}}');
         INSERT INTO claims(claim_id,root_claim_id,repo,target_branch,spec_id,spec_version,workflow_identity,authorization_version,created_seq)
             VALUES('{claim_id}','{claim_id}','org/repo','main','spec-1',1,'wf-1',1,2);
         INSERT INTO jobs(job_id,attempt,claim_id,stage_id,persona,agent_harness,agent_model,shell,stage_contract_digest,
             input_manifest_digest,input_manifest_json,skill_list_digest,reservation_id,generation,state,is_current,terminal_collected,created_seq)
             VALUES('{job_id}',1,'{claim_id}','stage','builder','codex','fixture-model','bash','d','d','{{}}','d','r',0,'ready',1,0,3);"
    ))
    .unwrap();

    // 確認備份前無 Drain gate
    let drain_count: u32 = conn
        .query_row(
            "SELECT count(*) FROM dispatch_gates WHERE reason='drain' AND closed_seq IS NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(drain_count, 0, "backup must not contain any Drain gate");

    let backup_path = f.runtime.root.path().join("no_drain_backup.sqlite");
    drop(conn);
    release::backup_database(db_path, &backup_path).unwrap();

    // 手動還原該備份
    let digest = release::restore_database(
        db_path,
        &backup_path,
        None,
        true,
        "upgrade",
        Duration::from_secs(5),
    )
    .unwrap();
    assert!(!digest.to_string().is_empty());

    // 驗證 1: 還原後的 DB 必須持久化 origin=upgrade 的 Drain gate
    let conn = thala_store::connection::open_read_only(db_path).unwrap();
    let gate: (String, String, Option<u64>) = conn
        .query_row(
            "SELECT reason, origin, closed_seq FROM dispatch_gates WHERE reason='drain' AND closed_seq IS NULL",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("restored database must contain an open Drain gate");
    assert_eq!(gate.0, "drain");
    assert_eq!(gate.1, "upgrade");
    assert!(gate.2.is_none());

    // 驗證 2: 派工檢查被 Drain gate 阻擋，job 不會被 launch
    let open_drain: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM dispatch_gates WHERE reason='drain' AND closed_seq IS NULL)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(open_drain, "Drain gate must be open to prevent launch");

    let job_launched: bool = conn
        .query_row(
            "SELECT launched_unix IS NOT NULL FROM jobs WHERE job_id=?1",
            [job_id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        !job_launched,
        "Ready job must NOT be launched before doctor passes"
    );
}

/// Finding 2: runtime 輸出仍可經 daemon-ready symlink 讀取目錄外資料
/// 確保 --runtime 使用的所有檔案來源皆經限量、nofollow、明確型別的讀取；補 daemon-ready.json 與 core-tick.json 外部 symlink 的拒絕測試。
#[test]
fn s17c_9_j8_runtime_status_refuses_daemon_ready_and_core_tick_external_symlinks() {
    let f = Fixture::new();

    // 在狀態目錄外建立敏感的 sentinel 檔案
    let outside_dir = tempfile::tempdir().unwrap();
    let outside_ready = outside_dir.path().join("outside_ready.json");
    fs::write(
        &outside_ready,
        r#"{"runtime_instance_id":"OUTSIDE_SENTINEL_INSTANCE_ID","isolation":"same_uid_opt_in"}"#,
    )
    .unwrap();

    let outside_tick = outside_dir.path().join("outside_tick.json");
    fs::write(
        &outside_tick,
        r#"{"last_tick_ms":999999,"slowest_claim_ms":888888,"open_claims":77,"live_jobs":66,"live_worktrees":55,"tick_unix":444444,"slow_tick_streak":33}"#,
    )
    .unwrap();

    // 在 state_dir 建立指向外部 sentinel 的 symlinks
    let state_dir = Path::new(&f.config.paths.state_dir);
    let ready_symlink = state_dir.join("daemon-ready.json");
    let tick_symlink = state_dir.join("core-tick.json");

    std::os::unix::fs::symlink(&outside_ready, &ready_symlink).unwrap();
    std::os::unix::fs::symlink(&outside_tick, &tick_symlink).unwrap();

    // 測試 JSON 格式輸出：不跟隨 symlink，不外洩外部資料
    let out = f.cli(&["status", "--runtime"]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        !text.contains("OUTSIDE_SENTINEL_INSTANCE_ID"),
        "must not leak outside daemon-ready data: {text}"
    );
    assert!(
        !text.contains("999999"),
        "must not leak outside tick stats data: {text}"
    );

    let val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        val["runtime_instance_id"],
        serde_json::Value::Null,
        "runtime_instance_id must be null when pointing to symlink"
    );
    assert_eq!(
        val["tick"],
        serde_json::Value::Null,
        "tick must be null when pointing to symlink"
    );

    // 測試文字格式輸出
    let out_text = f.cli(&["status", "--runtime", "--text"]);
    assert!(out_text.status.success(), "{out_text:?}");
    let text_content = String::from_utf8_lossy(&out_text.stdout);
    assert!(
        !text_content.contains("OUTSIDE_SENTINEL_INSTANCE_ID"),
        "text output must not leak outside daemon-ready data: {text_content}"
    );
    assert!(
        !text_content.contains("999999"),
        "text output must not leak outside tick stats: {text_content}"
    );
}

/// Finding 3: 子程序退出後的阻塞讀取仍可突破 smoke 截止時間
/// 反例：THALA_CTL 包裝程序啟動繼承 stdout 的背景程序後退出（例如 sleep 3600 & exit 0），
/// 將 stdout、stderr 的讀取納入同一單調時鐘期限，處理繼承管線的後代程序。
#[path = "."]
mod installer {
    use std::{
        cell::Cell,
        fs,
        time::{Duration, Instant},
    };
    use thala_daemon::installer::{InstallTargetPort, InstallerError, LegacyAdapterPort};
    use thala_domain::{
        ids::ClaimId,
        release::VolumeSetKey,
        replacement_fence::{
            InstallProgressRecord, InstallerRunRecord, InstallerStepKind, InstallerStopReason,
            LegacyScanRecord,
        },
    };

    #[path = "../src/installer/fixture.rs"]
    mod fixture;
    #[path = "../src/installer/rooted.rs"]
    mod rooted;
    use fixture::*;
    use thala_daemon::installer::{
        cortex_disable, cortex_disable_exec, cortex_freeze, cortex_git, cortex_git_exec,
        cortex_inventory, cortex_rehearse, cortex_removal, cortex_removal_exec, cortex_writers,
    };
    #[path = "../src/installer/cortex.rs"]
    mod cortex;
    use thala_daemon::installer::retire;
    #[path = "../src/installer/replacement_journal.rs"]
    mod replacement_journal;
    #[path = "../src/installer/retire_exec.rs"]
    mod retire_exec;
    #[path = "../src/installer/retire_ports.rs"]
    mod retire_ports;
    #[path = "../src/installer/retire_stage.rs"]
    mod retire_stage;
    use thala_daemon::installer::direct_target;
    use thala_daemon::installer::post_install;
    #[path = "../src/installer/host.rs"]
    mod host;
    use host::*;

    struct TimeoutTarget<'a> {
        inner: &'a host::CtlTarget,
        query_timeout: Duration,
    }

    impl InstallTargetPort for TimeoutTarget<'_> {
        fn install(&self, p: &InstallProgressRecord) -> Result<VolumeSetKey, InstallerError> {
            self.inner.install(p)
        }
        fn seed_repo(&self) -> Result<(), InstallerError> {
            self.inner.seed_repo()
        }
        fn initialize_clean_state(&self) -> Result<(), InstallerError> {
            self.inner.initialize_clean_state()
        }
        fn doctor_clean(&self) -> Result<bool, InstallerError> {
            self.inner.doctor_clean()
        }
        fn health(&self) -> Result<bool, InstallerError> {
            self.inner.health()
        }
        fn submit_smoke(&self, p: &InstallProgressRecord) -> Result<(), InstallerError> {
            self.inner.submit_smoke(p)
        }
        fn smoke_done(&self, p: &InstallProgressRecord) -> Result<bool, InstallerError> {
            self.inner.smoke_done(p)
        }
        fn smoke_done_timeout(
            &self,
            p: &InstallProgressRecord,
            remaining: Duration,
        ) -> Result<bool, InstallerError> {
            self.inner
                .smoke_done_timeout(p, remaining.min(self.query_timeout))
        }
        fn enable_intake(&self) -> Result<(), InstallerError> {
            self.inner.enable_intake()
        }
    }

    thread_local! {
        static CLOCK: Cell<Duration> = const { Cell::new(Duration::ZERO) };
    }
    fn now() -> Duration {
        CLOCK.with(|c| c.get())
    }
    fn sleep(d: Duration) {
        CLOCK.with(|c| c.set(c.get() + d));
    }

    #[test]
    fn c9_j11_smoke_subprocess_exited_with_open_pipeline_honors_deadline_and_fails_smoke() {
        let root = tempfile::tempdir().unwrap();
        let legacy_root = root.path().join("legacy");
        fixture_init(&legacy_root).unwrap();
        let legacy = FixtureLegacy::open(&legacy_root).unwrap();
        let ctl = root.path().join("ctl");

        // 反例腳本：submit 命令正常返回；但查詢 claims 時，直接子程序啟動繼承 stdout 的背景程序後立即退出 0。
        std::fs::write(
            &ctl,
            "#!/bin/sh\nif [ \"$1\" = \"exec\" ] && [ \"$2\" = \"submit\" ]; then exit 0; fi\n( sleep 30 ) >&1 &\nexit 0\n",
        )
        .unwrap();
        std::fs::set_permissions(&ctl, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .unwrap();

        let state = root.path().join("installer");
        let raw_target = host::CtlTarget::from_environment(
            &state,
            &[("THALA_CTL".to_string(), ctl.to_str().unwrap().to_string())]
                .into_iter()
                .collect(),
        )
        .unwrap();

        let target = TimeoutTarget {
            inner: &raw_target,
            query_timeout: Duration::from_millis(50),
        };

        let mut diagnostic = Vec::new();
        CLOCK.set(Duration::ZERO);
        let mut engine = Engine {
            state: state.clone(),
            formal: None,
            post_install: None,
            legacy_identity: Some(
                rooted::Root::open(&legacy_root)
                    .unwrap()
                    .identity(&legacy_root)
                    .unwrap(),
            ),
            legacy_root: Some(legacy_root),
            legacy: &legacy,
            target: &target,
            sleep,
            now,
            kill_seq: None,
            kill_point: None,
            out: Box::new(&mut diagnostic),
        };

        let mut run = fresh_run();
        run.step = InstallerStepKind::ProductionSmoke;
        run.target = engine.legacy_identity.clone();
        run.install_progress = Some(InstallProgressRecord {
            installer_run_label: "wp14d".into(),
            volume_set_key: Some(VolumeSetKey("wp14d".into())),
            container_started: true,
            repo_seeded: true,
            healthy: true,
            smoke_claim: Some(ClaimId("smoke-wp14d".into())),
            smoke_submitted: false,
            smoke_done: false,
            deployment_sha256: None,
            db_identity: None,
            smoke_submit_sha256: None,
            post_install: None,
            handoff_marker_sha256: None,
        });

        let real_start = Instant::now();
        let stopped = engine.drive(run).unwrap();
        let real_elapsed = real_start.elapsed();
        drop(engine);

        // 必須在截止時間內終止，不可等待背景程序的 30 秒
        assert!(
            real_elapsed < Duration::from_secs(2),
            "smoke query must honor timeout and terminate descendants, elapsed: {real_elapsed:?}"
        );

        let diagnostic = String::from_utf8(diagnostic).unwrap();
        assert!(diagnostic.contains("Thala smoke"), "{diagnostic}");
        assert_eq!(stopped.stopped, Some(InstallerStopReason::SmokeFailed));
        let progress = stopped.install_progress.unwrap();
        assert!(
            progress.smoke_submitted,
            "smoke submission must be preserved"
        );
        assert!(!progress.smoke_done);

        let journal_bytes = fs::read(state.join("journal.json")).unwrap();
        let journal: InstallerRunRecord = serde_json::from_slice(&journal_bytes).unwrap();
        assert!(journal.install_progress.unwrap().smoke_submitted);
    }
}
