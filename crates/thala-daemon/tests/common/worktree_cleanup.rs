use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::TestRuntime;
use thala_domain::ids::{ClaimId, CommitId};
use thala_domain::job::JobRef;
use thala_domain::ports::GitHistoryPort;
use thala_domain::projection::{DoctorEntry, DoctorKind};
use thala_git::cli::GitCli;

pub fn managed_orphan(runtime: &TestRuntime, name: &str) -> io::Result<PathBuf> {
    let path = PathBuf::from(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join(name)
        .join("1");
    fs::create_dir_all(path.parent().expect("managed orphan has parent"))?;
    let git = GitCli::open(runtime.repo_dir.clone()).map_err(io::Error::other)?;
    let head = git
        .head_commit(&runtime.repo_dir)
        .map_err(io::Error::other)?
        .ok_or_else(|| io::Error::other("fixture repository has no HEAD"))?;
    git.worktree_add(&path, &head, None)
        .map_err(io::Error::other)?;
    Ok(path)
}

pub fn ready_builder_fixture() -> (
    TestRuntime,
    thala_daemon::config::DaemonConfig,
    thala_store::connection::Connection,
    thala_domain::job::Job,
) {
    use std::time::{SystemTime, UNIX_EPOCH};
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_domain::git_operation::GitOperationKind;
    use thala_domain::ids::Seq;
    use thala_domain::job::RuntimeInstanceSource;
    use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
    use thala_testkit::builders::ClaimFactsBuilder;

    let runtime = TestRuntime::new().expect("isolated WP12b runtime");
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .expect("write non-paid fake harness scenario");
    let mut config = super::daemon_config(&runtime).expect("injected daemon config");
    super::launch::add_fake_harness_environment(
        &mut config,
        runtime
            .fake_harness_env("codex", &scenario)
            .expect("fake harness environment"),
    );
    let git = GitCli::open(runtime.repo_dir.clone()).expect("open fixture Git repository");
    let head = git
        .head_commit(&runtime.repo_dir)
        .expect("read fixture HEAD")
        .expect("fixture repository has an initial commit");
    let mut facts = ClaimFactsBuilder::new("claim-wp12b-cleanup").build();
    facts.authorization.same_uid_opt_in = true;
    facts
        .authorization
        .allowed_git_operations
        .insert(GitOperationKind::CreateCandidateRef);
    facts
        .plan
        .as_mut()
        .expect("fixture has a plan")
        .required_closing_operations
        .insert(GitOperationKind::CreateCandidateRef);
    facts.merge_queue.current_tip = head.clone();
    facts
        .gate_sources
        .values_mut()
        .for_each(|source| *source = head.clone());
    let snapshot = facts
        .snapshots
        .get(&SnapshotKind::GitTargetTip)
        .expect("fixture has target-tip snapshot");
    let SnapshotBody::GitTargetTip(mut target) = snapshot.body.clone() else {
        panic!("target-tip snapshot has its declared body");
    };
    target.commit = head.clone();
    facts.snapshots.insert(
        SnapshotKind::GitTargetTip,
        Snapshot::new(
            SnapshotKind::GitTargetTip,
            snapshot.observed_seq,
            SnapshotBody::GitTargetTip(target),
        )
        .expect("target-tip snapshot matches its kind"),
    );
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .expect("fixture authorizes Codex")
        .model
        .clone();
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        cli_present: true,
        version: Some("fake-codex".into()),
        available_models: vec![model],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time is after Unix epoch")
            .as_secs(),
        login_failure_valid_until_unix: None,
    };
    let connection = super::launch::open_test_store(&runtime).expect("open fixture store");
    let job = super::launch::install_ready_builder_fixture(
        &connection,
        &mut facts,
        head,
        discovery,
        None,
    )
    .expect("install ready builder fixture");

    let loaded = thala_store::facts::load_claim_facts(&connection, &job.claim)
        .expect("reload fixture facts");
    let plan = loaded.plan.expect("fixture has a plan");
    let next_seq: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .expect("read next facts sequence");
    let adoption = thala_domain::decision::Decision {
        id: thala_domain::ids::DecisionId::from("wp12b-plan-adoption"),
        claim: Some(job.claim.clone()),
        kind: thala_domain::decision::DecisionKind::PlanAdopted {
            plan: plan.id.clone(),
            revision: plan.revision,
            plan_review: None,
        },
        seq: Seq(u64::try_from(next_seq).expect("facts sequence is non-negative")),
    };
    thala_store::write::insert_decision(&connection, &adoption)
        .expect("persist plan adoption decision");
    thala_store::write::adopt_plan(&connection, &plan.id, plan.revision, &adoption.id, &|_| {
        true
    })
    .expect("adopt the plan used by Core dispatch");
    thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp12b-cleanup",
        1_800_000_000,
    )
    .expect("record fixture runtime instance");
    (runtime, config, connection, job)
}

