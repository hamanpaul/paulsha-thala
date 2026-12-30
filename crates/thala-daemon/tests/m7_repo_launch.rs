//! 兩個本機 checkout 以同一個派工流程與 SQLite 實際啟動 wrapper，harness 只寫入暫存工作目錄。
#![cfg(feature = "test-support")]
mod common;
#[path = "m7_repo_launch/isolation.rs"]
mod isolation;

use common::launch_recovery::{ready_launch_fixture, RealBinaryWrapperTree};
use common::TestRuntime;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use thala_daemon::config::{DaemonConfig, RepoRegistrationRecord};
use thala_domain::agent::{DiscoveryRecord, HarnessKind};
use thala_domain::job::{Job, JobIsolation, JobState, LaunchRecord, RuntimeInstanceSource};
use thala_domain::projection::DoctorEntry;
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_git::cli::GitCli;
use thala_store::{connection::StoreConnectionReceipt, facts, write};
use thala_testkit::builders::ClaimFactsBuilder;

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

struct Deployment {
    _alpha: TestRuntime,
    _beta: TestRuntime,
    config: DaemonConfig,
    db: StoreConnectionReceipt,
    instance: String,
    discovery: DiscoveryRecord,
    jobs: [Job; 2],
}

impl Deployment {
    fn new() -> Self {
        let (alpha, mut config, db, first) = ready_launch_fixture();
        let beta = TestRuntime::new().unwrap();
        fs::write(beta.repo_dir.join("beta.txt"), b"beta").unwrap();
        beta.git_fixture(&["add", "beta.txt"]).unwrap();
        beta.git_fixture(&["commit", "-qm", "beta"]).unwrap();
        let beta_head = GitCli::open(&beta.repo_dir)
            .unwrap()
            .head_commit(&beta.repo_dir)
            .unwrap()
            .unwrap();
        let original = facts::load_claim_facts(&db, &first.claim).unwrap();
        let mut authorization = original.authorization;
        authorization.version += 1;
        authorization.max_concurrent_jobs_global = 4;
        authorization.max_concurrent_jobs_per_subscription = 4;
        write::insert_authorization_version(
            &db,
            &first.claim,
            authorization.version,
            &authorization,
        )
        .unwrap();
        let SnapshotBody::AgentCapability { discovered, .. } =
            &original.snapshots[&SnapshotKind::AgentCapability].body
        else {
            panic!("missing discovery")
        };
        let discovery = discovered[0].clone();
        let mut other = ClaimFactsBuilder::new("claim-beta").build();
        // beta 會由 Core 重新派工，共用部署的 skill 清單，gate 來源取自己的 checkout。
        common::launch_recovery::make_gate_configuration_valid(&mut other, &alpha, &beta_head)
            .unwrap();
        other.authorization.max_concurrent_jobs_per_subscription = 4;
        other.claim.repo = "team/beta".into();
        let snapshot = other
            .snapshots
            .get_mut(&SnapshotKind::GitTargetTip)
            .unwrap();
        let SnapshotBody::GitTargetTip(mut tip) = snapshot.body.clone() else {
            unreachable!()
        };
        tip.repo = other.claim.repo.clone();
        *snapshot = Snapshot::new(
            snapshot.kind,
            snapshot.observed_seq,
            SnapshotBody::GitTargetTip(tip),
        )
        .unwrap();
        let second = common::wp7::install_ready_builder_claim(
            &db,
            &mut other,
            "job-beta",
            "reserve-beta",
            "budget-beta",
            beta_head,
            discovery.clone(),
            4,
            None,
        )
        .unwrap();
        config.repo_id.clear();
        config.repo_dir.clear();
        config.forge = None;
        config.worktree_capacity = 4;
        config.repos = [(original.claim.repo.as_ref(), &alpha), ("team/beta", &beta)]
            .into_iter()
            .map(|(id, rt)| RepoRegistrationRecord {
                repo_id: id.to_owned(),
                repo_dir: rt.repo_dir.to_string_lossy().into_owned(),
                target_branch: Some("main".into()),
                forge: None,
            })
            .collect();
        config.validate().unwrap();
        let scenario = serde_json::json!({
            "paid_call":false,"model":first.agent_model.model,
            "write_file":"builder-output.txt","write_content":"candidate output\n",
            "git_actions":[["add","builder-output.txt"],["commit","--quiet","-m","builder output"]]
        });
        fs::write(
            &config.inherited_env["THALA_FAKE_SCENARIO"],
            scenario.to_string(),
        )
        .unwrap();
        let instance = write::record_runtime_instance(
            &db,
            RuntimeInstanceSource::Injected,
            "m7-two-repos",
            now(),
        )
        .unwrap()
        .runtime_instance_id;
        Self {
            _alpha: alpha,
            _beta: beta,
            config,
            db,
            instance,
            discovery,
            jobs: [first, second],
        }
    }

