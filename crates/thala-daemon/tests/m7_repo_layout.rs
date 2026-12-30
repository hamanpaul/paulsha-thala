#![cfg(feature = "test-support")]

mod common;

use std::fs;
use std::path::Path;

use common::worktree::{checkout, intent, job, seeded_connection};
use common::{daemon_config, TestRuntime};
use thala_daemon::config::{DaemonConfig, RepoConfig};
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
        .map(|(name, runtime)| RepoConfig {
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
    let root = Path::new(&config.paths.worktree_root);
    let mut registered = Vec::new();
    for (repo, runtime, job) in [("org/repo", &alpha, &first), ("beta", &beta, &second)] {
        let target = root
            .join(repo)
            .join(job.claim.as_ref())
            .join(job.r#ref.job.as_ref())
            .join("1");
        let work = intent(job, &target);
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
    thala_store::write::append_worktree_event(&db, &registered[0].0.id, &WorktreeEvent::Deleted)
        .unwrap();
    let report = worktree_reconcile(&config, &db, 123);
    assert!(report.is_empty(), "{report:?}");
    assert!(!registered[0].1.exists());
    assert!(registered[1].1.join("beta.txt").is_file());
    assert_eq!(checkout(&alpha), old_head);
    thala_store::write::append_worktree_event(&db, &registered[1].0.id, &WorktreeEvent::Deleted)
        .unwrap();
    assert!(worktree_reconcile(&config, &db, 124).is_empty());
    assert!(!registered[1].1.exists());
}
