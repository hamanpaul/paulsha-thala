//! 用暫存部署的真實 CLI、SQLite 和兩個獨立 Git 物件庫驗收同步。
#![cfg(all(target_os = "linux", feature = "test-support"))]
mod common;
#[allow(dead_code)]
#[path = "support/direct_ctl.rs"]
mod direct_ctl;

use common::worktree::checkout;
use common::TestRuntime;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::Path;
use thala_daemon::config::{DaemonConfig, RepoRegistrationRecord};
use thala_domain::ids::CommitId;
use thala_domain::merge_queue::MergeQueueEvent;
use thala_git::cli::GitCli;
use thala_store::{facts, merge_queue};

fn upstream(site: &TestRuntime) -> (String, CommitId) {
    let source = site.root.path().join("local upstream");
    let path = source.to_str().unwrap();
    site.git_fixture(&["clone", "--no-local", ".", path])
        .unwrap();
    fs::write(source.join("upstream.txt"), "new object\n").unwrap();
    site.git_at(&source, &["add", "upstream.txt"]).unwrap();
    site.git_at(
        &source,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "upstream",
        ],
    )
    .unwrap();
    let tip = GitCli::open(&source)
        .unwrap()
        .resolve_ref("refs/heads/main")
        .unwrap()
        .unwrap();
    (path.to_owned(), tip)
}

fn registered(id: &str, site: &TestRuntime) -> RepoRegistrationRecord {
    RepoRegistrationRecord {
        repo_id: id.into(),
        repo_dir: site.repo_dir.to_string_lossy().into_owned(),
        target_branch: Some("main".into()),
        forge: None,
    }
}

fn invoke(site: &TestRuntime, config: &DaemonConfig, args: &[&str], expected: i32) -> String {
    let output = common::cli::run(site, config, &[&["sync-target"][..], args].concat()).unwrap();
    assert_eq!(output.status.code(), Some(expected), "{output:?}");
    String::from_utf8([output.stdout, output.stderr].concat()).unwrap()
}

#[test]
fn ctl_syncs_a_bundle_repairs_shared_objects_and_preserves_the_operators_drain() {
    let site = TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&site).unwrap();
    let ctl = direct_ctl::Fixture::new();
    let program = ctl.tmp.path().join("program");
    config.paths.program_root = program.to_string_lossy().into_owned();
    config.core_uid = None;
    config.persona_uids.clear();
    config.managed_release = true;
    fs::remove_file(program.join("bin/thala")).unwrap();
    symlink(env!("CARGO_BIN_EXE_thala"), program.join("bin/thala")).unwrap();
    fs::write(
        ctl.tmp.path().join("daemon.json"),
        serde_json::to_vec(&config).unwrap(),
    )
    .unwrap();
    let db = common::launch::open_test_store(&site).unwrap();
    let drain = common::cli::run(&site, &config, &["drain"]).unwrap();
    assert!(drain.status.success(), "{drain:?}");
    let gates = facts::load_open_dispatch_gates(&db).unwrap();
    assert_eq!(gates.len(), 1);
    let (source, new) = upstream(&site);
    let bundle = ctl.tmp.path().join("update.bundle");
    site.git_at(
        Path::new(&source),
        &[
            "bundle",
            "create",
            bundle.to_str().unwrap(),
            "refs/heads/main",
        ],
    )
    .unwrap();
    site.git_fixture(&["config", "core.sharedRepository", "0640"])
        .unwrap();
    let objects = site.repo_dir.join(".git/objects");
    let before = checkout(&site);
    // bundle 通常保留 pack。也讓原有 loose object 重現手動 fetch 的狹窄權限。
    let fanout = objects.join(&before.as_ref()[..2]);
    let loose = fanout.join(&before.as_ref()[2..]);
    fs::set_permissions(&fanout, fs::Permissions::from_mode(0o2750)).unwrap();
    fs::set_permissions(&loose, fs::Permissions::from_mode(0o440)).unwrap();
    let git = GitCli::open(&site.repo_dir).unwrap();
    assert!(!git.commit_object_exists(&new).unwrap());
    fn check_modes(dir: &Path) {
        assert_eq!(
            fs::metadata(dir).unwrap().permissions().mode() & 0o7777,
            0o755
        );
        for entry in fs::read_dir(dir).unwrap() {
            let file = entry.unwrap();
            let info = file.metadata().unwrap();
            if info.is_dir() {
                check_modes(&file.path());
            } else {
                assert_eq!(info.permissions().mode() & 0o7777, 0o444, "{file:?}");
            }
        }
    }
    for old in [&before, &new] {
        let output = ctl.run(&["sync-target", bundle.to_str().unwrap()]);
        assert!(output.status.success(), "{output:?}");
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(
            text.starts_with("OK ") && text.contains(old.as_ref()) && text.contains(new.as_ref()),
            "{text}"
        );
        assert_eq!(checkout(&site), new);
        assert_eq!(
            git.read_blob_at(&new, "upstream.txt").unwrap().unwrap(),
            b"new object\n"
        );
        check_modes(&objects);
        assert_eq!(facts::load_open_dispatch_gates(&db).unwrap(), gates);
    }
    // 只有 ref 前進，不可重設受管 checkout 的工作檔或 index。
    assert!(!site.repo_dir.join("upstream.txt").exists());
}

