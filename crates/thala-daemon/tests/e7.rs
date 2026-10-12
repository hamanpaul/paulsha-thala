#![cfg(feature = "test-support")]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use thala_domain::digest::Digest;
use thala_domain::job::{LaunchKind, RuntimeEnvelope, WorkspaceCheckFacts};
use thala_domain::persona::Persona;

fn launch_for(
    runtime: &common::TestRuntime,
    job: &thala_domain::job::Job,
) -> thala_domain::job::LaunchRecord {
    let mut launch = common::launch_record(
        runtime,
        LaunchKind::Harness,
        vec!["test".into()],
        BTreeMap::new(),
        None,
    );
    launch.job = job.r#ref.clone();
    launch.claim = job.claim.clone();
    launch.persona = Persona::Builder;
    launch
}

fn check(
    branch: Option<&str>,
    commit: Option<thala_domain::ids::CommitId>,
    descends: bool,
    worktrees: impl IntoIterator<Item = String>,
    seed_digests: BTreeMap<String, Digest>,
) -> WorkspaceCheckFacts {
    WorkspaceCheckFacts {
        head_branch: branch.map(str::to_owned),
        head_commit: commit,
        head_descends_from_launch: descends,
        registered_branch: None,
        worktrees_after: worktrees.into_iter().collect(),
        seed_digests_after: seed_digests,
    }
}

#[test]
fn e7_builder_branch_switch_is_branch_mutation() {
    let runtime = common::TestRuntime::new().unwrap();
    let job = common::worktree::job(None);
    let launch = launch_for(&runtime, &job);
    let registered = BTreeSet::new();
    let switched = check(
        Some("refs/heads/other"),
        Some(common::worktree::checkout(&runtime)),
        true,
        [],
        BTreeMap::new(),
    );
    let stale_detached = check(
        None,
        Some(common::worktree::checkout(&runtime)),
        false,
        [],
        BTreeMap::new(),
    );

    assert_eq!(
        thala_domain::agent::workspace_violation(&launch, Some(&switched), &registered),
        Some(thala_domain::job::FailureClass::BranchMutation)
    );
    assert_eq!(
        thala_domain::agent::workspace_violation(&launch, Some(&stale_detached), &registered),
        Some(thala_domain::job::FailureClass::BranchMutation)
    );
}

#[test]
fn e7_builder_unregistered_worktree_is_branch_mutation_and_isolated() {
    let runtime = common::TestRuntime::new().unwrap();
    let job = common::worktree::job(None);
    let connection = common::worktree::seeded_connection(&job);
    let path = common::worktree_cleanup::managed_orphan(&runtime, "e7-unregistered").unwrap();
    let path_text = common::worktree_cleanup::normalized(&path);

    let doctor = common::worktree_cleanup::reconcile(&runtime, &connection, 1_800_000_100).unwrap();
    let launch = launch_for(&runtime, &job);
    let check = check(
        None,
        Some(common::worktree::checkout(&runtime)),
        true,
        [path_text],
        BTreeMap::new(),
    );
    assert_eq!(
        thala_domain::agent::workspace_violation(&launch, Some(&check), &BTreeSet::new()),
        Some(thala_domain::job::FailureClass::BranchMutation)
    );
    assert!(doctor
        .iter()
        .any(|entry| entry.kind == thala_domain::projection::DoctorKind::WorktreeIsolated));
    assert!(
        !path.exists(),
        "unregistered worktree moved out of worktree_root"
    );
    assert!(fs::read_dir(&runtime.paths.isolation_root)
        .unwrap()
        .next()
        .is_some());
}

#[test]
fn e7_builder_seed_metadata_edit_is_input_mutation() {
    let runtime = common::TestRuntime::new().unwrap();
    let job = common::worktree::job(None);
    let mut launch = launch_for(&runtime, &job);
    launch
        .seed_digests
        .insert("seed.json".into(), Digest::of(&"before"));
    let changed = check(
        None,
        Some(common::worktree::checkout(&runtime)),
        true,
        [],
        BTreeMap::from([("seed.json".into(), Digest::of(&"after"))]),
    );
    assert_eq!(
        thala_domain::agent::workspace_violation(&launch, Some(&changed), &BTreeSet::new()),
        Some(thala_domain::job::FailureClass::InputMutation)
    );
}

#[test]
fn e7_readonly_job_detached_head_is_not_violation() {
    let runtime = common::TestRuntime::new().unwrap();
    let job = common::worktree::job(None);
    let mut launch = launch_for(&runtime, &job);
    launch.persona = Persona::Reviewer;
    let detached = check(
        None,
        Some(common::worktree::checkout(&runtime)),
        true,
        [],
        BTreeMap::new(),
    );
    assert_eq!(
        thala_domain::agent::workspace_violation(&launch, Some(&detached), &BTreeSet::new()),
        None
    );

    let builder = launch_for(&runtime, &job);
    let descendant = check(
        None,
        Some(common::worktree::checkout(&runtime)),
        true,
        [],
        BTreeMap::new(),
    );
    assert_eq!(
        thala_domain::agent::workspace_violation(&builder, Some(&descendant), &BTreeSet::new()),
        None
    );
}

