use super::*;

fn remove(path: &Path, id: &str) -> Output {
    cli(path, &["repo", "remove", "--repo", id])
}

fn ok(out: Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn two(alpha: &TestRuntime, beta: &TestRuntime) -> (DaemonProcess, PathBuf, DaemonConfig) {
    let (mut config, _) = setup(alpha);
    register_both(&mut config, alpha, beta);
    let (daemon, path) = start(alpha, &config);
    (daemon, path, config)
}

#[test]
fn remove_rechecks_the_repo_pause_even_without_open_claims() {
    let alpha = TestRuntime::new().unwrap();
    let beta = TestRuntime::new().unwrap();
    let (mut daemon, path, _config) = two(&alpha, &beta);
    let db = common::launch::open_test_store(&alpha).unwrap();
    let repo = thala_domain::projection::PauseKey::Repo(BETA.into());
    write::pauses::pause(&db, &repo, "cli", "保留登記").unwrap();
    rejected(remove(&path, BETA), "請先恢復");
    write::pauses::resume(&db, &repo, "cli", None).unwrap();
    wait(&mut daemon, || {
        write::pauses::active(&db, Some(&repo)).unwrap().is_empty()
    });
    assert!(ok(remove(&path, BETA)).contains("保留 checkout"));
}

#[test]
fn remove_checks_globals_repo_lock_sync_marker_and_linked_worktree_then_retries() {
    let alpha = TestRuntime::new().unwrap();
    let beta = TestRuntime::new().unwrap();
    let (mut daemon, path, mut config) = two(&alpha, &beta);
    let original = fs::read(&path).unwrap();
    let git = beta.repo_dir.join(".git");
    let inode = fs::metadata(&git).unwrap().ino();
    let core = Path::new(&config.paths.state_dir).join("core-runtime.json");
    let before = fs::read(&core).unwrap();
    rejected(remove(&path, "other"), "repo 未登記");
    config.worktree_capacity += 1;
    let pending = serde_json::to_vec(&config).unwrap();
    fs::write(&path, &pending).unwrap();
    rejected(remove(&path, BETA), "請先重啟服務");
    assert_eq!(fs::read(&path).unwrap(), pending);
    assert!(!fs::read_dir(path.parent().unwrap())
        .unwrap()
        .flatten()
        .any(|e| e
            .file_name()
            .to_string_lossy()
            .starts_with("repo-checkout-")));
    fs::write(&path, &original).unwrap();
    let lock = fs::File::open(&git).unwrap();
    wait(&mut daemon, || lock.try_lock().is_ok());
    rejected(remove(&path, BETA), "等待 repo 鎖逾時");
    drop(lock);
    let marker = git.join("thala-sync-target.pending");
    fs::create_dir(&marker).unwrap();
    rejected(remove(&path, BETA), "未完成的同步");
    fs::remove_dir(marker).unwrap();
    let detached = beta.root.path().join("detached");
    beta.git_fixture(&[
        "worktree",
        "add",
        "--detach",
        detached.to_str().unwrap(),
        "HEAD",
    ])
    .unwrap();
    rejected(remove(&path, BETA), "detached");
    assert_eq!(fs::read(&path).unwrap(), original);
    beta.git_fixture(&["worktree", "remove", detached.to_str().unwrap()])
        .unwrap();
    assert!(ok(remove(&path, BETA)).contains("保留 checkout"));
    wait(&mut daemon, || {
        let status = list(&path);
        !status.contains(BETA) && status.contains("可派工=是")
    });
    let after = fs::read(&path).unwrap();
    assert_eq!(load_runtime_config(&path).unwrap().repos.len(), 1);
    ok(remove(&path, BETA));
    rejected(remove(&path, ALPHA), "不可移除最後一個 repo");
    assert_eq!(fs::read(&path).unwrap(), after);
    assert_eq!(fs::metadata(&git).unwrap().ino(), inode);
    assert_eq!(fs::read(core).unwrap(), before);
}

#[test]
fn a_concurrent_submit_wins_while_remove_waits_for_the_repo_lock() {
    let alpha = TestRuntime::new().unwrap();
    let beta = TestRuntime::new().unwrap();
    let (mut daemon, path, _config) = two(&alpha, &beta);
    let lock = fs::File::open(beta.repo_dir.join(".git")).unwrap();
    wait(&mut daemon, || lock.try_lock().is_ok());
    let file = submit_file(&alpha, BETA, "accepted-first");
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| remove(&path, BETA));
        ok(cli(&path, &["submit", "--file", file.to_str().unwrap()]));
        drop(lock);
        rejected(waiting.join().unwrap(), "未結案 claim accepted-first");
    });
    assert!(list(&path).contains(BETA));
    ok(remove(&path, ALPHA));
    let late = submit_file(&alpha, ALPHA, "late");
    rejected(
        cli(&path, &["submit", "--file", late.to_str().unwrap()]),
        "未登記",
    );
}