#[test]
fn listing_requires_an_exact_repo_and_rejects_divergence_without_touching_either_target() {
    let alpha = TestRuntime::new().unwrap();
    let beta = TestRuntime::new().unwrap();
    let (source, new) = upstream(&alpha);
    let mut config = common::daemon_config(&alpha).unwrap();
    config.repo_dir.clear();
    config.repos = vec![registered("alpha", &alpha), registered("beta", &beta)];
    let a = checkout(&alpha);
    let b = checkout(&beta);
    for args in [
        vec![source.as_str()],
        vec!["--repo", "Alpha", &source],
        vec!["--repo", "alpha", "--branch", "elsewhere", &source],
    ] {
        invoke(&alpha, &config, &args, 3);
        assert_eq!(checkout(&alpha), a);
        assert_eq!(checkout(&beta), b);
    }
    alpha
        .git_fixture(&["commit", "--allow-empty", "-qm", "local"])
        .unwrap();
    let local = checkout(&alpha);
    let text = invoke(&alpha, &config, &["--repo", "alpha", &source], 3);
    assert!(
        text.contains("快轉")
            && text.contains(local.as_ref())
            && text.contains(new.as_ref())
            && text.contains("目前獨有 1")
            && text.contains("上游獨有 1"),
        "{text}"
    );
    assert_eq!(checkout(&alpha), local);
    assert_eq!(checkout(&beta), b);
    assert!(!alpha
        .repo_dir
        .join(".git/thala-sync-target.pending")
        .exists());
}

#[test]
fn unsafe_object_directories_are_listed_before_fetch_or_pending() {
    let site = TestRuntime::new().unwrap();
    let config = common::daemon_config(&site).unwrap();
    let (source, new) = upstream(&site);
    let old = checkout(&site);
    let git = GitCli::open(&site.repo_dir).unwrap();
    let fanout = &old.as_ref()[..2];
    let bad_dirs = [
        ".git/objects",
        ".git/objects/pack",
        &format!(".git/objects/{fanout}"),
    ];
    for path in bad_dirs {
        fs::set_permissions(site.repo_dir.join(path), fs::Permissions::from_mode(0o775)).unwrap();
    }
    let info = site.repo_dir.join(".git/objects/info");
    fs::set_permissions(&info, fs::Permissions::from_mode(0o2750)).unwrap();
    let output = common::cli::run(&site, &config, &["sync-target", &source]).unwrap();
    let pending = site.repo_dir.join(".git/thala-sync-target.pending");
    let fetched = git.commit_object_exists(&new).unwrap();
    assert_eq!(
        checkout(&site),
        old,
        "{output:?} fetched={fetched} pending={}",
        pending.exists()
    );
    assert!(!fetched && !pending.exists());
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let text = String::from_utf8([output.stdout, output.stderr].concat()).unwrap();
    assert!(
        text.contains("共 3 項") && !text.contains("只列前"),
        "{text}"
    );
    assert_eq!(
        fs::metadata(&info).unwrap().permissions().mode() & 0o7777,
        0o2750
    );
    for name in bad_dirs {
        assert!(
            text.contains(&format!("{name:?}（目前 0775，請設為 0755）")),
            "{text}"
        );
        let path = site.repo_dir.join(name);
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o7777,
            0o775
        );
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    invoke(&site, &config, &[&source], 0);
    assert_eq!(checkout(&site), new);
    let help = invoke(&site, &config, &["--help"], 0);
    assert!(
        help.contains("0 表示只試一次") && help.contains("共享鎖"),
        "{help}"
    );
}