#[test]
fn e7_unregistered_worktree_isolated_before_harvest_still_branch_mutation() {
    let runtime = common::TestRuntime::new().unwrap();
    let job = common::worktree::job(None);
    let connection = common::worktree::seeded_connection(&job);
    let checkout = common::worktree::checkout(&runtime);
    let root_worktree = PathBuf::from(&runtime.paths.worktree_root)
        .join(job.claim.as_ref())
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    let intent = common::worktree::intent(&job, &root_worktree);
    let git = thala_git::cli::GitCli::open(runtime.repo_dir.clone()).unwrap();
    let worktrees_before = git
        .worktree_list()
        .unwrap()
        .into_iter()
        .map(|record| record.path)
        .collect();
    let config = common::daemon_config(&runtime).unwrap();
    let mut diagnostics = Vec::new();
    let mut worktree_doctor = Vec::new();
    thala_daemon::worktree::ensure_worktree_created(
        &config,
        &connection,
        &job,
        &intent,
        &checkout,
        thala_domain::job::JobIsolation::SameUidOptIn,
        &mut diagnostics,
        &mut worktree_doctor,
    )
    .unwrap();
    assert!(diagnostics.is_empty() && worktree_doctor.is_empty());
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "ri-e7-w10".into(),
        pid: u64::from(std::process::id()),
        process_start_time: 1,
        process_group_id: u64::from(std::process::id()),
        nonce: "nonce-e7-w10".into(),
    };
    thala_store::write::launch_job(&connection, &job.r#ref, &envelope, 1_800_000_100).unwrap();
    let mut launch = launch_for(&runtime, &job);
    launch.launch_commit = Some(checkout);
    launch.worktree_path = Some(intent.path.clone());
    launch.worktrees_before = worktrees_before;
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    fs::create_dir_all(&runtime_dir).unwrap();
    thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("launch.json"), &launch).unwrap();
    let orphan = common::worktree_cleanup::managed_orphan(&runtime, "e7-w10-orphan").unwrap();
    let orphan_text = common::worktree_cleanup::normalized(&orphan);

    let doctor = common::worktree_cleanup::reconcile(&runtime, &connection, 1_800_000_101).unwrap();
    let observations: serde_json::Value =
        serde_json::from_slice(&fs::read(runtime_dir.join("unregistered-worktrees.json")).unwrap())
            .unwrap();
    let observed_paths = observations
        .get("paths")
        .and_then(serde_json::Value::as_array)
        .unwrap()
        .iter()
        .filter_map(serde_json::Value::as_str)
        .map(str::to_owned)
        .collect::<BTreeSet<_>>();
    assert!(observed_paths.contains(&orphan_text));
    assert!(doctor
        .iter()
        .any(|entry| entry.kind == thala_domain::projection::DoctorKind::WorktreeIsolated));

    let observed_check = check(
        None,
        launch.launch_commit.clone(),
        true,
        observed_paths,
        BTreeMap::new(),
    );
    let registered = BTreeSet::from([intent.path.clone()]);
    assert_eq!(
        thala_domain::agent::workspace_violation(&launch, Some(&observed_check), &registered),
        Some(thala_domain::job::FailureClass::BranchMutation)
    );
    assert!(!orphan.exists());
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "executed by the sudo root-mode CI step with SUDO_UID cleared"]
fn linux_s11_6_core_update_ref_does_not_run_planted_reference_transaction_hook() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    use thala_git::cli::GitCli;

    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let hooks = runtime.repo_dir.join(".git/hooks");
    fs::create_dir_all(&hooks).unwrap();
    let marker = runtime.root.path().join("reference-transaction-ran");
    let hook = hooks.join("reference-transaction");
    fs::write(
        &hook,
        format!("#!/bin/sh\nprintf x >> '{}'\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let checkout = common::worktree::checkout(&runtime);
    let plain = Command::new("git")
        .args([
            "-C",
            &runtime.repo_dir.to_string_lossy(),
            "update-ref",
            "refs/heads/hook-probe",
            checkout.as_ref(),
        ])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &runtime.paths.credential_source_home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", &runtime.empty_git_config)
        .output()
        .unwrap();
    assert!(plain.status.success());
    assert!(
        marker.is_file(),
        "fixture hook must be executable without Git isolation"
    );
    fs::remove_file(&marker).unwrap();

    let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    assert!(git
        .update_ref_cas("refs/heads/thala/claim-worktree/build/1", &checkout, None)
        .unwrap());
    assert!(
        !marker.exists(),
        "Core's isolated update-ref must not execute repository hooks"
    );
}
