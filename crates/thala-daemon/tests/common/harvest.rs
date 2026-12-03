use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use super::TestRuntime;
use thala_daemon::config::DaemonConfig;
use thala_domain::agent::{BuildInputKind, BuildLocationFacts, ExecutedArtifact, GateRunnerKind};
use thala_domain::authorization::AgentModel;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};
use thala_domain::candidate::CandidateIdentity;
use thala_domain::decision::{Decision, DecisionKind};
use thala_domain::digest::Digest;
use thala_domain::ids::{
    BudgetId, BuildId, CommitId, DecisionId, JobId, LedgerEntryId, ReservationId, Seq,
};
use thala_domain::job::{
    InputManifest, Job, JobIsolation, JobRef, JobState, LaunchKind, LaunchRecord, ProcessTreeRef,
    RuntimeEnvelope, RuntimeRecord, Shell, TerminalRecord,
};
use thala_domain::persona::Persona;
use thala_domain::ship_candidate::{MergeStrategy, ShipCandidate, TargetTip};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_store::connection::StoreConnectionReceipt;
use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

pub struct CoreHarvestFixture {
    pub runtime: TestRuntime,
    pub config: DaemonConfig,
    pub connection: StoreConnectionReceipt,
    pub job: Job,
    runtime_instance_id: String,
    terminal_path: PathBuf,
}

impl CoreHarvestFixture {
    pub fn reviewer(job_name: &str) -> Self {
        Self::new(job_name, false, None, true, true, false, false, false)
    }

    pub fn reviewer_for_core_confirm4(job_name: &str) -> Self {
        Self::new(job_name, false, None, true, true, false, false, true)
    }

    #[cfg(unix)]
    pub fn reviewer_for_core_confirm4_root_store(job_name: &str) -> Self {
        Self::new_with_core_owned_store(job_name, false, None, true, true, false, false, true, true)
    }

    pub fn reviewer_without_expected_build(job_name: &str) -> Self {
        Self::new(job_name, false, None, false, true, false, false, false)
    }

    pub fn gate(job_name: &str) -> Self {
        Self::new(job_name, true, None, false, true, false, false, false)
    }

    pub fn unmeasured_gate(job_name: &str) -> Self {
        Self::new(job_name, true, None, true, true, false, false, false)
    }

    pub fn measured_gate(job_name: &str, runner: GateRunnerKind) -> Self {
        Self::new(
            job_name,
            true,
            Some(runner),
            true,
            true,
            false,
            false,
            false,
        )
    }

    pub fn non_current_reviewer(job_name: &str) -> Self {
        Self::new(job_name, false, None, true, false, false, false, false)
    }

    pub fn ship_candidate_gate(job_name: &str) -> Self {
        Self::new(
            job_name,
            true,
            Some(GateRunnerKind::CargoTest),
            true,
            true,
            true,
            false,
            true,
        )
    }