#[test]
fn sync_reports_the_full_count_and_only_the_first_twenty_violations() {
    let site = TestRuntime::new().unwrap();
    let config = common::daemon_config(&site).unwrap();
    let objects = site.repo_dir.join(".git/objects");
    let old = checkout(&site);
    let (source, new) = upstream(&site);
    // 逆序建立，避免依賴檔案系統走訪順序。
    for index in (0..=20).rev() {
        let dir = objects.join(format!("bad-{index:02}"));
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o775)).unwrap();
    }
    let text = invoke(&site, &config, &[&source], 3);
    let entries: Vec<_> = text
        .lines()
        .filter(|line| line.contains(".git/objects/"))
        .collect();
    assert_eq!(entries.len(), 20, "{text}");
    assert!(
        text.contains("共 21 項，") && text.contains("只列前 20 項"),
        "{text}"
    );
    for (index, entry) in entries.iter().enumerate() {
        assert!(entry.contains(&format!("bad-{index:02}")), "{text}");
    }
    // 修正一項後，原本沒列出的項目應出現在重試結果。
    fs::set_permissions(objects.join("bad-00"), fs::Permissions::from_mode(0o755)).unwrap();
    let text = invoke(&site, &config, &[&source], 3);
    assert!(
        text.contains("共 20 項") && !text.contains("只列前"),
        "{text}"
    );
    assert_eq!(text.matches(".git/objects/bad-").count(), 20, "{text}");
    assert!(
        text.contains("bad-20") && !text.contains("bad-00"),
        "{text}"
    );
    assert_eq!(checkout(&site), old);
    assert!(!GitCli::open(&site.repo_dir)
        .unwrap()
        .commit_object_exists(&new)
        .unwrap());
    assert!(!site
        .repo_dir
        .join(".git/thala-sync-target.pending")
        .exists());
}

#[test]
fn object_permissions_are_still_checked_after_the_ref_moves() {
    let site = TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&site).unwrap();
    let (source, new) = upstream(&site);
    let wrapper = site.root.path().join("git-change-mode");
    common::executable::write_script(
        &wrapper,
        r#"#!/bin/sh
set -eu
for arg do
    if [ "$arg" = fsck ]; then chmod 0775 .git/objects/pack; fi
done
exec git "$@"
"#,
    );
    config
        .inherited_env
        .insert("THALA_GIT_BIN".into(), wrapper.to_str().unwrap().into());
    assert!(invoke(&site, &config, &[&source], 4).contains("物件權限"));
    assert_eq!(checkout(&site), new);
    let marker = site.repo_dir.join(".git/thala-sync-target.pending");
    assert!(marker.exists());
    config.inherited_env.remove("THALA_GIT_BIN");
    assert!(invoke(&site, &config, &[&source], 3).contains(".git/objects/pack"));
    assert!(marker.exists());
    fs::set_permissions(
        site.repo_dir.join(".git/objects/pack"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    invoke(&site, &config, &[&source], 0);
    assert!(!marker.exists());
}

#[test]
fn failed_fsck_after_cas_blocks_only_that_repo_until_the_same_command_retries() {
    let alpha = TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&alpha).unwrap();
    let (source, new) = upstream(&alpha);
    let wrapper = alpha.root.path().join("git-fail-fsck");
    common::executable::write_script(
        &wrapper,
        r#"#!/bin/sh
for arg do
    if [ "$arg" = fsck ]; then exit 1; fi
done
exec git "$@"
"#,
    );
    config
        .inherited_env
        .insert("THALA_GIT_BIN".into(), wrapper.to_str().unwrap().into());
    assert!(invoke(&alpha, &config, &[&source], 4).contains("fsck"));
    assert_eq!(checkout(&alpha), new);
    let marker = alpha.repo_dir.join(".git/thala-sync-target.pending");
    assert!(marker.exists());
    config.inherited_env.remove("THALA_GIT_BIN");
    invoke(&alpha, &config, &[&source], 0);
    assert!(!marker.exists());
    assert_eq!(checkout(&alpha), new);
}

