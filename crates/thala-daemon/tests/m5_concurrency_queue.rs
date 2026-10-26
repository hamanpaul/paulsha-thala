#![cfg(feature = "test-support")]
//! M5 WP7（`m5-concurrency-queue`）需要真程序的 fixture（規格 §12.2）：
//! - F-RSV3（§8.3 第 2 點）：Core 在 reserve 與 settle 之間被 kill（crash point
//!   `CoreDispatchAfterCommit`、`CoreHarvestBeforeCommit`）後重啟，不得 double settle、重複預留或孤兒預留。
//! - F-PAR1（§8.1）：三張 claim 的 builder 同時以 fake harness 啟動，worktree、job home、runtime 與
//!   輸入路徑兩兩不相交。

mod common;

#[cfg(unix)]
mod unix {
    use std::fs;
    use std::thread;
    use std::time::{Duration, Instant};

    use thala_domain::job::JobRef;

    use super::common;

    const INSTANCE: &str = "ri-wp12b-cleanup";

    fn ledger_counts(connection: &rusqlite::Connection, reservation: &str) -> Vec<(String, i64)> {
        connection
            .prepare(
                "SELECT kind, count(*) FROM budget_ledger WHERE reservation_id = ?1
                 GROUP BY kind ORDER BY kind",
            )
            .unwrap()
            .query_map([reservation], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn assert_audit_clean(connection: &rusqlite::Connection, now: u64) {
        let audit = thala_store::facts::load_reservation_audit(connection, now).unwrap();
        for view in &audit {
            assert!(view.double_settled.is_empty(), "double settle：{view:?}");
            assert!(view.orphan_reservations.is_empty(), "孤兒預留：{view:?}");
            assert!(view.budgets_over_limit.is_empty(), "超支：{view:?}");
        }
    }

    fn now_unix() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !done() {
            assert!(Instant::now() < deadline, "{what} 逾時");
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// F-PAR8：直接執行 CLI，移除文字呈現或漏傳 runtime 並行度時必須變紅。
    #[test]
    fn s12a_status_shows_concurrency_per_repo() {
        use thala_domain::agent::HarnessKind;
        use thala_domain::ids::RepoId;
        use thala_domain::job::{JobIsolation, RuntimeEnvelope};
        use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
        use thala_testkit::builders::ClaimFactsBuilder;

        let (runtime, config, connection, first) = common::launch_recovery::ready_launch_fixture();
        let facts = thala_store::facts::load_claim_facts(&connection, &first.claim).unwrap();
        let repo = facts.claim.repo.as_ref().to_owned();
        let discovery = facts
            .snapshots
            .get(&SnapshotKind::AgentCapability)
            .and_then(|snapshot| match &snapshot.body {
                SnapshotBody::AgentCapability { discovered, .. } => discovered
                    .iter()
                    .find(|record| record.harness == HarnessKind::Codex)
                    .cloned(),
                _ => None,
            })
            .unwrap();
        let head = facts.merge_queue.current_tip.clone();
        let mut jobs = vec![first.r#ref];
        for name in ["par8-b", "par8-c", "par8-other"] {
            let mut other = ClaimFactsBuilder::new(name).build();
            if name == "par8-other" {
                other.claim.repo = RepoId::from("repo-par8-other");
            }
            let snapshot = other
                .snapshots
                .get_mut(&SnapshotKind::GitTargetTip)
                .unwrap();
            let SnapshotBody::GitTargetTip(tip) = &mut snapshot.body else {
                panic!("fixture 必須有 target tip");
            };
            tip.repo = other.claim.repo.clone();
            let job = common::wp7::install_ready_builder_claim(
                &connection,
                &mut other,
                &format!("job-{name}"),
                &format!("reservation-{name}"),
                &format!("budget-{name}"),
                head.clone(),
                discovery.clone(),
                8,
                None,
            )
            .unwrap();
            jobs.push(job.r#ref);
        }
        // 僅建立隔離 store 的 launched 狀態，驗證 CLI 投影；不宣稱真 harness 並行驗收。
        for (index, job) in jobs.iter().enumerate() {
            assert!(
                thala_store::write::begin_launch(&connection, job, JobIsolation::SameUidOptIn,)
                    .unwrap()
            );
            thala_store::write::launch_job(
                &connection,
                job,
                &RuntimeEnvelope {
                    runtime_instance_id: "ri-par8-status".into(),
                    pid: 301 + index as u64,
                    process_start_time: 302,
                    process_group_id: 303 + index as u64,
                    nonce: format!("nonce-{}", job.job),
                },
                now_unix(),
            )
            .unwrap();
        }

        let output =
            common::cli::run(&runtime, &config, &["status", "--runtime", "--json"]).unwrap();
        assert!(output.status.success(), "{output:?}");
        let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        for (repo, claims, jobs) in [(repo.as_str(), 3, 3), ("repo-par8-other", 1, 1)] {
            assert_eq!(json["active_claims_per_repo"][repo], claims);
            assert_eq!(json["active_jobs_per_repo"][repo], jobs);
        }
        for args in [
            vec!["status", "--runtime", "--text"],
            vec!["status", "--text"],
        ] {
            let output = common::cli::run(&runtime, &config, &args).unwrap();
            assert!(output.status.success(), "{output:?}");
            let text = String::from_utf8(output.stdout).unwrap();
            for (repo, claims, jobs) in [(repo.as_str(), 3, 3), ("repo-par8-other", 1, 1)] {
                let expected = format!("repo {repo}：並行 claim {claims} 個，job {jobs} 個");
                assert!(
                    text.lines().any(|line| line == expected),
                    "{args:?}：{text}"
                );
            }
        }
    }

    #[test]
    fn m5_wp7_bad_concurrency_config_starts_daemon_blocks_dispatch_and_reports_doctor() {
        use std::path::Path;
        use thala_domain::projection::{DoctorEntry, DoctorKind, MonitorQuery, MonitorReply};

        let (runtime, config, connection, job) = common::worktree_cleanup::ready_builder_fixture();
        thala_store::write::supersede_ready_job(&connection, &job.r#ref, now_unix()).unwrap();
        let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
        let mut authorization = facts.authorization.clone();
        authorization.version += 1;
        authorization.max_concurrent_jobs_global = 9;
        authorization.max_concurrent_jobs_per_subscription = 9;
        thala_store::write::insert_authorization_version(
            &connection,
            &job.claim,
            authorization.version,
            &authorization,
        )
        .unwrap();
        let mut raw = serde_json::to_value(config).unwrap();
        raw["concurrency_limits"] = serde_json::json!({
            "global": 3,
            "default_per_subscription": 3,
            "per_provider": {"anthropic": 0}
        });
        let config = serde_json::from_value(raw).expect("壞上限不得阻止 daemon 載入設定");
        let mut daemon = common::daemon::spawn_daemon(&runtime, &config).unwrap();
        let state = Path::new(&config.paths.state_dir);
        wait_until("壞設定下 daemon 與 Core 啟動", || {
            assert!(daemon.try_wait().unwrap().is_none(), "daemon 必須持續執行");
            state.join("daemon-ready.json").is_file() && state.join("core-tick.json").is_file()
        });

        let assert_doctor = || {
            let MonitorReply::Doctor(view) =
                common::monitor::request(&config.paths.monitor_endpoint, MonitorQuery::Doctor)
            else {
                panic!("monitor 必須回覆 doctor");
            };
            let entries: Vec<_> = view
                .entries
                .iter()
                .filter(|entry| {
                    entry.kind == DoctorKind::HarnessConfigWriteFailed
                        && entry.detail.contains("concurrency_limits")
                })
                .collect();
            assert_eq!(
                entries.len(),
                1,
                "壞設定的 doctor 項必須可見且不重複：{view:?}"
            );
            assert!(entries[0].detail.contains('0'), "診斷須說明禁止派工");
        };
        assert_doctor();

        // daemon 每輪會重寫 doctor；等到既有其他項被清空後，設定診斷仍必須保留。
        let doctor_path = state.join("daemon-doctor.json");
        fs::write(&doctor_path, b"[]").unwrap();
        wait_until("週期 doctor 再發布壞設定診斷", || {
            fs::read(&doctor_path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Vec<DoctorEntry>>(&bytes).ok())
                .is_some_and(|entries| !entries.is_empty())
        });
        assert_doctor();
        let dispatched: u32 = connection
            .query_row(
                "SELECT count(*) FROM jobs WHERE claim_id = ?1
                 AND is_current = 1 AND state IN ('ready', 'launched')",
                [job.claim.as_ref()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            dispatched, 0,
            "壞 provider 值不得放寬 global 3 或啟用授權 9"
        );
    }

    /// Core 在派工交易提交後、回到迴圈前被 kill：重啟後不得再派一次同 stage、預留恰好一次。
    fn dispatch_cut() {
        let (runtime, mut config, connection, job) =
            common::worktree_cleanup::ready_builder_fixture();
        // 讓 Core 自己重新派工（舊的 Ready 列由 Core 推導取代）。
        thala_store::write::supersede_ready_job(&connection, &job.r#ref, now_unix()).unwrap();
        config.inherited_env.insert(
            "THALA_TEST_CRASH_AT".into(),
            "core_dispatch_after_commit".into(),
        );
        let mut crashing = common::core_loop::spawn_core(&runtime, &config, INSTANCE)
            .expect("spawn Core with dispatch crash point");
        let status = crashing.wait().unwrap();
        assert!(!status.success(), "Core 必須在派工提交後中止");
        assert_eq!(
            std::os::unix::process::ExitStatusExt::signal(&status),
            Some(libc::SIGABRT)
        );
        let dispatched = || -> Vec<(String, u32, String)> {
            connection
                .prepare(
                    "SELECT job_id, attempt, reservation_id FROM jobs
                     WHERE claim_id = ?1 AND stage_id = ?2 AND state = 'ready' AND is_current = 1",
                )
                .unwrap()
                .query_map(
                    rusqlite::params![job.claim.as_ref(), job.stage.as_ref()],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        };
        let before = dispatched();
        assert_eq!(before.len(), 1, "crash 前的派工交易已提交：{before:?}");
        assert_eq!(
            ledger_counts(&connection, &before[0].2),
            vec![("estimate".into(), 1), ("reserve".into(), 1)],
            "slot 與預留同交易提交"
        );

        config.inherited_env.remove("THALA_TEST_CRASH_AT");
        common::worktree_cleanup::terminate_recorded_core(&runtime).unwrap();
        let mut replacement =
            common::core_loop::spawn_core(&runtime, &config, INSTANCE).expect("restart Core");
        replacement.wait_for_runtime_identity().unwrap();
        let tick = std::path::Path::new(&config.paths.state_dir).join("core-tick.json");
        let _ = fs::remove_file(&tick);
        wait_until("重啟後的 Core tick", || tick.is_file());
        let _ = fs::remove_file(&tick);
        wait_until("重啟後的第二個 Core tick", || tick.is_file());
        replacement.request_stop().unwrap();
        assert!(replacement.wait().unwrap().success());

        let after = dispatched();
        assert_eq!(after, before, "重啟不得重複派工");
        assert_eq!(
            ledger_counts(&connection, &after[0].2),
            vec![("estimate".into(), 1), ("reserve".into(), 1)],
            "重啟不得重複預留"
        );
        assert_audit_clean(&connection, now_unix());
    }

    /// Core 在 harvest 交易提交前被 kill：交易回滾；重啟後恰好一筆 Settle／Release。
    fn harvest_cut() {
        let (runtime, mut config, connection, job) =
            common::worktree_cleanup::ready_builder_fixture();
        let scenario_path = config
            .inherited_env
            .get("THALA_FAKE_SCENARIO")
            .expect("fixture has a fake harness scenario")
            .clone();
        let mut scenario: serde_json::Value =
            serde_json::from_slice(&fs::read(&scenario_path).unwrap()).unwrap();
        scenario["model"] = serde_json::json!(job.agent_model.model);
        fs::write(&scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();
        let mut wrappers =
            common::core_loop::launch_fake_ready_job(&config, &connection, INSTANCE, &job)
                .expect("launch fake harness");
        assert_eq!(wrappers.len(), 1);
        let mut wrapper = wrappers.remove(0);
        config.inherited_env.insert(
            "THALA_TEST_CRASH_AT".into(),
            "core_harvest_before_commit".into(),
        );
        let mut crashing = common::core_loop::spawn_core(&runtime, &config, INSTANCE)
            .expect("spawn Core with harvest crash point");
        crashing.wait_for_runtime_identity().unwrap();
        assert!(wrapper.wait().unwrap().success());
        let status = crashing.wait().unwrap();
        assert!(!status.success(), "Core 必須在 harvest 交易內中止");
        let settles = |connection: &rusqlite::Connection, job: &JobRef| -> i64 {
            connection
                .query_row(
                    "SELECT count(*) FROM budget_ledger l JOIN jobs j ON j.reservation_id = l.reservation_id
                     WHERE j.job_id = ?1 AND j.attempt = ?2 AND l.kind = 'settle'",
                    rusqlite::params![job.job.as_ref(), job.attempt],
                    |row| row.get(0),
                )
                .unwrap()
        };
        assert_eq!(
            settles(&connection, &job.r#ref),
            0,
            "中止的 harvest 必須回滾"
        );

        config.inherited_env.remove("THALA_TEST_CRASH_AT");
        let mut replacement =
            common::core_loop::spawn_core(&runtime, &config, INSTANCE).expect("restart Core");
        replacement.wait_for_runtime_identity().unwrap();
        wait_until("重啟後 harvest 收取", || {
            connection
                .query_row(
                    "SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                    rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                    |row| row.get::<_, bool>(0),
                )
                .unwrap_or(false)
        });
        replacement.request_stop().unwrap();
        assert!(replacement.wait().unwrap().success());
        let counts = ledger_counts(&connection, job.reservation.as_ref());
        for (kind, count) in &counts {
            assert_eq!(*count, 1, "ledger {kind} 重複：{counts:?}");
        }
        assert!(
            counts.iter().any(|(kind, _)| kind == "settle")
                || counts.iter().any(|(kind, _)| kind == "release"),
            "收斂後預留必須結算：{counts:?}"
        );
        assert_audit_clean(&connection, now_unix());
    }

    #[test]
    fn s12a_core_kill_between_reserve_and_settle_converges() {
        dispatch_cut();
        harvest_cut();
    }

    /// `a` 等於 `b` 或位於 `b` 之下（含反向）即相交。
    fn overlaps(a: &std::path::Path, b: &std::path::Path) -> bool {
        a.starts_with(b) || b.starts_with(a)
    }

    #[test]
    fn s12a_three_claims_distinct_worktree_home_input_paths() {
        use std::collections::BTreeMap;
        use std::path::PathBuf;
        use thala_domain::agent::HarnessKind;
        use thala_domain::job::{JobIsolation, LaunchRecord};
        use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
        use thala_testkit::builders::ClaimFactsBuilder;

        let (runtime, mut config, connection, first) =
            common::launch_recovery::ready_launch_fixture();
        config.worktree_capacity = 8;
        let facts = thala_store::facts::load_claim_facts(&connection, &first.claim).unwrap();
        let mut widened = facts.authorization.clone();
        widened.version += 1;
        widened.max_concurrent_jobs_global = 8;
        widened.max_concurrent_jobs_per_subscription = 8;
        thala_store::write::insert_authorization_version(
            &connection,
            &first.claim,
            widened.version,
            &widened,
        )
        .unwrap();
        let discovery = facts
            .snapshots
            .get(&SnapshotKind::AgentCapability)
            .and_then(|snapshot| match &snapshot.body {
                SnapshotBody::AgentCapability { discovered, .. } => discovered
                    .iter()
                    .find(|record| record.harness == HarnessKind::Codex)
                    .cloned(),
                _ => None,
            })
            .expect("fixture has a Codex discovery record");
        let head = thala_git::cli::GitCli::open(&runtime.repo_dir)
            .unwrap()
            .head_commit(&runtime.repo_dir)
            .unwrap()
            .unwrap();
        let mut jobs = vec![first.r#ref.clone()];
        for name in ["par1-b", "par1-c"] {
            let mut other = ClaimFactsBuilder::new(&format!("claim-{name}")).build();
            other.authorization.max_concurrent_jobs_global = 8;
            other.authorization.max_concurrent_jobs_per_subscription = 8;
            let job = common::wp7::install_ready_builder_claim(
                &connection,
                &mut other,
                &format!("job-{name}"),
                &format!("reservation-{name}"),
                &format!("budget-{name}"),
                head.clone(),
                discovery.clone(),
                8,
                None,
            )
            .unwrap();
            jobs.push(job.r#ref);
        }
        let instance = thala_store::write::record_runtime_instance(
            &connection,
            thala_domain::job::RuntimeInstanceSource::Injected,
            "ri-wp7-par1",
            now_unix(),
        )
        .unwrap()
        .runtime_instance_id;
        let process_tree = common::launch_recovery::RealBinaryWrapperTree::new(&config);
        let mut wrappers = Vec::new();
        thala_daemon::launch::launch_ready_jobs(
            &config,
            &connection,
            &instance,
            Some(JobIsolation::SameUidOptIn),
            &BTreeMap::from([(HarnessKind::Codex, discovery)]),
            &mut Vec::new(),
            &mut wrappers,
            &process_tree,
        )
        .unwrap();
        assert_eq!(wrappers.len(), 3, "三張 claim 的 builder 必須同時啟動");
        for wrapper in &mut wrappers {
            assert!(wrapper.wait().unwrap().success());
        }
        // 每個 job 的路徑集合：runtime 目錄、job home、worktree，以及 env 中位於受管根目錄下的路徑
        //（輸入、暫存、HOME 等逐 attempt 物化處）。
        let managed_roots = [
            PathBuf::from(&config.paths.runtime_root),
            PathBuf::from(&config.paths.worktree_root),
        ];
        let mut per_job: Vec<(JobRef, Vec<PathBuf>)> = Vec::new();
        for job in &jobs {
            let directory = PathBuf::from(&config.paths.runtime_root)
                .join(format!("job-{}@{}", job.job, job.attempt));
            let launch: LaunchRecord =
                serde_json::from_slice(&fs::read(directory.join("launch.json")).unwrap()).unwrap();
            assert_eq!(&launch.job, job);
            let mut paths = vec![directory, PathBuf::from(&launch.job_home)];
            paths.extend(launch.worktree_path.iter().map(PathBuf::from));
            paths.extend(
                launch
                    .env
                    .values()
                    .map(PathBuf::from)
                    .filter(|path| managed_roots.iter().any(|root| path.starts_with(root)))
                    .filter(|path| !managed_roots.iter().any(|root| path == root)),
            );
            assert!(
                launch.worktree_path.is_some(),
                "builder 必須有自己的 worktree"
            );
            per_job.push((job.clone(), paths));
        }
        for (index, (left_job, left)) in per_job.iter().enumerate() {
            for (right_job, right) in per_job.iter().skip(index + 1) {
                for a in left {
                    for b in right {
                        assert!(
                            !overlaps(a, b),
                            "{left_job:?} 與 {right_job:?} 的路徑相交：{} ／ {}",
                            a.display(),
                            b.display()
                        );
                    }
                }
            }
        }
    }

    /// F-LIM7 反例：無 daemon 設定時，所有 active claim 的每訂閱授權仍須取最小值。
    #[test]
    fn s12a_looser_claim_cannot_exceed_stricter_active_claim_limit_at_launch() {
        use std::collections::BTreeMap;
        use thala_domain::agent::HarnessKind;
        use thala_domain::job::{JobIsolation, JobState};
        use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
        use thala_testkit::builders::ClaimFactsBuilder;

        let (runtime, mut config, connection, first) =
            common::launch_recovery::ready_launch_fixture();
        config.worktree_capacity = 8;
        assert!(config.concurrency_limits.is_none());
        let facts = thala_store::facts::load_claim_facts(&connection, &first.claim).unwrap();
        let mut authorization = facts.authorization.clone();
        authorization.version += 1;
        authorization.max_concurrent_jobs_global = 8;
        assert_eq!(authorization.max_concurrent_jobs_per_subscription, 1);
        thala_store::write::insert_authorization_version(
            &connection,
            &first.claim,
            authorization.version,
            &authorization,
        )
        .unwrap();
        let discovery = facts
            .snapshots
            .get(&SnapshotKind::AgentCapability)
            .and_then(|snapshot| match &snapshot.body {
                SnapshotBody::AgentCapability { discovered, .. } => discovered
                    .iter()
                    .find(|record| record.harness == HarnessKind::Codex)
                    .cloned(),
                _ => None,
            })
            .expect("fixture has a Codex discovery record");
        let head = thala_git::cli::GitCli::open(&runtime.repo_dir)
            .unwrap()
            .head_commit(&runtime.repo_dir)
            .unwrap()
            .unwrap();
        let release = runtime.root.path().join("lim7-strict-claim-release");
        let scenario = config.inherited_env.get("THALA_FAKE_SCENARIO").unwrap();
        fs::write(
            scenario,
            serde_json::to_vec(&serde_json::json!({
                "paid_call": false,
                "wait_for_release_file": release,
                "wait_timeout_ms": 60_000
            }))
            .unwrap(),
        )
        .unwrap();
        let instance = thala_store::write::record_runtime_instance(
            &connection,
            thala_domain::job::RuntimeInstanceSource::Injected,
            "ri-wp7-lim7-subscription",
            now_unix(),
        )
        .unwrap()
        .runtime_instance_id;
        let process_tree = common::launch_recovery::RealBinaryWrapperTree::new(&config);
        let discoveries = BTreeMap::from([(HarnessKind::Codex, discovery.clone())]);
        let mut wrappers = Vec::new();
        thala_daemon::launch::launch_ready_jobs(
            &config,
            &connection,
            &instance,
            Some(JobIsolation::SameUidOptIn),
            &discoveries,
            &mut Vec::new(),
            &mut wrappers,
            &process_tree,
        )
        .unwrap();
        assert_eq!(wrappers.len(), 1, "較嚴 claim 的 job 必須先啟動");
        assert!(wrappers[0].try_wait().unwrap().is_none());
        let usage = thala_store::facts::load_slot_usage(&connection).unwrap();
        assert_eq!(usage.launched_global, 1);
        assert_eq!(usage.launched_per_subscription.get("codex"), Some(&1));

        let mut looser = ClaimFactsBuilder::new("claim-lim7-looser-subscription").build();
        looser.authorization.max_concurrent_jobs_per_subscription = 8;
        let second = common::wp7::install_ready_builder_claim(
            &connection,
            &mut looser,
            "job-lim7-looser-subscription",
            "reservation-lim7-looser-subscription",
            "budget-lim7-looser-subscription",
            head,
            discovery,
            8,
            None,
        )
        .unwrap();
        assert_eq!(first.agent_model.harness, second.agent_model.harness);
        assert!(thala_store::facts::load_launchable_jobs(&connection)
            .unwrap()
            .iter()
            .any(|job| job.r#ref == second.r#ref));
        assert!(
            thala_store::facts::load_launch_refusals(&connection, &second.claim)
                .unwrap()
                .is_empty()
        );
        let mut second_wrappers = Vec::new();
        let refresh = thala_daemon::launch::launch_ready_jobs(
            &config,
            &connection,
            &instance,
            Some(JobIsolation::SameUidOptIn),
            &discoveries,
            &mut Vec::new(),
            &mut second_wrappers,
            &process_tree,
        )
        .unwrap();
        let still_running = wrappers[0].try_wait().unwrap().is_none();
        // 先結束真程序，即使後面的反例斷言失敗也不留下等待中的 wrapper。
        fs::write(release, b"release").unwrap();
        for wrapper in wrappers.iter_mut().chain(second_wrappers.iter_mut()) {
            assert!(wrapper.wait().unwrap().success());
        }

        assert!(
            still_running,
            "較嚴 claim 必須在第二次 launch 判定時仍執行中"
        );
        assert!(refresh.is_empty(), "discovery 必須新鮮：{refresh:?}");
        assert!(second_wrappers.is_empty(), "同訂閱的第二個 job 不得 launch");
        let usage = thala_store::facts::load_slot_usage(&connection).unwrap();
        assert_eq!(usage.launched_global, 1, "不得超過較嚴 claim 的訂閱上限");
        assert_eq!(usage.launched_per_subscription.get("codex"), Some(&1));
        let facts = thala_store::facts::load_claim_facts(&connection, &second.claim).unwrap();
        assert!(facts
            .jobs
            .iter()
            .any(|job| { job.r#ref == second.r#ref && matches!(job.state, JobState::Ready) }));
        let refusals =
            thala_store::facts::load_launch_refusals(&connection, &second.claim).unwrap();
        assert!(
            refusals.iter().any(|(job, _)| job == &second.r#ref),
            "因較嚴 claim 的上限而延後時必須持久化 launch refusal：{refusals:?}"
        );
    }

    #[test]
    fn s12a_tightened_active_claim_or_daemon_limit_blocks_ready_launch() {
        use std::collections::BTreeMap;
        use thala_domain::agent::HarnessKind;
        use thala_domain::job::JobIsolation;
        use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
        use thala_testkit::builders::ClaimFactsBuilder;

        let (runtime, mut config, connection, first) =
            common::launch_recovery::ready_launch_fixture();
        config.worktree_capacity = 8;
        let facts_a = thala_store::facts::load_claim_facts(&connection, &first.claim).unwrap();
        let mut auth_a = facts_a.authorization.clone();
        auth_a.version += 1;
        auth_a.max_concurrent_jobs_global = 5;
        auth_a.max_concurrent_jobs_per_subscription = 5;
        thala_store::write::insert_authorization_version(
            &connection,
            &first.claim,
            auth_a.version,
            &auth_a,
        )
        .unwrap();

        let discovery = facts_a
            .snapshots
            .get(&SnapshotKind::AgentCapability)
            .and_then(|snapshot| match &snapshot.body {
                SnapshotBody::AgentCapability { discovered, .. } => discovered
                    .iter()
                    .find(|record| record.harness == HarnessKind::Codex)
                    .cloned(),
                _ => None,
            })
            .expect("fixture has a Codex discovery record");
        let head = thala_git::cli::GitCli::open(&runtime.repo_dir)
            .unwrap()
            .head_commit(&runtime.repo_dir)
            .unwrap()
            .unwrap();

        let instance = thala_store::write::record_runtime_instance(
            &connection,
            thala_domain::job::RuntimeInstanceSource::Injected,
            "ri-wp7-tightened-launch",
            now_unix(),
        )
        .unwrap()
        .runtime_instance_id;
        let process_tree = common::launch_recovery::RealBinaryWrapperTree::new(&config);

        // 1. 先讓 claim A launch
        let mut wrappers = Vec::new();
        thala_daemon::launch::launch_ready_jobs(
            &config,
            &connection,
            &instance,
            Some(JobIsolation::SameUidOptIn),
            &BTreeMap::from([(HarnessKind::Codex, discovery.clone())]),
            &mut Vec::new(),
            &mut wrappers,
            &process_tree,
        )
        .unwrap();
        assert_eq!(wrappers.len(), 1, "claim A 的 builder 必須成功啟動");
        for wrapper in &mut wrappers {
            assert!(wrapper.wait().unwrap().success());
        }

        // 確認 A 已進入 launched
        let state_a: String = connection
            .query_row(
                "SELECT state FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![first.r#ref.job.as_ref(), first.r#ref.attempt],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(state_a, "launched");

        // 2. 安裝 claim B 為 Ready，授權為 5
        let mut facts_b = ClaimFactsBuilder::new("claim-lim7-b").build();
        facts_b.authorization.max_concurrent_jobs_global = 5;
        facts_b.authorization.max_concurrent_jobs_per_subscription = 5;
        let job_b = common::wp7::install_ready_builder_claim(
            &connection,
            &mut facts_b,
            "job-lim7-b",
            "reservation-lim7-b",
            "budget-lim7-b",
            head.clone(),
            discovery.clone(),
            8,
            None,
        )
        .unwrap();

        let assert_capacity_refusal = || {
            let refusals =
                thala_store::facts::load_launch_refusals(&connection, &job_b.claim).unwrap();
            assert!(
                refusals.iter().any(|(job, _)| job == &job_b.r#ref),
                "因並行上限而延後的 Ready job 必須留下可查的 launch refusal：{refusals:?}"
            );
        };

        // 3. 情境一：A 的授權收緊為 1。此時 A 已 launched (1)，B 是 Ready。
        // 全體 active claim 授權最小值為 1。B 不得 launch，總數維持 1。
        auth_a.version += 1;
        auth_a.max_concurrent_jobs_global = 1;
        auth_a.max_concurrent_jobs_per_subscription = 1;
        thala_store::write::insert_authorization_version(
            &connection,
            &first.claim,
            auth_a.version,
            &auth_a,
        )
        .unwrap();

        wrappers.clear();
        thala_daemon::launch::launch_ready_jobs(
            &config,
            &connection,
            &instance,
            Some(JobIsolation::SameUidOptIn),
            &BTreeMap::from([(HarnessKind::Codex, discovery.clone())]),
            &mut Vec::new(),
            &mut wrappers,
            &process_tree,
        )
        .unwrap();
        assert_eq!(wrappers.len(), 0, "A 授權收緊為 1 後，B 不得 launch");
        assert_capacity_refusal();
        let state_b: String = connection
            .query_row(
                "SELECT state FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job_b.r#ref.job.as_ref(), job_b.r#ref.attempt],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(state_b, "ready", "B 必須維持 Ready 狀態");

        // 4. 情境二：A 的 global 恢復為 5，但 per_subscription 收緊為 1。
        // 全體 active claim 授權 per_subscription 最小值為 1，B 不得 launch。
        auth_a.version += 1;
        auth_a.max_concurrent_jobs_global = 5;
        auth_a.max_concurrent_jobs_per_subscription = 1;
        thala_store::write::insert_authorization_version(
            &connection,
            &first.claim,
            auth_a.version,
            &auth_a,
        )
        .unwrap();

        wrappers.clear();
        thala_daemon::launch::launch_ready_jobs(
            &config,
            &connection,
            &instance,
            Some(JobIsolation::SameUidOptIn),
            &BTreeMap::from([(HarnessKind::Codex, discovery.clone())]),
            &mut Vec::new(),
            &mut wrappers,
            &process_tree,
        )
        .unwrap();
        assert_eq!(
            wrappers.len(),
            0,
            "A 的 per_subscription 授權收緊為 1 後，B 不得 launch"
        );
        assert_capacity_refusal();

        // 5. 情境三：A 授權全部恢復為 5，但 daemon 設定收緊（global: 1 與 per_provider: OpenAi=1）。
        // B 同理不得 launch。
        auth_a.version += 1;
        auth_a.max_concurrent_jobs_global = 5;
        auth_a.max_concurrent_jobs_per_subscription = 5;
        thala_store::write::insert_authorization_version(
            &connection,
            &first.claim,
            auth_a.version,
            &auth_a,
        )
        .unwrap();

        config.concurrency_limits = Some(thala_domain::resource::ConcurrencyLimitRecord {
            global: 1,
            default_per_subscription: 5,
            per_subscription: BTreeMap::new(),
            per_provider: BTreeMap::new(),
        });

        wrappers.clear();
        thala_daemon::launch::launch_ready_jobs(
            &config,
            &connection,
            &instance,
            Some(JobIsolation::SameUidOptIn),
            &BTreeMap::from([(HarnessKind::Codex, discovery.clone())]),
            &mut Vec::new(),
            &mut wrappers,
            &process_tree,
        )
        .unwrap();
        assert_eq!(wrappers.len(), 0, "daemon 設定收緊為 1 後，B 不得 launch");
        assert_capacity_refusal();

        config.concurrency_limits = Some(thala_domain::resource::ConcurrencyLimitRecord {
            global: 5,
            default_per_subscription: 5,
            per_subscription: BTreeMap::new(),
            per_provider: BTreeMap::from([(thala_domain::trial::ProviderKind::OpenAi, 1)]),
        });

        wrappers.clear();
        thala_daemon::launch::launch_ready_jobs(
            &config,
            &connection,
            &instance,
            Some(JobIsolation::SameUidOptIn),
            &BTreeMap::from([(HarnessKind::Codex, discovery.clone())]),
            &mut Vec::new(),
            &mut wrappers,
            &process_tree,
        )
        .unwrap();
        assert_eq!(
            wrappers.len(),
            0,
            "daemon per_provider 設定收緊為 1 後，B 不得 launch"
        );
        assert_capacity_refusal();
        let state_b: String = connection
            .query_row(
                "SELECT state FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job_b.r#ref.job.as_ref(), job_b.r#ref.attempt],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(state_b, "ready", "B 依然必須維持 Ready 狀態");

        // 6. 放寬 daemon 設定後，B 得以 launch
        config.concurrency_limits = Some(thala_domain::resource::ConcurrencyLimitRecord {
            global: 2,
            default_per_subscription: 5,
            per_subscription: BTreeMap::new(),
            per_provider: BTreeMap::new(),
        });

        wrappers.clear();
        thala_daemon::launch::launch_ready_jobs(
            &config,
            &connection,
            &instance,
            Some(JobIsolation::SameUidOptIn),
            &BTreeMap::from([(HarnessKind::Codex, discovery.clone())]),
            &mut Vec::new(),
            &mut wrappers,
            &process_tree,
        )
        .unwrap();
        assert_eq!(wrappers.len(), 1, "放寬上限後，B 必須成功 launch");
        for wrapper in &mut wrappers {
            assert!(wrapper.wait().unwrap().success());
        }
        let state_b: String = connection
            .query_row(
                "SELECT state FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job_b.r#ref.job.as_ref(), job_b.r#ref.attempt],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(state_b, "launched", "B 進入 launched 狀態");
    }
}