    pub fn ship_required_gate(job_name: &str) -> Self {
        Self::new(
            job_name,
            true,
            Some(GateRunnerKind::CargoTest),
            true,
            true,
            false,
            true,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)] // Fixture variants keep their setup explicit at call sites.
    fn new(
        job_name: &str,
        gate_job: bool,
        gate_runner: Option<GateRunnerKind>,
        has_expected_build: bool,
        current: bool,
        use_ship_candidate: bool,
        ship_required_gate: bool,
        core_confirm4: bool,
    ) -> Self {
        Self::new_with_core_owned_store(
            job_name,
            gate_job,
            gate_runner,
            has_expected_build,
            current,
            use_ship_candidate,
            ship_required_gate,
            core_confirm4,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)] // Fixture variants keep their setup explicit at call sites.
    fn new_with_core_owned_store(
        job_name: &str,
        gate_job: bool,
        gate_runner: Option<GateRunnerKind>,
        has_expected_build: bool,
        current: bool,
        use_ship_candidate: bool,
        ship_required_gate: bool,
        core_confirm4: bool,
        root_store: bool,
    ) -> Self {
        assert_safe_fixture_job_id(job_name);
        let runtime = if root_store {
            TestRuntime::new_root_mode().expect("root-mode harvest runtime")
        } else {
            TestRuntime::new().expect("isolated harvest runtime")
        };
        let mut config = super::daemon_config(&runtime).expect("injected daemon config");
        if !gate_job {
            if let Some(table) = config
                .harness_tables
                .iter_mut()
                .find(|table| table.harness == thala_domain::agent::HarnessKind::Claude)
            {
                table.skill_usage_reporting = true;
            }
        }
        let connection = if root_store {
            open_store_as_core(&runtime).expect("initialize fixture store as Core UID")
        } else {
            super::launch::open_test_store(&runtime).expect("open fixture store")
        };
        let runtime_instance_id = format!("ri-harvest-{job_name}");
        thala_store::write::record_runtime_instance(
            &connection,
            thala_domain::job::RuntimeInstanceSource::Injected,
            &runtime_instance_id,
            1_800_000_000,
        )
        .expect("record Core runtime instance");

        let mut facts = ClaimFactsBuilder::development_m3()
            .accepted_candidate(&format!("tree-{job_name}"), "T0")
            .build();
        if core_confirm4 {
            let head = thala_git::cli::GitCli::open(&runtime.repo_dir)
                .expect("open fixture repository")
                .head_commit(&runtime.repo_dir)
                .expect("read fixture HEAD")
                .expect("fixture repository has an initial commit");
            facts.merge_queue.current_tip = head.clone();
            facts
                .gate_sources
                .values_mut()
                .for_each(|source| *source = head.clone());
            if let Some(snapshot) = facts.snapshots.get(&SnapshotKind::GitTargetTip).cloned() {
                let SnapshotBody::GitTargetTip(mut tip) = snapshot.body else {
                    panic!("fixture target tip has the expected body");
                };
                tip.commit = head;
                facts.snapshots.insert(
                    SnapshotKind::GitTargetTip,
                    Snapshot::new(
                        SnapshotKind::GitTargetTip,
                        snapshot.observed_seq,
                        SnapshotBody::GitTargetTip(tip),
                    )
                    .expect("fixture Git target snapshot is valid"),
                );
            }
            if let Some(plan) = facts.plan.as_mut() {
                for stage in plan
                    .stages
                    .iter_mut()
                    .filter(|stage| stage.persona != Persona::Builder)
                {
                    stage.required_skill_names.clear();
                    stage.required_skill_digests.clear();
                }
            }
            facts.evidence.retain(|evidence| {
                !(evidence
                    .criteria
                    .iter()
                    .any(|criterion| criterion.as_ref() == "AC-2")
                    && matches!(
                        evidence.verdict,
                        thala_domain::evidence::EvidenceVerdict::Pass
                    ))
            });
        }
        if ship_required_gate {
            let gate = facts
                .gates
                .iter_mut()
                .find(|gate| gate.id.as_ref() == "unit")
                .expect("fixture unit gate");
            gate.ship_required = true;
            gate.implementation_paths.insert("src/lib.rs".to_owned());
        }
        let candidate = facts.candidates.first().expect("fixture candidate").clone();
        let ship_candidate = use_ship_candidate.then(|| {
            let ship = ShipCandidate::new(
                facts.claim.id.clone(),
                candidate.id.clone(),
                TargetTip {
                    repo: facts.claim.repo.clone(),
                    branch: facts.claim.target_branch.clone(),
                    commit: facts.merge_queue.current_tip.clone(),
                },
                MergeStrategy::MergeCommit,
                thala_domain::ids::TreeId::from(format!("integration-{job_name}")),
                None,
                Seq(facts.observed_seq.0.saturating_add(1)),
            );
            facts.ship_candidates.push(ship.clone());
            ship
        });
        let (stage, persona, model, kind) = if gate_job {
            let stage = facts
                .plan
                .as_ref()
                .expect("development plan")
                .stages
                .iter()
                .find(|stage| {
                    stage.id.as_ref()
                        == if use_ship_candidate {
                            "integration-gate"
                        } else {
                            "unit-gate"
                        }
                })
                .expect("fixture gate stage")
                .clone();
            let gate = facts
                .gates
                .iter()
                .find(|gate| {
                    gate.id.as_ref()
                        == if use_ship_candidate {
                            "integration"
                        } else {
                            "unit"
                        }
                })
                .expect("fixture gate definition");
            (
                stage,
                Persona::Reviewer,
                AgentModel::local_gate(),
                LaunchKind::Gate {
                    gate: gate.identity(),
                    command: "echo gate".into(),
                    required_environment: gate.required_environment.clone(),
                    runner: gate_runner,
                },
            )
        } else {
            let stage = facts
                .plan
                .as_ref()
                .expect("development plan")
                .stages
                .iter()
                .find(|stage| stage.persona == Persona::Reviewer)
                .expect("review stage")
                .clone();
            let model = facts
                .authorization
                .allowed_agent_models
                .iter()
                .find(|model| model.harness == "claude")
                .expect("reviewer model is authorized")
                .clone();
            (stage, Persona::Reviewer, model, LaunchKind::Harness)
        };
        let candidate_tree = match &candidate.identity {
            CandidateIdentity::Git { tree, .. } => tree.clone(),
            CandidateIdentity::Blob { .. } => panic!("fixture candidate is a Git candidate"),
        };
        let (build_input, tree) = match &ship_candidate {
            Some(ship) => (BuildInputKind::ShipCandidate, ship.result_tree.clone()),
            None => (BuildInputKind::CurrentCandidate, candidate_tree),
        };
        let job_ref = JobRef {
            job: JobId::from(job_name),
            attempt: 1,
        };
        let reservation = ReservationId::from(format!("reservation-{job_name}"));
        let input = InputManifest {
            skill_list_digest: facts
                .plan
                .as_ref()
                .expect("development plan")
                .skill_list_digest,
            required_skill_digests: stage.required_skill_digests.clone(),
            seed_inputs: BTreeMap::new(),
            // Production StageInput::ShipCandidate carries both its current source and ship.
            // Keeping both here catches harvest paths that incorrectly prefer the candidate.
            candidate_input: Some(candidate.id.clone()),
            ship_candidate_input: ship_candidate.as_ref().map(|ship| ship.id.clone()),
            memory_bundle: None,
            expected_build: has_expected_build.then(|| match &ship_candidate {
                Some(ship) => BuildId::of_integration_tree(&ship.result_tree),
                None => BuildId::of_candidate(&candidate.identity),
            }),
            child_inputs: BTreeMap::new(),
        };
        let stage_contract_digest = stage.contract_digest();
        let materialized_skills = facts
            .snapshots
            .get(&SnapshotKind::SkillList)
            .and_then(|snapshot| match &snapshot.body {
                SnapshotBody::SkillList(list) => Some(
                    list.entries
                        .iter()
                        .filter(|entry| stage.required_skill_digests.contains(&entry.digest))
                        .map(|entry| (entry.name.clone(), entry.digest))
                        .collect::<Vec<_>>(),
                ),
                _ => None,
            })
            .expect("fixture skill-list snapshot");
        let nonce = format!("nonce-{job_name}");
        let envelope = RuntimeEnvelope {
            runtime_instance_id: runtime_instance_id.clone(),
            pid: u64::from(std::process::id()),
            process_start_time: 1,
            process_group_id: u64::from(std::process::id()),
            nonce: nonce.clone(),
        };
        let job = Job {
            r#ref: job_ref.clone(),
            claim: facts.claim.id.clone(),
            stage: stage.id.clone(),
            persona,
            agent_model: model.clone(),
            shell: if cfg!(windows) {
                Shell::PowerShell
            } else {
                Shell::Bash
            },
            stage_contract_digest,
            input: input.clone(),
            reservation: reservation.clone(),
            generation: 1,
            state: JobState::Ready,
            last_runtime_envelope: None,
            current,
        };
        facts.jobs.push(job.clone());
        let budget = Budget::new(
            BudgetId::from(format!("budget-{job_name}")),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(10),
        )
        .expect("claim budget matches fixture claim");
        let budget_id = budget.id.clone();
        facts.budgets.push(budget);
        let budget = facts
            .budgets
            .iter()
            .find(|budget| budget.id == budget_id)
            .expect("new claim budget exists");
        let budget = budget.id.clone();
        let next_seq = facts
            .ledger
            .iter()
            .map(|entry| entry.seq.0)
            .max()
            .unwrap_or(facts.observed_seq.0)
            .saturating_add(1);
        facts.ledger.extend([
            LedgerEntry {
                id: LedgerEntryId::from(format!("{job_name}:estimate")),
                budget: budget.clone(),
                reservation: reservation.clone(),
                kind: LedgerKind::Estimate,
                amount: Units(1),
                job: None,
                settlement_key: None,
                seq: Seq(next_seq),
            },
            LedgerEntry {
                id: LedgerEntryId::from(format!("{job_name}:reserve")),
                budget,
                reservation,
                kind: LedgerKind::Reserve,
                amount: Units(1),
                job: None,
                settlement_key: None,
                seq: Seq(next_seq.saturating_add(1)),
            },
        ]);
        write_claim_facts_fixture(&connection, &facts).expect("persist harvested job fixture");
        let plan = facts.plan.as_ref().expect("development plan");
        let decision_id = DecisionId::from(format!("plan-adopt-{job_name}"));
        thala_store::write::insert_decision(
            &connection,
            &Decision {
                id: decision_id.clone(),
                claim: Some(facts.claim.id.clone()),
                kind: DecisionKind::PlanAdopted {
                    plan: plan.id.clone(),
                    revision: plan.revision,
                    plan_review: None,
                },
                seq: Seq(next_seq.saturating_add(2)),
            },
        )
        .expect("insert fixture plan adoption decision");
        thala_store::write::adopt_plan(&connection, &plan.id, plan.revision, &decision_id, &|_| {
            true
        })
        .expect("adopt fixture plan for Core dispatch");
        thala_store::write::launch_job(&connection, &job.r#ref, &envelope, 1_800_000_000)
            .expect("persist job runtime envelope");

        let launch = LaunchRecord {
            format_version: 1,
            job: job_ref.clone(),
            claim: job.claim.clone(),
            stage: job.stage.clone(),
            persona,
            kind,
            agent_model: model.clone(),
            shell: job.shell,
            // The wrapper resolves the shell program on a minimal child PATH, and it rejects a
            // launch whose toolchain or skill paths cannot be canonicalized (Windows). Both values
            // are therefore absolute, as the production launch writes them.
            shell_program: if cfg!(windows) {
                super::find_executable("pwsh")
                    .unwrap_or_else(|| PathBuf::from("pwsh"))
                    .to_string_lossy()
                    .into_owned()
            } else {
                "bash".into()
            },
            stage_contract_digest,
            input_manifest_digest: input.digest(),
            skill_list_digest: input.skill_list_digest,
            materialized_skills: materialized_skills.clone(),
            skill_mount: runtime
                .root
                .path()
                .join("skills")
                .to_string_lossy()
                .into_owned(),
            runtime_instance_id: runtime_instance_id.clone(),
            nonce: nonce.clone(),
            isolation: JobIsolation::SameUidOptIn,
            worktree_path: None,
            job_home: runtime
                .root
                .path()
                .join("job-home")
                .to_string_lossy()
                .into_owned(),
            argv: Vec::new(),
            env: BTreeMap::new(),
            uid_gid: None,
            timeout_secs: 60,
            launch_commit: Some(CommitId::from("launch-commit")),
            worktrees_before: BTreeSet::new(),
            seed_digests: BTreeMap::new(),
            checkout_baseline_digest: None,
            build_input: has_expected_build.then_some(build_input),
        };
        let runtime_record = RuntimeRecord {
            format_version: 1,
            job: job_ref.clone(),
            envelope: envelope.clone(),
            resolved_agent_model: model.clone(),
            process_tree: ProcessTreeRef::ProcessGroup {
                pgid: u64::from(std::process::id()),
            },
            isolation: JobIsolation::SameUidOptIn,
            launched_unix: 1_800_000_000,
        };
        let build_location = BuildLocationFacts {
            input: build_input,
            gate_job,
            mutating_job: false,
            measured_with_isolated_git: true,
            cwd_in_worktree: true,
            worktree_fresh_at_launch: true,
            tracked_matches_baseline: true,
            runner: gate_runner,
            executed_artifacts: gate_runner.map(|runner| {
                vec![ExecutedArtifact {
                    path: match runner {
                        GateRunnerKind::CargoTest => "target/debug/deps/fixture-test".into(),
                        GateRunnerKind::WorktreeExec => "target/debug/fixture-test".into(),
                    },
                    digest: Digest::of(&format!("{job_name}-artifact")),
                    unchanged_after_run: true,
                }]
            }),
            gate_build_succeeded: matches!(gate_runner, Some(GateRunnerKind::CargoTest))
                .then_some(true),
            artifacts_verified: gate_runner.map(|_| true),
            launch_tree: Some(tree.clone()),
            head_tree: Some(tree),
        };
        let terminal = TerminalRecord {
            format_version: 1,
            job: job_ref,
            runtime_instance_id,
            nonce,
            exit_code: Some(0),
            timed_out: false,
            stragglers_killed: 0,
            rate_limit_retry_after_secs: None,
            quota_windows: Vec::new(),
            observed_agent_model: (!gate_job).then_some(model),
            payload: Some(serde_json::json!({"findings": []})),
            failure_markers: BTreeSet::new(),
            used_skills: materialized_skills.clone(),
            skill_usage_reported: !gate_job,
            skills_after: materialized_skills,
            build_location: has_expected_build.then_some(build_location),
            workspace_check: None,
        };
        let runtime_dir = Path::new(&config.paths.runtime_root)
            .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
        fs::create_dir_all(&runtime_dir).expect("create wrapper runtime directory");
        thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("launch.json"), &launch)
            .expect("write wrapper launch record");
        thala_daemon::envelope_io::write_json_atomic(
            runtime_dir.join("runtime.json"),
            &runtime_record,
        )
        .expect("write wrapper runtime record");
        let terminal_path = runtime_dir.join("terminal.json");
        thala_daemon::envelope_io::write_json_atomic(&terminal_path, &terminal)
            .expect("write wrapper terminal record");

        Self {
            runtime,
            config,
            connection,
            job,
            runtime_instance_id: format!("ri-harvest-{job_name}"),
            terminal_path,
        }
    }