    fn launch(&self, expected: usize) -> Vec<DoctorEntry> {
        let mut wrappers = Vec::new();
        let mut entries = Vec::new();
        let refresh = thala_daemon::launch::launch_ready_jobs(
            &self.config,
            &self.db,
            &self.instance,
            Some(JobIsolation::SameUidOptIn),
            &BTreeMap::from([(HarnessKind::Codex, self.discovery.clone())]),
            &mut entries,
            &mut wrappers,
            &RealBinaryWrapperTree::new(&self.config),
        )
        .unwrap();
        for wrapper in &mut wrappers {
            assert!(wrapper.wait().unwrap().success());
        }
        assert!(refresh.is_empty());
        assert_eq!(wrappers.len(), expected, "{entries:?}");
        entries
    }

    fn runtime_dir(&self, index: usize) -> PathBuf {
        self.runtime_dir_for(&self.jobs[index])
    }

    fn runtime_dir_for(&self, job: &Job) -> PathBuf {
        Path::new(&self.config.paths.runtime_root)
            .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt))
    }

    fn state(&self, index: usize) -> JobState {
        facts::load_jobs(&self.db, &self.jobs[index].claim)
            .unwrap()
            .remove(0)
            .state
    }
}

#[test]
fn m7_repo_launch_wrapper_uses_only_its_claim_checkout() {
    let site = Deployment::new();
    site.launch(2);
    for (index, job) in site.jobs.iter().enumerate() {
        assert_job_checkout(&site, index, job);
    }
}

fn assert_job_checkout(site: &Deployment, index: usize, job: &Job) {
    let repo = &site.config.repos[index];
    let runtime = site.runtime_dir_for(job);
    let scoped = thala_daemon::config::load_config(runtime.join("daemon-config.json")).unwrap();
    assert!(scoped.repos.is_empty());
    assert_eq!(scoped.repo_id, repo.repo_id);
    assert_eq!(scoped.repo_dir, repo.repo_dir);
    assert_eq!(scoped.worktree_capacity, site.config.worktree_capacity);
    let launch: LaunchRecord =
        serde_json::from_slice(&fs::read(runtime.join("launch.json")).unwrap()).unwrap();
    let worktree = PathBuf::from(launch.worktree_path.unwrap());
    let expected = site.config.for_repo(&repo.repo_id).unwrap();
    assert_eq!(scoped.paths.worktree_root, expected.paths.worktree_root);
    assert_eq!(scoped.paths.isolation_root, expected.paths.isolation_root);
    assert!(Path::new(&scoped.paths.worktree_root).ends_with(&repo.repo_id));
    assert!(worktree.starts_with(&scoped.paths.worktree_root));
    assert_eq!(worktree.join("beta.txt").exists(), index == 1);
    assert!(worktree.join("builder-output.txt").is_file());
}

