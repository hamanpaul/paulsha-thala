#![cfg(feature = "test-support")]

mod common;

use std::fs;
use std::path::Path;

use common::worktree::{checkout, intent, job, seeded_connection};
use common::{daemon_config, TestRuntime};
use thala_daemon::config::{DaemonConfig, RepoRegistrationRecord};
use thala_daemon::worktree::{ensure_worktree_created, worktree_reconcile};
use thala_domain::job::JobIsolation;
use thala_domain::worktree::WorktreeEvent;

fn two_repos(alpha: &TestRuntime, beta: &TestRuntime) -> DaemonConfig {
    let mut config = daemon_config(alpha).unwrap();
    config.repo_id.clear();
    config.repo_dir.clear();
    config.forge = None;
    config.repos = [("org/repo", alpha), ("beta", beta)]
        .into_iter()
        .map(|(name, runtime)| RepoRegistrationRecord {
            repo_id: name.to_owned(),
            repo_dir: runtime.repo_dir.to_str().unwrap().into(),
            target_branch: None,
            forge: None,
        })
        .collect();
    config.validate().unwrap();
    config
}

#[test]
fn m7_worktrees_are_created_and_removed_only_in_the_claim_repo() {
    let alpha = TestRuntime::new().unwrap();
    let beta = TestRuntime::new().unwrap();
    fs::write(beta.repo_dir.join("beta.txt"), b"beta").unwrap();
    beta.git_fixture(&["add", "beta.txt"]).unwrap();
    beta.git_fixture(&["commit", "-qm", "beta"]).unwrap();
    let config = two_repos(&alpha, &beta);
    let old_head = checkout(&alpha);
    let first = job(None);
    let mut second = job(None);
    second.claim = "claim-beta".into();
    let db = seeded_connection(&first);
    db.execute_batch(
        "INSERT INTO claims(claim_id,root_claim_id,repo,target_branch,spec_id,spec_version,
                          workflow_identity,authorization_version,created_seq)
         VALUES ('claim-beta','claim-beta','beta','main','spec-worktree',1,'workflow-worktree',1,4);",
    ).unwrap();
    db.execute(
        "INSERT INTO jobs(job_id,attempt,claim_id,stage_id,persona,agent_harness,agent_model,shell,
             stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,
             reservation_id,generation,state,is_current,terminal_collected,created_seq)
         SELECT ?1,1,'claim-beta',stage_id,persona,agent_harness,agent_model,shell,stage_contract_digest,
             input_manifest_digest,input_manifest_json,skill_list_digest,reservation_id,generation,
             state,is_current,terminal_collected,5 FROM jobs WHERE claim_id = 'claim-worktree'",
        [second.r#ref.job.as_ref()],
    ).unwrap();
    let root = Path::new(&config.paths.worktree_root).join(".repos");
    let mut registered = Vec::new();
    for (repo, runtime, job) in [("org/repo", &alpha, &first), ("beta", &beta, &second)] {
        let target = root
            .join(repo)
            .join(job.claim.as_ref())
            .join(job.r#ref.job.as_ref())
            .join("1");
        let mut work = intent(job, &target);
        // 共用夾具固定填入第一張 claim 的分支。實際派工會把各自的 claim 編進名稱。
        work.branch = Some(format!("thala/{}/build/1", job.claim).into());
        let mut diagnostics = Vec::new();
        let mut doctor = Vec::new();
        ensure_worktree_created(
            &config,
            &db,
            job,
            &work,
            &checkout(runtime),
            JobIsolation::SameUidOptIn,
            &mut diagnostics,
            &mut doctor,
        )
        .unwrap();
        assert!(
            diagnostics.is_empty() && doctor.is_empty(),
            "{diagnostics:?} {doctor:?}"
        );
        assert!(target.join("README.md").is_file());
        assert_eq!(target.join("beta.txt").is_file(), repo == "beta");
        registered.push((work, target));
    }
    let wrong = intent(&second, &root.join("org/repo/claim-beta/other/1"));
    assert!(ensure_worktree_created(
        &config,
        &db,
        &second,
        &wrong,
        &checkout(&beta),
        JobIsolation::SameUidOptIn,
        &mut Vec::new(),
        &mut Vec::new()
    )
    .is_err());
    assert!(!Path::new(&wrong.path).exists());
    thala_store::write::supersede_ready_job(&db, &first.r#ref, 122).unwrap();
    thala_store::write::append_worktree_event(&db, &registered[0].0.id, &WorktreeEvent::Deleted)
        .unwrap();
    let report = worktree_reconcile(&config, &db, 123);
    assert!(report.is_empty(), "{report:?}");
    assert!(!registered[0].1.exists());
    assert!(registered[1].1.join("beta.txt").is_file());
    assert_eq!(checkout(&alpha), old_head);
    thala_store::write::supersede_ready_job(&db, &second.r#ref, 123).unwrap();
    thala_store::write::append_worktree_event(&db, &registered[1].0.id, &WorktreeEvent::Deleted)
        .unwrap();
    assert!(worktree_reconcile(&config, &db, 124).is_empty());
    assert!(!registered[1].1.exists());
}

#[cfg(unix)]
#[test]
fn m7_worktree_refuses_aliases_and_keeps_the_other_checkout_available() {
    let alpha = TestRuntime::new().unwrap();
    let beta = TestRuntime::new().unwrap();
    let config = two_repos(&alpha, &beta);
    let root = Path::new(&config.paths.worktree_root).join(".repos");
    fs::create_dir_all(&root).unwrap();
    std::os::unix::fs::symlink(&alpha.repo_dir, root.join("beta")).unwrap();
    assert!(config.for_repo("beta").is_err());
    assert!(config.for_repo("org/repo").is_ok());
    fs::remove_file(root.join("beta")).unwrap();
    let info = beta.repo_dir.join(".git/objects/info");
    fs::create_dir_all(&info).unwrap();
    fs::write(
        info.join("alternates"),
        alpha
            .repo_dir
            .join(".git/objects")
            .as_os_str()
            .as_encoded_bytes(),
    )
    .unwrap();
    assert!(config.for_repo("beta").is_err());
    let report = worktree_reconcile(&config, &seeded_connection(&job(None)), 125);
    assert_eq!(report.len(), 1, "{report:?}");
    assert!(report[0].detail.contains("repo=beta"));
    assert!(root.join("org/repo").is_dir());
    assert!(alpha.repo_dir.join("README.md").exists());
}

#[test]
fn m7_upgrade_keeps_pending_closed_worktree_until_safe_then_removes_it() {
    use thala_domain::projection::DoctorKind;
    use thala_git::cli::GitCli;
    use thala_store::write::{
        append_worktree_event, begin_launch, cancel_claim, clear_launch_pending,
        insert_worktree_intent,
    };

    let (alpha, old, db, job) = common::worktree_cleanup::ready_builder_fixture();
    let beta = TestRuntime::new().unwrap();
    let git = GitCli::open(alpha.repo_dir.clone()).unwrap();
    let root = Path::new(&old.paths.worktree_root);
    let path = root
        .join(job.claim.as_ref())
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let work = intent(&job, &path);
    insert_worktree_intent(&db, &work).unwrap();
    git.worktree_add(&path, &checkout(&alpha), None).unwrap();
    append_worktree_event(&db, &work.id, &WorktreeEvent::Created).unwrap();
    assert!(begin_launch(&db, &job.r#ref, JobIsolation::SameUidOptIn).unwrap());
    let now = 1_800_000_000;
    cancel_claim(&db, &job.claim, "升級前結案", now, 30).unwrap();
    assert!(worktree_reconcile(&old, &db, now as u64).is_empty());
    assert!(path.join("README.md").is_file());

    let mut config = two_repos(&alpha, &beta);
    config.repos[0].repo_id = db
        .query_row(
            "SELECT repo FROM claims WHERE claim_id = ?1 AND closure_kind IS NOT NULL",
            [job.claim.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    // 順序不可決定舊目錄的擁有者。
    config.repos.reverse();
    config.validate().unwrap();
    let orphan = root.join("old-orphan/leftover/1");
    fs::create_dir_all(&orphan).unwrap();
    fs::write(orphan.join("data"), b"old").unwrap();
    let git_orphan = root.join("old-git/leftover/2");
    fs::create_dir_all(git_orphan.parent().unwrap()).unwrap();
    git.worktree_add(&git_orphan, &checkout(&alpha), None)
        .unwrap();
    let beta_head = checkout(&beta);
    let beta_root = config.for_repo("beta").unwrap().paths.worktree_root.clone();
    let beta_path = Path::new(&beta_root).join("claim-beta");
    fs::create_dir_all(&beta_path).unwrap();
    fs::write(beta_path.join("data"), b"beta").unwrap();

    let report = worktree_reconcile(&config, &db, now as u64 + 1);
    assert_eq!(report.len(), 2, "{report:?}");
    assert!(
        report
            .iter()
            .all(|entry| entry.kind == DoctorKind::WorktreeIsolated),
        "{report:?}"
    );
    assert!(!git_orphan.exists());
    assert!(!orphan.exists());
    assert!(path.join("README.md").is_file());
    // candidate ref 保留期已過，啟動尚未對帳仍不可清理 worktree。
    assert!(worktree_reconcile(&config, &db, now as u64 + 31).is_empty());
    assert!(path.exists());
    clear_launch_pending(&db, &job.r#ref).unwrap();
    let report = worktree_reconcile(&config, &db, now as u64 + 32);
    assert!(report.is_empty(), "{report:?}");
    assert!(!path.exists());
    assert_eq!(git.worktree_list().unwrap().len(), 1);
    let report = worktree_reconcile(&config, &db, now as u64 + 33);
    assert!(report.is_empty(), "{report:?}");
    assert_eq!(fs::read(beta_path.join("data")).unwrap(), b"beta");
    assert_eq!(checkout(&beta), beta_head);
}

#[cfg(unix)]
#[test]
fn m7_admin_check_config_rejects_aliases_even_before_seed() {
    use std::os::unix::fs::symlink;

    let alpha = TestRuntime::new().unwrap();
    let beta = TestRuntime::new().unwrap();
    let mut config = two_repos(&alpha, &beta);
    let check = |config: &DaemonConfig, expected: i32| {
        let output = common::cli::run(&alpha, config, &["admin", "check-config"]).unwrap();
        assert_eq!(output.status.code(), Some(expected), "{output:?}");
        if expected != 0 {
            assert!(
                String::from_utf8_lossy(&output.stderr).contains("repo=beta"),
                "{output:?}"
            );
        }
    };
    check(&config, 0);
    let alias = beta.root.path().join("checkout-alias");
    symlink(&alpha.repo_dir, &alias).unwrap();
    for path in [alias.clone(), alias.join("new/checkout")] {
        config.repos[1].repo_dir = path.to_string_lossy().into_owned();
        check(&config, 3);
        assert!(config.for_repo("org/repo").is_ok());
    }
    // 種入前允許尚未建立的正常目錄，檢查過程不得替它建立 checkout。
    let missing = beta.root.path().join("new/checkout");
    config.repos[1].repo_dir = missing.to_string_lossy().into_owned();
    check(&config, 0);
    assert!(!missing.exists());
    config.repos[1].repo_dir = beta.repo_dir.to_string_lossy().into_owned();
    let objects = beta.repo_dir.join(".git/objects");
    fs::create_dir_all(objects.join("info")).unwrap();
    fs::write(
        objects.join("info/alternates"),
        alpha
            .repo_dir
            .join(".git/objects")
            .as_os_str()
            .as_encoded_bytes(),
    )
    .unwrap();
    check(&config, 3);
}

#[cfg(unix)]
#[test]
fn m7_git_control_directory_alias_is_rejected_only_for_the_linked_repo() {
    use std::os::unix::fs::symlink;

    let alpha = TestRuntime::new().unwrap();
    let beta = TestRuntime::new().unwrap();
    let config = two_repos(&alpha, &beta);
    let saved = beta.root.path().join("saved-control-dir");
    let head = checkout(&alpha);
    for relative in [
        "refs/heads",
        "refs",
        "refs/heads/thala",
        "refs/thala",
        "refs/thala/candidates",
        "refs/thala/ship",
        "logs",
        "logs/refs/heads",
        "worktrees",
        "objects/info",
        "objects/pack",
    ] {
        let target = alpha.repo_dir.join(".git").join(relative);
        let link = beta.repo_dir.join(".git").join(relative);
        fs::create_dir_all(&target).unwrap();
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        if link.exists() {
            fs::rename(&link, &saved).unwrap();
        }
        symlink(&target, &link).unwrap();
        let output = common::cli::run(&alpha, &config, &["admin", "check-config"]).unwrap();
        assert_eq!(output.status.code(), Some(3), "{relative}: {output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("repo=beta"));
        assert!(config.for_repo("beta").is_err(), "{relative}");
        assert!(config.for_repo("org/repo").is_ok());
        fs::remove_file(&link).unwrap();
        if saved.exists() {
            fs::rename(&saved, link).unwrap();
        }
    }
    assert!(config.for_repo("beta").is_ok());
    assert_eq!(checkout(&alpha), head);
}