    pub fn update_terminal(&self, update: impl FnOnce(&mut TerminalRecord)) {
        let mut terminal: TerminalRecord =
            thala_daemon::envelope_io::read_json(&self.terminal_path)
                .expect("read synthetic wrapper terminal");
        update(&mut terminal);
        thala_daemon::envelope_io::write_json_atomic(&self.terminal_path, &terminal)
            .expect("update synthetic wrapper terminal");
    }

    pub fn remove_terminal(&self) {
        fs::remove_file(&self.terminal_path).expect("remove terminal to model an unconfirmed job");
    }

    pub fn collect_with_real_core(&self) {
        let mut core =
            super::core_loop::spawn_core(&self.runtime, &self.config, &self.runtime_instance_id)
                .expect("spawn real Core without daemon");
        core.wait_for_runtime_identity()
            .expect("Core publishes identity");
        let state_dir = PathBuf::from(&self.config.paths.state_dir);
        self.wait_for_core(
            "collect wrapper terminal",
            &state_dir,
            &|| core.stderr_diagnostics(),
            &|| self.terminal_collected(),
            &mut || -> Option<String> { None },
        )
        .unwrap_or_else(|message| panic!("{message}"));
        core.request_stop().expect("stop Core");
        assert!(core.wait().expect("wait for Core").success());
    }

