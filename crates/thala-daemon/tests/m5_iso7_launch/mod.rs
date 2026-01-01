//! ISO-7（審查 #4 隔離事故方案）：launch 的隔離拒絕點先寫隔離事故，再照舊封存未啟動準備並清除 launch 中登記；
//! 容器模式下有未裁決事故時全域停派（每輪開頭與 authorize 交易內各查一次，讀取失敗不當空集合）。
//!
//! 非 root 執行：容器準備目錄的 root 擁有者以 `launch::override_container_root_owner_for_test` 換成測試行程
//! 自己，探針以 `isolation_run::override_probe_binary_for_test` 注入假二進位（略過 setuid）；租約 UID 只存在於
//! store，`/proc` 掃描以 `uid_lease::test_set_live_pids` 取代。真 UID 的 root 版見
//! `m5_iso5_before_agent_leak_never_spawns_wrapper`（#[ignore]，WP18）。
//! 故障注入只有兩種：TEMP trigger 讓某一筆 store 寫入失敗、一筆無法解析的事故列讓讀取失敗；其餘狀態一律經
//! store 既有寫入 API 建立，所有路徑都在測試暫存目錄內。

use super::common;
use super::StopLineProcessTree;

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use thala_daemon::config::{DaemonConfig, DeploymentKind};
use thala_daemon::platform::ProcessTreePort;
use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};
use thala_domain::ids::{BudgetId, ClaimId, JobId, LedgerEntryId, ReservationId, Seq, StageId};
use thala_domain::intervention::{JobCheckpointKind, WorktreeDigestRecord};
use thala_domain::job::{
    InputManifest, Job, JobIsolation, JobRef, JobState, RuntimeEnvelope, Shell, UidPoolKind,
};
use thala_domain::next_step::{derive_next_step, BlockedReason, Derivation, NextAction};
use thala_domain::persona::Persona;
use thala_domain::ports::DeterministicFallback;
use thala_domain::projection::{DoctorEntry, DoctorKind};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_domain::trial::IsolationProbeRecord;
use thala_store::connection::StoreConnectionReceipt;
use thala_testkit::builders::{
    builder_model, facts_git_for_test, write_claim_facts_fixture, ClaimFactsBuilder,
};

const CLAIM_A: &str = "claim-iso7-a";
const CLAIM_B: &str = "claim-iso7-b";
const CLAIM_W: &str = "claim-iso7-w";
const POOL: [(u32, u32); 3] = [(39_981, 39_981), (39_982, 39_982), (39_983, 39_983)];

/// 注入探針的輸出模式；`kind` 是 launch 應寫入的 `isolation_incidents.kind`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Probe {
    Clean,
    Leak,
    Residue,
    Error,
    Rejected,
}

impl Probe {
    fn body(self) -> &'static str {
        match self {
            Self::Clean => r#"echo '{"attempts":0,"denied":0,"leaked":[],"residue_found":0}'"#,
            Self::Leak => {
                r#"echo '{"attempts":1,"denied":0,"leaked":["/peer/secret"],"residue_found":0}'"#
            }
            Self::Residue => r#"echo '{"attempts":0,"denied":0,"leaked":[],"residue_found":2}'"#,
            Self::Error => "exit 3",
            Self::Rejected => {
                r#"echo '{"attempts":0,"denied":0,"leaked":[],"residue_found":0,"extra":1}'"#
            }
        }
    }

    fn kind(self) -> &'static str {
        match self {
            Self::Clean => "clean",
            Self::Leak => "leak",
            Self::Residue => "residue",
            Self::Error => "probe_error",
            Self::Rejected => "probe_rejected",
        }
    }
}

struct Iso7 {
    runtime: common::TestRuntime,
    config: DaemonConfig,
    connection: StoreConnectionReceipt,
    discovery: DiscoveryRecord,
    probe: PathBuf,
    local_uid: bool,
}

impl Iso7 {
    /// 每張 claim 一個 Ready 的 planner job（`iso7-<字尾>@1`，依建立順序 launch）；容器模式用三個 UID 的 planner 池。
    fn new(deployment: DeploymentKind, claims: &[&str]) -> Self {
        let runtime = common::TestRuntime::new().unwrap();
        let mut config = common::daemon_config(&runtime).unwrap();
        config.deployment = deployment;
        config.same_uid_execution_enabled = deployment == DeploymentKind::Local;
        let root = runtime.root.path().to_path_buf();
        let path = |name: &str| root.join(name).display().to_string();
        config.paths.attempt_objects_root = path("attempt-objects");
        config.paths.candidate_test_root = path("candidate-test");
        config.paths.import_quarantine_root = path("quarantine");
        config.paths.release_root = path("releases");
        config.paths.release_probe_root = path("release-probe");
        config.uid_pools = BTreeMap::from([(UidPoolKind::Planner, POOL.to_vec())]);
        let connection = common::launch::open_test_store(&runtime).unwrap();
        let model = builder_model();
        let discovery = DiscoveryRecord {
            harness: HarnessKind::Codex,
            unavailable_reason: None,
            cli_present: true,
            version: Some("fake-codex".into()),
            available_models: vec![model.model],
            login: LoginState::LoggedIn,
            quota_readable: false,
            skill_support: SkillSupport::MaterializedDirectory,
            signals: Default::default(),
            observed_unix: now().saturating_sub(60),
            login_failure_valid_until_unix: None,
        };
        let fixture = Self {
            probe: root.join("iso7-probe"),
            runtime,
            config,
            connection,
            discovery,
            local_uid: false,
        };
        for claim in claims {
            fixture.install(claim);
        }
        fixture.set_probe(&[], Probe::Clean);
        fixture
    }

    /// Local UID 租約測試以目前 UID 擁有準備目錄，租約池仍使用合成 UID。
    fn local_uid(claims: &[&str]) -> Self {
        let mut fixture = Self::new(DeploymentKind::Local, claims);
        fixture.local_uid = true;
        let (uid, gid) = thala_daemon::platform::unix::current_uid_gid();
        fixture.config.core_uid = Some((uid, gid));
        fixture
            .config
            .persona_uids
            .insert(Persona::Planner, (uid, gid));
        fixture
    }

    /// 測試行程自己的 UID／GID 取代容器準備目錄的 root 擁有者，並把探針換成注入的腳本。
    fn guards(&self) -> (impl Drop, impl Drop) {
        (
            thala_daemon::launch::override_container_root_owner_for_test(Some(
                thala_daemon::platform::unix::current_uid_gid(),
            )),
            thala_daemon::isolation_run::override_probe_binary_for_test(Some(self.probe.clone())),
        )
    }

    /// 非 root 的 test-support fixture 只能 chown 到目前的 namespace UID；root fixture 保持真實 pool。
    fn use_test_uid_pool(&mut self) {
        let (uid, gid) = thala_daemon::platform::unix::current_uid_gid();
        if uid != 0 {
            self.config.uid_pools = BTreeMap::from([(UidPoolKind::Planner, vec![(uid, gid)])]);
            // TestRuntime 的示範 worktree（job-test）也屬於測試 UID；此情境只跑無 worktree 的 planner，
            // 使用自己的空 worktree root，避免把無關示範目錄誤當成上一個租約的殘留。
            let worktrees = self.runtime.root.path().join("iso12-worktrees");
            fs::create_dir(&worktrees).unwrap();
            self.config.paths.worktree_root = worktrees.to_string_lossy().into_owned();
            if let Some((core_uid, _)) = self.config.core_uid {
                // 此 namespace 僅能 chown 到已映射的 group；保留不同於 worker 的 Core UID。
                self.config.core_uid = Some((core_uid, gid));
            }
        }
    }

