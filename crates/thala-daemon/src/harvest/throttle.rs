//! M5 WP9：provider 429 限流事件記錄（規格 §9.7、§13.1、§13.2 WP9）。

use std::collections::BTreeSet;
use std::io;
use std::path::Path;

use thala_domain::agent::FailureMarker;
use thala_domain::job::{FailureClass, JobOutcome, LaunchKind, LaunchRecord};
use thala_domain::trial::ProviderThrottleRecord;
use thala_store::connection::Connection;

use crate::config::DaemonConfig;

/// 在 harvest 交易提交後記錄 provider 限流事件（F-THR1）。
///
/// 僅當 launch.kind 為 Harness、outcome 為 Failed(RateLimited) 且有 RateLimited marker 時，
/// 以 provider_of 求 ProviderKind（None 則不寫、不報錯），寫一列 ProviderThrottleRecord。
/// 寫入失敗不得讓 harvest 失敗（記到 core.log）。
pub(super) fn record_throttle_after_harvest(
    connection: &Connection,
    config: &DaemonConfig,
    launch: &LaunchRecord,
    outcome: &JobOutcome,
    terminal_markers: &BTreeSet<FailureMarker>,
    retry_after_secs: Option<u64>,
    now: u64,
) -> io::Result<()> {
    if !matches!(launch.kind, LaunchKind::Harness) {
        return Ok(());
    }
    if !matches!(outcome, JobOutcome::Failed(FailureClass::RateLimited)) {
        return Ok(());
    }
    if !terminal_markers.contains(&FailureMarker::RateLimited) {
        return Ok(());
    }
    let Some(provider) =
        thala_domain::measurement::provider_of(&launch.agent_model, &config.api_profiles)
    else {
        return Ok(());
    };

    let record = ProviderThrottleRecord {
        id: String::new(),
        provider,
        observed_unix: now,
        retry_after_secs: retry_after_secs.map(|s| s.min(u32::MAX as u64) as u32),
        job: Some(launch.job.clone()),
    };

    if let Err(error) = thala_store::write::record_provider_throttle(connection, &record) {
        let _ = (|| -> io::Result<()> {
            use std::io::Write;
            let path = Path::new(&config.paths.state_dir).join("core.log");
            crate::retention::rotate_log_file(&path, config.log_file_max_bytes)?;
            let mut log = crate::envelope_io::append_log(path)?;
            writeln!(
                log,
                "provider 限流事件寫入失敗：{}@{}: {error}",
                launch.job.job, launch.job.attempt
            )
        })();
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    use thala_domain::agent::{ApiEndpointKind, ApiProfileRecord};
    use thala_domain::authorization::AgentModel;
    use thala_domain::budget::{BudgetUnitKind, Units};
    use thala_domain::ids::JobId;
    use thala_domain::job::{JobIsolation, JobRef, Shell};
    use thala_domain::persona::Persona;
    use thala_domain::trial::ProviderKind;

    #[cfg(unix)]
    use std::fs;
    #[cfg(unix)]
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind};
    #[cfg(unix)]
    use thala_domain::ids::{BudgetId, LedgerEntryId, ReservationId, Seq};
    #[cfg(unix)]
    use thala_domain::job::{
        InputManifest, Job, JobState, ProcessTreeRef, RuntimeEnvelope, TerminalRecord,
    };
    #[cfg(unix)]
    use thala_domain::plan::Stage;
    #[cfg(unix)]
    use thala_store::write::DispatchRecord;

    #[cfg(unix)]
    #[allow(clippy::too_many_arguments)]
    fn run_and_harvest_job(
        root: &Path,
        connection: &Connection,
        config: &DaemonConfig,
        budget: &Budget,
        claim_id: &thala_domain::ids::ClaimId,
        stage: &Stage,
        skill_list_digest: thala_domain::digest::Digest,
        model: &AgentModel,
        job_id: &str,
        failure_markers: BTreeSet<FailureMarker>,
        rate_limit_retry_after_secs: Option<u64>,
        now: u64,
    ) {
        let job = Job {
            r#ref: JobRef {
                job: JobId::from(job_id),
                attempt: 1,
            },
            claim: claim_id.clone(),
            stage: stage.id.clone(),
            persona: stage.persona,
            agent_model: model.clone(),
            shell: Shell::Bash,
            stage_contract_digest: stage.contract_digest(),
            input: InputManifest {
                skill_list_digest,
                required_skill_digests: BTreeSet::new(),
                seed_inputs: BTreeMap::new(),
                candidate_input: None,
                ship_candidate_input: None,
                memory_bundle: None,
                expected_build: None,
            },
            reservation: ReservationId::from(format!("res-{job_id}")),
            generation: 0,
            state: JobState::Ready,
            last_runtime_envelope: None,
            current: true,
        };
        let ledger = |id: &str, kind| LedgerEntry {
            id: LedgerEntryId::from(id),
            budget: budget.id.clone(),
            reservation: job.reservation.clone(),
            kind,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(0),
        };
        let record = DispatchRecord {
            job: job.clone(),
            estimate: ledger(&format!("est-{job_id}"), LedgerKind::Estimate),
            reserve: ledger(&format!("rsv-{job_id}"), LedgerKind::Reserve),
        };
        assert_eq!(
            thala_store::write::dispatch_job_with_api_budget(
                connection,
                &record,
                8,
                1000,
                Some("p"),
                Some(Units(10)),
            )
            .unwrap(),
            thala_store::write::DispatchOutcome::Dispatched
        );
        let envelope = RuntimeEnvelope {
            runtime_instance_id: format!("ri-{job_id}"),
            pid: 99999999,
            process_start_time: 1,
            process_group_id: 99999999,
            nonce: format!("nonce-{job_id}"),
        };
        connection
            .execute(
                "UPDATE jobs SET state = 'launched', runtime_instance_id = ?1, pid = ?2,
                 process_start_time = ?3, process_group_id = ?4, nonce = ?5, launched_unix = 1000
                 WHERE job_id = ?6 AND attempt = ?7",
                rusqlite::params![
                    envelope.runtime_instance_id,
                    envelope.pid,
                    envelope.process_start_time,
                    envelope.process_group_id,
                    envelope.nonce,
                    job.r#ref.job.as_ref(),
                    job.r#ref.attempt,
                ],
            )
            .unwrap();
        let claim_bind = LedgerEntry {
            id: LedgerEntryId::from(format!("{}:{}:bind", job.r#ref.job, job.r#ref.attempt)),
            budget: budget.id.clone(),
            reservation: job.reservation.clone(),
            kind: LedgerKind::Bind,
            amount: Units(0),
            job: Some(job.r#ref.clone()),
            settlement_key: None,
            seq: Seq(1001),
        };
        thala_store::write::insert_ledger_entry(connection, &claim_bind).unwrap();
        // api 預算預留的綁定：與 launch 階段對 api reservation 做的 Bind 同形。
        // harvest 收取時要求 api reservation 的最後一筆 ledger 為 Bind／Usage。
        let api_reservation_id = format!("api:{}:{}", job.r#ref.job, job.r#ref.attempt);
        let next_seq: i64 = connection
            .query_row(
                "SELECT coalesce(max(seq), -1) + 1 FROM budget_ledger WHERE reservation_id = ?1",
                rusqlite::params![api_reservation_id],
                |row| row.get(0),
            )
            .unwrap();
        let api_bind = LedgerEntry {
            id: LedgerEntryId::from(format!("{}:{}:api-bind", job.r#ref.job, job.r#ref.attempt)),
            budget: BudgetId::from("api:pi:p:v1"),
            reservation: ReservationId::from(api_reservation_id),
            kind: LedgerKind::Bind,
            amount: Units(0),
            job: Some(job.r#ref.clone()),
            settlement_key: None,
            seq: Seq(next_seq as u64),
        };
        thala_store::write::insert_ledger_entry(connection, &api_bind).unwrap();
        connection
            .execute(
                "INSERT INTO process_tree_exits(job_id, attempt, runtime_instance_id, origin, reason, observed_seq)
                 VALUES (?1, ?2, ?3, 'daemon', 'tree_exited', 1)",
                rusqlite::params![
                    job.r#ref.job.as_ref(),
                    job.r#ref.attempt,
                    envelope.runtime_instance_id,
                ],
            )
            .unwrap();

        let job_dir = root.join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
        fs::create_dir_all(&job_dir).unwrap();
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        let launch = LaunchRecord {
            format_version: 1,
            job: job.r#ref.clone(),
            claim: job.claim.clone(),
            stage: job.stage.clone(),
            persona: job.persona,
            kind: LaunchKind::Harness,
            agent_model: model.clone(),
            shell: Shell::Bash,
            shell_program: "bash".into(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            skill_list_digest: job.input.skill_list_digest,
            materialized_skills: vec![],
            skill_mount: home.to_string_lossy().into(),
            runtime_instance_id: envelope.runtime_instance_id.clone(),
            nonce: envelope.nonce.clone(),
            isolation: JobIsolation::UidSeparated,
            worktree_path: None,
            job_home: home.to_string_lossy().into(),
            argv: vec![],
            env: BTreeMap::new(),
            uid_gid: None,
            timeout_secs: 60,
            launch_commit: None,
            worktrees_before: BTreeSet::new(),
            seed_digests: BTreeMap::new(),
            checkout_baseline_digest: None,
            build_input: None,
        };
        let runtime = thala_domain::job::RuntimeRecord {
            format_version: 1,
            job: job.r#ref.clone(),
            envelope: envelope.clone(),
            resolved_agent_model: job.agent_model.clone(),
            process_tree: ProcessTreeRef::ProcessGroup {
                pgid: envelope.process_group_id,
            },
            isolation: JobIsolation::UidSeparated,
            launched_unix: 1000,
        };
        crate::envelope_io::write_json_atomic(job_dir.join("launch.json"), &launch).unwrap();
        crate::envelope_io::write_json_atomic(job_dir.join("runtime.json"), &runtime).unwrap();

        let terminal = TerminalRecord {
            format_version: 1,
            job: job.r#ref.clone(),
            runtime_instance_id: envelope.runtime_instance_id.clone(),
            nonce: envelope.nonce.clone(),
            exit_code: Some(1),
            timed_out: false,
            stragglers_killed: 0,
            rate_limit_retry_after_secs,
            quota_windows: vec![],
            observed_agent_model: Some(model.clone()),
            payload: None,
            failure_markers,
            used_skills: vec![],
            skill_usage_reported: false,
            skills_after: vec![],
            build_location: None,
            workspace_check: None,
        };
        crate::envelope_io::write_json_atomic(job_dir.join("terminal.json"), &terminal).unwrap();

        let git = thala_git::cli::GitCli::open(root).unwrap();
        let process = crate::platform::unix::process_tree_port(BTreeMap::new());
        super::super::harvest_job(
            connection,
            config,
            &envelope.runtime_instance_id,
            &git,
            &process,
            &job,
            now,
        )
        .unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn m5_thr1_429_classified_rate_limited_not_failed_not_intervention() {
        let root = tempfile::tempdir().unwrap();
        let git_config = root.path().join("gitconfig");
        fs::write(&git_config, b"").unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "thala@example.invalid"][..],
            &["config", "user.name", "thala"][..],
        ] {
            assert!(std::process::Command::new("git")
                .env_clear()
                .env("HOME", root.path())
                .env("GIT_CONFIG_GLOBAL", &git_config)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .current_dir(root.path())
                .args(args)
                .status()
                .unwrap()
                .success());
        }
        fs::write(root.path().join("README"), b"seed\n").unwrap();
        for args in [&["add", "README"][..], &["commit", "-q", "-m", "seed"][..]] {
            assert!(std::process::Command::new("git")
                .env_clear()
                .env("HOME", root.path())
                .env("GIT_CONFIG_GLOBAL", &git_config)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .current_dir(root.path())
                .args(args)
                .status()
                .unwrap()
                .success());
        }

        let db_path = root.path().join("state.db");
        let connection = thala_store::connection::open_path(&db_path).unwrap();
        let mut facts = thala_testkit::builders::ClaimFactsBuilder::new("claim-thr1").build();
        let model = AgentModel {
            harness: "pi".into(),
            model: "gemini-4-argon".into(),
        };
        facts.authorization.allowed_agent_models.push(model.clone());
        facts.authorization.max_concurrent_jobs_per_subscription = 3;
        facts.authorization.max_concurrent_jobs_global = 8;
        facts.authorization.api_fallback =
            thala_domain::authorization::ApiFallback::AllowedAfterSubscriptions;
        thala_testkit::builders::write_claim_facts_fixture(&connection, &facts).unwrap();

        let budget = Budget::new(
            BudgetId::from("thr1-claim-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .unwrap();
        thala_store::write::insert_budget(&connection, &budget).unwrap();
        thala_store::write::insert_budget(
            &connection,
            &Budget::new(
                BudgetId::from("api:pi:p:v1"),
                BudgetScope::Api,
                BudgetOwner::Api {
                    provider: "pi:p".into(),
                },
                Units(200),
            )
            .unwrap(),
        )
        .unwrap();

        let api_profiles = vec![ApiProfileRecord {
            profile: "p".into(),
            endpoint: ApiEndpointKind::GoogleVertex,
            base_url: "https://example.invalid".into(),
            models: vec!["gemini-4-argon".into()],
            key_file: "pi/p".into(),
            unit_kind: BudgetUnitKind::KiloTokens,
            reserve_units_per_job: Units(10),
            budget_version: 1,
            provider_env: BTreeMap::new(),
        }];
        let mut config: DaemonConfig = serde_json::from_value(serde_json::json!({
            "paths": {
                "state_dir": root.path(),
                "state_db": db_path,
                "runtime_root": root.path(),
                "worktree_root": root.path(),
                "isolation_root": root.path(),
                "job_home_root": root.path(),
                "skill_mount_root": root.path(),
                "skills_root": root.path(),
                "skill_cache_root": root.path(),
                "credential_source_home": root.path(),
                "monitor_endpoint": root.path().join("monitor.sock"),
            },
            "repo_dir": root.path(),
            "harness_tables": [],
            "persona_uids": {},
            "core_uid": null,
            "same_uid_execution_enabled": true,
            "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 3600,
            "job_timeout_secs": {},
            "gate_timeout_secs": 1,
            "straggler_grace_secs": 1,
            "kill_grace_secs": 1,
            "retention_secs": 1,
            "tick_interval_ms": 1,
            "worktree_capacity": 8,
            "job_git_identity": ["test", "test@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {},
            "toolchain_executables": {},
        }))
        .unwrap();
        config.api_profiles = api_profiles;

        let stage = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.persona == Persona::Reviewer)
            .unwrap();

        let skill_list_digest = facts.plan.as_ref().unwrap().skill_list_digest;
        // 1. 429 限流 job
        let mut markers_429 = BTreeSet::new();
        markers_429.insert(FailureMarker::RateLimited);
        let now = 2000;
        run_and_harvest_job(
            root.path(),
            &connection,
            &config,
            &budget,
            &facts.claim.id,
            stage,
            skill_list_digest,
            &model,
            "job-thr-429",
            markers_429,
            Some(120),
            now,
        );

        let stored_result = connection
            .query_row(
                "SELECT failure_class, acceptance FROM job_results WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params!["job-thr-429", 1],
                |row| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, Option<String>>(1)?)),
            )
            .unwrap();
        assert_eq!(stored_result.0.as_deref(), Some("rate_limited"));

        let intervention_count: i64 = connection
            .query_row("SELECT count(*) FROM interventions", [], |row| row.get(0))
            .unwrap();
        assert_eq!(
            intervention_count, 0,
            "429 rate limit must not record intervention"
        );

        let events = thala_store::facts::load_provider_throttle_events(&connection).unwrap();
        assert_eq!(
            events.len(),
            1,
            "provider_throttle_events must have exactly 1 row"
        );
        assert_eq!(events[0].provider, ProviderKind::GoogleVertex);
        assert_eq!(events[0].retry_after_secs, Some(120));
        assert_eq!(
            events[0].job,
            Some(JobRef {
                job: JobId::from("job-thr-429"),
                attempt: 1,
            })
        );
        assert_eq!(events[0].observed_unix, now);

        // 2. 反例：非 429 失敗不寫事件
        let mut markers_other = BTreeSet::new();
        markers_other.insert(FailureMarker::OutputUnparseable);
        run_and_harvest_job(
            root.path(),
            &connection,
            &config,
            &budget,
            &facts.claim.id,
            stage,
            skill_list_digest,
            &model,
            "job-thr-other",
            markers_other,
            None,
            now + 10,
        );

        let events_after = thala_store::facts::load_provider_throttle_events(&connection).unwrap();
        assert_eq!(
            events_after.len(),
            1,
            "non-429 failure must not insert provider throttle events"
        );
        let intervention_count_after: i64 = connection
            .query_row("SELECT count(*) FROM interventions", [], |row| row.get(0))
            .unwrap();
        assert_eq!(intervention_count_after, 0);
    }

    #[test]
    fn test_record_throttle_conditions() {
        let temp = tempfile::tempdir().unwrap();
        let db_path = temp.path().join("state.db");
        let connection = thala_store::connection::open_path(&db_path).unwrap();

        let mut config: DaemonConfig = serde_json::from_value(serde_json::json!({
            "paths": {
                "state_dir": temp.path(),
                "state_db": db_path,
                "runtime_root": temp.path(),
                "worktree_root": temp.path(),
                "isolation_root": temp.path(),
                "job_home_root": temp.path(),
                "skill_mount_root": temp.path(),
                "skills_root": temp.path(),
                "skill_cache_root": temp.path(),
                "credential_source_home": temp.path(),
                "monitor_endpoint": temp.path().join("monitor.sock"),
            },
            "repo_dir": temp.path(),
            "harness_tables": [],
            "persona_uids": {},
            "core_uid": null,
            "same_uid_execution_enabled": true,
            "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 3600,
            "job_timeout_secs": {},
            "gate_timeout_secs": 1,
            "straggler_grace_secs": 1,
            "kill_grace_secs": 1,
            "retention_secs": 1,
            "tick_interval_ms": 1,
            "worktree_capacity": 8,
            "job_git_identity": ["test", "test@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {},
            "toolchain_executables": {},
        }))
        .unwrap();
        config.api_profiles = vec![ApiProfileRecord {
            profile: "p".into(),
            endpoint: ApiEndpointKind::GoogleVertex,
            base_url: "https://example.invalid".into(),
            models: vec!["gemini-4-argon".into()],
            key_file: "pi/p".into(),
            unit_kind: BudgetUnitKind::KiloTokens,
            reserve_units_per_job: Units(10),
            budget_version: 1,
            provider_env: BTreeMap::new(),
        }];

        let mut launch = LaunchRecord {
            format_version: 1,
            job: JobRef {
                job: JobId::from("job-cond"),
                attempt: 1,
            },
            claim: thala_domain::ids::ClaimId::from("claim-cond"),
            stage: thala_domain::ids::StageId::from("stage-1"),
            persona: Persona::Reviewer,
            kind: LaunchKind::Harness,
            agent_model: AgentModel {
                harness: "pi".into(),
                model: "gemini-4-argon".into(),
            },
            shell: Shell::Bash,
            shell_program: "bash".into(),
            stage_contract_digest: thala_domain::digest::Digest::of(&"contract"),
            input_manifest_digest: thala_domain::digest::Digest::of(&"manifest"),
            skill_list_digest: thala_domain::digest::Digest::of(&"skills"),
            materialized_skills: vec![],
            skill_mount: "mount".into(),
            runtime_instance_id: "ri-1".into(),
            nonce: "nonce".into(),
            isolation: JobIsolation::UidSeparated,
            worktree_path: None,
            job_home: "home".into(),
            argv: vec![],
            env: BTreeMap::new(),
            uid_gid: None,
            timeout_secs: 60,
            launch_commit: None,
            worktrees_before: BTreeSet::new(),
            seed_digests: BTreeMap::new(),
            checkout_baseline_digest: None,
            build_input: None,
        };

        let mut markers = BTreeSet::new();
        markers.insert(FailureMarker::RateLimited);
        let outcome = JobOutcome::Failed(FailureClass::RateLimited);

        // 條件一：非 Harness
        launch.kind = LaunchKind::Gate {
            gate: thala_domain::gate::GateIdentity(thala_domain::digest::Digest([1; 32])),
            command: "test".into(),
            required_environment: "".into(),
            runner: None,
        };
        record_throttle_after_harvest(
            &connection,
            &config,
            &launch,
            &outcome,
            &markers,
            Some(60),
            100,
        )
        .unwrap();
        assert_eq!(
            thala_store::facts::load_provider_throttle_events(&connection)
                .unwrap()
                .len(),
            0
        );

        // 恢復 Harness，但 outcome 不是 RateLimited
        launch.kind = LaunchKind::Harness;
        let other_outcome = JobOutcome::Failed(FailureClass::Auth);
        record_throttle_after_harvest(
            &connection,
            &config,
            &launch,
            &other_outcome,
            &markers,
            Some(60),
            100,
        )
        .unwrap();
        assert_eq!(
            thala_store::facts::load_provider_throttle_events(&connection)
                .unwrap()
                .len(),
            0
        );

        // 缺少 RateLimited marker
        let empty_markers = BTreeSet::new();
        record_throttle_after_harvest(
            &connection,
            &config,
            &launch,
            &outcome,
            &empty_markers,
            Some(60),
            100,
        )
        .unwrap();
        assert_eq!(
            thala_store::facts::load_provider_throttle_events(&connection)
                .unwrap()
                .len(),
            0
        );

        // 未知 model（無法由 provider_of 解析）
        launch.agent_model.model = "unknown-model".into();
        record_throttle_after_harvest(
            &connection,
            &config,
            &launch,
            &outcome,
            &markers,
            Some(60),
            100,
        )
        .unwrap();
        assert_eq!(
            thala_store::facts::load_provider_throttle_events(&connection)
                .unwrap()
                .len(),
            0
        );

        // 正常寫入，且 retry_after_secs 飽和轉換測試（u64::MAX -> u32::MAX）
        launch.agent_model.model = "gemini-4-argon".into();
        record_throttle_after_harvest(
            &connection,
            &config,
            &launch,
            &outcome,
            &markers,
            Some(u64::MAX),
            100,
        )
        .unwrap();
        let events = thala_store::facts::load_provider_throttle_events(&connection).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].provider, ProviderKind::GoogleVertex);
        assert_eq!(events[0].retry_after_secs, Some(u32::MAX));
        assert_eq!(events[0].observed_unix, 100);
    }
}