fn wait_ticks(daemon: &mut DaemonProcess, config: &DaemonConfig) {
    let tick = Path::new(&config.paths.state_dir).join("core-tick.json");
    for _ in 0..3 {
        let old = fs::metadata(&tick).unwrap().ino();
        wait(daemon, || fs::metadata(&tick).unwrap().ino() != old);
    }
}

#[test]
fn removed_closed_claim_survives_restart_and_recovers_its_own_merge_and_refs() {
    let alpha = TestRuntime::new().unwrap();
    let beta = TestRuntime::new().unwrap();
    let (mut config, scenario) = setup(&alpha);
    config.retention_secs = 8;
    let (db, claim, _) = submit_alpha(&alpha, &config, &scenario);
    let upstream = alpha.root.path().join("upstream");
    alpha
        .git_fixture(&[
            "clone",
            "--no-local",
            alpha.repo_dir.to_str().unwrap(),
            upstream.to_str().unwrap(),
        ])
        .unwrap();
    let (mut daemon, path) = start(&alpha, &config);
    ok(add(&path, &beta));
    wait(&mut daemon, || {
        list(&path).matches("可派工=是").count() == 2
    });
    let listed = load_runtime_config(&path).unwrap();
    let git = GitCli::open(&alpha.repo_dir).unwrap();
    let head = || git.resolve_ref("refs/heads/main").unwrap().unwrap();
    let initial = GitCli::open(&upstream)
        .unwrap()
        .resolve_ref("refs/heads/main")
        .unwrap()
        .unwrap();
    finish(&mut daemon, &alpha, &listed, &db, &claim);
    let merged = head();
    assert_ne!(initial, merged);
    let before = facts::load_claim_facts(&db, &claim).unwrap().claim;
    let inode = fs::metadata(&alpha.repo_dir).unwrap().ino();
    wait(&mut daemon, || {
        let live: i64 = db
            .query_row(
                "SELECT count(*) FROM worktrees WHERE deleted_seq IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        live == 0 && git.worktree_list().unwrap().len() == 1
    });
    let refs = || git.for_each_ref("refs/thala/candidates/").unwrap();
    let saved = refs();
    assert!(!saved.is_empty(), "測試需要保留尚未到期的 candidate ref");
    let expiry: u64 = db
        .query_row(
            "SELECT max(retain_until_unix) FROM candidate_refs WHERE recycled_by IS NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(ok(remove(&path, ALPHA)).contains(alpha.repo_dir.to_str().unwrap()));
    wait(&mut daemon, || !list(&path).contains(ALPHA));
    let removed = load_runtime_config(&path).unwrap();
    assert_eq!(removed.repos.len(), 1);
    assert_eq!(removed.repos[0].repo_id, BETA);
    drop(daemon);
    let mut daemon = common::daemon::spawn_using_file(&alpha, &config, &path, &[]).unwrap();
    let ready = Path::new(&config.paths.state_dir).join("daemon-ready.json");
    let pid = daemon.id();
    wait(&mut daemon, || {
        fs::read(&ready)
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .is_some_and(|r| r["daemon_pid"] == pid)
            && list(&path).contains("可派工=是")
    });
    wait(&mut daemon, || now() > expiry);
    wait_ticks(&mut daemon, &config);
    let log = common::daemon::stderr_text(&daemon);
    assert!(
        !log.contains("目標未登記") && !log.contains("無法回收 claim"),
        "{log}"
    );
    ok(cli(&path, &["doctor", "--strict"]));
    let status = ok(cli(&path, &["status", "--claim", claim.as_ref()]));
    assert!(
        status.contains(ALPHA) && status.contains(claim.as_ref()),
        "{status}"
    );
    let check = ok(cli(&path, &["admin", "check-config"]));
    assert!(check.contains(BETA) && !check.contains(ALPHA), "{check}");
    let retention = ok(cli(&path, &["retention"]));
    assert!(!retention.contains("無法判定"), "{retention}");
    assert!(
        !retention.contains(alpha.repo_dir.to_str().unwrap()),
        "{retention}"
    );
    assert!(!thala_daemon::disk::volume_targets(&removed)
        .iter()
        .any(|(_, p, _)| p == &alpha.repo_dir));
    assert_eq!(refs(), saved);
    let submitted = alpha.root.path().join("submit-alpha.json");
    rejected(
        cli(&path, &["submit", "--file", submitted.to_str().unwrap()]),
        "未登記",
    );
    let record: SubmitRecord = serde_json::from_slice(&fs::read(&submitted).unwrap()).unwrap();
    let revise = alpha.root.path().join("revise.json");
    for (flag, data) in [
        ("--revise-spec", serde_json::to_vec(&record.spec).unwrap()),
        (
            "--revise-authorization",
            serde_json::to_vec(&record.authorization).unwrap(),
        ),
    ] {
        fs::write(&revise, data).unwrap();
        rejected(
            cli(
                &path,
                &[
                    "submit",
                    flag,
                    claim.as_ref(),
                    "--file",
                    revise.to_str().unwrap(),
                ],
            ),
            "repo 未登記",
        );
    }
    let readd = |source: &Path| {
        cli(
            &path,
            &["repo", "add", "--repo", ALPHA, source.to_str().unwrap()],
        )
    };
    let mismatch = readd(&upstream);
    let reason = String::from_utf8_lossy(&mismatch.stderr);
    for expected in [
        "refs/heads/main",
        initial.as_ref(),
        merged.as_ref(),
        "保留的 checkout 本身",
    ] {
        assert!(reason.contains(expected), "{reason}");
    }
    rejected(mismatch, "來源與 checkout 不符");
    assert_eq!(head(), merged);
    assert_eq!(refs(), saved);
    assert_eq!(load_runtime_config(&path).unwrap(), removed);
    ok(readd(&alpha.repo_dir));
    wait(&mut daemon, || {
        list(&path).matches("可派工=是").count() == 2
    });
    assert_eq!(
        load_runtime_config(&path)
            .unwrap()
            .for_repo(ALPHA)
            .unwrap()
            .repo_dir,
        config.repo_dir
    );
    assert_eq!(fs::metadata(&alpha.repo_dir).unwrap().ino(), inode);
    assert_eq!(head(), merged);
    // 這次合併的 evidence 持續引用 candidate。過期和重新登記都不應刪掉它。
    wait_ticks(&mut daemon, &config);
    let restored = facts::load_claim_facts(&db, &claim).unwrap();
    assert_eq!(restored.claim, before);
    assert_eq!(refs(), saved);
    for record in &restored.candidate_refs {
        use thala_domain::candidate::{candidate_ref_recyclable, CandidateRefRetainReason};
        assert!(matches!(
            candidate_ref_recyclable(record, &restored, None, now() as i64),
            Err(CandidateRefRetainReason::ReferencedByEvidence(_))
        ));
    }
}

#[test]
fn running_job_and_registered_worktree_block_only_their_repo_and_pending_git_is_reported() {
    let alpha = TestRuntime::new().unwrap();
    let beta = TestRuntime::new().unwrap();
    let (mut config, mut scenario) = setup(&alpha);
    let release = alpha.root.path().join("release");
    scenario["wait_for_release_file"] = serde_json::json!(release);
    scenario["wait_timeout_ms"] = serde_json::json!(90_000);
    common::cli::configure_fake_discovery(&alpha, &mut config, &scenario).unwrap();
    let (db, claim, _) = submit_alpha(&alpha, &config, &scenario);
    let (mut daemon, path) = start(&alpha, &config);
    wait(&mut daemon, || {
        facts::load_jobs(&db, &claim)
            .unwrap()
            .iter()
            .any(|j| matches!(j.state, JobState::Launched(_)))
    });
    ok(add(&path, &beta));
    wait(&mut daemon, || {
        list(&path).matches("可派工=是").count() == 2
    });
    let running = facts::load_jobs(&db, &claim).unwrap();
    let worktree: String = db
        .query_row(
            "SELECT path FROM worktrees WHERE claim_id=?1 AND deleted_seq IS NULL LIMIT 1",
            [claim.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    let original = fs::read(&path).unwrap();
    let blocked = remove(&path, ALPHA);
    let detail = String::from_utf8_lossy(&blocked.stderr);
    for expected in [
        "未結案 claim",
        claim.as_ref(),
        "執行中 job",
        "存留 worktree",
        worktree.as_str(),
    ] {
        assert!(detail.contains(expected), "{detail}");
    }
    assert!(!blocked.status.success());
    assert_eq!(fs::read(&path).unwrap(), original);
    ok(remove(&path, BETA));
    wait(&mut daemon, || !list(&path).contains(BETA));
    assert_eq!(facts::load_jobs(&db, &claim).unwrap(), running);
    fs::write(release, b"").unwrap();
    finish(
        &mut daemon,
        &alpha,
        &load_runtime_config(&path).unwrap(),
        &db,
        &claim,
    );
    ok(add(&path, &beta));
    wait(&mut daemon, || {
        list(&path).matches("可派工=是").count() == 2
    });
    // 這次只有已結案 claim。模擬 git 操作已寫入意圖、尚無結果。
    db.execute(
        "INSERT INTO git_operations(operation_id,claim_id,kind,requested_seq) VALUES ('archive-pending',?1,'archive',99999)",
        [claim.as_ref()],
    ).unwrap();
    let registered = fs::read(&path).unwrap();
    rejected(remove(&path, ALPHA), "未完成 git 操作 archive-pending");
    assert_eq!(fs::read(&path).unwrap(), registered);
}

#[test]
fn missing_retained_checkout_cannot_be_reseeded_even_without_claims() {
    let alpha = TestRuntime::new().unwrap();
    let beta = TestRuntime::new().unwrap();
    let (mut daemon, path, _) = two(&alpha, &beta);
    ok(remove(&path, BETA));
    wait(&mut daemon, || !list(&path).contains(BETA));
    let after = fs::read(&path).unwrap();
    let location = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .flatten()
        .find(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("repo-checkout-")
        })
        .unwrap();
    assert_eq!(location.metadata().unwrap().mode() & 0o777, 0o600);
    assert_eq!(
        serde_json::from_slice::<PathBuf>(&fs::read(location.path()).unwrap()).unwrap(),
        beta.repo_dir
    );
    let moved = beta.root.path().join("retained");
    fs::rename(&beta.repo_dir, &moved).unwrap();
    rejected(add_from(&path, &moved), "找不到原 checkout");
    assert!(!beta.repo_dir.exists());
    assert_eq!(fs::read(&path).unwrap(), after);
    fs::rename(moved, &beta.repo_dir).unwrap();
    ok(add(&path, &beta));
    assert_eq!(
        load_runtime_config(&path)
            .unwrap()
            .for_repo(BETA)
            .unwrap()
            .repo_dir,
        beta.repo_dir.to_str().unwrap()
    );
}