pub fn add_worktree(runtime: &TestRuntime, path: &Path) -> io::Result<CommitId> {
    fs::create_dir_all(path.parent().expect("worktree has parent"))?;
    let git = GitCli::open(runtime.repo_dir.clone()).map_err(io::Error::other)?;
    let head = git
        .head_commit(&runtime.repo_dir)
        .map_err(io::Error::other)?
        .ok_or_else(|| io::Error::other("fixture repository has no HEAD"))?;
    git.worktree_add(path, &head, None)
        .map_err(io::Error::other)?;
    Ok(head)
}

pub fn reconcile(
    runtime: &TestRuntime,
    connection: &rusqlite::Connection,
    now_unix: u64,
) -> io::Result<Vec<DoctorEntry>> {
    let config = super::daemon_config(runtime)?;
    Ok(thala_daemon::worktree::worktree_reconcile(
        &config, connection, now_unix,
    ))
}

pub fn normalized(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

pub fn assert_no_loss_no_orphan(
    runtime: &TestRuntime,
    connection: &rusqlite::Connection,
    claim: &ClaimId,
    jobs: &[JobRef],
    produced_commits: &[CommitId],
    uncompleted_workspaces: &[PathBuf],
) {
    let git = GitCli::open(runtime.repo_dir.clone()).expect("open fixture repository");
    let expected_trees = produced_commits
        .iter()
        .map(|commit| {
            git.tree_of(commit)
                .expect("read output commit tree before garbage collection")
        })
        .collect::<Vec<_>>();
    git.run_with_timeout(["gc", "--prune=now"], Duration::from_secs(30))
        .expect("prune unreachable Git objects");
    for tree in &expected_trees {
        git.run_with_timeout(
            ["cat-file", "-e", &format!("{}^{{tree}}", tree.as_ref())],
            Duration::from_secs(10),
        )
        .expect("accepted output tree remains readable after git gc --prune=now");
    }

    for path in uncompleted_workspaces {
        assert!(
            path.is_dir(),
            "cleanup removed an unfinished workspace before claim close: {}",
            path.display()
        );
    }

    let closed: bool = connection
        .query_row(
            "SELECT closure_kind IS NOT NULL FROM claims WHERE claim_id = ?1",
            [claim.as_ref()],
            |row| row.get(0),
        )
        .expect("read claim closure state");
    if !closed {
        thala_store::write::cancel_claim(
            connection,
            claim,
            "WP12b crash recovery fixture complete",
            2_000_000_000,
            0,
        )
        .expect("close fixture claim through the cancellation store entry");
    }

    let config = super::daemon_config(runtime).expect("build fixture daemon config");
    let runtime_instance = thala_store::facts::load_runtime_instance(connection)
        .expect("load runtime instance")
        .map(|instance| instance.runtime_instance_id);
    let mut doctor = thala_daemon::worktree::worktree_reconcile(&config, connection, 2_000_000_001);
    if let Some(runtime_instance) = runtime_instance.as_deref() {
        thala_daemon::core_loop::cleanup_for_test(
            connection,
            &config,
            runtime_instance,
            2_000_000_002,
        )
        .expect("apply Core-owned DeleteBranch operations");
        doctor.extend(thala_daemon::worktree::worktree_reconcile(
            &config,
            connection,
            2_000_000_003,
        ));
    }
    assert!(
        !doctor
            .iter()
            .any(|entry| entry.kind == DoctorKind::WorktreeCleanupFailed),
        "closed claim still reports a current worktree cleanup failure: {doctor:?}"
    );

    let facts = thala_store::facts::load_claim_facts(connection, claim)
        .expect("load closed claim worktree facts");
    let branch_prefix = format!("thala/{claim}/");
    let local_branches = git
        .local_branches(&branch_prefix)
        .expect("list claim branches")
        .into_iter()
        .collect();
    let temporary_ref_prefix = format!("refs/thala/ship/{claim}/");
    let temporary_refs = git
        .for_each_ref(&temporary_ref_prefix)
        .expect("list claim temporary refs")
        .into_iter()
        .map(|(reference, _)| reference)
        .collect();
    let cleanup = thala_domain::worktree::cleanup_zero(&thala_domain::worktree::WorktreeFacts {
        worktrees: facts.worktrees,
        local_branches,
        temporary_refs,
    });
    assert_eq!(cleanup, Ok(()), "Cleanup Zero must hold after cancellation");

    let managed_root = PathBuf::from(&runtime.paths.worktree_root)
        .canonicalize()
        .expect("canonicalize managed worktree root");
    let main_checkout = runtime
        .repo_dir
        .canonicalize()
        .expect("canonicalize main checkout");
    let worktrees = git.worktree_list().expect("list Git worktrees");
    let mut observed = Vec::new();
    for record in worktrees {
        assert!(
            !record.prunable,
            "prunable Git worktree remains: {record:?}"
        );
        let path = PathBuf::from(&record.path)
            .canonicalize()
            .unwrap_or_else(|_| PathBuf::from(&record.path));
        if path == main_checkout {
            continue;
        }
        assert!(
            path.starts_with(&managed_root),
            "unexpected worktree exists outside the managed root: {}",
            path.display()
        );
        observed.push(normalized(&path));
    }
    assert!(
        observed.is_empty(),
        "unregistered or undeleted managed worktrees remain: {observed:?}"
    );

    for job in jobs {
        let applied: i64 = connection
            .query_row(
                "SELECT count(*) FROM job_results
                 WHERE job_id = ?1 AND attempt = ?2 AND acceptance = 'applied'",
                rusqlite::params![job.job.as_ref(), job.attempt],
                |row| row.get(0),
            )
            .expect("count Applied results for the attempt");
        assert!(
            applied <= 1,
            "attempt {}@{} has {applied} Applied results",
            job.job,
            job.attempt
        );

        let runtime_dir =
            Path::new(&runtime.paths.runtime_root).join(format!("job-{}@{}", job.job, job.attempt));
        let launch_path = runtime_dir.join("launch.json");
        let launch: Option<thala_domain::job::LaunchRecord> =
            thala_daemon::envelope_io::read_json(&launch_path).ok();
        let attempt_count_path = launch.as_ref().and_then(|launch| {
            let scenario_path = launch.env.get("THALA_FAKE_SCENARIO")?;
            let scenario: serde_json::Value =
                serde_json::from_slice(&fs::read(scenario_path).ok()?).ok()?;
            let count_dir = scenario.get("exec_count_dir")?.as_str()?;
            Some(PathBuf::from(count_dir).join(format!("{}@{}.count", job.job, job.attempt)))
        });
        let count_path = attempt_count_path.as_deref().or_else(|| {
            launch
                .as_ref()
                .and_then(|launch| launch.env.get("THALA_FAKE_EXEC_COUNT"))
                .or_else(|| config.inherited_env.get("THALA_FAKE_EXEC_COUNT"))
                .map(Path::new)
        });
        let count = count_path
            .and_then(|path| fs::read_to_string(path).ok())
            .and_then(|contents| contents.trim().parse::<u64>().ok())
            .unwrap_or(0);
        assert!(
            count <= 1,
            "attempt {}@{} executed the fake harness {count} times",
            job.job,
            job.attempt
        );
    }
}
