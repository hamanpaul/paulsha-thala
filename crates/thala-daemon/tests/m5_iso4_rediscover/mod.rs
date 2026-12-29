//! ISO-4（審查 #4 隔離事故方案）：daemon 重啟時，rediscover 補完「事故已記錄但封存或清除 launch 中登記尚未
//! 完成」的中間狀態，之後才輪到 root daemon 的未啟動事故清理。非 root：UID 只存在於 store，`/proc` 掃描以
//! `uid_lease::test_set_live_pids` 取代；以真 UID 終止程序的清理見 `uid_lease` 單元內的 #[ignore] root 測試（WP18）。

use super::common;
use std::fs;
use std::path::{Path, PathBuf};
use thala_daemon::config::{runtime_paths_from, DaemonConfig, DeploymentKind};
use thala_domain::ids::ClaimId;
use thala_domain::job::{JobIsolation, JobRef};
use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

const GATE_UID: u32 = 39_998;

struct GateAttempt {
    _root: tempfile::TempDir,
    config: DaemonConfig,
    connection: rusqlite::Connection,
    job: JobRef,
    claim: ClaimId,
}

impl GateAttempt {
    /// 容器模式下一個 local gate 的 Ready attempt：`begin_launch_with_uid_pool` 已登記 launch 中並取得
    /// candidate-test 租約，candidate-test 目錄（gate 的 HOME 所在）與 TMP、attempt objects 已建立。
    fn new(deployment: DeploymentKind) -> Self {
        let root = tempfile::tempdir().unwrap();
        let config = config_at(root.path(), deployment);
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        let facts = ClaimFactsBuilder::new("claim-iso4-rediscover")
            .accepted_candidate("tree-iso4-rediscover", "T0")
            .build();
        let persisted = write_claim_facts_fixture(&connection, &facts).unwrap();
        let template = persisted.jobs[0].r#ref.clone();
        connection
            .execute(
                "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                   agent_model, shell, stage_contract_digest, input_manifest_digest,
                   input_manifest_json, skill_list_digest, reservation_id, generation, state,
                   is_current, terminal_collected, created_seq, expected_build_id)
                 SELECT 'iso4-gate', 1, claim_id, stage_id, persona, 'local', 'gate', shell,
                   stage_contract_digest, input_manifest_digest, input_manifest_json,
                   skill_list_digest, 'reservation-iso4-gate', generation, 'ready', 1, 0,
                   created_seq, expected_build_id
                 FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![template.job.as_ref(), template.attempt],
            )
            .unwrap();
        let job = JobRef {
            job: "iso4-gate".into(),
            attempt: 1,
        };
        assert!(thala_store::write::begin_launch_with_uid_pool(
            &connection,
            &job,
            JobIsolation::UidSeparated,
            &[(GATE_UID, GATE_UID)],
        )
        .unwrap());
        let attempt = Self {
            _root: root,
            config,
            connection,
            job,
            claim: persisted.claim.id,
        };
        for name in ["home", "tmp", "state"] {
            let path = attempt.candidate().join(name);
            fs::create_dir_all(&path).unwrap();
            fs::write(path.join("scene"), b"gate scene").unwrap();
        }
        fs::write(attempt.candidate().join("home/.gitconfig"), b"[user]\n").unwrap();
        for path in [attempt.live("job_tmp"), attempt.live("attempt_objects")] {
            fs::create_dir_all(&path).unwrap();
        }
        attempt
    }

    fn key(&self) -> String {
        format!("{}@{}", self.job.job, self.job.attempt)
    }

    fn candidate(&self) -> PathBuf {
        Path::new(&self.config.paths.candidate_test_root).join(self.key())
    }

    fn live(&self, root: &str) -> PathBuf {
        let (root, name) = match root {
            "job_tmp" => (&self.config.paths.job_tmp_root, self.key()),
            "attempt_objects" => (&self.config.paths.attempt_objects_root, self.key()),
            "runtime" => (
                &self.config.paths.runtime_root,
                format!("job-{}", self.key()),
            ),
            other => panic!("unknown root {other}"),
        };
        Path::new(root).join(name)
    }

    fn record_incident(&self) -> String {
        thala_store::write::record_isolation_incident(
            &self.connection,
            &self.job,
            &self.claim,
            "before_agent",
            "leak",
            "peer readable",
            100,
        )
        .unwrap()
    }

    fn clear_pending(&self) {
        thala_store::write::clear_launch_pending(&self.connection, &self.job).unwrap();
    }

    fn pending(&self) -> bool {
        self.connection
            .query_row(
                "SELECT launch_pending_seq IS NOT NULL FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![self.job.job.as_ref(), self.job.attempt],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn lease_held(&self) -> bool {
        thala_store::facts::load_uid_leases(&self.connection, false)
            .unwrap()
            .iter()
            .any(|lease| lease.job == self.job)
    }

    fn pending_cleanup(&self) -> usize {
        thala_store::facts::load_isolation_incidents_pending_cleanup(&self.connection)
            .unwrap()
            .len()
    }

    /// 封存（isolation_root 下的 `launch-abandoned-<job>@<attempt>-*`）。
    fn archives(&self) -> Vec<PathBuf> {
        let prefix = format!("launch-abandoned-{}-", self.key());
        let mut archives = fs::read_dir(&self.config.paths.isolation_root)
            .map(|entries| {
                entries
                    .map(|entry| entry.unwrap().path())
                    .filter(|path| {
                        path.file_name()
                            .and_then(|name| name.to_str())
                            .is_some_and(|name| name.starts_with(&prefix))
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        archives.sort();
        archives
    }

    fn rediscover(&self) -> Vec<thala_domain::projection::DoctorEntry> {
        let mut doctor = Vec::new();
        let tree = common::launch_recovery::RecoveryProcessTree::new(false, true, false);
        thala_daemon::launch::rediscover_ready_jobs(
            &self.config,
            &self.connection,
            "ri-iso4-restart",
            &mut doctor,
            &tree,
        )
        .unwrap();
        assert_eq!(tree.spawn_count(), 0, "rediscover 不得 spawn");
        doctor
    }

    /// 重啟後封存與清除登記已補完：candidate-test 目錄整份移入封存、launch 中登記已清、UID 依 ISO-1 守衛保持持有。
    fn assert_recovered(&self, label: &str, doctor: &[thala_domain::projection::DoctorEntry]) {
        assert!(
            !self.candidate().exists(),
            "{label}：candidate-test 目錄必須封存：{doctor:?}"
        );
        assert!(
            self.archives()
                .iter()
                .any(|archive| archive.join("home/scene").is_file()),
            "{label}：封存必須保有 gate HOME 現場：{:?}",
            self.archives()
        );
        assert!(!self.pending(), "{label}：launch 中登記必須清除");
        assert!(self.lease_held(), "{label}：事故未清理前 UID 保持持有");
        assert_eq!(self.pending_cleanup(), 1, "{label}");
    }
}

fn config_at(root: &Path, deployment: DeploymentKind) -> DaemonConfig {
    let mut paths = runtime_paths_from(root, root);
    let path = |name: &str| root.join(name).display().to_string();
    paths.state_dir = path("state");
    paths.release_root = path("releases");
    paths.credential_source_dir = path("credential-source");
    paths.credential_cache_dir = path("credential-cache");
    paths.candidate_test_root = path("candidate-test");
    paths.job_tmp_root = path("job-tmp");
    paths.attempt_objects_root = path("attempt-objects");
    paths.release_probe_root = path("release-probe");
    paths.import_quarantine_root = path("import-quarantine");
    let mut config = serde_json::from_value::<DaemonConfig>(serde_json::json!({
        "paths": paths,
        "repo_dir": root.join("repo"),
        "harness_tables": [],
        "persona_uids": {},
        "core_uid": null,
        "same_uid_execution_enabled": false,
        "discovery_concurrency": 1,
        "launch_quota_max_age_secs": 60,
        "job_timeout_secs": {},
        "gate_timeout_secs": 60,
        "straggler_grace_secs": 0,
        "kill_grace_secs": 1,
        "retention_secs": 60,
        "tick_interval_ms": 10,
        "worktree_capacity": 2,
        "job_git_identity": ["thala", "thala@example.invalid"],
        "powershell_bin": "pwsh",
        "inherited_env": {},
        "toolchain_executables": {},
    }))
    .unwrap();
    config.paths = paths;
    config.deployment = deployment;
    config
}

/// 事故已記錄、launch 準備封存到一半（runtime 目錄已移走、candidate-test 目錄仍在原位）就中斷：
/// 不論 launch 中登記是否已清，重啟後都要把 candidate-test 目錄補進封存並清除登記。
#[test]
fn m5_iso4_rediscover_completes_interrupted_archive_and_pending_clear_after_restart() {
    for pending_cleared in [false, true] {
        let label = if pending_cleared {
            "登記已清、封存未完成"
        } else {
            "登記未清、封存未完成"
        };
        let attempt = GateAttempt::new(DeploymentKind::Container);
        attempt.record_incident();
        if pending_cleared {
            attempt.clear_pending();
        }

        let doctor = attempt.rediscover();
        attempt.assert_recovered(label, &doctor);
        // 已補完的狀態再跑一次不改變（冪等）。
        let archives = attempt.archives();
        attempt.rediscover();
        assert_eq!(attempt.archives(), archives, "{label}");
    }
}

/// 事故已記錄但封存尚未開始（runtime 目錄沒有 launch.json）：沿既有放棄路徑一起封存 runtime 目錄與 candidate。
#[test]
fn m5_iso4_rediscover_archives_unstarted_preparation_of_incident_attempt() {
    let attempt = GateAttempt::new(DeploymentKind::Container);
    attempt.record_incident();
    let runtime = attempt.live("runtime");
    fs::create_dir_all(&runtime).unwrap();
    fs::write(runtime.join("daemon-config.json"), b"{}").unwrap();

    let doctor = attempt.rediscover();

    attempt.assert_recovered("封存未開始", &doctor);
    assert!(!runtime.exists(), "runtime 目錄必須封存");
}

/// 反例：沒有事故，或 Local 事故 attempt 沒有租約，即使其他 attempt 有租約也不封存。
#[test]
fn m5_iso4_rediscover_leaves_attempts_without_incident_and_local_deployment_unchanged() {
    let without_incident = GateAttempt::new(DeploymentKind::Container);
    without_incident.clear_pending();
    let local = GateAttempt::new(DeploymentKind::Local);
    local.record_incident();
    local.clear_pending();
    local.connection.execute("UPDATE uid_leases SET job_id = (SELECT job_id FROM jobs WHERE job_id != ?1 LIMIT 1), attempt = (SELECT attempt FROM jobs WHERE job_id != ?1 LIMIT 1) WHERE job_id = ?1", [local.job.job.as_ref()]).unwrap();
    assert!(!local.lease_held());
    assert_eq!(
        thala_store::facts::load_uid_leases(&local.connection, false)
            .unwrap()
            .len(),
        1
    );
    for (label, attempt) in [("沒有事故", &without_incident), ("Local", &local)] {
        attempt.rediscover();
        assert!(attempt.candidate().join("home/scene").is_file(), "{label}");
        assert!(attempt.archives().is_empty(), "{label}");
    }
}

/// Local 事故 attempt 持有租約時，重啟須補封存並清除 launch 中登記。
#[test]
fn m5_iso4_rediscover_recovers_local_incident_with_lease() {
    for pending_cleared in [false, true] {
        let attempt = GateAttempt::new(DeploymentKind::Local);
        attempt.record_incident();
        if pending_cleared {
            attempt.clear_pending();
        }
        let doctor = attempt.rediscover();
        attempt.assert_recovered("Local 持有租約", &doctor);
    }
}

/// 重啟補完之後：未裁決時 root daemon 不動現場；owner 在停機期間裁決時，啟動序列先跑的租約對帳也要等
/// rediscover 補完封存與清除登記才清理；清理可寫目錄、釋放 UID，封存保留為事故證據。
#[test]
fn m5_iso4_restart_recovery_then_root_cleanup_after_owner_resolution() {
    thala_daemon::uid_lease::test_set_live_pids(Some(Vec::new()));
    let unresolved = GateAttempt::new(DeploymentKind::Container);
    unresolved.record_incident();
    thala_daemon::uid_lease::reconcile(&unresolved.connection, &unresolved.config).unwrap();
    let doctor = unresolved.rediscover();
    unresolved.assert_recovered("未裁決", &doctor);
    thala_daemon::uid_lease::tick(&unresolved.connection, &unresolved.config).unwrap();
    assert!(unresolved.live("job_tmp").is_dir(), "未裁決時保持現場");
    assert!(unresolved.live("attempt_objects").is_dir());
    assert!(unresolved.lease_held());

    let attempt = GateAttempt::new(DeploymentKind::Container);
    let incident = attempt.record_incident();
    thala_store::write::resolve_isolation_incident(
        &attempt.connection,
        &incident,
        "retry",
        "owner retry",
        200,
        0,
    )
    .unwrap();
    assert!(attempt.lease_held(), "裁決不代表已清理");
    // 重啟：啟動序列先跑租約對帳，此時登記未清、封存未完成 → 不得刪任何現場。
    thala_daemon::uid_lease::reconcile(&attempt.connection, &attempt.config).unwrap();
    assert!(attempt.candidate().join("home/scene").is_file());
    assert!(attempt.live("job_tmp").is_dir());
    assert!(attempt.lease_held());
    assert_eq!(attempt.pending_cleanup(), 1);
    let doctor = attempt.rediscover();
    attempt.assert_recovered("停機期間已裁決", &doctor);

    thala_daemon::uid_lease::tick(&attempt.connection, &attempt.config).unwrap();

    assert_eq!(attempt.pending_cleanup(), 0);
    assert!(!attempt.lease_held(), "清理完成後釋放 UID");
    assert!(!attempt.live("job_tmp").exists());
    assert!(!attempt.live("attempt_objects").exists());
    assert!(
        attempt
            .archives()
            .iter()
            .any(|archive| archive.join("home/scene").is_file()),
        "封存是事故證據，清理不得刪除"
    );
    let exits: i64 = attempt
        .connection
        .query_row("SELECT count(*) FROM process_tree_exits", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(exits, 0, "不得偽造 process_tree_exits");
    thala_daemon::uid_lease::test_set_live_pids(None);
}