    pub fn collect_with_real_core_capturing_stderr(&self) -> String {
        self.collect_with_real_core_as(None)
    }

    /// Like [`Self::collect_with_real_core_capturing_stderr`], but Core runs as `run_as` (uid, gid)
    /// with supplementary groups cleared. Used by root-only fixtures that need a non-root Core.
    pub fn collect_with_real_core_as(&self, run_as: Option<(u32, u32)>) -> String {
        super::initialize_test_store(&self.config)
            .expect("initialize isolated test store before starting Core");
        let config_path = self
            .runtime
            .root
            .path()
            .join("core-harvest-test-config.json");
        fs::write(
            &config_path,
            serde_json::to_vec(&self.config).expect("serialize Core config"),
        )
        .expect("write isolated Core config");
        // Core's stderr goes to a file (not a pipe) so the wait can observe its growth as progress.
        let stderr_path = self.runtime.root.path().join("core-harvest-stderr.log");
        let stderr_file = fs::File::create(&stderr_path).expect("create Core stderr capture");
        let mut command = Command::new(env!("CARGO_BIN_EXE_thala-core"));
        command
            .args([
                "--config",
                &config_path.to_string_lossy(),
                "--isolation",
                "same_uid_opt_in",
                "--runtime-instance",
                &self.runtime_instance_id,
            ])
            .env_clear()
            .envs(&self.config.inherited_env)
            .env("THALA_CONFIG", &config_path)
            .current_dir(self.runtime.root.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(stderr_file));
        // Core runs `git --version` at startup; see `core_loop::spawn_core` for the Windows PATH rule.
        super::add_git_to_command_path(&mut command);
        #[cfg(unix)]
        if let Some((uid, gid)) = run_as {
            thala_daemon::platform::unix::apply_container_job_credentials(&mut command, uid, gid);
        }
        #[cfg(not(unix))]
        let _ = run_as;
        let mut child = command
            .spawn()
            .expect("spawn real Core with captured diagnostics");
        // 容器部署的 Core 讀不到 worktree：harvest 前摘要由 root daemon 答覆（rv5 #2）。測試以同進程的執行緒扮演。
        let _responder = (self.config.deployment
            == thala_daemon::config::DeploymentKind::Container)
            .then(|| DigestResponder::spawn(&self.config, &self.job.r#ref));
        let state_dir = PathBuf::from(&self.config.paths.state_dir);
        let identity_path = state_dir.join("core-runtime.json");
        let stderr_text = || fs::read_to_string(&stderr_path).unwrap_or_default();
        self.wait_for_core(
            "publish runtime identity",
            &state_dir,
            &stderr_text,
            &|| identity_path.is_file(),
            &mut || {
                child.try_wait().expect("probe Core startup").map(|status| {
                    format!(
                        "Core exited before publishing identity: {status}\nCore stderr:\n{}",
                        stderr_text()
                    )
                })
            },
        )
        .unwrap_or_else(|message| panic!("{message}"));
        self.wait_for_core(
            "collect wrapper terminal",
            &state_dir,
            &stderr_text,
            &|| self.terminal_collected(),
            &mut || -> Option<String> { None },
        )
        .unwrap_or_else(|message| panic!("{message}"));
        #[cfg(windows)]
        fs::write(state_dir.join("core-stop"), b"stop").expect("request Core shutdown");
        #[cfg(unix)]
        {
            let status = Command::new("kill")
                .args(["-TERM", &child.id().to_string()])
                .status()
                .expect("send SIGTERM to Core");
            assert!(status.success(), "SIGTERM to Core failed: {status}");
        }
        let status = child.wait().expect("wait for Core shutdown");
        assert!(status.success(), "Core shutdown failed: {status}");
        fs::read_to_string(&stderr_path).expect("Core diagnostics are UTF-8")
    }

    fn terminal_collected(&self) -> bool {
        self.connection
            .query_row(
                "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![self.job.r#ref.job.as_ref(), self.job.r#ref.attempt],
                |row| row.get::<_, bool>(0),
            )
            .expect("read terminal collection state")
    }

    /// Progress-based wait for a real Core. It fails only after `CORE_WAIT_STALL_LIMIT` without any
    /// observed progress (see `CoreObservation`), or after `CORE_WAIT_TOTAL_LIMIT` overall. `exited`
    /// returns a full failure message once Core has already exited; it is checked after `ready`.
    fn wait_for_core(
        &self,
        goal: &str,
        state_dir: &Path,
        stderr_text: &dyn Fn() -> String,
        ready: &dyn Fn() -> bool,
        exited: &mut dyn FnMut() -> Option<String>,
    ) -> Result<(), String> {
        let started = Instant::now();
        let mut last_progress = Instant::now();
        let mut latest = self.observe_core(state_dir, stderr_text);
        loop {
            if ready() {
                return Ok(());
            }
            if let Some(message) = exited() {
                return Err(message);
            }
            let now = self.observe_core(state_dir, stderr_text);
            if now != latest {
                last_progress = Instant::now();
            }
            latest = now;
            let stalled = last_progress.elapsed() >= CORE_WAIT_STALL_LIMIT;
            let overall = started.elapsed() >= CORE_WAIT_TOTAL_LIMIT;
            if stalled || overall {
                let reason = if stalled {
                    format!("no progress for {CORE_WAIT_STALL_LIMIT:?}")
                } else {
                    format!("still waiting after {CORE_WAIT_TOTAL_LIMIT:?}")
                };
                return Err(format!(
                    "Core did not {goal} ({reason})\nlast observed: {}\nCore stderr tail:\n{}",
                    latest.describe(),
                    tail_lines(&stderr_text(), 40)
                ));
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn observe_core(&self, state_dir: &Path, stderr_text: &dyn Fn() -> String) -> CoreObservation {
        CoreObservation {
            tick_modified: fs::metadata(state_dir.join("core-tick.json"))
                .and_then(|meta| meta.modified())
                .ok(),
            facts_next: self
                .connection
                .query_row(
                    "SELECT next FROM sequence WHERE name = 'facts'",
                    rusqlite::params![],
                    |row| row.get::<_, i64>(0),
                )
                .ok(),
            job_results: self
                .connection
                .query_row(
                    "SELECT count(*) FROM job_results",
                    rusqlite::params![],
                    |row| row.get::<_, i64>(0),
                )
                .ok(),
            job_row: self
                .connection
                .query_row(
                    "SELECT state, terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                    rusqlite::params![self.job.r#ref.job.as_ref(), self.job.r#ref.attempt],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)),
                )
                .ok(),
            stderr_len: stderr_text().len(),
        }
    }

    pub fn result(&self) -> thala_domain::job::JobResult {
        thala_store::facts::load_job_results(&self.connection, &self.job.claim)
            .expect("load harvested job results")
            .into_iter()
            .find(|result| result.binding.job == self.job.r#ref)
            .expect("harvested result exists")
    }

    pub fn evidence(&self) -> Option<thala_domain::evidence::Evidence> {
        thala_store::facts::load_claim_facts(&self.connection, &self.job.claim)
            .expect("load harvested claim facts")
            .evidence
            .into_iter()
            .find(|evidence| evidence.origin == self.job.r#ref)
    }
}

/// Without any observed progress for this long, a real-Core wait has failed.
const CORE_WAIT_STALL_LIMIT: Duration = Duration::from_secs(30);
/// Hard cap on a real-Core wait, whatever progress Core shows.
const CORE_WAIT_TOTAL_LIMIT: Duration = Duration::from_secs(120);

/// Everything `wait_for_core` treats as progress, plus what a timeout message reports.
#[derive(Debug, PartialEq, Eq)]
struct CoreObservation {
    tick_modified: Option<SystemTime>,
    facts_next: Option<i64>,
    job_results: Option<i64>,
    job_row: Option<(String, bool)>,
    stderr_len: usize,
}

impl CoreObservation {
    fn describe(&self) -> String {
        let job = match &self.job_row {
            Some((state, collected)) => format!("state={state} collected={collected}"),
            None => "unreadable".to_owned(),
        };
        let tick = match self.tick_modified.and_then(|time| time.elapsed().ok()) {
            Some(age) => format!("written {age:?} ago"),
            None => "missing".to_owned(),
        };
        format!(
            "jobs row: {job}; store sequence facts next={:?}; job_results rows={:?}; core-tick.json {tick}; Core stderr {} bytes",
            self.facts_next, self.job_results, self.stderr_len
        )
    }
}

fn tail_lines(text: &str, count: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(count)..].join("\n")
}

fn open_store_as_core(runtime: &TestRuntime) -> std::io::Result<StoreConnectionReceipt> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let root = runtime.root.path();
        fs::set_permissions(root, fs::Permissions::from_mode(0o711))?;
        let state = Path::new(&runtime.paths.state_dir);
        thala_daemon::platform::unix::set_owner(state, super::TEST_CORE_UID, super::TEST_CORE_GID)?;
        let database = PathBuf::from(&runtime.paths.state_db);
        thala_daemon::platform::unix::run_as_uid(
            super::TEST_CORE_UID,
            super::TEST_CORE_GID,
            move || {
                thala_store::connection::open_path(&database)
                    .map(drop)
                    .map_err(std::io::Error::other)
            },
        )?;
        super::launch::open_test_store(runtime)
    }
    #[cfg(not(unix))]
    {
        let _ = runtime;
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "Core-owned store fixture is Unix-only",
        ))
    }
}

fn assert_safe_fixture_job_id(value: &str) {
    assert!(!value.is_empty() && value.len() <= 128);
    assert!(!value.starts_with('.'));
    assert!(value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte)));
}

/// 測試用的 root daemon 替身：週期性對該 job 尚待答覆的 harvest 前摘要請求重新計算並答覆（與 `uid_lease::tick` 同函式）。
pub struct DigestResponder {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl DigestResponder {
    pub fn spawn(config: &DaemonConfig, job: &thala_domain::job::JobRef) -> Self {
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = stop.clone();
        let (config, job) = (config.clone(), job.clone());
        let handle = thread::spawn(move || {
            let Ok(connection) =
                thala_store::connection::open_path(Path::new(&config.paths.state_db))
            else {
                return;
            };
            while !flag.load(std::sync::atomic::Ordering::SeqCst) {
                thala_daemon::uid_lease::answer_harvest_digest_requests(&connection, &config, &job);
                thread::sleep(Duration::from_millis(20));
            }
        });
        Self {
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for DigestResponder {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}
