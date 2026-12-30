//! 以真正的 daemon、Core 和 CLI 操作同一個暫存設定檔。只有 harness 使用替身。
use super::sync::{awaiting_approval, wait_for_claim};
use super::*;
use common::daemon::DaemonProcess;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::PathBuf;
use std::process::{Command, Output};
use thala_daemon::config::load_runtime_config;
use thala_git::cli::GitCli;

#[path = "pause_cli.rs"]
mod pause_cli;
#[path = "remove.rs"]
mod remove;

fn cli_command(path: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_thala"));
    cmd.arg("--config")
        .arg(path)
        .args(args)
        .env_clear()
        .env("HOME", path.parent().unwrap())
        .env("LANG", "C.UTF-8");
    common::add_git_to_command_path(&mut cmd);
    cmd
}

fn cli(path: &Path, args: &[&str]) -> Output {
    cli_command(path, args).output().unwrap()
}

fn list(path: &Path) -> String {
    let out = cli(path, &["repo", "list"]);
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn wait(daemon: &mut DaemonProcess, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ready() {
        assert!(
            daemon.try_wait().unwrap().is_none() && Instant::now() < deadline,
            "{}",
            common::daemon::stderr_text(daemon)
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn start(alpha: &TestRuntime, config: &DaemonConfig) -> (DaemonProcess, PathBuf) {
    let (mut daemon, path) = common::daemon::spawn_with_config_path(alpha, config, &[]).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    wait(&mut daemon, || list(&path).contains("可派工=是"));
    (daemon, path)
}

fn add(path: &Path, beta: &TestRuntime) -> Output {
    add_from(path, &beta.repo_dir)
}

#[test]
fn m7_cli_stopped_daemon_keeps_status_readable_but_fails_strict_doctor() {
    let alpha = TestRuntime::new().unwrap();
    let (config, _) = setup(&alpha);
    let (daemon, path) = start(&alpha, &config);
    let live = cli(&path, &["doctor", "--strict"]);
    assert!(live.status.success(), "{live:?}");
    let status = cli(&path, &["status"]);
    assert!(
        status.status.success() && status.stderr.is_empty(),
        "{status:?}"
    );
    drop(daemon);
    assert!(list(&path).contains("請先確認 daemon"));
    let strict = cli(&path, &["doctor", "--strict"]);
    let status = cli(&path, &["status"]);
    let stale: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert!(status.status.success() && stale["degraded"] == true);
    assert_eq!(
        strict.status.code(),
        Some(3),
        "status={:?}, doctor --strict={:?}",
        status.status.code(),
        strict.status.code()
    );
    assert!(String::from_utf8_lossy(&strict.stderr).contains("daemon"));
    for args in [
        &["status"][..],
        &["status", "--runtime"],
        &["status", "--text"],
        &["doctor"],
    ] {
        let output = cli(&path, args);
        assert!(output.status.success(), "{args:?} {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("離線"),
            "{args:?} {output:?}"
        );
    }
}

#[test]
fn m7_cli_strict_doctor_requires_a_monitor_reply_after_daemon_start() {
    let alpha = TestRuntime::new().unwrap();
    let (mut config, _) = setup(&alpha);
    let (_daemon, _) = start(&alpha, &config);
    config.paths.monitor_endpoint = alpha
        .root
        .path()
        .join("missing.sock")
        .to_string_lossy()
        .into_owned();
    let offline = common::cli::run(&alpha, &config, &["doctor", "--strict"]).unwrap();
    assert_eq!(offline.status.code(), Some(3), "{offline:?}");
    assert!(String::from_utf8_lossy(&offline.stderr).contains("monitor"));
}

#[test]
fn m7_config_repo_add_forge_error_hides_invalid_values() {
    let alpha = TestRuntime::new().unwrap();
    let (config, _) = setup(&alpha);
    let (_daemon, path) = start(&alpha, &config);
    let forge = alpha.root.path().join("forge.json");
    fs::write(
        &forge,
        r#"{"token_file":"private-value","private-value":true}"#,
    )
    .unwrap();
    let output = cli(
        &path,
        &[
            "repo",
            "add",
            "--repo",
            BETA,
            "--forge-config",
            forge.to_str().unwrap(),
            "unused",
        ],
    );
    assert_eq!(output.status.code(), Some(4), "{output:?}");
    let detail = String::from_utf8(output.stderr).unwrap();
    assert!(
        detail.contains("forge") && detail.contains("line") && detail.contains("column"),
        "{detail}"
    );
    assert!(!detail.contains("private-value"));
}

fn add_from(path: &Path, source: &Path) -> Output {
    cli(
        path,
        &[
            "repo",
            "add",
            "--repo",
            BETA,
            "--target-branch",
            "main",
            source.to_str().unwrap(),
        ],
    )
}

fn finish(
    daemon: &mut DaemonProcess,
    alpha: &TestRuntime,
    config: &DaemonConfig,
    db: &Connection,
    id: &ClaimId,
) {
    wait_for_claim(daemon, db, id, awaiting_approval);
    approve(alpha, config, id, approval(db, id).unwrap());
    let done = wait_for_claim(daemon, db, id, |v| v.closed);
    let Some(Closure::Done(record)) = done.claim.closure else {
        panic!("未完成 {id}")
    };
    let scoped = config.for_repo(done.claim.repo.as_ref()).unwrap();
    let git = GitCli::open(&scoped.repo_dir).unwrap();
    assert_eq!(
        git.resolve_ref("refs/heads/main").unwrap().unwrap(),
        record.merge_commit
    );
    let builds = done
        .jobs
        .iter()
        .filter(|j| j.stage.as_ref() == "build")
        .collect::<Vec<_>>();
    assert_eq!(builds.len(), 1);
    assert!(matches!(
        builds[0].state,
        JobState::Terminal { collected: true }
    ));
    assert_eq!(
        done.ledger
            .iter()
            .filter(|e| e.reservation == builds[0].reservation && e.kind == LedgerKind::Settle)
            .count(),
        1
    );
}

#[test]
fn add_while_alpha_is_running_collects_once_merges_and_dispatches_beta() {
    let alpha = TestRuntime::new().unwrap();
    let beta = TestRuntime::new().unwrap();
    let seed = prepare_source(&beta, BETA);
    let (mut config, mut scenario) = setup(&alpha);
    // clone 不複製來源的 .git/config，測試又刻意隔絕全域 Git 設定。
    let (name, email) = &config.job_git_identity;
    scenario["git_actions_by_harness"]["codex"][1] = serde_json::json!([
        "-c",
        format!("user.name={name}"),
        "-c",
        format!("user.email={email}"),
        "commit",
        "-qm",
        "build"
    ]);
    let release = alpha.root.path().join("release");
    scenario["wait_for_release_file"] = serde_json::json!(release);
    scenario["wait_timeout_ms"] = serde_json::json!(90_000);
    common::cli::configure_fake_discovery(&alpha, &mut config, &scenario).unwrap();
    let (db, a, _) = submit_alpha(&alpha, &config, &scenario);
    let (mut daemon, path) = start(&alpha, &config);
    let core = Path::new(&config.paths.state_dir).join("core-runtime.json");
    let before = fs::read(&core).unwrap();
    let original = fs::read(&path).unwrap();
    let old_backup = path
        .parent()
        .unwrap()
        .join("daemon.json.before-repos-previous");
    fs::write(&old_backup, b"previous").unwrap();
    wait(&mut daemon, || {
        facts::load_jobs(&db, &a)
            .unwrap()
            .iter()
            .any(|j| matches!(j.state, JobState::Launched(_)))
    });
    let running = facts::load_jobs(&db, &a).unwrap();
    let out = add(&path, &beta);
    assert!(out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("原 repo 的新 gate"));
    wait(&mut daemon, || {
        list(&path).contains("repo=team/beta target_branch=main 可派工=是")
    });
    // 容量與監控讀者仍以原本的嚴格格式解讀狀態。
    let state = Path::new(&config.paths.state_dir);
    let tick = fs::read(state.join("core-tick.json")).unwrap();
    serde_json::from_slice::<thala_domain::projection::TickStatsView>(&tick).unwrap();
    let ready: serde_json::Value =
        serde_json::from_slice(&fs::read(state.join("daemon-ready.json")).unwrap()).unwrap();
    assert!(ready.get("repo_config").is_none());
    assert_eq!(running, facts::load_jobs(&db, &a).unwrap());
    let updated = load_runtime_config(&path).unwrap();
    assert_eq!(updated.repos[0].repo_id, ALPHA);
    assert_eq!(updated.repos[0].repo_dir, config.repo_dir);
    assert_eq!(updated.repos[0].target_branch, None);
    assert_eq!(updated.paths, config.paths);
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
    assert_eq!(fs::read(&old_backup).unwrap(), b"previous");
    let backup = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .flatten()
        .find(|f| {
            f.file_name()
                .to_string_lossy()
                .starts_with("daemon.json.before-repos-")
                && f.path() != old_backup
        })
        .unwrap();
    assert_eq!(backup.metadata().unwrap().mode() & 0o777, 0o600);
    assert_eq!(fs::read(backup.path()).unwrap(), original);
    let managed = PathBuf::from(&updated.repos[1].repo_dir);
    let damaged = managed.with_extension("offline");
    fs::rename(&managed, &damaged).unwrap();
    let states = list(&path);
    assert!(
        states.contains("repo=team/alpha target_branch=依 claim 可派工=是"),
        "{states}"
    );
    assert!(
        states.contains("repo=team/beta target_branch=main 可派工=否 狀態=checkout"),
        "{states}"
    );
    fs::write(release, b"").unwrap();
    finish(&mut daemon, &alpha, &updated, &db, &a);
    fs::rename(damaged, managed).unwrap();
    let b = submit_prepared(&db, &alpha, &updated, seed, BETA).claim;
    finish(&mut daemon, &alpha, &updated, &db, &b);
    assert_eq!(fs::read(core).unwrap(), before);
    assert!(daemon.try_wait().unwrap().is_none());
}

fn rejected(output: Output, expected: &str) {
    assert!(
        !output.status.success() && String::from_utf8_lossy(&output.stderr).contains(expected),
        "{output:?}"
    );
}

#[test]
fn pending_global_change_refuses_before_seed_and_bad_target_can_be_retried() {
    let alpha = TestRuntime::new().unwrap();
    let beta = TestRuntime::new().unwrap();
    let (mut config, _) = setup(&alpha);
    let (mut daemon, path) = start(&alpha, &config);
    let original = fs::read(&path).unwrap();
    config.worktree_capacity += 1;
    let pending = serde_json::to_vec(&config).unwrap();
    fs::write(&path, &pending).unwrap();
    rejected(add(&path, &beta), "請先重啟服務");
    assert_eq!(fs::read(&path).unwrap(), pending);
    let dest = alpha.root.path().join("git/team/beta");
    assert!(!dest.parent().unwrap().exists());
    fs::write(&path, &original).unwrap();
    let args = [
        "repo",
        "add",
        "--repo",
        BETA,
        "--target-branch",
        "missing",
        beta.repo_dir.to_str().unwrap(),
    ];
    rejected(cli(&path, &args), "目標分支");
    assert!(!dest.exists());
    assert_eq!(fs::read(&path).unwrap(), original);
    let first = add(&path, &beta);
    assert!(first.status.success(), "{first:?}");
    wait(&mut daemon, || {
        list(&path).matches("可派工=是").count() == 2
    });
    let registered = fs::read(&path).unwrap();
    let inode = fs::metadata(&dest).unwrap().ino();
    let again = add(&path, &beta);
    assert!(again.status.success(), "{again:?}");
    assert_eq!(fs::metadata(dest).unwrap().ino(), inode);
    assert_eq!(fs::read(&path).unwrap(), registered);
}

#[test]
fn first_new_alpha_gate_can_precede_every_beta_claim() {
    let alpha = TestRuntime::new().unwrap();
    let beta = TestRuntime::new().unwrap();
    let (mut config, scenario) = setup(&alpha);
    let (db, _, instance) = submit_alpha(&alpha, &config, &scenario);
    tick(&alpha, &config, &instance);
    let count = |sql| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    let scoped = "SELECT count(*) FROM gates WHERE gate_id GLOB '/*'";
    assert_eq!(count(scoped), 0);
    super::sync::advance_gate(&alpha, &config, false);
    register_both(&mut config, &alpha, &beta);
    let path = common::cli::write_config(&alpha, &config).unwrap();
    assert_eq!(load_runtime_config(&path).unwrap().repos.len(), 2);
    assert_eq!(count(scoped), 0, "換檔本身不能寫入 gate");
    tick(&alpha, &config, &instance);
    assert_eq!(
        count("SELECT count(*) FROM claims WHERE repo='team/beta'"),
        0
    );
    assert_eq!(
        count(
            "SELECT count(*) FROM gates WHERE gate_id='/10/team/alpha/integration' AND revision=2"
        ),
        1
    );
    assert_eq!(count(scoped), 1, "舊版 gate 仍沿用原鍵");
}

#[test]
fn config_lock_timeout_after_checkout_publish_is_recoverable_without_reseeding() {
    let alpha = TestRuntime::new().unwrap();
    let beta = TestRuntime::new().unwrap();
    let (config, _) = setup(&alpha);
    let (mut daemon, path) = start(&alpha, &config);
    let original = fs::read(&path).unwrap();
    let guard = fs::File::open(path.parent().unwrap()).unwrap();
    guard.try_lock().unwrap();
    let submit = common::cli::write_submit(&alpha, "late", true).unwrap();
    std::thread::scope(|scope| {
        let blocked = scope.spawn(|| cli(&path, &["submit", "--file", submit.to_str().unwrap()]));
        rejected(add(&path, &beta), "等待設定目錄鎖逾時");
        rejected(blocked.join().unwrap(), "等待設定目錄鎖逾時");
    });
    drop(guard);
    assert_eq!(fs::read(&path).unwrap(), original);
    // 模擬種入已完成、daemon.json 尚未被替換時程序中斷。
    let dest = alpha.root.path().join("git/team/beta");
    alpha
        .git_fixture(&[
            "clone",
            "--no-local",
            beta.repo_dir.to_str().unwrap(),
            dest.to_str().unwrap(),
        ])
        .unwrap();
    let inode = fs::metadata(&dest).unwrap().ino();
    let retry = add(&path, &beta);
    assert!(retry.status.success(), "{retry:?}");
    wait(&mut daemon, || {
        list(&path).matches("可派工=是").count() == 2
    });
    assert_eq!(fs::metadata(dest).unwrap().ino(), inode);
}

#[test]
fn unnamed_single_repo_requires_unique_history_and_matching_checkout() {
    let alpha = TestRuntime::new().unwrap();
    let beta = TestRuntime::new().unwrap();
    let (mut config, scenario) = setup(&alpha);
    config.repo_id.clear();
    {
        let (_daemon, path) = start(&alpha, &config);
        rejected(add(&path, &beta), "請先明定原 repo_id");
    }
    let (db, _, instance) = submit_alpha(&alpha, &config, &scenario);
    tick(&alpha, &config, &instance);
    let (mut daemon, path) = start(&alpha, &config);
    let added = add(&path, &beta);
    assert!(added.status.success(), "{added:?}");
    wait(&mut daemon, || {
        list(&path).matches("可派工=是").count() == 2
    });
    assert_eq!(load_runtime_config(&path).unwrap().repos[0].repo_id, ALPHA);
    assert_eq!(
        db.query_row("SELECT count(DISTINCT repo) FROM claims", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
}

fn submit_file(runtime: &TestRuntime, repo: &str, claim: &str) -> PathBuf {
    let file = common::cli::write_submit(runtime, claim, true).unwrap();
    let mut record: SubmitRecord = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    record.repo = repo.into();
    record.target_branch = "main".into();
    record.authorization.same_uid_opt_in = true;
    fs::write(&file, serde_json::to_vec(&record).unwrap()).unwrap();
    file
}

#[test]
fn repo_report_does_not_block_fresh_or_interrupted_direct_install() {
    use thala_daemon::config::DeploymentKind;
    use thala_daemon::repo_reload::DAEMON_REPOS;
    use thala_daemon::volume::check_identity;
    use thala_domain::release::VolumeSetVerdict;

    let alpha = TestRuntime::new().unwrap();
    let (mut config, _) = setup(&alpha);
    config.managed_release = true;
    let file = alpha.root.path().join("daemon.json");
    let state = Path::new(&alpha.paths.state_dir);
    let report = state.join(DAEMON_REPOS);
    fs::write(&file, serde_json::to_vec(&config).unwrap()).unwrap();

    // 只有容器啟動會檢查多個 volume 是否為空。該模式不會寫出登記回報。
    let mut container = config.clone();
    container.deployment = DeploymentKind::Container;
    container.watch_repos(&file).unwrap();
    container.report_repos(DAEMON_REPOS);
    assert!(!report.exists());

    // 刻意讓回報早於資料庫及識別檔出現，再模擬寫入識別檔後、Core 初始化前中斷。
    config.watch_repos(&file).unwrap();
    config.report_repos(DAEMON_REPOS);
    assert!(report.is_file());
    assert!(!Path::new(&config.paths.state_db).exists());
    let marker = state.join("volume-set.json");
    assert!(!marker.exists());
    assert_eq!(
        check_identity(&config).unwrap(),
        VolumeSetVerdict::FreshInit
    );
    let first = fs::read(&marker).unwrap();
    let restarted = load_runtime_config(&file).unwrap();
    assert!(matches!(
        check_identity(&restarted).unwrap(),
        VolumeSetVerdict::ResumeInit { .. }
    ));
    assert_eq!(fs::read(&marker).unwrap(), first);
    assert!(report.is_file());
}

#[test]
fn stale_repo_report_cannot_confirm_a_new_process_has_loaded_the_config() {
    let alpha = TestRuntime::new().unwrap();
    let beta = TestRuntime::new().unwrap();
    let (config, _) = setup(&alpha);
    let (_daemon, path) = start(&alpha, &config);
    let original = fs::read(&path).unwrap();
    for name in ["daemon-repos.json", "core-repos.json"] {
        let file = Path::new(&config.paths.state_dir).join(name);
        let bytes = fs::read(&file).unwrap();
        let mut old: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        old["process_start_time"] = serde_json::json!(u64::MAX);
        fs::write(&file, serde_json::to_vec(&old).unwrap()).unwrap();
        assert!(list(&path).contains("可派工=否"));
        rejected(add(&path, &beta), "請先確認 daemon 與 Core 正在執行");
        assert_eq!(fs::read(&path).unwrap(), original);
        assert!(!alpha.root.path().join("git/team/beta").exists());
        fs::write(&file, bytes).unwrap();
        assert!(list(&path).contains("可派工=是"));
    }
}

#[test]
fn submit_holds_only_the_shared_config_lock_and_never_waits_for_the_repo() {
    let alpha = TestRuntime::new().unwrap();
    let beta = TestRuntime::new().unwrap();
    let (config, _) = setup(&alpha);
    let (mut daemon, path) = start(&alpha, &config);
    let guard = fs::File::open(alpha.repo_dir.join(".git")).unwrap();
    guard.try_lock().unwrap();
    let added = add(&path, &beta);
    assert!(added.status.success(), "{added:?}");
    wait(&mut daemon, || {
        list(&path).contains("repo=team/beta target_branch=main 可派工=是")
    });
    assert!(list(&path).contains("repo=team/alpha target_branch=依 claim 可派工=否"));
    let reader = fs::File::open(path.parent().unwrap()).unwrap();
    reader.try_lock_shared().unwrap();
    let file = submit_file(&alpha, ALPHA, "shared-lock");
    let out = cli(&path, &["submit", "--file", file.to_str().unwrap()]);
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn interrupted_add_can_register_the_retained_checkout_then_sync_a_newer_upstream() {
    let alpha = TestRuntime::new().unwrap();
    let beta = TestRuntime::new().unwrap();
    let (config, _) = setup(&alpha);
    let (mut daemon, path) = start(&alpha, &config);
    let original = fs::read(&path).unwrap();
    let dest = alpha.root.path().join("git/team/beta");
    let absent = alpha.root.path().join("private-source-do-not-print");
    let missing = add_from(&path, &absent);
    assert!(!String::from_utf8_lossy(&missing.stderr).contains("private-source-do-not-print"));
    rejected(missing, "git ls-remote <來源>");
    alpha
        .git_fixture(&[
            "clone",
            "--no-local",
            beta.repo_dir.to_str().unwrap(),
            dest.to_str().unwrap(),
        ])
        .unwrap();
    let inode = fs::metadata(&dest).unwrap().ino();
    let tip = |repo: &Path| {
        GitCli::open(repo)
            .unwrap()
            .resolve_ref("refs/heads/main")
            .unwrap()
            .unwrap()
    };
    let initial = tip(&dest);
    beta.git_fixture(&["commit", "--allow-empty", "-qm", "upstream"])
        .unwrap();
    let upstream = tip(&beta.repo_dir);
    assert_ne!(upstream, initial);
    let result = add(&path, &beta);
    let detail = String::from_utf8_lossy(&result.stderr);
    for expected in [
        "refs/heads/main",
        initial.as_ref(),
        upstream.as_ref(),
        dest.to_str().unwrap(),
        "sync-target",
    ] {
        assert!(detail.contains(expected), "{detail}");
    }
    rejected(result, "保留的 checkout 本身");
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(tip(&dest), initial);
    let retry = add_from(&path, &dest);
    assert!(retry.status.success(), "{retry:?}");
    wait(&mut daemon, || {
        list(&path).matches("可派工=是").count() == 2
    });
    assert_eq!(tip(&dest), initial);
    let sync = cli(
        &path,
        &[
            "sync-target",
            "--repo",
            BETA,
            beta.repo_dir.to_str().unwrap(),
        ],
    );
    assert!(sync.status.success(), "{sync:?}");
    assert_eq!(tip(&dest), upstream);
    assert_eq!(fs::metadata(dest).unwrap().ino(), inode);
}

#[test]
fn retry_compares_the_locked_checkout_with_the_source_read_before_waiting() {
    use std::process::Stdio;
    let alpha = TestRuntime::new().unwrap();
    let beta = TestRuntime::new().unwrap();
    let (config, _) = setup(&alpha);
    let (mut daemon, path) = start(&alpha, &config);
    let first = add(&path, &beta);
    assert!(first.status.success(), "{first:?}");
    wait(&mut daemon, || {
        list(&path).matches("可派工=是").count() == 2
    });
    let original = fs::read(&path).unwrap();
    let dest = alpha.root.path().join("git/team/beta");
    let git_dir = dest.join(".git").canonicalize().unwrap();
    let guard = fs::File::open(&git_dir).unwrap();
    wait(&mut daemon, || guard.try_lock().is_ok());
    let mut child = cli_command(
        &path,
        &[
            "repo",
            "add",
            "--repo",
            BETA,
            "--target-branch",
            "main",
            beta.repo_dir.to_str().unwrap(),
        ],
    )
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .unwrap();
    // 只觀察這次 CLI 子程序的描述元，確認它已查完來源並卡在 .git 排他鎖。
    let fds = PathBuf::from(format!("/proc/{}/fd", child.id()));
    wait(&mut daemon, || {
        assert!(child.try_wait().unwrap().is_none());
        fs::read_dir(&fds)
            .unwrap()
            .flatten()
            .any(|e| fs::read_link(e.path()).is_ok_and(|p| p == git_dir))
    });
    // 鎖內改動兩端。鎖前讀本地、或鎖後才查來源都會誤報相同。
    alpha.git_at(&dest, &["branch", "parallel"]).unwrap();
    beta.git_fixture(&["branch", "parallel"]).unwrap();
    drop(guard);
    rejected(
        child.wait_with_output().unwrap(),
        "refs/heads/parallel 來源=缺少",
    );
    assert_eq!(fs::read(&path).unwrap(), original);
    let retry = add(&path, &beta);
    assert!(retry.status.success(), "{retry:?}");
}
