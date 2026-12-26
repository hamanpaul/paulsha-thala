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
fn f_w1_live_builder_branch_switch_is_rejected_without_candidate_ref() {
    run_live_branch_mutation(LiveBranchMutation::SwitchBranch);
}

#[test]
fn f_w1_live_builder_non_descendant_detach_is_rejected_without_candidate_ref() {
    run_live_branch_mutation(LiveBranchMutation::DetachNonDescendant);
}

#[test]
fn f_w4_builder_without_commit_has_no_candidate_or_ref() {
    use std::thread;
    use std::time::{Duration, Instant};
    use thala_git::cli::GitCli;

    let (runtime, config, connection, job) = common::worktree_cleanup::ready_builder_fixture();
    let runtime_instance = thala_store::facts::load_runtime_instance(&connection)
        .unwrap()
        .unwrap();
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture provides fake scenario");
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    scenario["model"] = serde_json::json!(job.agent_model.model);
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();
    let mut wrappers = common::core_loop::launch_fake_ready_job(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        &job,
    )
    .unwrap();
    assert_eq!(wrappers.len(), 1);
    assert!(wrappers.remove(0).wait().unwrap().success());

    let mut core =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .unwrap();
    core.wait_for_runtime_identity().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let result = loop {
        let result = thala_store::facts::load_job_results(&connection, &job.claim)
            .unwrap()
            .into_iter()
            .find(|result| result.binding.job == job.r#ref);
        if let Some(result) = result {
            break result;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not collect no-commit output"
        );
        thread::sleep(Duration::from_millis(10));
    };
    core.request_stop().unwrap();
    assert!(core.wait().unwrap().success());
    assert!(
        matches!(
            result.outcome,
            thala_domain::job::JobOutcome::Completed { .. }
        ),
        "outcome {:?}\n{}",
        result.outcome,
        common::worktree_cleanup::job_stderr_diagnostic(&runtime, &job.r#ref)
    );

    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    assert!(facts.decisions.iter().any(|decision| matches!(
        decision.kind,
        thala_domain::decision::DecisionKind::CandidateNotRetained { job: ref recorded, .. }
            if recorded == &job.r#ref
    )));
    assert!(facts.candidates.iter().all(|candidate| {
        !matches!(
            candidate.lineage.origin,
            thala_domain::candidate::CandidateOrigin::JobOutput(ref origin)
                if origin == &job.r#ref
        )
    }));
    let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    assert!(git
        .local_branches(&format!("thala/{}/{}/", job.claim, job.stage))
        .unwrap()
        .is_empty());
    assert!(facts.candidate_refs.is_empty());
    thala_store::write::record_process_tree_exit(
        &connection,
        &job.r#ref,
        &runtime_instance.runtime_instance_id,
        "tree_exited",
    )
    .unwrap();
    let worktree_path = PathBuf::from(&runtime.paths.worktree_root)
        .join(job.claim.as_ref())
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    assert!(worktree_path.is_dir());
    assert!(git
        .worktree_list()
        .unwrap()
        .iter()
        .all(|record| !record.prunable));
    common::worktree_cleanup::assert_no_loss_no_orphan(
        &runtime,
        &connection,
        &job.claim,
        std::slice::from_ref(&job.r#ref),
        &[],
        &[],
    );
    assert!(
        !worktree_path.exists(),
        "no-commit worktree is cleanable after claim close"
    );
}

#[derive(Clone, Copy)]
enum LiveBranchMutation {
    SwitchBranch,
    DetachNonDescendant,
}

fn run_live_branch_mutation(mutation: LiveBranchMutation) {
    use std::thread;
    use std::time::{Duration, Instant};
    use thala_domain::ports::GitHistoryPort;
    use thala_git::cli::GitCli;

    let (runtime, config, connection, job) = common::worktree_cleanup::ready_builder_fixture();
    let runtime_instance = thala_store::facts::load_runtime_instance(&connection)
        .unwrap()
        .unwrap();
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture provides fake scenario");
    let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    let launch_commit = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
    let git_action = match mutation {
        LiveBranchMutation::SwitchBranch => serde_json::json!(["checkout", "-b", "other"]),
        LiveBranchMutation::DetachNonDescendant => {
            let tree = git.tree_of(&launch_commit).unwrap();
            let output = git
                .run_with_timeout(
                    ["commit-tree", tree.as_ref(), "-m", "WP12b non-descendant"],
                    Duration::from_secs(10),
                )
                .unwrap();
            assert!(output.status.success());
            let non_descendant = String::from_utf8(output.stdout).unwrap().trim().to_owned();
            assert!(!git.commit_is_ancestor(
                &launch_commit,
                &thala_domain::ids::CommitId::from(non_descendant.as_str())
            ));
            serde_json::json!(["checkout", "--detach", non_descendant])
        }
    };
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    scenario["model"] = serde_json::json!(job.agent_model.model);
    scenario["git_actions"] = serde_json::json!([git_action]);
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();
    let mut wrappers = common::core_loop::launch_fake_ready_job(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        &job,
    )
    .expect("launch fake builder into its registered detached worktree");
    assert_eq!(wrappers.len(), 1);
    assert!(wrappers.remove(0).wait().unwrap().success());

    let mut core =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn Core to collect the live-mutated workspace");
    core.wait_for_runtime_identity().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let result = loop {
        let result = thala_store::facts::load_job_results(&connection, &job.claim)
            .unwrap()
            .into_iter()
            .find(|result| result.binding.job == job.r#ref);
        if let Some(result) = result {
            break result;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not collect live F-W1 result"
        );
        thread::sleep(Duration::from_millis(10));
    };
    core.request_stop().unwrap();
    assert!(core.wait().unwrap().success());
    assert_eq!(
        result.outcome,
        thala_domain::job::JobOutcome::Failed(thala_domain::job::FailureClass::BranchMutation),
        "{}",
        common::worktree_cleanup::job_stderr_diagnostic(&runtime, &job.r#ref)
    );

    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    assert!(facts.candidates.iter().all(|candidate| {
        !matches!(
            candidate.lineage.origin,
            thala_domain::candidate::CandidateOrigin::JobOutput(ref origin)
                if origin == &job.r#ref
        )
    }));
    assert!(facts.candidate_refs.is_empty());
    assert!(git
        .local_branches(&format!("thala/{}/", job.claim))
        .unwrap()
        .is_empty());

    thala_store::write::record_process_tree_exit(
        &connection,
        &job.r#ref,
        &runtime_instance.runtime_instance_id,
        "tree_exited",
    )
    .unwrap();
    let worktree_path = PathBuf::from(&runtime.paths.worktree_root)
        .join(job.claim.as_ref())
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    assert!(worktree_path.is_dir());
    assert!(git
        .worktree_list()
        .unwrap()
        .iter()
        .all(|record| !record.prunable));
}

#[test]
fn e7_builder_unregistered_worktree_is_branch_mutation_and_isolated() {
    run_live_unregistered_worktree_case(LiveReconcile::AfterHarvest);
}

#[test]
fn e7_builder_seed_metadata_edit_is_input_mutation() {
    use std::thread;
    use std::time::{Duration, Instant};

    let seed_digest = thala_git::worktree::raw_bytes_digest(b"temporary repository fixture\n");
    let (runtime, config, connection, job) =
        common::worktree_cleanup::ready_builder_fixture_with_seed_inputs(BTreeMap::from([(
            "README.md".into(),
            seed_digest,
        )]));
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture provides fake harness scenario");
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    scenario["model"] = serde_json::json!(job.agent_model.model);
    scenario["write_file"] = serde_json::json!("README.md");
    scenario["write_content"] = serde_json::json!("builder changed seed metadata\n");
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();

    let runtime_instance = thala_store::facts::load_runtime_instance(&connection)
        .unwrap()
        .unwrap();
    let mut wrappers = common::core_loop::launch_fake_ready_job(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        &job,
    )
    .unwrap();
    assert_eq!(wrappers.len(), 1);
    assert!(wrappers.remove(0).wait().unwrap().success());

    let mut core =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .unwrap();
    core.wait_for_runtime_identity().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let result = loop {
        if let Some(result) = thala_store::facts::load_job_results(&connection, &job.claim)
            .unwrap()
            .into_iter()
            .find(|result| result.binding.job == job.r#ref)
        {
            break result;
        }
        assert!(
            Instant::now() < deadline,
            "Core did not collect mutated seed input"
        );
        thread::sleep(Duration::from_millis(10));
    };
    core.request_stop().unwrap();
    assert!(core.wait().unwrap().success());

    assert!(matches!(
        result.outcome,
        thala_domain::job::JobOutcome::Failed(thala_domain::job::FailureClass::InputMutation)
    ));
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    assert!(facts.candidates.iter().all(|candidate| {
        !matches!(
            candidate.lineage.origin,
            thala_domain::candidate::CandidateOrigin::JobOutput(ref origin)
                if origin == &job.r#ref
        )
    }));
    assert!(facts.candidate_refs.is_empty());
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

#[test]
fn e7_unregistered_worktree_isolated_before_live_harvest_still_branch_mutation() {
    run_live_unregistered_worktree_case(LiveReconcile::BeforeHarvest);
}

#[test]
fn e7_observation_unreadable_after_isolation_is_branch_mutation() {
    run_live_unregistered_worktree_case(LiveReconcile::ObservationUnreadableAfterIsolation);
}

#[test]
fn e7_observation_survives_daemon_kill_before_isolation_and_restart() {
    run_live_unregistered_worktree_case(LiveReconcile::RestartBetweenObservationAndMove);
}

#[test]
fn e7_oversized_unregistered_observation_keeps_orphan_and_skips_prune() {
    let (runtime, config, connection, job) = common::worktree_cleanup::ready_builder_fixture();
    let release = runtime.root.path().join("e7-oversized-observation-release");
    let scenario_path = config.inherited_env.get("THALA_FAKE_SCENARIO").unwrap();
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    scenario["model"] = serde_json::json!(job.agent_model.model);
    scenario["wait_for_release_file"] = serde_json::json!(release);
    scenario["wait_timeout_ms"] = serde_json::json!(20_000);
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();
    let mut wrappers =
        common::core_loop::launch_fake_ready_job(&config, &connection, "ri-wp12b-cleanup", &job)
            .unwrap();
    assert_eq!(wrappers.len(), 1);
    assert!(
        wrappers[0].try_wait().unwrap().is_none(),
        "the fake harness remains in its injected wait until the test releases it"
    );

    let runtime_dir = PathBuf::from(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let observation_path = runtime_dir.join("unregistered-worktrees.json");
    let initial = serde_json::json!({
        "paths": ["x".repeat(1024 * 1024 - 128)],
        "observations": []
    });
    let initial_bytes = serde_json::to_vec(&initial).unwrap();
    assert!(initial_bytes.len() <= 1024 * 1024);
    fs::write(&observation_path, &initial_bytes).unwrap();
    let orphan = common::worktree_cleanup::managed_orphan(&runtime, "e7-oversized").unwrap();
    let prunable = common::worktree_cleanup::managed_orphan(&runtime, "e7-prunable").unwrap();
    fs::remove_dir_all(&prunable).unwrap();

    let doctor = common::worktree_cleanup::reconcile(&runtime, &connection, 1_800_000_120).unwrap();
    let observations_after = fs::read(&observation_path).unwrap();
    let terminal_present = runtime_dir.join("terminal.json").exists();
    let remained_in_place = orphan.exists();
    let isolated = doctor
        .iter()
        .any(|entry| entry.kind == thala_domain::projection::DoctorKind::WorktreeIsolated);
    let blocked = doctor.iter().any(|entry| {
        entry.kind == thala_domain::projection::DoctorKind::WorktreeKept
            && entry.detail.contains("could not be persisted")
    });
    let prunable_record_remains = thala_git::cli::GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .worktree_list()
        .unwrap()
        .iter()
        .any(|record| {
            record.prunable && common::worktree_cleanup::same_worktree_path(&record.path, &prunable)
        });
    fs::write(release, b"continue").unwrap();
    assert!(wrappers.remove(0).wait().unwrap().success());

    assert!(
        remained_in_place,
        "an orphan without durable E7 evidence stays in place; terminal_present={terminal_present}; doctor={doctor:?}; file_size={}",
        observations_after.len()
    );
    assert!(!isolated, "the oversized observation must stop isolation");
    assert!(
        prunable_record_remains,
        "failed observation persistence also prevents Git metadata pruning"
    );
    assert!(
        blocked,
        "doctor reports that observation persistence was blocked: {doctor:?}"
    );
    assert_eq!(
        observations_after, initial_bytes,
        "failed append leaves the prior file intact"
    );
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LiveReconcile {
    AfterHarvest,
    BeforeHarvest,
    RestartBetweenObservationAndMove,
    ObservationUnreadableAfterIsolation,
}

#[test]
fn e7_reconcile_pause_child() {
    let Ok(config_path) = std::env::var("THALA_TEST_RECONCILE_CONFIG") else {
        return;
    };
    let config: thala_daemon::config::DaemonConfig =
        serde_json::from_slice(&fs::read(config_path).unwrap()).unwrap();
    let connection =
        thala_store::connection::open_path(&PathBuf::from(&config.paths.state_db)).unwrap();
    thala_daemon::worktree::arm_worktree_observation_pause_for_test(
        PathBuf::from(std::env::var("THALA_TEST_RECONCILE_MARKER").unwrap()),
        PathBuf::from(std::env::var("THALA_TEST_RECONCILE_RELEASE").unwrap()),
    );
    let _ = thala_daemon::worktree::worktree_reconcile(&config, &connection, 1_800_000_010);
}

fn run_live_unregistered_worktree_case(mode: LiveReconcile) {
    use std::process::Command;
    use thala_domain::job::RuntimeInstanceSource;
    use thala_git::cli::GitCli;

    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let reconcile_before_harvest = mode != LiveReconcile::AfterHarvest;
    let runtime_instance = thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        if reconcile_before_harvest {
            "ri-e7-live-w10"
        } else {
            "ri-e7-live-w2"
        },
        1_800_000_000,
    )
    .expect("record Core runtime instance");
    let scenario_path = config
        .inherited_env
        .get("THALA_FAKE_SCENARIO")
        .expect("fixture provides fake harness scenario");
    let marker = runtime.root.path().join("e7-worktree-added");
    let release = runtime.root.path().join("e7-worktree-release");
    let mut scenario: serde_json::Value =
        serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
    scenario["git_actions"] = serde_json::json!([["worktree", "add", "--detach", "../2", "HEAD"]]);
    scenario["sync_after_git_actions"] = serde_json::json!({
        "marker_path": marker,
        "release_path": release,
        "timeout_ms": 30000
    });
    if reconcile_before_harvest {
        scenario["git_actions_after_wait"] = serde_json::json!([
            ["add", "-A"],
            [
                "commit",
                "--allow-empty",
                "--quiet",
                "-m",
                "commit after reconcile"
            ]
        ]);
    }
    fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();

    let mut wrappers = common::core_loop::launch_fake_ready_job(
        &config,
        &connection,
        &runtime_instance.runtime_instance_id,
        &job,
    )
    .expect("launch live builder");
    assert_eq!(wrappers.len(), 1);
    let wrapper = wrappers.remove(0);
    assert!(
        common::poll_until(std::time::Duration::from_secs(10), || marker.is_file()),
        "fake harness did not reach the post-worktree synchronization point"
    );

    let orphan = PathBuf::from(&runtime.paths.worktree_root)
        .join(job.claim.as_ref())
        .join(job.r#ref.job.as_ref())
        .join("2");
    assert!(
        orphan.is_dir(),
        "builder-created worktree exists before reconcile"
    );
    if matches!(
        mode,
        LiveReconcile::BeforeHarvest | LiveReconcile::ObservationUnreadableAfterIsolation
    ) {
        let doctor = common::worktree_cleanup::reconcile(&runtime, &connection, 1_800_000_010)
            .expect("daemon reconcile while builder remains live");
        assert!(
            fs::read(
                PathBuf::from(&config.paths.runtime_root)
                    .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt))
                    .join("unregistered-worktrees.json")
            )
            .is_ok(),
            "reconcile persists the pre-isolation observation"
        );
        assert!(doctor
            .iter()
            .any(|entry| { entry.kind == thala_domain::projection::DoctorKind::WorktreeIsolated }));
        assert!(
            !orphan.exists(),
            "reconcile isolates but never deletes the worktree"
        );
        if mode == LiveReconcile::ObservationUnreadableAfterIsolation {
            // The observation is present but no longer readable as a regular JSON file. Harvest
            // must fail closed to BranchMutation instead of treating the worktree as absent.
            let observation = PathBuf::from(&config.paths.runtime_root)
                .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt))
                .join("unregistered-worktrees.json");
            fs::remove_file(&observation).unwrap();
            fs::create_dir(&observation).unwrap();
        }
    } else if mode == LiveReconcile::RestartBetweenObservationAndMove {
        let config_path = runtime.root.path().join("worktree-reconcile-config.json");
        fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
        let pause_marker = runtime.root.path().join("worktree-observation-persisted");
        let pause_release = runtime.root.path().join("worktree-observation-release");
        let mut reconcile_process = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "e7_reconcile_pause_child"])
            .env("THALA_TEST_RECONCILE_CONFIG", &config_path)
            .env("THALA_TEST_RECONCILE_MARKER", &pause_marker)
            .env("THALA_TEST_RECONCILE_RELEASE", &pause_release)
            .spawn()
            .expect("spawn daemon reconcile subprocess");
        assert!(
            common::poll_until(std::time::Duration::from_secs(10), || {
                pause_marker.is_file()
            }),
            "reconcile did not pause after persisting observation"
        );
        reconcile_process
            .kill()
            .expect("kill daemon reconcile process");
        assert!(!reconcile_process.wait().unwrap().success());
        let observation_path = PathBuf::from(&config.paths.runtime_root)
            .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt))
            .join("unregistered-worktrees.json");
        assert!(
            observation_path.is_file(),
            "observation survives process death"
        );
        assert!(orphan.is_dir(), "killed process had not moved the worktree");
        let doctor = common::worktree_cleanup::reconcile(&runtime, &connection, 1_800_000_011)
            .expect("replacement daemon reconcile");
        assert!(doctor
            .iter()
            .any(|entry| { entry.kind == thala_domain::projection::DoctorKind::WorktreeIsolated }));
        assert!(
            !orphan.exists(),
            "replacement reconcile isolates the worktree"
        );
    }

    fs::write(&release, b"continue builder").unwrap();
    assert!(
        common::wait_for_child(wrapper, std::time::Duration::from_secs(10))
            .unwrap()
            .success()
    );

    let mut core =
        common::core_loop::spawn_core(&runtime, &config, &runtime_instance.runtime_instance_id)
            .expect("spawn Core to harvest builder output");
    core.wait_for_runtime_identity().expect("Core identity");
    assert!(
        common::poll_until(std::time::Duration::from_secs(10), || {
            connection
                .query_row(
                    "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                    rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                    |row| row.get::<_, bool>(0),
                )
                .unwrap_or(false)
        }),
        "Core did not collect builder terminal"
    );
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());

    let results = thala_store::facts::load_job_results(&connection, &job.claim).unwrap();
    let result = results
        .iter()
        .find(|result| result.binding.job == job.r#ref)
        .expect("builder result was harvested");
    assert!(matches!(
        result.outcome,
        thala_domain::job::JobOutcome::Failed(thala_domain::job::FailureClass::BranchMutation)
    ));
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    assert!(
        facts.candidates.iter().all(|candidate| {
            !matches!(
                candidate.lineage.origin,
                thala_domain::candidate::CandidateOrigin::JobOutput(ref origin)
                    if origin == &job.r#ref
            )
        }),
        "a builder with an unregistered worktree cannot publish a candidate"
    );

    if mode == LiveReconcile::AfterHarvest {
        let doctor = common::worktree_cleanup::reconcile(&runtime, &connection, 1_800_000_011)
            .expect("daemon reconcile after harvest");
        assert!(doctor
            .iter()
            .any(|entry| { entry.kind == thala_domain::projection::DoctorKind::WorktreeIsolated }));
    }
    assert!(!orphan.exists());
    assert!(fs::read_dir(&runtime.paths.isolation_root)
        .unwrap()
        .any(|entry| entry.unwrap().file_name().to_string_lossy().ends_with("-2")));
    let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    assert!(git
        .worktree_list()
        .unwrap()
        .iter()
        .all(|record| { !record.path.ends_with("/2") && !record.path.ends_with("\\2") }));
    let exec_count = PathBuf::from(config.inherited_env.get("THALA_FAKE_EXEC_COUNT").unwrap());
    assert_eq!(fs::read_to_string(exec_count).unwrap().trim(), "1");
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
    // 此對照組由 root 操作 Core 擁有的暫存 repo。只信任本案例的路徑，讓 Git 實際執行 hook。
    let plain = Command::new("git")
        .arg("-c")
        .arg(format!("safe.directory={}", runtime.repo_dir.display()))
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