#[test]
fn pending_launch_and_merge_queue_block_only_their_own_repo_before_fetch() {
    let (a, mut config, db, job) = common::launch_recovery::pending_ready_launch_fixture();
    let claim = facts::load_claim_facts(&db, &job.claim).unwrap().claim;
    let key = merge_queue::key_for(claim.repo, claim.target_branch);
    let id = key.repo.as_ref();
    let b = TestRuntime::new().unwrap();
    let (source, new) = upstream(&b);
    let old = checkout(&a);
    config.repo_id.clear();
    config.repo_dir.clear();
    config.repos = vec![registered(id, &a), registered("beta", &b)];
    let args = ["--repo", id, "--timeout", "0", &source];
    assert!(invoke(&a, &config, &args, 3).contains("merge queue"));
    merge_queue::apply_event(
        &db,
        &key,
        &MergeQueueEvent::ClaimNotReady(job.claim.clone()),
    )
    .unwrap();
    assert!(invoke(&a, &config, &args, 5).contains(job.r#ref.job.as_ref()));
    thala_store::write::clear_launch_pending(&db, &job.r#ref).unwrap();
    // 不含 expected_target 的 git 操作仍須依 claim 找出所屬 repo。
    db.execute(
        "INSERT INTO git_operations(operation_id, claim_id, kind, requested_seq)
        VALUES ('alpha-pending', ?1, 'archive', 100)",
        [job.claim.as_ref()],
    )
    .unwrap();
    assert!(invoke(&a, &config, &args, 3).contains("alpha-pending"));
    invoke(&a, &config, &["--repo", "beta", &source], 0);
    assert_eq!(checkout(&a), old);
    assert_eq!(checkout(&b), new);
    assert!(!GitCli::open(&a.repo_dir)
        .unwrap()
        .commit_object_exists(&new)
        .unwrap());
}

#[test]
fn omitted_source_uses_origin_and_registered_branch_even_when_head_differs() {
    let site = TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&site).unwrap();
    let (source, new) = upstream(&site);
    site.git_fixture(&["remote", "add", "origin", &source])
        .unwrap();
    site.git_fixture(&["switch", "-c", "other"]).unwrap();
    let before = checkout(&site);
    config.repo_dir.clear();
    config.repos = vec![registered("alpha", &site)];
    invoke(&site, &config, &["--repo", "alpha"], 0);
    assert_eq!(checkout(&site), before);
    let git = GitCli::open(&site.repo_dir).unwrap();
    assert_eq!(git.resolve_ref("refs/heads/main").unwrap(), Some(new));
    assert!(git
        .resolve_ref("refs/remotes/origin/main")
        .unwrap()
        .is_none());
}

#[test]
fn cas_preserves_an_external_update_between_comparison_and_write() {
    let site = TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&site).unwrap();
    let (source, _) = upstream(&site);
    site.git_fixture(&["switch", "-c", "race"]).unwrap();
    site.git_fixture(&["commit", "--allow-empty", "-qm", "race"])
        .unwrap();
    let concurrent = checkout(&site);
    site.git_fixture(&["switch", "main"]).unwrap();
    let wrapper = site.root.path().join("git-concurrent-update");
    common::executable::write_script(
        &wrapper,
        r#"#!/bin/sh
set -eu
for arg do
    if [ "$arg" = update-ref ]; then
        git update-ref refs/heads/main refs/heads/race
        break
    fi
done
exec git "$@"
"#,
    );
    config
        .inherited_env
        .insert("THALA_GIT_BIN".into(), wrapper.to_str().unwrap().into());
    assert!(invoke(&site, &config, &[&source], 3).contains("已變動"));
    assert_eq!(checkout(&site), concurrent);
    assert!(!site
        .repo_dir
        .join(".git/thala-sync-target.pending")
        .exists());
}

#[test]
fn rejects_a_nested_reflog_link_before_fetching_into_a_different_repo() {
    let alpha = TestRuntime::new().unwrap();
    let beta = TestRuntime::new().unwrap();
    let config = common::daemon_config(&alpha).unwrap();
    let (source, new) = upstream(&alpha);
    let branch = "release/stable";
    alpha.git_fixture(&["branch", branch]).unwrap();
    alpha
        .git_at(Path::new(&source), &["branch", branch])
        .unwrap();
    let nested = alpha.repo_dir.join(".git/logs/refs/heads/release");
    fs::rename(&nested, nested.with_file_name("saved")).unwrap();
    let other = beta.repo_dir.join(".git/logs/refs/heads");
    symlink(&other, &nested).unwrap();
    assert!(invoke(&alpha, &config, &["--branch", branch, &source], 4).contains("目標分支路徑"));
    assert!(!other.join("stable").exists());
    assert!(!GitCli::open(&alpha.repo_dir)
        .unwrap()
        .commit_object_exists(&new)
        .unwrap());
}
