//! 用暫存部署的真實 CLI、SQLite 和兩個獨立 Git 物件庫驗收同步。
#![cfg(all(target_os = "linux", feature = "test-support"))]
mod common;
#[path = "support/direct_ctl.rs"]
mod direct_ctl;

use common::worktree::checkout;
use common::TestRuntime;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::Path;
use thala_daemon::config::{DaemonConfig, RepoRegistrationRecord};
use thala_domain::ids::{CommitId, Seq};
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
    let object = site
        .repo_dir
        .join(".git/objects")
        .join(&new.as_ref()[..2])
        .join(&new.as_ref()[2..]);
    assert!(!object.exists());
    let before = checkout(&site);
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
            fs::metadata(&object).unwrap().permissions().mode() & 0o7777,
            0o444
        );
        assert_eq!(
            fs::metadata(object.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o7777,
            0o755
        );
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
        text.contains("快轉") && text.contains(local.as_ref()) && text.contains(new.as_ref()),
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
    let id = facts::load_claim_facts(&db, &job.claim).unwrap().claim.repo;
    let b = TestRuntime::new().unwrap();
    let (source, new) = upstream(&b);
    let old = checkout(&a);
    config.repo_id.clear();
    config.repo_dir.clear();
    config.repos = vec![registered(id.as_ref(), &a), registered("beta", &b)];
    let args = ["--repo", id.as_ref(), "--timeout", "0", &source];
    assert!(invoke(&a, &config, &args, 5).contains(job.r#ref.job.as_ref()));
    thala_store::write::clear_launch_pending(&db, &job.r#ref).unwrap();
    let key = merge_queue::key_for(id, "main".into());
    merge_queue::apply_event(
        &db,
        &key,
        &MergeQueueEvent::ClaimReady {
            claim: job.claim.clone(),
            seq: Seq(0),
        },
    )
    .unwrap();
    assert!(
        invoke(&a, &config, &["--repo", key.repo.as_ref(), &source], 3).contains("merge queue")
    );
    invoke(&a, &config, &["--repo", "beta", &source], 0);
    assert_eq!(checkout(&a), old);
    assert_eq!(checkout(&b), new);
    assert!(!GitCli::open(&a.repo_dir)
        .unwrap()
        .commit_object_exists(&new)
        .unwrap());
}