    fn install(&self, claim: &str) -> Job {
        let suffix = claim.trim_start_matches("claim-iso7-");
        let mut facts = ClaimFactsBuilder::new(claim).build();
        facts.plan = None;
        if let Some((freeze, _)) =
            thala_store::facts::load_active_measurement_freeze(&self.connection).unwrap()
        {
            facts.authorization.measurement_freeze = Some(freeze.freeze_digest);
        }
        if claim == CLAIM_W {
            facts.authorization.measurement_freeze = Some(window_freeze().freeze_digest);
            facts.claim.target_branch = window_freeze().trial_branch.into();
            for snapshot in facts.snapshots.values_mut() {
                if let SnapshotBody::GitTargetTip(tip) = &mut snapshot.body {
                    tip.branch = window_freeze().trial_branch.into();
                    *snapshot =
                        Snapshot::new(snapshot.kind, snapshot.observed_seq, snapshot.body.clone())
                            .unwrap();
                }
            }
        }
        facts.authorization.same_uid_opt_in = self.config.deployment == DeploymentKind::Local;
        facts.authorization.max_concurrent_jobs_global = 8;
        facts.authorization.max_concurrent_jobs_per_subscription = 8;
        let stage =
            thala_domain::next_step::stage_for_ready_job(&facts, &StageId::from(StageId::PLANNING))
                .expect("a claim without a plan resolves the bootstrap planning stage");
        let skill_list = match &facts.snapshots[&SnapshotKind::SkillList].body {
            SnapshotBody::SkillList(list) => list.clone(),
            other => panic!("skill list snapshot has the wrong body: {other:?}"),
        };
        facts.snapshots.insert(
            SnapshotKind::AgentCapability,
            Snapshot::new(
                SnapshotKind::AgentCapability,
                facts.observed_seq,
                SnapshotBody::AgentCapability {
                    available: vec![builder_model()],
                    discovered: vec![self.discovery.clone()],
                },
            )
            .unwrap(),
        );
        let job = Job {
            r#ref: JobRef {
                job: JobId::from(format!("iso7-{suffix}")),
                attempt: 1,
            },
            claim: facts.claim.id.clone(),
            stage: stage.id.clone(),
            persona: Persona::Planner,
            agent_model: builder_model(),
            shell: Shell::Bash,
            stage_contract_digest: stage.contract_digest(),
            input: InputManifest {
                child_inputs: Default::default(),
                skill_list_digest: skill_list.list_digest(),
                required_skill_digests: Default::default(),
                seed_inputs: BTreeMap::new(),
                candidate_input: None,
                ship_candidate_input: None,
                memory_bundle: None,
                expected_build: None,
            },
            reservation: ReservationId::from(format!("reservation-iso7-{suffix}-1")),
            generation: 1,
            state: JobState::Ready,
            last_runtime_envelope: None,
            current: true,
        };
        let budget = Budget::new(
            BudgetId::from(format!("budget-iso7-{suffix}")),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(8),
        )
        .unwrap();
        facts.budgets.push(budget.clone());
        let ledger = |kind, name: &str, seq| LedgerEntry {
            id: LedgerEntryId::from(format!("ledger-iso7-{suffix}-1-{name}")),
            budget: budget.id.clone(),
            reservation: job.reservation.clone(),
            kind,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(facts.observed_seq.0 + seq),
        };
        facts.ledger.extend([
            ledger(LedgerKind::Estimate, "estimate", 1),
            ledger(LedgerKind::Reserve, "reserve", 2),
        ]);
        let shared: i64 = self
            .connection
            .query_row("SELECT count(*) FROM snapshots", [], |row| row.get(0))
            .unwrap();
        if shared > 0 {
            // snapshot 是全域事實；第一張 claim 已寫入同一批內容，後續 claim 以不同觀測 seq 重寫同內容，
            // 避免 snapshot_id 碰撞（同 thala-store m5_concurrency_queue 的多 claim 安裝）。
            for (offset, snapshot) in facts.snapshots.values_mut().enumerate() {
                *snapshot = Snapshot::new(
                    snapshot.kind,
                    Seq(snapshot.observed_seq.0 + 100 * shared as u64 + offset as u64),
                    snapshot.body.clone(),
                )
                .unwrap();
            }
        }
        facts.jobs.push(job.clone());
        write_claim_facts_fixture(&self.connection, &facts).unwrap();
        job
    }

    /// owner retry 之後 Core 會推導的新 attempt：以既有派工 API 寫入同一 stage 的下一個 attempt。
    fn dispatch_next_attempt(&self, previous: &Job) -> Job {
        let suffix = previous.claim.as_ref().trim_start_matches("claim-iso7-");
        let attempt = previous.r#ref.attempt + 1;
        let job = Job {
            r#ref: JobRef {
                job: previous.r#ref.job.clone(),
                attempt,
            },
            reservation: ReservationId::from(format!("reservation-iso7-{suffix}-{attempt}")),
            state: JobState::Ready,
            current: true,
            ..previous.clone()
        };
        let ledger = |kind, name: &str| LedgerEntry {
            id: LedgerEntryId::from(format!("ledger-iso7-{suffix}-{attempt}-{name}")),
            budget: BudgetId::from(format!("budget-iso7-{suffix}")),
            reservation: job.reservation.clone(),
            kind,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(0),
        };
        let record = thala_store::write::DispatchRecord {
            job: job.clone(),
            estimate: ledger(LedgerKind::Estimate, "estimate"),
            reserve: ledger(LedgerKind::Reserve, "reserve"),
        };
        assert_eq!(
            thala_store::write::dispatch_job(&self.connection, &record, 8, now()).unwrap(),
            thala_store::write::DispatchOutcome::Dispatched
        );
        job
    }

    fn job(&self, claim: &str, attempt: u32) -> Job {
        let job = JobRef {
            job: JobId::from(format!("iso7-{}", claim.trim_start_matches("claim-iso7-"))),
            attempt,
        };
        thala_store::facts::load_jobs(&self.connection, &ClaimId::from(claim))
            .unwrap()
            .into_iter()
            .find(|candidate| candidate.r#ref == job)
            .unwrap_or_else(|| panic!("job {job:?} is missing"))
    }

    /// 依 job HOME 的 `<job>@<attempt>` 決定探針輸出（只比對 self_dirs，peer 路徑不影響）。
    fn set_probe(&self, rules: &[(&JobRef, Probe)], default: Probe) {
        let mut script = String::from("#!/bin/sh\ninput=$(cat)\ncase \"$input\" in\n");
        for (job, probe) in rules {
            script.push_str(&format!(
                "  *'\"self_dirs\":'*'/{}@{}\"'*) {} ;;\n",
                job.job,
                job.attempt,
                probe.body()
            ));
        }
        script.push_str(&format!("  *) {} ;;\nesac\n", default.body()));
        fs::write(&self.probe, script).unwrap();
        fs::set_permissions(&self.probe, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// 與 daemon 每輪相同的順序：先 rediscover Ready 準備，再 launch。回傳本輪的行程內 doctor。
    fn tick(&self, tree: &dyn ProcessTreePort) -> std::io::Result<Vec<DoctorEntry>> {
        let mut doctor = Vec::new();
        thala_daemon::launch::rediscover_ready_jobs(
            &self.config,
            &self.connection,
            "ri-iso7",
            &mut doctor,
            tree,
        )?;
        self.launch_into(tree, &mut doctor)?;
        Ok(doctor)
    }

    /// 只跑 `launch_ready_jobs`（不先 rediscover）。
    fn launch(&self, tree: &dyn ProcessTreePort) -> std::io::Result<Vec<DoctorEntry>> {
        let mut doctor = Vec::new();
        self.launch_into(tree, &mut doctor)?;
        Ok(doctor)
    }

    fn launch_into(
        &self,
        tree: &dyn ProcessTreePort,
        doctor: &mut Vec<DoctorEntry>,
    ) -> std::io::Result<()> {
        let mut wrappers = Vec::new();
        let isolation = if self.config.deployment == DeploymentKind::Container || self.local_uid {
            JobIsolation::UidSeparated
        } else {
            JobIsolation::SameUidOptIn
        };
        thala_daemon::launch::launch_ready_jobs(
            &self.config,
            &self.connection,
            "ri-iso7",
            Some(isolation),
            &BTreeMap::from([(HarnessKind::Codex, self.discovery.clone())]),
            doctor,
            &mut wrappers,
            tree,
        )?;
        assert!(wrappers.is_empty(), "測試 process tree 不留下 wrapper");
        Ok(())
    }

    fn incidents(&self) -> Vec<(String, JobRef, ClaimId, String, String, String)> {
        thala_store::facts::load_isolation_incidents(&self.connection)
            .unwrap()
            .into_iter()
            .map(|(id, job, claim, phase, kind, reason, ..)| (id, job, claim, phase, kind, reason))
            .collect()
    }

    fn unresolved(&self) -> Vec<String> {
        thala_store::facts::load_unresolved_isolation_incidents(&self.connection)
            .unwrap()
            .into_iter()
            .map(|incident| incident.0)
            .collect()
    }

    fn lease(&self, job: &JobRef) -> Option<u32> {
        thala_store::facts::load_uid_leases(&self.connection, false)
            .unwrap()
            .into_iter()
            .find(|lease| lease.job == *job)
            .map(|lease| lease.uid)
    }

    fn pending(&self, job: &JobRef) -> bool {
        self.connection
            .query_row(
                "SELECT launch_pending_seq IS NOT NULL FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.job.as_ref(), job.attempt],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn probes(&self, job: &JobRef) -> Vec<IsolationProbeRecord> {
        thala_store::facts::load_isolation_probes(&self.connection)
            .unwrap()
            .into_iter()
            .filter(|probe| probe.job == *job)
            .collect()
    }

    fn runtime_dir(&self, job: &JobRef) -> PathBuf {
        Path::new(&self.config.paths.runtime_root).join(format!("job-{}@{}", job.job, job.attempt))
    }

    fn job_home(&self, job: &JobRef) -> PathBuf {
        Path::new(&self.config.paths.job_home_root).join(format!("{}@{}", job.job, job.attempt))
    }

    fn archived(&self, job: &JobRef) -> bool {
        let prefix = format!("launch-abandoned-{}@{}-", job.job, job.attempt);
        fs::read_dir(&self.config.paths.isolation_root)
            .map(|entries| {
                entries.into_iter().any(|entry| {
                    entry
                        .unwrap()
                        .file_name()
                        .to_str()
                        .is_some_and(|name| name.starts_with(&prefix))
                })
            })
            .unwrap_or(false)
    }

    /// isolation_root 下的封存數；停派的一輪不得準備（因而封存）任何 job。
    fn archive_count(&self) -> usize {
        fs::read_dir(&self.config.paths.isolation_root)
            .map(|entries| entries.count())
            .unwrap_or(0)
    }

    /// claim 的 next step 是否為 `Blocked(IsolationIncident)`；回傳被點名的 job 與 kind。
    fn blocked_on(&self, claim: &str) -> Option<(JobRef, String)> {
        let facts =
            thala_store::facts::load_claim_facts(&self.connection, &ClaimId::from(claim)).unwrap();
        let git = facts_git_for_test(&facts);
        let Derivation::Continue(step) = derive_next_step(&facts, &git, &DeterministicFallback)
        else {
            return None;
        };
        step.actions().iter().find_map(|action| match action {
            NextAction::Blocked {
                reason: BlockedReason::IsolationIncident { job, kind },
            } => Some((job.clone(), kind.clone())),
            _ => None,
        })
    }

    fn store_doctor_names_leak(&self, job: &JobRef) -> bool {
        thala_daemon::isolation_run::store_derived_doctor_entries(&self.connection)
            .iter()
            .any(|entry| entry.kind == DoctorKind::IsolationLeak && entry.job.as_ref() == Some(job))
    }

    /// 同 repo 的旁觀 claim：一個以 store API launch 的 job，兩個 checkpoint 的乾淨探針與相同 worktree 摘要，
    /// 形成一個 0 違規、已認證的並行視窗；之後落在視窗 seq 範圍內的同 repo 事故即令其失效。
    fn open_bystander_window(&self) -> JobRef {
        let freeze = window_freeze();
        thala_testkit::m5_input::bind_seeded_claims(&self.connection, &freeze);
        thala_store::write::install_measurement_freeze(&self.connection, &freeze, now() - 1000)
            .unwrap();
        // R105-F6：凍結期間 launch 授權要求近期的包絡觀測；補一列現在的觀測。
        thala_store::write::record_fresh_envelope_observation_for_test(&self.connection, now())
            .unwrap();
        let job = self.install(CLAIM_W).r#ref;
        self.connection
            .execute(
                "INSERT INTO claim_clock VALUES (?1, ?2)",
                rusqlite::params![CLAIM_W, now() - 600],
            )
            .unwrap();
        assert!(thala_store::write::begin_launch(
            &self.connection,
            &job,
            JobIsolation::UidSeparated
        )
        .unwrap());
        let envelope = RuntimeEnvelope {
            runtime_instance_id: "ri-iso7-bystander".into(),
            pid: 4_000_001,
            process_start_time: 1,
            process_group_id: 4_000_001,
            nonce: "nonce-iso7-bystander".into(),
        };
        thala_store::write::launch_job(&self.connection, &job, &envelope, now() - 600).unwrap();
        for checkpoint in [
            JobCheckpointKind::BeforeAgent,
            JobCheckpointKind::AgentExited,
        ] {
            thala_store::write::record_isolation_probe(
                &self.connection,
                &IsolationProbeRecord {
                    job: job.clone(),
                    checkpoint,
                    uid: 39_990,
                    attempts: 1,
                    denied: 1,
                    leaked: Vec::new(),
                    residue_found: 0,
                },
            )
            .unwrap();
        }
        for checkpoint in [
            JobCheckpointKind::AgentExited,
            JobCheckpointKind::BeforeHarvest,
        ] {
            thala_store::write::record_worktree_digest(
                &self.connection,
                &WorktreeDigestRecord {
                    job: job.clone(),
                    checkpoint,
                    head_commit: "c".repeat(40),
                    tree_digest: "a".repeat(64),
                    recorded_unix: now() - 300,
                    recorded_seq: Seq(0),
                },
            )
            .unwrap();
        }
        job
    }

    /// 已 launch、程序樹已結束但 root daemon 尚未跑 tree-exit 的 attempt：以 store 既有 API 取得 UID 租約、
    /// 寫 runtime envelope 與程序樹結束列；daemon 保管的 launch manifest 與 launch 前 peer 清單寫在 attempt
    /// runtime。`before` 是 launch 前置寫入的 BeforeAgent 列（`None`＝缺列）。
    fn launched_and_exited(&self, job: &Job, before: Option<(u32, u32, &[&str], u32)>) {
        let key = format!("{}@{}", job.r#ref.job, job.r#ref.attempt);
        let pool = self
            .config
            .uid_pools
            .get(&UidPoolKind::Planner)
            .expect("planner UID pool")
            .clone();
        assert!(thala_store::write::begin_launch_with_uid_pool(
            &self.connection,
            &job.r#ref,
            JobIsolation::UidSeparated,
            &pool
        )
        .unwrap());
        let uid = self.lease(&job.r#ref).expect("launch takes a UID lease");
        let instance = format!("ri-iso10-{key}");
        let envelope = RuntimeEnvelope {
            runtime_instance_id: instance.clone(),
            pid: 4_000_002,
            process_start_time: 1,
            process_group_id: 4_000_002,
            nonce: format!("nonce-iso10-{key}"),
        };
        thala_store::write::launch_job(&self.connection, &job.r#ref, &envelope, now() - 600)
            .unwrap();
        let runtime = self.runtime_dir(&job.r#ref);
        let skill_mount = Path::new(&self.config.paths.skill_mount_root).join(&key);
        for dir in [&runtime, &self.job_home(&job.r#ref), &skill_mount] {
            fs::create_dir_all(dir).unwrap();
        }
        let digest = thala_domain::digest::Digest::of(&"iso10");
        let launch: thala_domain::job::LaunchRecord = serde_json::from_value(serde_json::json!({
            "format_version":1,"job":job.r#ref,"claim":job.claim,"stage":job.stage,
            "persona":"planner","kind":"harness","agent_model":job.agent_model,
            "shell":"bash","shell_program":"/bin/bash","stage_contract_digest":digest,
            "input_manifest_digest":digest,"skill_list_digest":digest,"materialized_skills":[],
            "skill_mount":skill_mount,"runtime_instance_id":instance,"nonce":envelope.nonce,
            "isolation":"uid_separated","worktree_path":null,"job_home":self.job_home(&job.r#ref),
            "argv":[],"env":{},"uid_gid":[uid,uid],"timeout_secs":60,"launch_commit":null,
            "worktrees_before":[],"seed_digests":{},"checkout_baseline_digest":null
        }))
        .unwrap();
        fs::write(
            runtime.join("launch.json"),
            serde_json::to_vec(&launch).unwrap(),
        )
        .unwrap();
        fs::write(
            runtime.join("isolation-probe-input.json"),
            br#"{"peers":[],"self_dirs":[]}"#,
        )
        .unwrap();
        if let Some((attempts, denied, leaked, residue_found)) = before {
            thala_store::write::record_isolation_probe(
                &self.connection,
                &IsolationProbeRecord {
                    job: job.r#ref.clone(),
                    checkpoint: JobCheckpointKind::BeforeAgent,
                    uid,
                    attempts,
                    denied,
                    leaked: leaked.iter().map(|path| path.to_string()).collect(),
                    residue_found,
                },
            )
            .unwrap();
        }
        thala_store::write::record_process_tree_exit(
            &self.connection,
            &job.r#ref,
            &instance,
            "tree_exited",
        )
        .unwrap();
    }

    /// claim 的 next step 的全部動作（stop-the-line 時只剩 `Blocked(IsolationIncident)`）。
    fn actions(&self, claim: &str) -> Vec<NextAction> {
        let facts =
            thala_store::facts::load_claim_facts(&self.connection, &ClaimId::from(claim)).unwrap();
        let git = facts_git_for_test(&facts);
        match derive_next_step(&facts, &git, &DeterministicFallback) {
            Derivation::Continue(step) => step.actions().to_vec(),
            Derivation::Close(_) => panic!("claim {claim} must stay open"),
        }
    }

    /// owner 經 host `thala-ctl exec trial isolation resolve` 執行的同一個 CLI（本 fixture 的設定與 store）。
    fn cli_resolve(&self, incident: &str) -> std::process::Output {
        let root = self.runtime.root.path();
        let config = root.join("iso10-cli-config.json");
        fs::write(&config, serde_json::to_vec(&self.config).unwrap()).unwrap();
        std::process::Command::new(env!("CARGO_BIN_EXE_thala"))
            .env_clear()
            .env("HOME", root)
            .env("THALA_OP_ID", "1700000000000-0")
            .current_dir(root)
            .arg("--config")
            .arg(&config)
            .args(["trial", "isolation", "resolve", "--incident", incident])
            .args([
                "--resolution",
                "retry",
                "--note",
                "owner reviewed the agent-exited incident",
            ])
            .output()
            .unwrap()
    }

    /// 與操作者相同的 `thala trial envelope resume` CLI；失敗前不得改動事故 span 或包絡閘門。
    fn cli_envelope_resume(&self) -> std::process::Output {
        let root = self.runtime.root.path();
        let config = root.join("iso12-cli-config.json");
        fs::write(&config, serde_json::to_vec(&self.config).unwrap()).unwrap();
        std::process::Command::new(env!("CARGO_BIN_EXE_thala"))
            .env_clear()
            .env("HOME", root)
            .env("THALA_OP_ID", "1700000000000-0")
            .current_dir(root)
            .arg("--config")
            .arg(&config)
            .args([
                "trial",
                "envelope",
                "resume",
                "--note",
                "check incident span does not close envelope gate",
            ])
            .output()
            .unwrap()
    }

    fn install_incident_test_freeze(&self) -> thala_domain::digest::Digest {
        let mut freeze = window_freeze();
        freeze.freeze_digest = thala_domain::measurement::freeze_digest(&freeze);
        thala_testkit::m5_input::bind_seeded_claims(&self.connection, &freeze);
        thala_store::write::install_measurement_freeze(&self.connection, &freeze, now()).unwrap();
        freeze.freeze_digest
    }

    fn record_within_control_report(&mut self, observed_unix: u64) {
        thala_store::write::record_control_group_report(
            &mut self.connection,
            0,
            thala_domain::trial::EnvelopeCondition::Within,
            observed_unix,
        )
        .unwrap();
    }

    fn active_trial_envelope_gates(&self) -> Vec<String> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT reason FROM dispatch_gates
                 WHERE origin = 'trial_envelope' AND closed_seq IS NULL
                 ORDER BY reason",
            )
            .unwrap();
        statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    }

    fn trial_observation_count(&self) -> i64 {
        self.connection
            .query_row(
                "SELECT count(*) FROM envelope_observations WHERE harness <> 'control_group'",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn within_pi_observation_count(&self) -> i64 {
        self.connection
            .query_row(
                "SELECT count(*) FROM envelope_observations
                 WHERE harness = 'pi' AND condition = 'within' AND account_exhausted = 0",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn uid_tick_with_no_live_pids(&self) {
        thala_daemon::uid_lease::test_set_live_pids(Some(Vec::new()));
        let result = thala_daemon::uid_lease::tick(&self.connection, &self.config);
        thala_daemon::uid_lease::test_set_live_pids(None);
        result.unwrap();
    }

    /// 此 fixture 不啟動 Core；以 Core 使用的同一 store 交易收取隔離失敗，讓 daemon 下一輪完成租約清理。
    fn collect_isolation_failure(&self, job: &Job) {
        use thala_domain::budget::SettlementKey;
        use thala_domain::job::{FailureClass, JobOutcome, JobResult, JobResultBinding};

        assert!(thala_daemon::uid_lease::processes_cleared(&self.connection, &job.r#ref).unwrap());
        assert!(!matches!(
            thala_daemon::isolation_run::job_isolation_verdict(&self.connection, &job.r#ref),
            thala_domain::trial::IsolationVerdict::Clean
        ));
        let launched = self.job(job.claim.as_ref(), job.r#ref.attempt);
        let envelope = launched.last_runtime_envelope.expect("launched envelope");
        let suffix = job.claim.as_ref().trim_start_matches("claim-iso7-");
        let ledger = |kind, name: &str, amount, bound_job, settlement_key| LedgerEntry {
            id: LedgerEntryId::from(format!("ledger-iso7-{suffix}-{}-{name}", job.r#ref.attempt)),
            budget: BudgetId::from(format!("budget-iso7-{suffix}")),
            reservation: job.reservation.clone(),
            kind,
            amount: Units(amount),
            job: bound_job,
            settlement_key,
            seq: Seq(0),
        };
        let record = thala_store::write::HarvestRecord {
            job: job.r#ref.clone(),
            result: JobResult {
                binding: JobResultBinding {
                    job: job.r#ref.clone(),
                    stage_contract_digest: job.stage_contract_digest,
                    input_manifest_digest: job.input.digest(),
                    runtime_instance_id: envelope.runtime_instance_id,
                    resolved_agent_model: job.agent_model.clone(),
                    actual_build: None,
                },
                outcome: JobOutcome::Failed(FailureClass::Sandbox),
                used_skills: Vec::new(),
                result_seq: Seq(0),
                terminal_exit: Some(0),
            },
            isolation: JobIsolation::UidSeparated,
            candidate: None,
            evidence: None,
            settle: Some(ledger(
                LedgerKind::Settle,
                "settle",
                1,
                Some(job.r#ref.clone()),
                Some(SettlementKey::new(format!(
                    "{}:{}:terminal",
                    job.r#ref.job, job.r#ref.attempt
                ))),
            )),
            release: Some(ledger(LedgerKind::Release, "release", 0, None, None)),
            quota: None,
            quality: None,
        };
        assert!(matches!(
            thala_store::write::harvest_job_result(&self.connection, &record, now()).unwrap(),
            thala_store::write::HarvestOutcome::Collected(
                thala_domain::job::ResultAcceptance::Applied
            )
        ));
    }

    fn window(&self) -> thala_domain::measurement::ParallelWindowView {
        let windows =
            thala_store::facts::load_parallel_windows(&self.connection, &window_freeze(), now())
                .unwrap();
        assert_eq!(windows.len(), 1, "{windows:?}");
        windows.into_iter().next().unwrap()
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// 以 1 張 claim、60 秒為門檻的凍結參數（其餘取 M5 暫定值），讓單一旁觀 job 即可開出並行視窗。
fn window_freeze() -> thala_domain::measurement::MeasurementFreezeRecord {
    use thala_domain::digest::Digest;
    use thala_domain::ids::BuildId;
    use thala_domain::intervention::counted_intervention_kinds;
    use thala_domain::measurement::{
        LaneKind, MeasurementFreezeRecord, RouteVersionKind, StatDefinitionKind,
        SuspensionClockKind, WallClockPolicyKind, TAXONOMY_REVISION,
    };
    use thala_domain::trial::{EnvelopeLimitKind, HarnessEnvelopeRecord, TrialEnvelopeRecord};

    let mut value = MeasurementFreezeRecord {
        measurement_input: None,
        freeze_digest: Digest([0; 32]),
        schema_version: 1,
        source_repo: "owner/repo".into(),
        rc_build_id: BuildId(Digest([9; 32])),
        target_repo: "repo".into(),
        trial_branch: "m5-trial".into(),
        inject_branch: "m5-inject".into(),
        evidence_branch: "m5-evidence".into(),
        base_commit: "a".repeat(40),
        issue_registry_digest: Digest([1; 32]),
        taxonomy_revision: TAXONOMY_REVISION.into(),
        counted_kinds: counted_intervention_kinds(),
        min_cohort_items: 8,
        wall_limit_secs: 172_800,
        wall_clock_policy: WallClockPolicyKind::ExcludeFinalApprovalWait,
        suspension_clock: SuspensionClockKind::ExcludeSuspended,
        approval_wait_cap_secs: 43_200,
        deduction_total_cap_secs: 86_400,
        mean_intervention_max_milli: 1_000,
        zero_intervention_min_milli: 750,
        cost_ratio_max_milli: 1_500,
        statistic: StatDefinitionKind::NearestRank,
        regression_window_secs: 604_800,
        parallel_window_secs: 60,
        parallel_min_active_claims: 1,
        parallel_gap_tolerance_secs: 300,
        price_table_digest: Digest([2; 32]),
        control_group_schema_revision: "m5-control-1".into(),
        size_rule_revision: "m5-size-1".into(),
        route_version: RouteVersionKind::Full,
        tier_set_revision: "tier-1".into(),
        tier_set_digest: Digest([3; 32]),
        command_map: Vec::new(),
        envelope: TrialEnvelopeRecord {
            tokens_per_job_p90: None,
            tokens_per_job_p90_by_route: None,
            claude_kilo_tokens_per_basis_point: Default::default(),
            per_harness: vec![HarnessEnvelopeRecord {
                harness: HarnessKind::Pi,
                model: Some("gemini-4-argon".into()),
                profile: Some("vertex".into()),
                limit: EnvelopeLimitKind::KiloTokens(10_000),
                share_basis_points: None,
            }],
            per_claim_job_max: 24,
            warn_basis_points: 8_000,
            suspend_basis_points: 10_000,
            max_consecutive_429: 6,
            cooldown_secs: 300,
            throttle_suspend_secs: 7_200,
        },
        lane_caps: BTreeMap::from([(LaneKind::Coverage, 6), (LaneKind::FaultInjection, 14)]),
        skip_cap: 1,
        break_glass_readiness_threshold: 2,
        rc_subset_fixtures: vec!["F-RC1".into()],
        follow_up_issue_authors: ["owner".to_owned()].into(),
        follow_up_check_max_age_secs: 86_400,
        break_glass_event_gap_secs: 1_800,
        child_allowance_cap: None,
        judgment_outbound_revision: "m5-outbound-1".into(),
    };
    let pi_rows = value.envelope.per_harness.clone();
    thala_testkit::m5_input::attach_basic_claim(&mut value);
    value.envelope.per_harness.extend(pi_rows);
    thala_testkit::m5_input::attach(&mut value, thala_testkit::m5_input::claim_builder());
    value.freeze_digest = thala_domain::measurement::freeze_digest(&value);
    value
}

/// 拒絕點處置後的共同斷言：恰一筆事故（phase／kind）、job 留 Ready 且仍是 current、launch 中登記已清、
/// UID lease 仍持有、準備已封存、claim 被 `Blocked(IsolationIncident)`、store 推導的 doctor 每輪列出
/// `IsolationLeak`；同一輪後面的 job（B）完全沒有被準備。
fn assert_refused_and_halted(fixture: &Iso7, label: &str, phase: &str, kind: &str) {
    let a = fixture.job(CLAIM_A, 1);
    let b = fixture.job(CLAIM_B, 1);
    let incidents = fixture.incidents();
    assert_eq!(incidents.len(), 1, "{label}：{incidents:?}");
    let (_, job, claim, recorded_phase, recorded_kind, reason) = &incidents[0];
    assert_eq!(
        (job, claim, recorded_phase.as_str(), recorded_kind.as_str()),
        (&a.r#ref, &a.claim, phase, kind),
        "{label}"
    );
    assert!(!reason.trim().is_empty(), "{label}");
    assert!(
        matches!(a.state, JobState::Ready) && a.current,
        "{label}：job 必須留 Ready：{a:?}"
    );
    assert!(!fixture.pending(&a.r#ref), "{label}：launch 中登記必須清除");
    assert!(
        fixture.lease(&a.r#ref).is_some(),
        "{label}：UID lease 在清理前保持持有"
    );
    assert!(
        fixture.archived(&a.r#ref) && !fixture.job_home(&a.r#ref).exists(),
        "{label}：未啟動準備必須封存"
    );
    assert_eq!(
        fixture.blocked_on(CLAIM_A),
        Some((a.r#ref.clone(), kind.to_owned())),
        "{label}：claim 必須 Blocked(IsolationIncident)"
    );
    assert!(
        fixture.store_doctor_names_leak(&a.r#ref),
        "{label}：doctor 必須每輪由 store 重建 IsolationLeak"
    );
    assert!(
        fixture.lease(&b.r#ref).is_none()
            && !fixture.runtime_dir(&b.r#ref).exists()
            && !fixture.archived(&b.r#ref)
            && matches!(b.state, JobState::Ready),
        "{label}：同一輪後面的 job 不得再被準備或授權"
    );
}

/// ISO-7 (1)(2)(4)：BeforeAgent 的洩漏、殘留、探針錯誤與 schema 拒收各自 → 先寫事故（job suspect）、claim
/// Blocked(IsolationIncident)、doctor IsolationLeak（拒收另有本輪 ProbeResultRejected）、同 repo 並行視窗失效、
/// 本輪後面的 job 不再 launch；第二輪起全域停派，所有 job 的 spawn 次數為 0。
#[test]
fn m5_iso7_before_agent_refusals_record_incident_and_halt_all_launches() {
    for probe in [Probe::Leak, Probe::Residue, Probe::Error, Probe::Rejected] {
        let label = probe.kind();
        let fixture = Iso7::new(DeploymentKind::Container, &[CLAIM_A, CLAIM_B]);
        let _guards = fixture.guards();
        fixture.open_bystander_window();
        let clean = fixture.window();
        assert!(
            clean.certified && clean.isolation_violations == 0,
            "{label}：{clean:?}"
        );
        let a = fixture.job(CLAIM_A, 1).r#ref;
        fixture.set_probe(&[(&a, probe)], Probe::Clean);

        let tree = StopLineProcessTree::new();
        let doctor = fixture.tick(&tree).unwrap();

        assert_eq!(tree.spawn_count(), 0, "{label}：{doctor:?}");
        assert_refused_and_halted(&fixture, label, "before_agent", probe.kind());
        let rows = fixture.probes(&a);
        match probe {
            Probe::Leak => assert!(
                rows.len() == 1 && rows[0].leaked == ["/peer/secret"],
                "{label}：{rows:?}"
            ),
            Probe::Residue => assert!(
                rows.len() == 1 && rows[0].residue_found == 2,
                "{label}：{rows:?}"
            ),
            _ => assert!(rows.is_empty(), "{label}：探針失敗不寫假列：{rows:?}"),
        }
        let in_round = if probe == Probe::Rejected {
            DoctorKind::ProbeResultRejected
        } else {
            DoctorKind::IsolationLeak
        };
        assert!(
            doctor
                .iter()
                .any(|entry| entry.kind == in_round && entry.job.as_ref() == Some(&a)),
            "{label}：{doctor:?}"
        );
        let tainted = fixture.window();
        assert!(
            !tainted.certified && tainted.isolation_violations == 1,
            "{label}：並行視窗必須失效：{tainted:?}"
        );

        let archives = fixture.archive_count();
        let second = StopLineProcessTree::new();
        fixture.tick(&second).unwrap();
        assert_eq!(second.spawn_count(), 0, "{label}：第二輪全域停派");
        assert_eq!(
            fixture.archive_count(),
            archives,
            "{label}：停派的一輪不準備任何 job"
        );
        assert_refused_and_halted(&fixture, label, "before_agent", probe.kind());
    }
}

/// ISO-7 (1)：authorize 之後的 launch 準備拒絕——租約不安全（UID 已有程序）、憑證授予失敗、外連白名單紀錄失敗——
/// 各自先寫 launch_prepare 事故，job 留 Ready、UID lease 持有，探針不執行，本輪與下一輪都不再 launch。
#[test]
fn m5_iso7_launch_prepare_refusals_record_incident_and_halt_all_launches() {
    for kind in ["lease_unsafe", "credential_failed", "missing"] {
        let fixture = Iso7::new(DeploymentKind::Container, &[CLAIM_A, CLAIM_B]);
        let _guards = fixture.guards();
        match kind {
            "lease_unsafe" => thala_daemon::uid_lease::test_set_live_pids(Some(vec![4_242])),
            "credential_failed" => {
                // 憑證快取裡該檔是目錄：讀取失敗（不是「缺檔」），materialize 回錯誤。
                fs::create_dir_all(
                    Path::new(&fixture.config.paths.credential_cache_dir).join(".codex/auth.json"),
                )
                .unwrap();
            }
            _ => fixture
                .connection
                .execute_batch(
                    "CREATE TEMP TRIGGER iso7_allowlist_write_fails BEFORE INSERT ON egress_resolutions
                     BEGIN SELECT RAISE(ABORT, 'iso7 injected allowlist write failure'); END;",
                )
                .unwrap(),
        }

        let tree = StopLineProcessTree::new();
        let doctor = fixture.tick(&tree).unwrap();

        assert_eq!(tree.spawn_count(), 0, "{kind}：{doctor:?}");
        assert_refused_and_halted(&fixture, kind, "launch_prepare", kind);
        let a = fixture.job(CLAIM_A, 1).r#ref;
        assert!(
            fixture.probes(&a).is_empty(),
            "{kind}：探針不得在拒絕後執行"
        );
        if kind == "missing" {
            assert!(
                thala_store::facts::load_egress_resolutions(&fixture.connection, Some(&a))
                    .unwrap()
                    .is_empty()
            );
        }

        let archives = fixture.archive_count();
        let second = StopLineProcessTree::new();
        fixture.tick(&second).unwrap();
        assert_eq!(second.spawn_count(), 0, "{kind}：第二輪全域停派");
        assert_eq!(
            fixture.archive_count(),
            archives,
            "{kind}：停派的一輪不準備任何 job"
        );
        assert_refused_and_halted(&fixture, kind, "launch_prepare", kind);
        thala_daemon::uid_lease::test_set_live_pids(None);
    }
}

/// Local UID 租約的三種準備拒絕都必須全域停派。
#[test]
fn local_uid_launch_prepare_refusals_halt_all_launches() {
    for kind in ["lease_unsafe", "credential_failed", "missing"] {
        let fixture = Iso7::local_uid(&[CLAIM_A, CLAIM_B]);
        let _guards = fixture.guards();
        let _lease = thala_daemon::launch::override_local_uid_lease_for_test(Some(true));
        match kind {
            "lease_unsafe" => thala_daemon::uid_lease::test_set_live_pids(Some(vec![4242])),
            "credential_failed" => fs::create_dir_all(
                Path::new(&fixture.config.paths.credential_cache_dir).join(".codex/auth.json"),
            ).unwrap(),
            _ => fixture.connection.execute_batch(
                "CREATE TEMP TRIGGER iso7_local_allowlist_failure BEFORE INSERT ON egress_resolutions
                 BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
            ).unwrap(),
        }
        let tree = StopLineProcessTree::new();
        fixture.tick(&tree).unwrap();
        assert_eq!(tree.spawn_count(), 0, "{kind}");
        let a = fixture.job(CLAIM_A, 1);
        let b = fixture.job(CLAIM_B, 1);
        let incidents = fixture.incidents();
        assert_eq!(incidents.len(), 1, "{kind}");
        assert_eq!(
            (
                &incidents[0].1,
                incidents[0].3.as_str(),
                incidents[0].4.as_str()
            ),
            (&a.r#ref, "launch_prepare", kind)
        );
        assert!(matches!(a.state, JobState::Ready) && fixture.lease(&a.r#ref).is_some());
        assert!(matches!(b.state, JobState::Ready) && fixture.lease(&b.r#ref).is_none());
        let archives = fixture.archive_count();
        let second = StopLineProcessTree::new();
        fixture.tick(&second).unwrap();
        assert_eq!(second.spawn_count(), 0, "{kind}");
        assert_eq!(fixture.archive_count(), archives, "{kind}");
        assert_eq!(fixture.incidents().len(), 1, "{kind}");
        thala_daemon::uid_lease::test_set_live_pids(None);
    }
}

/// Local UID 授權交易對本輪新事故與讀取失敗均拒絕後續 job。
#[test]
fn local_uid_authorize_rechecks_incidents() {
    for unreadable in [false, true] {
        let fixture = Iso7::local_uid(&[CLAIM_A, CLAIM_B]);
        let _guards = fixture.guards();
        let _lease = thala_daemon::launch::override_local_uid_lease_for_test(Some(true));
        let a = fixture.job(CLAIM_A, 1);
        let b = fixture.job(CLAIM_B, 1).r#ref;
        let tree = MidRoundIncidentTree {
            inner: StopLineProcessTree::new(),
            state_db: PathBuf::from(&fixture.config.paths.state_db),
            at: a.r#ref,
            claim: a.claim,
            unreadable,
        };
        fixture.tick(&tree).unwrap();
        assert_eq!(tree.inner.spawn_count(), 1);
        assert!(!fixture.pending(&b) && fixture.lease(&b).is_none());
        let next = StopLineProcessTree::new();
        assert_eq!(fixture.launch(&next).is_err(), unreadable);
        assert_eq!(next.spawn_count(), 0);
    }
}

/// owner retry 裁決後，另一張 claim 可繼續派工。
#[test]
fn local_uid_owner_retry_releases_global_halt() {
    let fixture = Iso7::local_uid(&[CLAIM_A, CLAIM_B]);
    let _guards = fixture.guards();
    let _lease = thala_daemon::launch::override_local_uid_lease_for_test(Some(true));
    thala_daemon::uid_lease::test_set_live_pids(Some(vec![4242]));
    fixture.tick(&StopLineProcessTree::new()).unwrap();
    thala_daemon::uid_lease::test_set_live_pids(Some(Vec::new()));
    let incident = fixture.unresolved().remove(0);
    thala_store::write::resolve_isolation_incident(
        &fixture.connection,
        &incident,
        "retry",
        "owner retry",
        now(),
        0,
    )
    .unwrap();
    let tree = StopLineProcessTree::new();
    fixture.tick(&tree).unwrap();
    thala_daemon::uid_lease::test_set_live_pids(None);
    assert_eq!(tree.spawn_count(), 1);
    assert!(fixture.unresolved().is_empty());
}

/// 未啟用 Local 租約時，即使池非空且有未裁決事故也照常派工。
#[test]
fn local_uid_lease_disabled_does_not_halt() {
    let fixture = Iso7::local_uid(&[CLAIM_A, CLAIM_B]);
    let _guards = fixture.guards();
    let _lease = thala_daemon::launch::override_local_uid_lease_for_test(Some(false));
    let b = fixture.job(CLAIM_B, 1);
    thala_store::write::record_isolation_incident(
        &fixture.connection,
        &b.r#ref,
        &b.claim,
        "launch_prepare",
        "lease_unsafe",
        "synthetic",
        now(),
    )
    .unwrap();
    let tree = StopLineProcessTree::new();
    fixture.tick(&tree).unwrap();
    assert_eq!(tree.spawn_count(), 2);
    assert_eq!(fixture.unresolved().len(), 1);
}

/// ISO-7 (1)：事故寫入失敗 → 本輪後續 job 不 launch（job 仍照舊封存、清除登記）；寫入恢復後下一輪重試同一
/// attempt，沿用既有探針列再寫入事故，仍不 launch 任何 job。
#[test]
fn m5_iso7_incident_write_failure_halts_remaining_launches_this_round() {
    let fixture = Iso7::new(DeploymentKind::Container, &[CLAIM_A, CLAIM_B]);
    let _guards = fixture.guards();
    let a = fixture.job(CLAIM_A, 1).r#ref;
    let b = fixture.job(CLAIM_B, 1).r#ref;
    fixture.set_probe(&[(&a, Probe::Leak)], Probe::Clean);
    fixture
        .connection
        .execute_batch(
            "CREATE TEMP TRIGGER iso7_incident_write_fails BEFORE INSERT ON isolation_incidents
             BEGIN SELECT RAISE(ABORT, 'iso7 injected incident write failure'); END;",
        )
        .unwrap();

    let tree = StopLineProcessTree::new();
    let doctor = fixture.tick(&tree).unwrap();

    assert_eq!(
        tree.spawn_count(),
        0,
        "事故寫入失敗仍不得 launch 後續 job：{doctor:?}"
    );
    assert!(fixture.incidents().is_empty());
    assert!(!fixture.pending(&a) && fixture.lease(&a).is_some() && fixture.archived(&a));
    assert!(fixture.lease(&b).is_none() && !fixture.runtime_dir(&b).exists());

    fixture
        .connection
        .execute_batch("DROP TRIGGER iso7_incident_write_fails;")
        .unwrap();
    let second = StopLineProcessTree::new();
    fixture.tick(&second).unwrap();
    assert_eq!(second.spawn_count(), 0);
    assert_refused_and_halted(&fixture, "寫入恢復後", "before_agent", "leak");
    assert_eq!(fixture.probes(&a).len(), 1, "同一 attempt 沿用既有探針列");
}

/// spawn 指定 job 的 wrapper 時，以另一條 store 連線模擬 daemon 其他元件在同一輪中寫入事故（或寫入無法解析的
/// 事故列），讓本輪後面 job 的 authorize 交易內重查看到它；spawn 本身與 StopLineProcessTree 相同：計數後失敗。
struct MidRoundIncidentTree {
    inner: StopLineProcessTree,
    state_db: PathBuf,
    at: JobRef,
    claim: ClaimId,
    unreadable: bool,
}

impl ProcessTreePort for MidRoundIncidentTree {
    fn spawn_wrapper(
        &self,
        launch_path: &str,
        config_path: &str,
        launch: &thala_domain::job::LaunchRecord,
    ) -> Result<std::process::Child, thala_daemon::platform::LaunchError> {
        if launch.job == self.at {
            let other = thala_store::connection::open_path(&self.state_db).unwrap();
            if self.unreadable {
                // 故障注入：detected_unix 為負，store 讀取事故集合時解析失敗。
                other
                    .execute(
                        "INSERT INTO isolation_incidents(incident_id, job_id, attempt, claim_id, phase,
                           kind, reason, detected_unix, detected_seq)
                         VALUES ('isolation-iso7-unreadable', ?1, ?2, ?3, 'agent_exited', 'diverged',
                           'injected unreadable row', -1, 999999)",
                        rusqlite::params![self.at.job.as_ref(), self.at.attempt, self.claim.as_ref()],
                    )
                    .unwrap();
            } else {
                thala_store::write::record_isolation_incident(
                    &other,
                    &self.at,
                    &self.claim,
                    "agent_exited",
                    "diverged",
                    "detected by another daemon component mid-round",
                    now(),
                )
                .unwrap();
            }
        }
        self.inner.spawn_wrapper(launch_path, config_path, launch)
    }

    fn probe(&self, runtime: &thala_domain::job::RuntimeRecord) -> thala_domain::job::ProcessFacts {
        self.inner.probe(runtime)
    }

    fn nonce_process_exists(
        &self,
        nonce: &str,
        launch: &thala_domain::job::LaunchRecord,
    ) -> Option<bool> {
        self.inner.nonce_process_exists(nonce, launch)
    }

    fn kill_tree(
        &self,
        runtime: &thala_domain::job::RuntimeRecord,
        grace_secs: u64,
    ) -> Result<(), thala_daemon::platform::LaunchError> {
        self.inner.kill_tree(runtime, grace_secs)
    }

    fn kill_by_nonce(
        &self,
        launch: &thala_domain::job::LaunchRecord,
        grace_secs: u64,
    ) -> Result<(), thala_daemon::platform::LaunchError> {
        self.inner.kill_by_nonce(launch, grace_secs)
    }
}

/// ISO-7 (2)：每個 job 的 authorize IMMEDIATE 交易都重查事故——本輪開頭沒有事故、A 已 spawn，之後才出現的事故
/// 使 B 不取得 launch 中登記與 UID lease；交易內讀不到事故集合同樣拒絕授權。讀取失敗時下一輪開頭也不 launch。
#[test]
fn m5_iso7_authorize_rechecks_incidents_inside_launch_transaction() {
    for unreadable in [false, true] {
        let label = if unreadable {
            "事故集合讀取失敗"
        } else {
            "本輪中途出現事故"
        };
        let fixture = Iso7::new(DeploymentKind::Container, &[CLAIM_A, CLAIM_B]);
        let _guards = fixture.guards();
        let a = fixture.job(CLAIM_A, 1);
        let b = fixture.job(CLAIM_B, 1).r#ref;
        let tree = MidRoundIncidentTree {
            inner: StopLineProcessTree::new(),
            state_db: PathBuf::from(&fixture.config.paths.state_db),
            at: a.r#ref.clone(),
            claim: a.claim.clone(),
            unreadable,
        };

        let doctor = fixture.tick(&tree).unwrap();

        assert_eq!(
            tree.inner.spawn_count(),
            1,
            "{label}：只有 A 在事故出現前 spawn：{doctor:?}"
        );
        assert!(
            !fixture.pending(&b) && fixture.lease(&b).is_none(),
            "{label}：B 的授權交易必須回滾"
        );
        assert!(
            fixture.archived(&b) && fixture.probes(&b).is_empty(),
            "{label}：B 的準備封存且未跑探針"
        );

        let second = StopLineProcessTree::new();
        let next = fixture.launch(&second);
        assert_eq!(second.spawn_count(), 0, "{label}：下一輪開頭即停派");
        assert_eq!(next.is_err(), unreadable, "{label}：{next:?}");
        assert!(fixture.lease(&b).is_none(), "{label}");
    }
}

/// ISO-7 (4)：owner retry → 新 attempt 重新跑探針，再次失敗產生新事故（不被已裁決的舊事故吞掉，claim 再次被擋）；
/// 再 retry 且探針乾淨時新 attempt 照常 launch。舊 attempt 的 UID 在清理前一直持有，新 attempt 用別的 UID。
#[test]
fn m5_iso7_owner_retry_new_attempt_probes_again_and_new_failure_is_new_incident() {
    let fixture = Iso7::new(DeploymentKind::Container, &[CLAIM_A]);
    let _guards = fixture.guards();
    let first = fixture.job(CLAIM_A, 1);
    let second_ref = JobRef {
        job: first.r#ref.job.clone(),
        attempt: 2,
    };
    fixture.set_probe(
        &[(&first.r#ref, Probe::Leak), (&second_ref, Probe::Leak)],
        Probe::Clean,
    );
    let tree = StopLineProcessTree::new();
    fixture.tick(&tree).unwrap();
    let old = fixture.unresolved();
    assert_eq!(old.len(), 1);
    let old_uid = fixture.lease(&first.r#ref).expect("first attempt lease");

    thala_store::write::resolve_isolation_incident(
        &fixture.connection,
        &old[0],
        "retry",
        "owner retry",
        now(),
        0,
    )
    .unwrap();
    assert!(
        !fixture.job(CLAIM_A, 1).current,
        "retry supersede 舊 attempt"
    );
    let second = fixture.dispatch_next_attempt(&first);
    fixture.tick(&tree).unwrap();

    assert_eq!(tree.spawn_count(), 0);
    let unresolved = fixture.unresolved();
    assert_eq!(unresolved.len(), 1, "{:?}", fixture.incidents());
    assert_ne!(unresolved[0], old[0], "新 attempt 的失敗是新事故");
    assert_eq!(
        fixture.blocked_on(CLAIM_A),
        Some((second.r#ref.clone(), "leak".to_owned()))
    );
    assert_eq!(
        fixture.probes(&second.r#ref).len(),
        1,
        "新 attempt 重新跑探針"
    );
    let second_uid = fixture.lease(&second.r#ref).expect("second attempt lease");
    assert_eq!(
        fixture.lease(&first.r#ref),
        Some(old_uid),
        "舊 attempt 的 UID 在清理前保持持有"
    );
    assert_ne!(second_uid, old_uid);

    thala_store::write::resolve_isolation_incident(
        &fixture.connection,
        &unresolved[0],
        "retry",
        "owner retry again",
        now(),
        0,
    )
    .unwrap();
    let third = fixture.dispatch_next_attempt(&second);
    let clean = StopLineProcessTree::new();
    fixture.tick(&clean).unwrap();
    assert_eq!(clean.spawn_count(), 1, "乾淨的新 attempt 照常 launch");
    assert_eq!(fixture.probes(&third.r#ref).len(), 1);
    assert!(fixture.unresolved().is_empty());
}

/// ISO-7 (4)：owner withdraw → claim 關閉、停派解除；事故 attempt 的 UID 在 root 清理前不被他 job 重用（池只有一個
/// UID 時他 job 只得到一般的池滿，不建立事故），清理後才給下一個 job。
#[test]
fn m5_iso7_owner_withdraw_closes_claim_and_uid_waits_for_cleanup() {
    let mut fixture = Iso7::new(DeploymentKind::Container, &[CLAIM_A, CLAIM_B]);
    fixture.config.uid_pools = BTreeMap::from([(UidPoolKind::Planner, vec![POOL[0]])]);
    let _guards = fixture.guards();
    let a = fixture.job(CLAIM_A, 1).r#ref;
    let b = fixture.job(CLAIM_B, 1).r#ref;
    fixture.set_probe(&[(&a, Probe::Leak)], Probe::Clean);
    fixture.tick(&StopLineProcessTree::new()).unwrap();
    let incident = fixture.unresolved().remove(0);

    thala_store::write::resolve_isolation_incident(
        &fixture.connection,
        &incident,
        "withdraw",
        "owner withdraw",
        now(),
        0,
    )
    .unwrap();
    let closed =
        thala_store::facts::load_claim_facts(&fixture.connection, &ClaimId::from(CLAIM_A)).unwrap();
    assert!(closed.claim.closure.is_some(), "withdraw 關閉 claim");
    assert_eq!(
        fixture.lease(&a),
        Some(POOL[0].0),
        "清理前 UID 仍屬事故 attempt"
    );

    let tree = StopLineProcessTree::new();
    let doctor = fixture.tick(&tree).unwrap();
    assert_eq!(tree.spawn_count(), 0);
    assert!(
        doctor
            .iter()
            .any(|entry| entry.kind == DoctorKind::UidPoolExhausted
                && entry.job.as_ref() == Some(&b)),
        "{doctor:?}"
    );
    assert_eq!(fixture.incidents().len(), 1, "一般池滿不建立事故");
    assert!(fixture.lease(&b).is_none() && !fixture.pending(&b));

    thala_daemon::uid_lease::test_set_live_pids(Some(Vec::new()));
    thala_daemon::uid_lease::tick(&fixture.connection, &fixture.config).unwrap();
    assert_eq!(fixture.lease(&a), None, "root 清理後才釋放");
    let after = StopLineProcessTree::new();
    fixture.tick(&after).unwrap();
    thala_daemon::uid_lease::test_set_live_pids(None);
    assert_eq!(after.spawn_count(), 1);
    assert_eq!(
        fixture.lease(&b),
        Some(POOL[0].0),
        "清理後 UID 才給下一個 job"
    );
}

/// ISO-7 (4)：daemon 重啟（新連線、先 rediscover 與租約對帳）後事故、停派、job 狀態與 UID lease 都不變。
#[test]
fn m5_iso7_daemon_restart_keeps_incident_halt_and_lease() {
    let mut fixture = Iso7::new(DeploymentKind::Container, &[CLAIM_A, CLAIM_B]);
    let _guards = fixture.guards();
    let a = fixture.job(CLAIM_A, 1).r#ref;
    fixture.set_probe(&[(&a, Probe::Residue)], Probe::Clean);
    fixture.tick(&StopLineProcessTree::new()).unwrap();
    let before = fixture.incidents();
    let uid = fixture.lease(&a);

    let archives = fixture.archive_count();
    fixture.connection = common::launch::open_test_store(&fixture.runtime).unwrap();
    thala_daemon::uid_lease::test_set_live_pids(Some(Vec::new()));
    thala_daemon::uid_lease::reconcile(&fixture.connection, &fixture.config).unwrap();
    let tree = StopLineProcessTree::new();
    fixture.tick(&tree).unwrap();
    thala_daemon::uid_lease::test_set_live_pids(None);

    assert_eq!(tree.spawn_count(), 0);
    assert_eq!(fixture.archive_count(), archives, "重啟後仍停派");
    assert_eq!(fixture.incidents(), before);
    assert_eq!(fixture.lease(&a), uid);
    assert_refused_and_halted(&fixture, "重啟後", "before_agent", "residue");
}

/// ISO-7 (1) 反例：一般 UID 池滿是可重試的容量不足——不建立事故、不停派本輪其他 job；池恢復後照常 launch。
#[test]
fn m5_iso7_plain_uid_pool_exhaustion_is_retryable_without_incident() {
    let mut fixture = Iso7::new(DeploymentKind::Container, &[CLAIM_A, CLAIM_B]);
    fixture.config.uid_pools = BTreeMap::from([(UidPoolKind::Planner, Vec::new())]);
    let _guards = fixture.guards();
    let a = fixture.job(CLAIM_A, 1).r#ref;
    let b = fixture.job(CLAIM_B, 1).r#ref;

    let tree = StopLineProcessTree::new();
    let doctor = fixture.tick(&tree).unwrap();

    assert_eq!(tree.spawn_count(), 0);
    for job in [&a, &b] {
        assert!(
            doctor
                .iter()
                .any(|entry| entry.kind == DoctorKind::UidPoolExhausted
                    && entry.job.as_ref() == Some(job)),
            "池滿不停派本輪其他 job：{doctor:?}"
        );
        assert!(!fixture.pending(job) && fixture.lease(job).is_none());
    }
    assert!(fixture.incidents().is_empty(), "一般池滿不建立事故");
    assert_eq!(fixture.blocked_on(CLAIM_A), None);

    fixture.config.uid_pools = BTreeMap::from([(UidPoolKind::Planner, POOL.to_vec())]);
    let after = StopLineProcessTree::new();
    fixture.tick(&after).unwrap();
    assert_eq!(after.spawn_count(), 2);
}

/// ISO-7 回歸：容器模式事故集合為空時，乾淨探針照常 launch 每個 job；Local 部署不跑探針、不看事故
/// （即使 store 有別 claim 的未裁決事故）也照 M4 launch。
#[test]
fn m5_iso7_empty_incident_set_and_local_deployment_keep_launch_behavior() {
    let container = Iso7::new(DeploymentKind::Container, &[CLAIM_A, CLAIM_B]);
    let guards = container.guards();
    let tree = StopLineProcessTree::new();
    container.tick(&tree).unwrap();
    assert_eq!(tree.spawn_count(), 2);
    assert!(container.incidents().is_empty());
    for claim in [CLAIM_A, CLAIM_B] {
        let job = container.job(claim, 1).r#ref;
        assert_eq!(container.probes(&job).len(), 1, "容器每個 job 都先跑探針");
    }
    drop(guards);

    let local = Iso7::new(DeploymentKind::Local, &[CLAIM_A, CLAIM_B]);
    let _guards = local.guards();
    let b = local.job(CLAIM_B, 1);
    thala_store::write::record_isolation_incident(
        &local.connection,
        &b.r#ref,
        &b.claim,
        "launch_prepare",
        "lease_unsafe",
        "recorded outside the Local launch path",
        now(),
    )
    .unwrap();
    let tree = StopLineProcessTree::new();
    local.tick(&tree).unwrap();
    assert_eq!(tree.spawn_count(), 2, "Local 不全域停派");
    assert!(local.probes(&local.job(CLAIM_A, 1).r#ref).is_empty());
    assert_eq!(local.incidents().len(), 1, "Local launch 不寫事故");
}

/// 審查 #1（F-ISO10、F-ISO5、§9.1 第 6 點、ISO-3／ISO-7）：已 launch 的 job 在 root daemon 程序樹結束點
/// （`uid_lease::tick`）以租約 UID 跑 AgentExited 探針，判出 Diverged（agent 期間權限被改）、Leak、Residue 或
/// Missing → 寫 `agent_exited` 事故（job suspect）；claim 整張只剩 `Blocked(IsolationIncident)`、doctor 由 store
/// 重建 `IsolationLeak`、容器全域停派（他 claim 的 Ready job 不準備、不 spawn）；owner 以 CLI
/// `trial isolation resolve` 裁決後停派解除、事故歷史保留。Clean 對照：不寫事故、他 claim 照常 launch。
/// 變異：tree-exit 判定非 Clean 卻不寫事故，則 claim 不受阻、B 照常 spawn 即紅。
#[test]
fn m5_iso10_agent_exited_verdict_records_incident_blocks_claim_and_halts_launch() {
    let clean: (u32, u32, &[&str], u32) = (0, 0, &[], 0);
    for (label, before, after, expected) in [
        (
            "diverged",
            Some((1, 1, &[][..], 0)),
            Probe::Clean,
            Some("diverged"),
        ),
        (
            "leak",
            Some((1, 0, &["/peer/secret"][..], 0)),
            Probe::Leak,
            Some("leak"),
        ),
        ("residue", Some(clean), Probe::Residue, Some("residue")),
        ("missing", None, Probe::Clean, Some("missing")),
        ("clean", Some(clean), Probe::Clean, None),
    ] {
        let fixture = Iso7::new(DeploymentKind::Container, &[CLAIM_A, CLAIM_B]);
        let _guards = fixture.guards();
        let a = fixture.job(CLAIM_A, 1);
        let b = fixture.job(CLAIM_B, 1).r#ref;
        fixture.launched_and_exited(&a, before);
        fixture.set_probe(&[(&a.r#ref, after)], Probe::Clean);

        thala_daemon::uid_lease::test_set_live_pids(Some(Vec::new()));
        thala_daemon::uid_lease::tick(&fixture.connection, &fixture.config).unwrap();
        thala_daemon::uid_lease::test_set_live_pids(None);

        assert!(
            thala_daemon::uid_lease::processes_cleared(&fixture.connection, &a.r#ref).unwrap(),
            "{label}"
        );
        assert!(
            fixture
                .probes(&a.r#ref)
                .iter()
                .any(|probe| probe.checkpoint == JobCheckpointKind::AgentExited),
            "{label}：tree-exit 寫 AgentExited 列"
        );
        let incidents = fixture.incidents();
        let Some(kind) = expected else {
            assert!(incidents.is_empty(), "{label}：{incidents:?}");
            assert_eq!(fixture.blocked_on(CLAIM_A), None, "{label}");
            let tree = StopLineProcessTree::new();
            fixture.tick(&tree).unwrap();
            assert_eq!(tree.spawn_count(), 1, "{label}：他 claim 照常 launch");
            continue;
        };
        assert_eq!(incidents.len(), 1, "{label}：{incidents:?}");
        let (incident, job, claim, phase, recorded_kind, reason) = &incidents[0];
        assert_eq!(
            (job, claim, phase.as_str(), recorded_kind.as_str()),
            (&a.r#ref, &a.claim, "agent_exited", kind),
            "{label}"
        );
        assert!(!reason.trim().is_empty(), "{label}");
        assert_eq!(
            fixture.actions(CLAIM_A),
            vec![NextAction::Blocked {
                reason: BlockedReason::IsolationIncident {
                    job: a.r#ref.clone(),
                    kind: kind.to_owned(),
                },
            }],
            "{label}：claim 整張受阻，不派任何 stage"
        );
        assert!(fixture.store_doctor_names_leak(&a.r#ref), "{label}");

        let tree = StopLineProcessTree::new();
        fixture.tick(&tree).unwrap();
        assert_eq!(tree.spawn_count(), 0, "{label}：全域停派");
        assert!(
            fixture.lease(&b).is_none()
                && !fixture.pending(&b)
                && !fixture.runtime_dir(&b).exists(),
            "{label}：他 claim 的 job 不得被準備或授權"
        );

        let output = fixture.cli_resolve(incident);
        assert_eq!(output.status.code(), Some(0), "{label}：{output:?}");
        assert!(fixture.unresolved().is_empty(), "{label}");
        assert_eq!(
            fixture.incidents().len(),
            1,
            "{label}：事故歷史保留（suspect）"
        );
        assert_eq!(fixture.blocked_on(CLAIM_A), None, "{label}");
        let after_resolve = StopLineProcessTree::new();
        fixture.tick(&after_resolve).unwrap();
        assert_eq!(after_resolve.spawn_count(), 1, "{label}：裁決後停派解除");
    }
}

/// ISO-12 回歸：隔離事故持有 suspension span 時，凍結包絡仍正常取樣；retry 結束事故 span 後不留下包絡閘門。
fn assert_frozen_sampler_incident_retry_recovers(agent_exited: bool) {
    use thala_domain::trial::SuspensionCauseKind;

    let mut fixture = Iso7::new(DeploymentKind::Container, &[CLAIM_A, CLAIM_B]);
    fixture.use_test_uid_pool();
    let freeze_digest = fixture.install_incident_test_freeze();
    let _guards = fixture.guards();
    let first = fixture.job(CLAIM_A, 1);

    if agent_exited {
        fixture.launched_and_exited(&first, Some((0, 0, &[], 0)));
        fixture.set_probe(&[(&first.r#ref, Probe::Leak)], Probe::Clean);
        fixture.uid_tick_with_no_live_pids();
    } else {
        fixture.set_probe(&[(&first.r#ref, Probe::Leak)], Probe::Clean);
        let first_tick = StopLineProcessTree::new();
        fixture.tick(&first_tick).unwrap();
        assert_eq!(
            first_tick.spawn_count(),
            0,
            "BeforeAgent leak must prevent spawn"
        );
        fixture.uid_tick_with_no_live_pids();
    }

    let incidents = fixture.incidents();
    assert_eq!(
        incidents.len(),
        1,
        "exactly one real isolation incident: {incidents:?}"
    );
    let incident = incidents[0].0.clone();
    assert_eq!(
        (incidents[0].3.as_str(), incidents[0].4.as_str()),
        if agent_exited {
            ("agent_exited", "diverged")
        } else {
            ("before_agent", "leak")
        },
        "the injected non-clean probe is the incident source: {incidents:?}"
    );
    assert_eq!(fixture.unresolved(), vec![incident.clone()]);
    let spans =
        thala_store::facts::load_suspension_spans(&fixture.connection, &freeze_digest).unwrap();
    assert_eq!(spans.len(), 1, "one incident suspension span: {spans:?}");
    let (span_id, cause, started_unix, ended_unix) = spans[0].clone();
    assert_eq!(cause, SuspensionCauseKind::IsolationIncident);
    assert!(ended_unix.is_none());

    let stopped = StopLineProcessTree::new();
    fixture.tick(&stopped).unwrap();
    assert_eq!(
        stopped.spawn_count(),
        0,
        "unresolved incident globally blocks spawn"
    );

    let before_observations = fixture.trial_observation_count();
    let before_within_pi = fixture.within_pi_observation_count();
    let observed_unix = now();
    fixture.record_within_control_report(observed_unix);
    thala_daemon::trial_sampler::sampler_tick(&fixture.connection, &fixture.config, observed_unix);
    assert!(
        fixture.trial_observation_count() > before_observations,
        "sampler records a new envelope observation"
    );
    assert!(
        fixture.within_pi_observation_count() > before_within_pi,
        "sampler keeps normal in-envelope Pi usage"
    );
    assert!(
        fixture.active_trial_envelope_gates().is_empty(),
        "incident span alone must not open trial_envelope IntakeClosed/Drain gates"
    );

    let resume = fixture.cli_envelope_resume();
    let resume_stderr = String::from_utf8_lossy(&resume.stderr);
    assert_eq!(
        resume.status.code(),
        Some(3),
        "resume must refuse incident span: {resume_stderr}"
    );
    assert!(resume_stderr.contains("REFUSED"), "{resume_stderr}");
    assert!(
        resume_stderr.contains("isolation_incident"),
        "{resume_stderr}"
    );
    assert!(
        resume_stderr.contains("trial isolation resolve"),
        "{resume_stderr}"
    );
    let after_resume =
        thala_store::facts::load_suspension_spans(&fixture.connection, &freeze_digest).unwrap();
    assert_eq!(
        after_resume,
        vec![(span_id.clone(), cause, started_unix, ended_unix)],
        "CLI resume keeps the incident span identity and open interval"
    );

    fixture.uid_tick_with_no_live_pids();
    assert_eq!(
        fixture.incidents().len(),
        1,
        "uid tick must not duplicate the incident"
    );
    assert_eq!(fixture.unresolved(), vec![incident.clone()]);
    assert_eq!(
        thala_store::facts::load_suspension_spans(&fixture.connection, &freeze_digest).unwrap(),
        after_resume,
        "another uid tick keeps one open incident span"
    );

    let resolution = fixture.cli_resolve(&incident);
    assert_eq!(
        resolution.status.code(),
        Some(0),
        "retry resolves incident: {resolution:?}"
    );
    assert!(fixture.unresolved().is_empty());
    fixture.uid_tick_with_no_live_pids();
    let resolved_spans =
        thala_store::facts::load_suspension_spans(&fixture.connection, &freeze_digest).unwrap();
    assert_eq!(
        resolved_spans.len(),
        1,
        "resolved incident span remains in history"
    );
    assert_eq!(resolved_spans[0].0, span_id);
    assert_eq!(resolved_spans[0].1, SuspensionCauseKind::IsolationIncident);
    assert_eq!(resolved_spans[0].2, started_unix);
    assert!(
        resolved_spans[0].3.is_some(),
        "uid tick ends the incident span"
    );

    if agent_exited {
        let uid = fixture
            .lease(&first.r#ref)
            .expect("uncollected attempt keeps its UID");
        assert!(
            thala_daemon::uid_lease::processes_cleared(&fixture.connection, &first.r#ref).unwrap()
        );
        fixture.collect_isolation_failure(&first);
        assert_eq!(
            fixture.job(CLAIM_A, 1).state,
            JobState::Terminal { collected: true }
        );
        assert_eq!(
            fixture.lease(&first.r#ref),
            Some(uid),
            "harvest alone does not release the UID"
        );
        fixture.uid_tick_with_no_live_pids();
        assert_eq!(
            fixture.lease(&first.r#ref),
            None,
            "daemon releases UID only after harvest and cleanup"
        );
        assert!(
            !fixture.job_home(&first.r#ref).exists(),
            "old attempt HOME was cleaned"
        );
        let released = thala_store::facts::load_uid_leases(&fixture.connection, true)
            .unwrap()
            .into_iter()
            .find(|lease| lease.job == first.r#ref)
            .unwrap();
        assert!(released.released_seq.unwrap() > released.processes_cleared_seq.unwrap());
    }

    // B 已驗證未裁決事故全域停派；結束其 Ready attempt，最後的 spawn 必須屬於 A 的 retry，
    // 不讓旁觀 job 搶走單一測試 UID，或以旁觀 job 的 spawn 冒充 retry。
    thala_store::write::supersede_ready_job(
        &fixture.connection,
        &fixture.job(CLAIM_B, 1).r#ref,
        now(),
    )
    .unwrap();

    let observed_unix = now();
    fixture.record_within_control_report(observed_unix);
    thala_daemon::trial_sampler::sampler_tick(&fixture.connection, &fixture.config, observed_unix);
    assert!(fixture.active_trial_envelope_gates().is_empty());

    let retry = fixture.dispatch_next_attempt(&first);
    fixture.set_probe(&[(&retry.r#ref, Probe::Clean)], Probe::Clean);
    let resumed = StopLineProcessTree::new();
    fixture.tick(&resumed).unwrap();
    assert_eq!(
        resumed.spawn_count(),
        1,
        "clean owner retry attempt actually spawns"
    );
    assert!(
        fixture
            .probes(&retry.r#ref)
            .iter()
            .any(|probe| probe.checkpoint == JobCheckpointKind::BeforeAgent
                && probe.leaked.is_empty()
                && probe.residue_found == 0
                && probe.attempts == probe.denied),
        "retry attempt retains its new clean probe evidence"
    );
}

#[test]
fn m5_iso12_frozen_before_agent_retry_recovers_after_sampler() {
    assert_frozen_sampler_incident_retry_recovers(false);
}

#[test]
fn m5_iso12_frozen_agent_exited_retry_recovers_after_sampler() {
    assert_frozen_sampler_incident_retry_recovers(true);
}

/// 決議 #96：lease_apply 的 fork 呼叫點遇 EAGAIN（主機暫時無法建立行程）→ 不記隔離事故、不全域停派、
/// 本輪不再啟動新 job、留一筆含 job／attempt／EAGAIN／呼叫點的 doctor；租約保留，不消耗 attempt；下一輪不注入時
/// 兩個 job 都正常 launch。
#[test]
fn m6_eagainlease_fork_eagain_holds_round_without_incident_then_relaunches() {
    let fixture = Iso7::new(DeploymentKind::Container, &[CLAIM_A, CLAIM_B]);
    let _guards = fixture.guards();
    let a = fixture.job(CLAIM_A, 1).r#ref;
    let b = fixture.job(CLAIM_B, 1).r#ref;

    thala_daemon::uid_lease::fail_next_lease_fork_for_test();
    let first = StopLineProcessTree::new();
    let doctor = fixture.tick(&first).unwrap();

    assert_eq!(first.spawn_count(), 0, "本輪不再啟動新 job：{doctor:?}");
    assert!(fixture.incidents().is_empty(), "EAGAIN 不寫隔離事故");
    assert!(fixture.unresolved().is_empty(), "沒有全域停派");
    let entry = doctor
        .iter()
        .find(|entry| entry.job.as_ref() == Some(&a))
        .unwrap_or_else(|| panic!("缺少 doctor：{doctor:?}"));
    for needle in [
        a.job.as_ref(),
        "@1",
        "EAGAIN",
        "lease_apply",
        "Resource temporarily unavailable",
    ] {
        assert!(
            entry.detail.contains(needle),
            "doctor 缺 {needle}：{}",
            entry.detail
        );
    }
    assert!(!fixture.pending(&a) && fixture.archived(&a));
    assert!(fixture.lease(&a).is_some(), "租約保留到下次使用");
    assert!(
        doctor.iter().all(|entry| entry.job.as_ref() != Some(&b)),
        "B 本輪不準備：{doctor:?}"
    );
    assert_eq!(
        fixture.job(CLAIM_A, 1).r#ref,
        a,
        "同一 attempt，不消耗 retry"
    );

    let lease_uid = fixture.lease(&a);
    let second = StopLineProcessTree::new();
    fixture.tick(&second).unwrap();
    assert_eq!(second.spawn_count(), 2, "下一輪 A、B 都正常 launch");
    assert!(fixture.incidents().is_empty());
    assert_eq!(fixture.lease(&a), lease_uid, "重做沿用同一租約");
    assert!(fixture.lease(&b).is_some());
}

/// 決議 #96：重做時 lease_apply 因非 EAGAIN 的原因失敗（UID 有存活程序）→ 照舊記 lease_unsafe 事故並停派。
#[test]
fn m6_eagainlease_redo_failure_for_other_reason_records_lease_unsafe() {
    let fixture = Iso7::new(DeploymentKind::Container, &[CLAIM_A, CLAIM_B]);
    let _guards = fixture.guards();
    let a = fixture.job(CLAIM_A, 1).r#ref;

    thala_daemon::uid_lease::fail_next_lease_fork_for_test();
    let first = StopLineProcessTree::new();
    fixture.tick(&first).unwrap();
    assert!(fixture.incidents().is_empty());

    thala_daemon::uid_lease::test_set_live_pids(Some(vec![4_242]));
    let second = StopLineProcessTree::new();
    let doctor = fixture.tick(&second).unwrap();
    thala_daemon::uid_lease::test_set_live_pids(None);

    assert_eq!(second.spawn_count(), 0, "{doctor:?}");
    assert_refused_and_halted(&fixture, "redo", "launch_prepare", "lease_unsafe");
    assert!(fixture.incidents().iter().all(|incident| incident.1 == a));
}