#[test]
fn m7_repo_launch_bad_target_and_missing_checkout_only_block_one_job() {
    let mut site = Deployment::new();
    site.config.repos[0].target_branch = Some("other".into());
    let entries = site.launch(1);
    assert!(entries
        .iter()
        .any(|entry| entry.job.as_ref() == Some(&site.jobs[0].r#ref)
            && entry.detail.contains(&site.config.repos[0].repo_id)));
    assert_eq!(site.state(0), JobState::Ready);
    assert!(matches!(site.state(1), JobState::Launched(_)));
    assert!(!site.runtime_dir(0).exists());
    site.config.repos[0].target_branch = Some("main".into());
    let original = site.config.repos[0].repo_dir.clone();
    site.config.repos[0].repo_dir = Path::new(&original)
        .join("missing")
        .to_string_lossy()
        .into_owned();
    let blocked = site.launch(0);
    assert!(blocked
        .iter()
        .any(|entry| entry.job.as_ref() == Some(&site.jobs[0].r#ref)));
    assert_eq!(site.state(0), JobState::Ready);
    site.config.repos[0].repo_dir = original;
    site.launch(1);
    assert!(matches!(site.state(0), JobState::Launched(_)));
}

#[test]
fn m7_repo_launch_harvest_uses_own_git_and_retries_after_checkout_recovers() {
    let mut site = Deployment::new();
    site.launch(2);
    let first = GitCli::open(&site.config.repos[0].repo_dir).unwrap();
    let second = GitCli::open(&site.config.repos[1].repo_dir).unwrap();
    let harvest = |site: &Deployment, supplied: Option<&GitCli>| {
        thala_daemon::harvest::harvest_ready_jobs_for_test(
            &site.db,
            &site.config,
            &site.instance,
            supplied,
            &RealBinaryWrapperTree::new(&site.config),
            now(),
        )
        .unwrap();
    };
    let verify = |index: usize, own: &GitCli, foreign: &GitCli, site: &Deployment| {
        let job = &site.jobs[index];
        let facts = facts::load_claim_facts(&site.db, &job.claim).unwrap();
        assert_eq!(site.state(index), JobState::Terminal { collected: true });
        assert_eq!(facts.candidates.len(), 1, "{:?}", facts.pending_results);
        let accepted = facts.candidates[0].accepted.as_ref().unwrap();
        assert_eq!(accepted.by_job.as_ref(), Some(&job.r#ref));
        let branch = format!(
            "refs/heads/thala/{}/{}/{}",
            job.claim, job.stage, job.r#ref.attempt
        );
        let launch: LaunchRecord =
            serde_json::from_slice(&fs::read(site.runtime_dir(index).join("launch.json")).unwrap())
                .unwrap();
        let head = own
            .head_commit(Path::new(launch.worktree_path.as_deref().unwrap()))
            .unwrap()
            .unwrap();
        assert!(foreign.for_each_ref(&branch).unwrap().is_empty());
        assert_eq!(own.for_each_ref(&branch).unwrap(), vec![(branch, head)]);
    };
    site.config.repos[0].target_branch = Some("other".into());
    harvest(&site, Some(&first));
    assert!(matches!(site.state(0), JobState::Launched(_)));
    verify(1, &second, &first, &site);
    site.config.repos[0].target_branch = Some("main".into());
    let original = site.config.repos[0].repo_dir.clone();
    site.config.repos[0].repo_dir = Path::new(&original)
        .join("missing")
        .to_string_lossy()
        .into_owned();
    harvest(&site, None);
    assert!(matches!(site.state(0), JobState::Launched(_)));
    site.config.repos[0].repo_dir = original;
    harvest(&site, None);
    verify(0, &first, &second, &site);
    verify(1, &second, &first, &site);
}

#[test]
fn m7_repo_launch_defers_an_already_ready_job_if_its_gate_is_now_invalid() {
    let site = Deployment::new();
    let alpha = &site._alpha;
    let dir = alpha.repo_dir.join(".thala/gates");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("unit.json"), b"{").unwrap();
    alpha
        .git_fixture(&["add", "-f", ".thala/gates/unit.json"])
        .unwrap();
    alpha
        .git_fixture(&["commit", "-qm", "invalid gate"])
        .unwrap();
    let entries = site.launch(1);
    assert!(
        entries
            .iter()
            .any(|entry| entry.job.as_ref() == Some(&site.jobs[0].r#ref)
                && entry.detail.contains(&site.config.repos[0].repo_id)
                && entry.detail.contains("unit.json")),
        "{entries:?}"
    );
    assert_eq!(site.state(0), JobState::Ready);
    assert!(matches!(site.state(1), JobState::Launched(_)));
}

#[cfg(target_os = "linux")]
#[test]
#[allow(clippy::incompatible_msrv)] // 使用與 Core 相同的檔案鎖。
fn sync_skips_already_ready_jobs_until_the_repo_has_been_verified() {
    let site = Deployment::new();
    let git = site._alpha.repo_dir.join(".git");
    let lock = fs::File::open(&git).unwrap();
    lock.try_lock().unwrap();
    site.launch(1);
    assert_eq!(site.state(0), JobState::Ready);
    assert!(matches!(site.state(1), JobState::Launched(_)));
    let marker = git.join("thala-sync-target.pending");
    fs::create_dir(&marker).unwrap();
    lock.unlock().unwrap();
    site.launch(0);
    assert!(!site.runtime_dir(0).exists());
    fs::remove_dir(marker).unwrap();
    site.launch(1);
    assert!(matches!(site.state(0), JobState::Launched(_)));
}
