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
