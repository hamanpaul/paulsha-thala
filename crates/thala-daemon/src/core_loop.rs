use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::crash_point::CrashPoint;
use serde::{Deserialize, Serialize};
use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState};
use thala_domain::budget::{BudgetOwner, LedgerEntry, LedgerKind, Units};
use thala_domain::candidate::{Candidate, CandidateIdentity, CandidateOrigin, Lineage};
use thala_domain::decision::DecisionOrigin;
use thala_domain::digest::Digest;
use thala_domain::facts::ClaimFacts;
use thala_domain::gate::{Gate, GateRecord};
use thala_domain::git_operation::{ExpectedResult, GitOperation, GitOperationKind};
use thala_domain::ids::{JobId, LedgerEntryId, OperationId, ReservationId, Seq, SnapshotId};
use thala_domain::job::{
    generation_after, CancelIntent, CancelReason, Job, JobIsolation, JobRef, JobState,
    RuntimeEvent, Shell,
};
use thala_domain::next_step::{
    BlockedReason, Derivation, GitOperationIntent, NextAction, NextStep,
};
use thala_domain::ports::{DeterministicFallback, GitOperationPort};
use thala_domain::projection::TickStatsView;
use thala_domain::ship_candidate::{ShipCandidate, TargetTip};
use thala_domain::skill::SkillListSnapshot;
use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
use thala_git::cli::{GitCli, GitCliError};
use thala_store::connection::{Connection, StoreConnectionReceipt};
use thala_store::write::DispatchRecord;

use crate::agents::HarnessCommandTable;
use crate::config::DaemonConfig;
use crate::envelope_io::write_json_atomic;
use crate::harvest::harvest_ready_jobs;

#[cfg(all(test, unix))]
#[path = "../tests/m5_r44/plan_review.rs"]
mod m5_plan_review_tests;

#[derive(Serialize)]
#[serde(deny_unknown_fields)]
struct CoreRuntimeIdentity {
    #[serde(skip_serializing_if = "Option::is_none")]
    build: Option<thala_domain::ids::BuildId>,
    pid: u32,
    process_start_time: u64,
    nonce: String,
    runtime_instance_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    process_group_id: Option<u64>,
}

/// Run the durable Core process. The Core owns its OS lock for its whole lifetime and publishes
/// process identity only after the lock succeeds and its required adapters are available.
pub fn run_core(
    config: DaemonConfig,
    runtime_instance_id: String,
    isolation: JobIsolation,
) -> io::Result<()> {
    let state_dir = PathBuf::from(&config.paths.state_dir);
    let lock_path = state_dir.join("core.lock");
    let lock = open_core_lock(&lock_path)?;
    #[allow(clippy::incompatible_msrv)]
    let lock_result = lock.try_lock();
    lock_result.map_err(|error| match error {
        std::fs::TryLockError::WouldBlock => io::Error::new(
            io::ErrorKind::WouldBlock,
            "another Core process holds core.lock",
        ),
        std::fs::TryLockError::Error(error) => error,
    })?;

    let schema_range = crate::cli::current_schema_range();
    let connection = thala_store::connection::open_checked(
        Path::new(&config.paths.state_db),
        &schema_range,
        true,
    )
    .map_err(store_error)?;
    fallback::ensure_configured_api_budgets(&connection, &config)?;
    if let Some(entry) =
        crate::tier_set::record_configured_tier_set(&connection, &config, unix_now())?
    {
        eprintln!("{}", entry.detail);
    }
    if !config.repos.is_empty() && isolation != JobIsolation::SameUidOptIn {
        return Err(io::Error::other("多 repo 僅支援同 UID 直接部署"));
    }
    let git = single_git(&config)?;

    let mut nonce_bytes = [0_u8; 16];
    getrandom::fill(&mut nonce_bytes).map_err(|error| io::Error::other(error.to_string()))?;
    let nonce = encode_hex(&nonce_bytes);
    #[cfg(target_os = "linux")]
    crate::platform::unix::install_daemon_shutdown_handlers(
        &state_dir.join(format!(".core-stop-signal-{nonce}")),
    )?;

    let identity = CoreRuntimeIdentity {
        build: crate::release::core_build()?,
        pid: std::process::id(),
        process_start_time: crate::platform::process_start_time(std::process::id())?,
        nonce,
        runtime_instance_id: Some(runtime_instance_id.clone()),
        process_group_id: None,
    };
    write_json_atomic(state_dir.join("core-runtime.json"), &identity)?;

    match scan_skills(&connection, &config, unix_now()) {
        Ok(skills) => insert_skill_snapshot(&connection, skills, unix_now())?,
        Err(error) => {
            // A completed snapshot already in SQLite remains the launch authority. An interrupted
            // host generation must not prevent Core from restarting and using that snapshot.
            eprintln!("SkillGenerationIncomplete: {error}");
        }
    }
    run_loop(config, runtime_instance_id, isolation, connection, git)
}

/// Longest time a stop request may go unnoticed while the tick loop sleeps.
const STOP_POLL_INTERVAL: Duration = Duration::from_millis(50);

pub(crate) fn run_loop(
    mut config: DaemonConfig,
    runtime_instance_id: String,
    isolation: JobIsolation,
    connection: StoreConnectionReceipt,
    git: impl Into<Option<GitCli>>,
) -> io::Result<()> {
    let mut git = git.into();
    let interval = Duration::from_millis(config.tick_interval_ms.max(1));
    let state_dir = PathBuf::from(&config.paths.state_dir);
    let tick_path = state_dir.join("core-tick.json");
    let mut slow_tick_streak = 0_u32;
    let slowest_claim_ms = Cell::new(0_u64);
    let mut previous_data_version = data_version(&connection)?;
    let mut immediate_rounds = 0_u8;
    let mut discovery_work = CoreDiscoveryWork::default();
    let mut target_tips = TargetTipWatch::default();
    let mut witness_pacer = WitnessScanPacer::default();
    // 外連取樣執行緒（規格 S-07）：不受 tick 耗時影響，每 2 秒取樣一次。任何離開 run_loop 的路徑
    // （含 `?` 錯誤）都由 Drop 設定停止旗標並 join。
    #[cfg(target_os = "linux")]
    let mut sampler_worker = crate::sampler_worker::EgressSamplerWorker::start(&config);

    // A restart drain may be the only barrier for already-Ready jobs. Reconcile it after
    // startup has recorded the current runtime, without waiting for a new ReadyJob.
    crate::gates::reconcile_after_core_ready(&connection)?;
    m5_judgment_proxy_lifecycle(&config);
    m5_shadow_worker_lifecycle(&config);

    loop {
        // 進入迴圈後，任何一步失敗都不結束 Core：儲存類錯誤交給故障閂退避，其餘下一輪再試。
        let mut round = Ok(());
        let reloaded = config.reload_repos();
        if reloaded || (git.is_none() && config.repos.is_empty()) {
            // 重新開啟失敗時沿用原本的 checkout，還沒有的話下一輪再試。
            if let Some(opened) = keep_running("repo reload", single_git(&config), &mut round) {
                git = opened;
            }
        }
        #[cfg(target_os = "linux")]
        sampler_worker.supervise(&config);
        if stop_requested(&config.paths.state_dir) {
            break;
        }
        // A down-origin drain can become safe to close after a later reconciliation records
        // the final old-runtime exit. Recheck every tick even when there is no ReadyJob.
        keep_running(
            "gate reconciliation",
            crate::gates::reconcile_after_core_ready(&connection),
            &mut round,
        );
        keep_running(
            "hold checkpoint",
            m5_hold_checkpoint(&connection, unix_now()),
            &mut round,
        );
        let started = Instant::now();
        keep_running(
            "discovery scheduling",
            service_due_discoveries(&connection, &config, &mut discovery_work, unix_now()),
            &mut round,
        );
        keep_running(
            "skill scan",
            periodic_skill_scan::tick(&connection, &config, unix_now()),
            &mut round,
        );
        m5_trial_sampler_tick(&connection, &config, unix_now());
        witness_scan_tick(&connection, &mut witness_pacer);
        let tick = run_tick_with_timing(
            &connection,
            &config,
            &runtime_instance_id,
            isolation,
            git.as_mut(),
            &mut target_tips,
            &slowest_claim_ms,
        );
        keep_running("tick", tick, &mut round);
        let elapsed = tick_elapsed(started, &config);
        slow_tick_streak = next_slow_tick_streak(slow_tick_streak, elapsed);
        let written = tick_stats(
            &connection,
            elapsed,
            slowest_claim_ms.get(),
            slow_tick_streak,
        )
        .and_then(|stats| write_tick_stats(&tick_path, &stats, &config));
        keep_running("tick report", written, &mut round);
        config.report_repos(crate::repo_reload::CORE_REPOS);
        let current_data_version =
            keep_running("data version query", data_version(&connection), &mut round)
                .unwrap_or(previous_data_version);
        storage_fault_wiring::observe_tick(&round, &config);
        if stop_requested(&config.paths.state_dir) {
            break;
        }

        if current_data_version != previous_data_version && immediate_rounds < 8 {
            previous_data_version = current_data_version;
            immediate_rounds += 1;
            continue;
        }
        previous_data_version = current_data_version;
        immediate_rounds = 0;
        if sleep_unless_stop_requested(&config.paths.state_dir, interval) {
            break;
        }
    }
    Ok(())
}

/// 印出這一步的錯誤並記入本輪結果，讓迴圈繼續。一輪只回報一個錯誤，儲存類優先。
fn keep_running<T>(step: &str, result: io::Result<T>, round: &mut io::Result<()>) -> Option<T> {
    let error = match result {
        Ok(value) => return Some(value),
        Err(error) => error,
    };
    eprintln!("Core {step} failed: {error}");
    let storage = |error: &io::Error| crate::storage_fault::classify_io(error).is_some();
    if !round.as_ref().is_err_and(storage) {
        *round = Err(error);
    }
    None
}

fn tick_stats(
    connection: &Connection,
    elapsed: Duration,
    slowest_claim_ms: u64,
    slow_tick_streak: u32,
) -> io::Result<TickStatsView> {
    let slot_usage = thala_store::facts::load_slot_usage(connection).map_err(store_error)?;
    let open_claims = thala_store::facts::load_open_claims(connection).map_err(store_error)?;
    Ok(TickStatsView {
        last_tick_ms: duration_millis(elapsed),
        slowest_claim_ms,
        open_claims: u32::try_from(open_claims.len()).unwrap_or(u32::MAX),
        live_jobs: slot_usage.launched_global,
        live_worktrees: slot_usage.live_worktrees,
        tick_unix: unix_now(),
        slow_tick_streak,
    })
}

fn write_tick_stats(path: &Path, stats: &TickStatsView, _config: &DaemonConfig) -> io::Result<()> {
    // 測試以檔案內容指定 OS 錯誤碼，檔案移除後恢復正常寫入。
    #[cfg(feature = "test-support")]
    if let Some(code) = _config
        .inherited_env
        .get("THALA_TEST_CORE_TICK_WRITE_ERROR")
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| text.trim().parse().ok())
    {
        return Err(io::Error::from_raw_os_error(code));
    }
    write_json_atomic(path, stats)
}

/// Sleeps for `duration` in short slices and returns `true` as soon as a stop request is seen.
/// A stop request is therefore noticed within `STOP_POLL_INTERVAL`, never after a full tick interval.
fn sleep_unless_stop_requested(state_dir: &str, duration: Duration) -> bool {
    let deadline = Instant::now() + duration;
    loop {
        if stop_requested(state_dir) {
            return true;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        thread::sleep(remaining.min(STOP_POLL_INTERVAL));
    }
}

#[derive(Default)]
struct CoreDiscoveryWork {
    pending: BTreeMap<HarnessKind, Receiver<DiscoveryRecord>>,
    pending_deadlines: BTreeMap<HarnessKind, BTreeSet<u64>>,
    serviced_deadlines: BTreeMap<HarnessKind, BTreeSet<u64>>,
    completed: BTreeMap<HarnessKind, DiscoveryRecord>,
    completed_deadlines: BTreeMap<HarnessKind, BTreeSet<u64>>,
}

/// Re-inventory expired failure observations without blocking the Core tick. Discovery workers
/// run in the bounded pool from `discovery`; results become durable snapshots before the next
/// claim derivation.
fn service_due_discoveries(
    connection: &Connection,
    config: &DaemonConfig,
    work: &mut CoreDiscoveryWork,
    now_unix: u64,
) -> io::Result<()> {
    let mut disconnected = Vec::new();
    let outcomes = work
        .pending
        .iter()
        .map(|(harness, receiver)| (*harness, receiver.try_recv()))
        .collect::<Vec<_>>();
    for (harness, outcome) in outcomes {
        match outcome {
            Ok(record) => {
                work.completed.insert(harness, record);
                disconnected.push(harness);
                if let Some(deadlines) = work.pending_deadlines.remove(&harness) {
                    work.completed_deadlines.insert(harness, deadlines);
                }
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                disconnected.push(harness);
                work.pending_deadlines.remove(&harness);
            }
        }
    }
    for harness in disconnected {
        work.pending.remove(&harness);
    }

    if !work.completed.is_empty() {
        let (records, _) =
            thala_store::facts::load_runtime_agent_observations(connection).map_err(store_error)?;
        let mut records = records
            .into_iter()
            .map(|record| (record.harness, record))
            .collect::<BTreeMap<_, _>>();
        for fresh in work.completed.values().cloned() {
            let merged =
                thala_domain::agent::merge_discovery(records.get(&fresh.harness), fresh, now_unix);
            records.insert(merged.harness, merged);
        }
        persist_core_discovery(&records, connection, now_unix)?;
        for (harness, deadlines) in std::mem::take(&mut work.completed_deadlines) {
            work.serviced_deadlines
                .entry(harness)
                .or_default()
                .extend(deadlines);
        }
        work.completed.clear();
    }

    // The daemon owns every secret-bearing rediscovery request.  Core retains the completion
    // drain for an in-flight legacy request, but it must neither read the credential source nor
    // launch a harness under its own UID. `schedule::tick` reads persisted freshness and queues
    // the bounded daemon discovery worker with the tmpfs cache and discovery UID.
    let _ = (config, now_unix);
    Ok(())
}

fn persist_core_discovery(
    records: &BTreeMap<HarnessKind, DiscoveryRecord>,
    connection: &Connection,
    now_unix: u64,
) -> io::Result<()> {
    let discovered = records.values().cloned().collect::<Vec<_>>();
    let available = discovered
        .iter()
        .filter(|record| record.cli_present && record.login != LoginState::LoggedOut)
        .flat_map(|record| {
            record
                .available_models
                .iter()
                .map(|model| thala_domain::authorization::AgentModel {
                    harness: harness_name(record.harness).to_owned(),
                    model: model.clone(),
                })
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    thala_store::write::persist_discovery_batch(
        connection,
        &SnapshotBody::AgentCapability {
            available,
            discovered,
        },
        None,
        now_unix,
    )
    .map_err(store_error)?;
    thala_store::write::record_refresh_freshness(
        connection,
        thala_domain::release::RefreshKind::AgentDiscovery,
        now_unix,
        None,
    )
    .map_err(store_error)?;
    Ok(())
}

fn harness_name(harness: HarnessKind) -> &'static str {
    match harness {
        HarnessKind::Codex => "codex",
        HarnessKind::Claude => "claude",
        HarnessKind::Agy => "agy",
        HarnessKind::Pi => "pi",
        HarnessKind::Copilot => "copilot",
    }
}

#[allow(dead_code)]
fn run_tick(
    connection: &Connection,
    config: &DaemonConfig,
    runtime_instance_id: &str,
    isolation: JobIsolation,
    git: &mut GitCli,
    target_tips: &mut TargetTipWatch,
) -> io::Result<()> {
    run_tick_with_timing(
        connection,
        config,
        runtime_instance_id,
        isolation,
        git,
        target_tips,
        &Cell::new(0),
    )
}

fn restore_expired_authorizations(connection: &Connection, now: u64) -> io::Result<()> {
    let due = thala_store::facts::load_due_authorization_expiries(connection, now)
        .map_err(store_error)?;
    for (claim, version) in due {
        let result = crash_before_commit(
            connection,
            CrashPoint::CoreAuthorizationRestoreBeforeCommit,
            || thala_store::write::restore_expired_authorization(connection, &claim, version, now),
        );
        if result.is_ok() {
            crate::crash_point::crash_point(CrashPoint::CoreAuthorizationRestoreAfterCommit);
        }
        match result {
            Ok(_) | Err(thala_store::connection::StoreError::ReleaseSwitchInProgress) => {}
            Err(error) => eprintln!(
                "還原 claim {} 的授權版本 {} 失敗：{}",
                claim, version, error
            ),
        }
    }
    Ok(())
}

/// 舊設定沿用同一個 checkout。清單每輪重開一次，讓修復後的 repo 自動恢復。
/// claim 仍照 SQLite 的全域順序走訪，失聯的 repo 不會改用其他 checkout。
enum TickGit<'a> {
    Single(&'a mut GitCli, bool),
    Repos(
        &'a DaemonConfig,
        BTreeMap<&'a str, (Option<&'a str>, GitCli)>,
        BTreeSet<String>,
    ),
}

fn single_git(config: &DaemonConfig) -> io::Result<Option<GitCli>> {
    config
        .repos
        .is_empty()
        .then(|| GitCli::open(&config.repo_dir).map_err(io::Error::other))
        .transpose()
}

impl<'a> TickGit<'a> {
    fn open(config: &'a DaemonConfig, single: Option<&'a mut GitCli>) -> io::Result<Self> {
        if config.repos.is_empty() {
            return single
                .map(|git| Self::Single(git, crate::gates::supports_sync(config)))
                .ok_or_else(|| io::Error::other("缺少單 repo 的 Git checkout"));
        }
        let mut repos = BTreeMap::new();
        let mut messages = BTreeSet::new();
        for repo in &config.repos {
            let id = repo.repo_id.as_str();
            match config
                .for_repo(id)
                .and_then(|scoped| GitCli::open(&scoped.repo_dir).map_err(io::Error::other))
            {
                Ok(git) => {
                    repos.insert(id, (repo.target_branch.as_deref(), git));
                }
                Err(error) => {
                    messages.insert(format!("repo={id} 無法開啟 checkout，暫停處理：{error}"));
                }
            }
        }
        Ok(Self::Repos(config, repos, messages))
    }

    fn for_claim(
        &mut self,
        claim: &thala_domain::claim::Claim,
    ) -> Option<(&mut GitCli, crate::gates::RepoAccess)> {
        if let Self::Repos(_, repos, messages) = self {
            let registered = match repos.get(claim.repo.as_ref()) {
                Some((Some(branch), _)) => *branch == claim.target_branch.as_ref(),
                Some((None, _)) => true,
                None => false,
            };
            if !registered {
                // 已取消登記的結案歷史正常保留，不能每輪清理都報錯。
                if claim.closure.is_none() {
                    messages.insert(format!(
                        "repo={} claim {} 的目標未登記或 checkout 暫時無法讀取",
                        claim.repo, claim.id
                    ));
                }
                return None;
            }
        }
        self.for_repo(claim.repo.as_ref())
    }

    fn for_repo(&mut self, repo: &str) -> Option<(&mut GitCli, crate::gates::RepoAccess)> {
        let (git, enabled, config) = match self {
            Self::Single(git, enabled) => (&mut **git, *enabled, None),
            Self::Repos(config, repos, _) => (
                &mut repos.get_mut(repo)?.1,
                cfg!(target_os = "linux"),
                Some(*config),
            ),
        };
        let access = crate::gates::RepoAccess::try_acquire(&git.repo_dir, enabled)?;
        // 也保護結案後的 candidate ref 回收。取消登記時不可用舊清單刪除保留的 ref。
        if config.is_some_and(DaemonConfig::registration_changed) {
            return None;
        }
        Some((git, access))
    }

    fn single(&self) -> Option<&GitCli> {
        match self {
            Self::Single(git, _) => Some(git),
            Self::Repos(..) => None,
        }
    }
}

fn run_tick_with_timing<'a>(
    connection: &Connection,
    config: &DaemonConfig,
    runtime_instance_id: &str,
    isolation: JobIsolation,
    git: impl Into<Option<&'a mut GitCli>>,
    target_tips: &mut TargetTipWatch,
    slowest_claim_ms: &Cell<u64>,
) -> io::Result<()> {
    slowest_claim_ms.set(0);
    thala_store::merge_queue::reconcile_closed_claims(connection).map_err(store_error)?;
    let now = unix_now();
    // Elapsed cooling can cross the trial threshold without a new terminal.
    // Reconcile persisted history before processing any claim this tick.
    crate::harvest::suspend_after_throttle(connection, config, now).map_err(store_error)?;
    restore_expired_authorizations(connection, now)?;
    let open_claims = thala_store::facts::load_open_claims(connection).map_err(store_error)?;
    let mut checkouts = TickGit::open(config, git.into())?;
    let mut messages = BTreeSet::new();
    // A claim that closed no longer needs its unreadable-tip state; dropping it here keeps the
    // set bounded by open claims and lets a reopened-then-unreadable claim print again.
    target_tips
        .unreadable
        .retain(|id| open_claims.iter().any(|claim| &claim.id == id));
    for claim in &open_claims {
        if stop_requested(&config.paths.state_dir) {
            return Ok(());
        }
        let claim_started = Instant::now();
        if !config.repo_id.is_empty() && claim.repo.as_ref() != config.repo_id {
            messages.insert(format!(
                "claim {} 的 repo {} 與 daemon 的 repo id {} 不符，略過處理",
                claim.id, claim.repo, config.repo_id
            ));
            continue;
        }
        let Some((git, _access)) = checkouts.for_claim(claim) else {
            continue;
        };
        if config.repos.is_empty() && config.registration_changed() {
            return Ok(());
        }
        // The tip sync must precede every loader of this claim's facts (bootstrap_gates included),
        // so facts and launch read the tip as of this tick.
        if let Err(error) = sync_target_tip(connection, git, claim, now, target_tips) {
            messages.insert(format!(
                "目標分支 tip 同步失敗，claim {}：{error}",
                claim.id
            ));
            if !config.repos.is_empty() {
                continue;
            }
        }
        let listed = !config.repos.is_empty();
        if listed && target_tips.unreadable.contains(&claim.id) {
            continue;
        }
        match bootstrap_gates(connection, git, &claim.id, listed) {
            Ok(warnings) => messages.extend(warnings),
            Err(error) => {
                messages.insert(format!(
                    "repo={} claim {} 無法載入 gate：{error}",
                    claim.repo, claim.id
                ));
                if listed {
                    continue;
                }
            }
        }
        if let Err(error) = process_claim(
            connection,
            config,
            runtime_instance_id,
            isolation,
            git,
            &claim.id,
            now,
        ) {
            // A malformed claim must not stop other claims from progressing this tick.
            messages.insert(format!("Core 無法處理 claim {}：{error}", claim.id));
        }
        let claim_elapsed_ms = duration_millis(claim_started.elapsed());
        slowest_claim_ms.set(slowest_claim_ms.get().max(claim_elapsed_ms));
    }
    // 同一輪的派工、清理及採納可能查找同一張 claim。只保留這輪仍有的問題，
    // 結案或恢復正常後，下一次再出現相同訊息時會重新通知。
    if let TickGit::Repos(_, _, checkout_messages) = &mut checkouts {
        messages.append(checkout_messages);
    }
    for message in messages.difference(&target_tips.messages) {
        eprintln!("{message}");
    }
    target_tips.messages = messages;
    if stop_requested(&config.paths.state_dir) {
        return Ok(());
    }
    request_job_cancellations(connection, config, runtime_instance_id, isolation, now);
    if stop_requested(&config.paths.state_dir) {
        return Ok(());
    }
    #[cfg(feature = "test-support")]
    if let Some(pause_path) = config
        .inherited_env
        .get("THALA_TEST_CORE_PAUSE_BEFORE_HARVEST")
    {
        if !wait_before_harvest(
            Path::new(pause_path),
            || stop_requested(&config.paths.state_dir),
            || {},
        )? {
            return Ok(());
        }
    }
    #[cfg(unix)]
    let process_tree = crate::platform::unix::process_tree_port(config.inherited_env.clone());
    #[cfg(windows)]
    let process_tree = crate::platform::windows::process_tree_port(config.inherited_env.clone());
    harvest_ready_jobs(
        connection,
        config,
        runtime_instance_id,
        checkouts.single(),
        &process_tree,
        now,
    )?;
    // 收取後依序套用本輪請求，下一輪推導起生效。清理失敗也不會延誤套用。
    thala_store::write::pauses::apply_queued(connection).map_err(store_error)?;
    // owner R62：candidate ref 到期回收是 Core 每個 tick 的獨立清理步驟，不屬 worktree 清理；
    // 它逐 ref 記錄錯誤、不回傳 Err，所以與下方 `cleanup::run` 互不阻擋。
    cleanup::recycle_for_repos(connection, &mut checkouts, now);
    cleanup::run(connection, config, &mut checkouts)?;
    for claim in &open_claims {
        if stop_requested(&config.paths.state_dir) {
            return Ok(());
        }
        let Some((git, _access)) = checkouts.for_claim(claim) else {
            continue;
        };
        if let Err(error) = crate::harvest::resume_planner_adoptions(connection, git, &claim.id) {
            match error {
                crate::harvest::PlannerResumeError::Facts(error) => {
                    persist_facts_unavailable_view(connection, &claim.id, now, &error)?
                }
                crate::harvest::PlannerResumeError::Adoption(error) => {
                    persist_planner_adoption_failure_view(connection, &claim.id, now, &error)?
                }
            }
        }
    }
    Ok(())
}

fn request_job_cancellations(
    connection: &Connection,
    config: &DaemonConfig,
    runtime_instance_id: &str,
    isolation: JobIsolation,
    now: u64,
) {
    let claims = match thala_store::facts::load_uncollected_launched_claims(connection) {
        Ok(claims) => claims,
        Err(error) => {
            eprintln!("Core could not load launched jobs for cancellation: {error}");
            return;
        }
    };
    for claim in claims {
        let facts = match thala_store::facts::load_claim_facts_with_runtime(
            connection,
            &claim,
            runtime_instance_id,
            now,
        ) {
            Ok(facts) => facts,
            Err(error) => {
                eprintln!("Core could not load {} for cancellation: {error}", claim);
                continue;
            }
        };
        for (reason, detail) in [
            (
                CancelReason::ClaimRejected,
                "claim was rejected while the job was running",
            ),
            (
                CancelReason::AuthorizationTightened,
                "authorization no longer permits this running job",
            ),
            (
                CancelReason::StaleAttempt,
                "a newer attempt superseded this running job",
            ),
        ] {
            for target in thala_domain::agent::cancel_targets(&facts, reason, isolation) {
                if let Err(error) = request_cancel(connection, target, reason, detail) {
                    eprintln!("Core could not request {reason:?} cancellation: {error}");
                }
            }
        }
        for job in facts
            .jobs
            .iter()
            .filter(|job| job.current && matches!(job.state, JobState::Launched(_)))
        {
            let timeout = job_timeout(config, job);
            let launched_unix = connection.query_row(
                "SELECT launched_unix FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get::<_, u64>(0),
            );
            let Ok(launched_unix) = launched_unix else {
                eprintln!("Core could not read launch time for {}", job.r#ref.job);
                continue;
            };
            if timeout_elapsed(launched_unix, now, timeout) {
                if let Err(error) = request_cancel(
                    connection,
                    job.r#ref.clone(),
                    CancelReason::Timeout,
                    "configured job timeout elapsed",
                ) {
                    eprintln!("Core could not request timeout cancellation: {error}");
                }
            }
        }
    }
}

fn request_cancel(
    connection: &Connection,
    job: JobRef,
    reason: CancelReason,
    detail: &str,
) -> io::Result<()> {
    let intent = CancelIntent {
        job,
        reason,
        detail: thala_domain::ids::NonEmptyString::new(detail)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error.to_string()))?,
        origin: DecisionOrigin::Core,
    };
    thala_store::write::request_job_cancel(connection, &intent).map_err(store_error)
}

fn job_timeout(config: &DaemonConfig, job: &Job) -> u64 {
    if job.agent_model.is_local_gate() {
        return config.gate_timeout_secs;
    }
    config
        .job_timeout_secs
        .get(&job.persona)
        .copied()
        .unwrap_or(match job.persona {
            thala_domain::persona::Persona::Builder => 3600,
            thala_domain::persona::Persona::Reviewer => 1800,
            thala_domain::persona::Persona::Planner => 900,
        })
}

fn timeout_elapsed(launched_unix: u64, now: u64, timeout_secs: u64) -> bool {
    now.saturating_sub(launched_unix) > timeout_secs
}

fn next_slow_tick_streak(previous: u32, elapsed: Duration) -> u32 {
    if elapsed > Duration::from_secs(5) {
        previous.saturating_add(1)
    } else {
        0
    }
}

/// §6.6 第 3 點：daemon 每 60 秒掃一次 state witness（掃描本體在 `cli_m5::witness`）。
const WITNESS_SCAN_INTERVAL: Duration = Duration::from_secs(60);

/// 記住上一次掃描嘗試的時刻；失敗的嘗試同樣佔用該次節流，不會每個 tick 重試。
#[derive(Default)]
struct WitnessScanPacer {
    last_attempt: Option<Instant>,
}

/// 到期才執行 `scan`；失敗只記 log，不中止 Core 主迴圈。
fn witness_scan_paced(
    pacer: &mut WitnessScanPacer,
    now: Instant,
    scan: impl FnOnce() -> Result<(), thala_store::connection::StoreError>,
) {
    if let Some(previous) = pacer.last_attempt {
        if now.saturating_duration_since(previous) < WITNESS_SCAN_INTERVAL {
            return;
        }
    }
    pacer.last_attempt = Some(now);
    if let Err(error) = scan() {
        eprintln!("state witness scan failed: {error}");
    }
}

fn witness_scan_tick(connection: &Connection, pacer: &mut WitnessScanPacer) {
    witness_scan_paced(pacer, Instant::now(), || {
        crate::cli_m5::witness::witness_scan_once(connection, unix_now()).map(drop)
    });
}

fn tick_elapsed(started: Instant, _config: &DaemonConfig) -> Duration {
    #[cfg(feature = "test-support")]
    if let Some(elapsed_ms) = _config
        .inherited_env
        .get("THALA_TEST_CORE_TICK_ELAPSED_MS")
        .and_then(|value| value.parse::<u64>().ok())
    {
        return Duration::from_millis(elapsed_ms);
    }
    started.elapsed()
}

#[cfg(feature = "test-support")]
type BeforeSupersedeHook = Box<dyn FnOnce(&Connection, &thala_domain::job::JobRef)>;

#[cfg(feature = "test-support")]
thread_local! {
    static BEFORE_SUPERSEDE: std::cell::RefCell<Option<BeforeSupersedeHook>> = std::cell::RefCell::new(None);
}

/// 測試用入口：在 Core 準備 supersede 前執行一次注入的狀態變更。
#[cfg(feature = "test-support")]
pub fn process_claim_with_supersede_hook_for_test(
    connection: &Connection,
    config: &DaemonConfig,
    git: &mut GitCli,
    claim: &thala_domain::ids::ClaimId,
    now: u64,
    hook: impl FnOnce(&Connection, &thala_domain::job::JobRef) + 'static,
) -> io::Result<()> {
    BEFORE_SUPERSEDE.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
    let result = process_claim(
        connection,
        config,
        "test-runtime",
        JobIsolation::SameUidOptIn,
        git,
        claim,
        now,
    );
    BEFORE_SUPERSEDE.with(|slot| {
        slot.borrow_mut().take();
    });
    result
}

fn process_claim(
    connection: &Connection,
    config: &DaemonConfig,
    runtime_instance_id: &str,
    isolation: JobIsolation,
    git: &mut GitCli,
    claim: &thala_domain::ids::ClaimId,
    now: u64,
) -> io::Result<()> {
    if claim_is_closed(connection, claim)? {
        // The open-claim snapshot was taken before another claim in this tick closed it.
        return Ok(());
    }
    // Derivation and reconciliation also run merge-tree --write-tree. Leave all pending
    // work intact during maintenance, including the missing-ref grace counters.
    if !crate::gates::git_effects_open(connection)? {
        return Ok(());
    }
    let mut facts =
        match load_claim_facts_for_tick(connection, claim, runtime_instance_id, now, config) {
            Ok(facts) => facts,
            Err(error) => {
                persist_facts_unavailable_view(connection, claim, now, &error)?;
                return Ok(());
            }
        };
    // The facts loader must first isolate malformed snapshots. An adoption
    // read error must not bypass that existing recovery path (C6).
    let adopted = match crate::harvest::resume_planner_adoptions(connection, git, claim) {
        Ok(adopted) => adopted,
        Err(error) => {
            match error {
                crate::harvest::PlannerResumeError::Facts(error) => {
                    persist_facts_unavailable_view(connection, claim, now, &error)?
                }
                crate::harvest::PlannerResumeError::Adoption(error) => {
                    persist_planner_adoption_failure_view(connection, claim, now, &error)?
                }
            }
            return Ok(());
        }
    };
    if adopted {
        facts = match load_claim_facts_for_tick(connection, claim, runtime_instance_id, now, config)
        {
            Ok(facts) => facts,
            Err(error) => {
                persist_facts_unavailable_view(connection, claim, now, &error)?;
                return Ok(());
            }
        };
    }
    let git_reconciliation_path =
        Path::new(&config.paths.state_dir).join("core-git-operation-reconciliation.json");
    let Some(changed) = reconcile_pending_git_operations_for_tick(
        connection,
        git,
        &facts,
        Some(&git_reconciliation_path),
        now,
        120,
    )?
    else {
        // 合併結果尚無法驗證，不得以未完成的查詢繼續本輪推導或再次執行。
        return Ok(());
    };
    if changed {
        facts = match load_claim_facts_for_tick(connection, claim, runtime_instance_id, now, config)
        {
            Ok(facts) => facts,
            Err(error) => {
                persist_facts_unavailable_view(connection, claim, now, &error)?;
                return Ok(());
            }
        };
    }
    if thala_store::write::pauses::is_paused(connection, claim).map_err(store_error)? {
        // 只保存已採用的成果。不得以完整推導重新入列、派工或套用回答。
        let path =
            Path::new(&config.paths.state_dir).join("core-git-operation-reconciliation.json");
        for intent in thala_domain::next_step::collected_candidate_refs(&facts, git) {
            run_git_operation_with_state(connection, git, &facts, &intent, Some(&path))?;
        }
        return Ok(());
    }
    admit_merged_queue(connection, &facts, git)?;
    let mut derivation = derive_core_step_for_tick(connection, &facts, git, config, now)?;
    let mut step = match derivation {
        Derivation::Continue(step) => step,
        Derivation::Close(closure) => {
            let mut closing = Vec::new();
            if matches!(closure, thala_domain::closure::Closure::Done(_)) {
                let mut statement = connection.prepare(
                    "WITH RECURSIVE subtree(claim_id) AS (SELECT ?1 UNION ALL SELECT c.claim_id FROM claims c JOIN subtree s ON c.parent_claim_id = s.claim_id) SELECT c.claim_id FROM claims c JOIN subtree s ON c.claim_id = s.claim_id WHERE c.closure_kind IS NULL ORDER BY c.claim_id"
                ).map_err(store_error)?;
                closing = statement
                    .query_map([claim.as_ref()], |row| row.get::<_, String>(0))
                    .map_err(store_error)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(store_error)?;
            }
            let closed = thala_store::write::close_claim_with_retention(
                connection,
                claim,
                &closure,
                i64::try_from(now).unwrap_or(i64::MAX),
                i64::try_from(config.retention_secs).unwrap_or(i64::MAX),
            );
            match closed {
                Ok(()) => {
                    for id in closing {
                        let id = thala_domain::ids::ClaimId::from(id);
                        if let Err(error) = persist_terminal_view(connection, &id, now) {
                            eprintln!("claim {id} 的終局 view 寫入失敗：{error}");
                        }
                    }
                }
                Err(error) if matches!(closure, thala_domain::closure::Closure::Done(_)) => {
                    if claim_is_closed(connection, claim)? {
                        // A concurrent same-tick close is already authoritative (P2).
                        return Ok(());
                    }
                    if facts.child_spawns.is_empty() {
                        return Err(store_error(error));
                    }
                    persist_parent_done_cascade_failure_view(connection, claim, now, &error)?;
                    return Ok(());
                }
                Err(error) => return Err(store_error(error)),
            }
            return Ok(());
        }
    };

    if has_ready_action(&step) {
        match scan_skills(connection, config, now) {
            Ok(fresh) => {
                let prior = facts
                    .snapshots
                    .get(&SnapshotKind::SkillList)
                    .and_then(|snapshot| match &snapshot.body {
                        SnapshotBody::SkillList(list) => Some(list.list_digest()),
                        _ => None,
                    });
                if prior != Some(fresh.list_digest()) {
                    insert_skill_snapshot(connection, fresh, now)?;
                    facts = match load_claim_facts_for_tick(
                        connection,
                        claim,
                        runtime_instance_id,
                        now,
                        config,
                    ) {
                        Ok(facts) => facts,
                        Err(error) => {
                            persist_facts_unavailable_view(connection, claim, now, &error)?;
                            return Ok(());
                        }
                    };
                    derivation = derive_core_step_for_tick(connection, &facts, git, config, now)?;
                    let Derivation::Continue(updated) = derivation else {
                        return Ok(());
                    };
                    step = updated;
                }
            }
            Err(error) => {
                // Keep the already-pinned, completed list: a half-published generation cannot
                // turn a valid ReadyJob into a Core failure or a different skill snapshot.
                eprintln!("SkillGenerationIncomplete: {error}");
            }
        }
    }

    let mut actions = step.actions().to_vec();
    let mut binding_actions = if facts
        .jobs
        .iter()
        .any(|job| job.current && matches!(job.state, JobState::Ready))
    {
        let neutral = thala_domain::job::capacity_neutral_facts(&facts);
        match derive_core_step_for_tick(connection, &neutral, git, config, now)? {
            Derivation::Continue(neutral_step) => neutral_step.actions().to_vec(),
            Derivation::Close(_) => actions.clone(),
        }
    } else {
        actions.clone()
    };
    if isolation == JobIsolation::SameUidOptIn
        && !facts
            .latest_authorization
            .as_ref()
            .unwrap_or(&facts.authorization)
            .same_uid_opt_in
    {
        let blocked = block_unauthorized_ready_actions(&mut actions, &mut binding_actions);
        if blocked {
            step.diagnostics
                .push(thala_domain::next_step::Diagnostic::ResourcePolicy(
                    "同 UID 執行未經授權 opt-in，未派工".to_owned(),
                ));
        }
    }
    keep_launching_across_restore(
        connection,
        &facts,
        git,
        config,
        now,
        isolation,
        &mut actions,
        &mut binding_actions,
    )?;
    let reconciled = thala_domain::job::reconcile_pending_ready(&facts, &actions, &binding_actions);
    if facts.scheduling.is_some() {
        use_committed_selection_traces(
            connection,
            &facts,
            &reconciled.keep_pending,
            &mut step.selection_traces,
        );
    }
    let Some(reselect_old) =
        supersede_or_collect_reselect(connection, &facts, &reconciled.supersede, now)?
    else {
        // facts 已過期；下一輪重新推導，不能用舊結果派工。
        return Ok(());
    };
    // A kept pending Ready row already is the job for its stage. Its effective ReadyJob only
    // carries the row's binding for the view, so dispatching it would add a second Ready row.
    let kept_stages = kept_pending_stages(&facts.jobs, &reconciled.keep_pending);
    let mut effective_actions = reconciled.effective_actions;
    if effective_actions.is_empty() {
        effective_actions.push(NextAction::Blocked {
            reason: BlockedReason::NoLegalPath {
                diagnostics: step.diagnostics.clone(),
            },
        });
    }
    let mut effective_step = NextStep::new(
        effective_actions[0].clone(),
        effective_actions[1..].to_vec(),
        step.diagnostics,
        step.trace,
    );
    fallback::apply_selection(
        &mut effective_step,
        step.selection_traces,
        config,
        connection,
    )?;
    if let Some(forge) = config.forge.as_ref() {
        forge_intent::request_for_claim(
            connection,
            &facts,
            &effective_step.trace,
            &forge.repo_slug,
        )?;
    } else if let Some(repo) = config
        .repos
        .iter()
        .find(|repo| repo.repo_id == facts.claim.repo.as_ref())
    {
        if let Some(forge) = repo.forge.as_ref() {
            forge_intent::request_for_repo(
                connection,
                &facts,
                &effective_step.trace,
                &forge.repo_slug,
                Some(&repo.repo_id),
            )?;
        }
    }
    let mut view =
        thala_domain::projection::derived_view_for(&effective_step, &facts, &facts.workflow, now);
    for (action, label) in effective_step
        .actions()
        .iter()
        .zip(&mut view.rendered.actions)
    {
        if matches!(
            action,
            NextAction::AskMainAgent(thala_domain::next_step::Question::FinalApproval(_))
        ) {
            if let Some(note) = thala_domain::review::deferred_note(&facts) {
                label.push_str(&crate::feedback::scrub(&note, &BTreeMap::new()));
            }
        }
    }
    if effective_step
        .trace
        .removed
        .iter()
        .any(|(producer, reason)| {
            matches!(reason, BlockedReason::NoEligibleAgentModel)
                && matches!(producer, thala_domain::next_step::Producer::Stage { stage, .. }
                if thala_domain::next_step::plan_review::plan_for_stage(&facts, stage).is_some())
        })
    {
        for (action, label) in effective_step
            .actions()
            .iter()
            .zip(&mut view.rendered.actions)
        {
            if matches!(
                action,
                NextAction::Blocked {
                    reason: BlockedReason::NoEligibleAgentModel
                }
            ) {
                label.push_str("（無可用 plan reviewer；請更新授權模型或模型可用狀態）");
            }
        }
    }
    thala_store::write::persist_derived_view(connection, &view).map_err(store_error)?;
    if let Err(error) = m5_approval_wait_record(connection, &facts.claim.id, &effective_step, now) {
        // 量測紀錄失敗不擋 Core 推進（下一 tick 重試；缺列由報表判 Unmeasurable）。
        eprintln!("Core approval wait record failed for {claim}: {error}");
    }

    // EnqueueMergeQueue is rendered as Waiting. It still needs admission: otherwise
    // a fresh claim waits forever for a queue entry that no job/Git action will write.
    if effective_step.trace.queue_event.is_some()
        && !effective_step.actions().iter().any(|action| {
            matches!(
                action,
                NextAction::ReadyJob(_) | NextAction::GitOperation(_)
            )
        })
    {
        thala_store::write::admit(
            connection,
            &facts,
            &effective_step,
            &Ok(Box::new(effective_step.actions()[0].clone())),
        )
        .map_err(store_error)?;
    }

    let Some(reselected_stages) = run_reselects(
        connection,
        config,
        &facts,
        &effective_step,
        &view,
        &reselect_old,
        now,
    )?
    else {
        return Ok(());
    };
    for action in effective_step.actions() {
        if stop_requested(&config.paths.state_dir) {
            return Ok(());
        }
        match action {
            NextAction::ReadyJob(ready) => {
                dispatch_ready_action(
                    connection,
                    config,
                    &facts,
                    &effective_step,
                    &view,
                    action,
                    ready,
                    &kept_stages,
                    &reselected_stages,
                    now,
                );
            }
            NextAction::GitOperation(intent) => {
                let requested = Ok(Box::new(action.clone()));
                if thala_store::write::admit(connection, &facts, &effective_step, &requested)
                    .is_ok()
                {
                    let state_path = Path::new(&config.paths.state_dir)
                        .join("core-git-operation-reconciliation.json");
                    if let Err(error) = run_git_operation_with_state(
                        connection,
                        git,
                        &facts,
                        intent,
                        Some(&state_path),
                    ) {
                        eprintln!("Core Git operation failed for {}: {error}", claim);
                    }
                }
            }
            NextAction::CreateChildClaim(intent) => {
                if let Err(error) = m5_child_claim_dispatch(connection, &facts, intent) {
                    eprintln!("Core child claim dispatch failed for {}: {error}", claim);
                }
            }
            _ => {}
        }
    }
    for (request_id, request) in
        thala_store::facts::load_pending_answer_requests(connection, claim).map_err(store_error)?
    {
        // 恢復後先重新排隊。等輪到這張 claim，再由原判定核對核准與 ship candidate。
        use thala_domain::next_step::{Question, WaitingCondition};
        if matches!(request.question, Question::FinalApproval(ref id)
            if facts.ship_candidates.iter().any(|s| s.id == *id))
            && effective_step.actions().iter().any(|action| {
                matches!(
                    action,
                    NextAction::Waiting(WaitingCondition::MergeQueueTurn { .. })
                )
            })
        {
            continue;
        }
        if thala_store::write::apply_answer_request_for_tick(
            connection,
            &request_id,
            &effective_step,
            config.child_allowance_cap.as_ref(),
            now,
            config.retention_secs,
        )
        .map_err(store_error)?
        {
            persist_terminal_view(connection, claim, now)?;
            break;
        }
    }
    Ok(())
}

/// Admit the V8 queue transition through the store's IMMEDIATE transaction. Git history
/// and the expected entry are read first; the reducer rechecks the head under the writer lock.
fn admit_merged_queue(connection: &Connection, facts: &ClaimFacts, git: &GitCli) -> io::Result<()> {
    use thala_domain::git_operation::reconcile_merge;
    use thala_domain::merge_queue::queue_event_after_merge;
    let Some(operation) = facts
        .git_operations
        .iter()
        .filter(|op| op.kind == GitOperationKind::Merge)
        .max_by(|a, b| (a.requested_seq, &a.id).cmp(&(b.requested_seq, &b.id)))
    else {
        return Ok(());
    };
    let Some(ship) = operation
        .ship_candidate
        .as_ref()
        .and_then(|id| facts.ship_candidates.iter().find(|ship| &ship.id == id))
    else {
        return Ok(());
    };
    let history = ConflictPreviewHistory::for_merge(facts, git, Some(connection), Some(operation));
    let reconciliation = reconcile_merge(operation, ship, &history);
    history.check_queries()?;
    let key = thala_store::merge_queue::key_for(
        facts.claim.repo.clone(),
        facts.claim.target_branch.clone(),
    );
    use rusqlite::OptionalExtension;
    let ready_seq = connection.query_row(
        "SELECT ready_seq FROM merge_queue WHERE claim_id = ?1 AND repo = ?2 AND target_branch = ?3",
        rusqlite::params![facts.claim.id.as_ref(), key.repo.as_ref(), key.branch.as_ref()],
        |row| row.get::<_, u64>(0),
    ).optional().map_err(store_error)?;
    let Some(event) = ready_seq.and_then(|seq| {
        queue_event_after_merge(
            &facts.merge_queue,
            &facts.claim.id,
            Seq(seq),
            &reconciliation,
        )
    }) else {
        return Ok(());
    };
    let admitted = thala_store::merge_queue::apply_event(connection, &key, &event);
    match admitted {
        Ok(_) => Ok(()),
        Err(error @ thala_store::connection::StoreError::MergeQueueHeadMismatch { .. }) => {
            eprintln!("merge queue head 已改變，claim {}：{error}", facts.claim.id);
            Ok(())
        }
        Err(error) => Err(store_error(error)),
    }
}

// ---- M5 掛點（規格 §13.4；WP0 預留空函式，各包實作本體，不改既有行為）----

/// §13.4「取樣器」：daemon 主迴圈每 tick 單行呼叫（WP8 實作）。
fn m5_trial_sampler_tick(connection: &Connection, config: &DaemonConfig, now_unix: u64) {
    crate::trial_sampler::sampler_tick(connection, config, now_unix);
}

/// §13.4「hold 檢查點」：每 tick 的 reconcile 段（WP16 實作）。
fn m5_hold_checkpoint(connection: &Connection, now_unix: u64) -> io::Result<()> {
    m5_child_claims::settle_holds(connection, now_unix)
}

/// §13.4「代理程序啟停」：daemon 主迴圈啟動處（WP14 實作；provider 未註冊則不啟動）。
fn m5_judgment_proxy_lifecycle(_config: &DaemonConfig) {}

/// §13.4「shadow worker 啟停」：shadow worker 啟動之前（WP14 實作）。
fn m5_shadow_worker_lifecycle(_config: &DaemonConfig) {}

/// §13.4「approval wait 寫入」：推導下一步後（WP7 實作）。
fn m5_approval_wait_record(
    connection: &Connection,
    claim: &thala_domain::ids::ClaimId,
    step: &NextStep,
    now: u64,
) -> io::Result<()> {
    m5_concurrency::record_approval_waits(connection, claim, step, now)
}

/// §13.4「CreateChildClaim 分派」：與 GitOperation 同層的 match arm（WP7 預留空函式，WP16 實作）。
fn m5_child_claim_dispatch(
    connection: &Connection,
    _facts: &ClaimFacts,
    intent: &thala_domain::child_claim::ChildClaimIntent,
) -> io::Result<()> {
    m5_child_claims::dispatch(connection, intent, unix_now())
}

/// §13.4「派工後 shadow 呼叫」：CoreDispatchAfterCommit 之後（WP14 實作）。
fn m5_shadow_after_dispatch() {}

// WP9 owner ruling (2026-10-26, amended 2026-10-28): Authorization is never
// rewritten for non-pi models, so a child claim inherits the full grant. A
// cooling non-pi model is overlaid on the resource section instead (subscription
// rows, synthesized when absent), in two stages:
//   1. mark it temporarily unavailable (`five_hour_exhausted`), so the domain's
//      real eligibility rules (OwnerDisabled, subscription state) pick any
//      alternative model;
//   2. only if that derivation is Blocked(NoEligibleAgentModel) or asks the main
//      agent, mark the same models `rate_limited_retry_after_secs` instead, so
//      the claim waits (F-THR1, §9.7) rather than Blocking or Asking.
// pi-harness models are the exception: the domain schedules them via the pi
// capacity branch before subscription matching, so a subscription row has no
// effect and throttled ones stay narrowed out of the candidate set. Nothing here
// is persisted; it is only this derivation's copy.
// 例外：被退回後的修復沿用產生 candidate 的模型（`repair_kept_model`）。該模型在還沒覆蓋冷卻的
// 事實下能用、也還沒改派，而且正在冷卻時，直接走 `overlaid(true)` 等待；否則第一階段會把它當成
// 5 小時用盡而改派。
/// M5 出關 P10b（sol 審查 F）：仍在跑的 job 超過 job 逾時、kill 寬限之後再過這段時間仍未收取，
/// 視為取消無法確認 process tree 結束或 harvest 持續失敗。
const STALLED_RUNNING_JOB_GRACE_SECS: u64 = 900;

/// 推導這個 tick 的下一步。等待 `RunningJob` 的出口（M5 出關 P10b，sol 審查 F）：等待的 job
/// 已停滯（`stalled_waits_at_retry_limit`）且該 stage 的重試數已達上限時，以「該 job 不再是 current」
/// 重新推導一次，讓推導照原本的 `RetryExhausted` 進入阻塞（等待主 agent）。只在重新推導沒有任何
/// `ReadyJob`、且含 `Blocked` 時採用；否則維持原本的等待，程序結束未確認前不派 successor。
fn derive_core_step_for_tick(
    connection: &Connection,
    facts: &ClaimFacts,
    git: &mut GitCli,
    config: &DaemonConfig,
    now: u64,
) -> io::Result<Derivation> {
    let derivation = derive_core_step_for_tick_once(connection, facts, git, config, now)?;
    let stalled = stalled_waits_at_retry_limit(connection, facts, config, now, &derivation);
    if stalled.is_empty() {
        return Ok(derivation);
    }
    let mut released = facts.clone();
    for job in released
        .jobs
        .iter_mut()
        .filter(|job| stalled.contains(&job.r#ref))
    {
        job.current = false;
    }
    let rederived = derive_core_step_for_tick_once(connection, &released, git, config, now)?;
    let blocks_without_dispatch = matches!(&rederived, Derivation::Continue(step)
        if !step.actions().iter().any(|action| matches!(action, NextAction::ReadyJob(_)))
            && step
                .actions()
                .iter()
                .any(|action| matches!(action, NextAction::Blocked { .. })));
    Ok(if blocks_without_dispatch {
        rederived
    } else {
        derivation
    })
}

/// 推導結果中等待的 `RunningJob`，若該 job 仍 current＋Launched、launch 之後已超過
/// job 逾時＋`kill_grace_secs`＋`STALLED_RUNNING_JOB_GRACE_SECS`，且其 stage 的重試數已達授權
/// 上限，就列為停滯。讀不到 launch 時間時不列（維持等待）。重試上限取最新生效的授權
/// （`child_claim::effective_authorization`，與 `derive_next_step` 相同）：授權收緊後以新的上限判定。
fn stalled_waits_at_retry_limit(
    connection: &Connection,
    facts: &ClaimFacts,
    config: &DaemonConfig,
    now: u64,
    derivation: &Derivation,
) -> BTreeSet<JobRef> {
    let mut stalled = BTreeSet::new();
    let Derivation::Continue(step) = derivation else {
        return stalled;
    };
    for action in step.actions() {
        let NextAction::Waiting(thala_domain::next_step::WaitingCondition::RunningJob(waiting)) =
            action
        else {
            continue;
        };
        let Some(job) = facts.jobs.iter().find(|job| {
            &job.r#ref == waiting && job.current && matches!(job.state, JobState::Launched(_))
        }) else {
            continue;
        };
        let retries = step
            .trace
            .reconciled
            .retry_counts
            .get(&job.stage)
            .copied()
            .unwrap_or(0);
        if retries < thala_domain::retry::limit(facts, &job.stage) {
            continue;
        }
        let Ok(launched_unix) = connection.query_row(
            "SELECT launched_unix FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get::<_, u64>(0),
        ) else {
            continue;
        };
        let limit = job_timeout(config, job)
            .saturating_add(config.kill_grace_secs)
            .saturating_add(STALLED_RUNNING_JOB_GRACE_SECS);
        if timeout_elapsed(launched_unix, now, limit) {
            stalled.insert(job.r#ref.clone());
        }
    }
    stalled
}

fn derive_core_step_for_tick_once(
    connection: &Connection,
    facts: &ClaimFacts,
    git: &mut GitCli,
    config: &DaemonConfig,
    now: u64,
) -> io::Result<Derivation> {
    let deadlines = crate::harvest::provider_throttle_deadlines(connection, config, now)
        .map_err(store_error)?;
    let mut excluded = BTreeMap::new();
    let mut overlays = Vec::new();
    if !deadlines.is_empty() {
        for model in std::iter::once(&facts.authorization)
            .chain(facts.latest_authorization.as_ref())
            .flat_map(|authorization| &authorization.allowed_agent_models)
        {
            let Some((provider, until)) = crate::harvest::classified_provider(model, config)
                .and_then(|provider| deadlines.get(&provider).map(|until| (provider, *until)))
            else {
                continue;
            };
            excluded.insert(model.clone(), format!("provider 限流退避或冷卻至 {until}"));
            if model.harness == "pi" {
                continue;
            }
            let name = serde_json::to_value(provider)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .unwrap_or_else(|| format!("{provider:?}").to_lowercase());
            overlays.push((model.clone(), until, format!("provider-throttle:{name}")));
        }
    }

    // 只有冷卻中的 pi 要先縮小授權。其餘情況先借用原始資料推導。
    let mut available_facts = std::borrow::Cow::Borrowed(facts);
    if excluded.keys().any(|model| model.harness == "pi") {
        let filtered = available_facts.to_mut();
        for authorization in std::iter::once(&mut filtered.authorization)
            .chain(filtered.latest_authorization.as_mut())
        {
            authorization
                .allowed_agent_models
                .retain(|model| model.harness != "pi" || !excluded.contains_key(model));
        }
    }
    // 冷卻只改變選模條件，各次推導都要能完成同一個 claim 的 Git 查詢。
    let mut history = ConflictPreviewHistory::new(facts, git, Some(connection));
    history.scrub_environment = Some(&config.inherited_env);
    let derive =
        |facts: &ClaimFacts| derive_core_step_with_history(facts, &history, &config.harness_tables);
    let mut derivation = if overlays.is_empty() {
        derive(&available_facts)
    } else {
        let kept_cooling = matches!(derive(&available_facts), Derivation::Continue(step)
            if thala_domain::next_step::repair_kept_model(&available_facts, &step)
                .is_some_and(|model| overlays.iter().any(|(cooling, _, _)| *cooling == model)));
        let mut overlaid = available_facts.into_owned();
        let derive_overlaid = |overlaid: &mut ClaimFacts, retry_after_wait: bool| {
            // The domain treats an allowed model without a subscription row as
            // available when it is the first candidate, but only picks a row
            // that says so as the alternative for an unavailable one. Mirror
            // the first rule so a cooling model can fall back to it.
            let mut unobserved = Vec::new();
            for authorization in std::iter::once(&overlaid.authorization)
                .chain(overlaid.latest_authorization.as_ref())
            {
                for model in &authorization.allowed_agent_models {
                    let known = overlays.iter().any(|(m, _, _)| m == model)
                        || overlaid
                            .resources
                            .subscriptions
                            .iter()
                            .any(|row| &row.agent_model == model)
                        || unobserved.contains(model);
                    if !known && model.harness != "pi" {
                        unobserved.push(model.clone());
                    }
                }
            }
            for model in unobserved {
                overlaid.resources.subscriptions.push(
                    thala_domain::resource::SubscriptionAvailability {
                        subscription: format!("unobserved:{}", model.harness),
                        agent_model: model,
                        weekly_remaining_pct: None,
                        five_hour_exhausted: false,
                        rate_limited_retry_after_secs: None,
                        credential_ok: true,
                        cli_present: true,
                        weekly_reset_unix: None,
                        five_hour_reset_unix: None,
                        observed_unix: None,
                        valid_until_unix: None,
                        weekly_observed_unix: None,
                        five_hour_observed_unix: None,
                    },
                );
            }
            for (model, until, subscription) in &overlays {
                let retry_after = until.saturating_sub(now).max(1);
                let subscriptions = &mut overlaid.resources.subscriptions;
                let row = match subscriptions
                    .iter()
                    .position(|row| &row.agent_model == model)
                {
                    Some(index) => &mut subscriptions[index],
                    None => {
                        subscriptions.push(thala_domain::resource::SubscriptionAvailability {
                            subscription: subscription.clone(),
                            agent_model: model.clone(),
                            weekly_remaining_pct: None,
                            five_hour_exhausted: false,
                            rate_limited_retry_after_secs: None,
                            credential_ok: true,
                            cli_present: true,
                            weekly_reset_unix: None,
                            five_hour_reset_unix: None,
                            observed_unix: None,
                            valid_until_unix: None,
                            weekly_observed_unix: None,
                            five_hour_observed_unix: None,
                        });
                        subscriptions.last_mut().expect("row just pushed")
                    }
                };
                if retry_after_wait {
                    row.rate_limited_retry_after_secs = Some(
                        row.rate_limited_retry_after_secs
                            .map_or(retry_after, |v| v.max(retry_after)),
                    );
                } else {
                    // A harvested Retry-After would make the domain answer
                    // WaitingOnly before it ever tries an alternative model.
                    // 保留先改選、無替代才等待的判斷。只有本輪合成的排除
                    // 才記成限流，原本已耗盡的 5 小時額度仍保留真實原因。
                    if !row.five_hour_exhausted {
                        if let Some(policy) = &mut overlaid.scheduling {
                            policy.provider_cooldowns.insert(model.clone());
                        }
                    }
                    row.rate_limited_retry_after_secs = None;
                    row.five_hour_exhausted = true;
                    row.five_hour_reset_unix =
                        Some(row.five_hour_reset_unix.map_or(*until, |v| v.max(*until)));
                }
            }
            derive(overlaid)
        };
        let first = derive_overlaid(&mut overlaid, kept_cooling);
        let needs_wait = !kept_cooling
            && matches!(&first, Derivation::Continue(step)
            if step.actions().iter().any(|action| matches!(
                action,
                NextAction::Blocked { reason: BlockedReason::NoEligibleAgentModel }
                    | NextAction::AskMainAgent(_)
            )));
        if needs_wait {
            // 第二次推導沿用縮小後的授權，還原第一次改選用的訂閱列和冷卻標記。
            if let Some(policy) = &mut overlaid.scheduling {
                policy.provider_cooldowns.clear();
            }
            overlaid
                .resources
                .subscriptions
                .clone_from(&facts.resources.subscriptions);
            derive_overlaid(&mut overlaid, true)
        } else {
            first
        }
    };
    // GitHistoryPort 的空值無法區分查無資料與查詢失敗。後者不得據以寫入，留給下一輪重新推導。
    history.check_queries()?;
    if let Derivation::Continue(step) = &mut derivation {
        for trace in step.selection_traces.values_mut() {
            trace.excluded.extend(
                excluded
                    .iter()
                    .map(|(model, reason)| (model.clone(), reason.clone())),
            );
        }
    }
    Ok(derivation)
}

#[cfg(test)]
fn derive_core_step(
    facts: &ClaimFacts,
    git: &mut GitCli,
    harness_tables: &[HarnessCommandTable],
) -> Derivation {
    derive_core_step_with_gate(None, facts, git, harness_tables, &BTreeMap::new())
}

#[cfg(test)]
fn derive_core_step_with_gate(
    connection: Option<&Connection>,
    facts: &ClaimFacts,
    git: &mut GitCli,
    harness_tables: &[HarnessCommandTable],
    environment: &BTreeMap<String, String>,
) -> Derivation {
    let mut history = ConflictPreviewHistory::new(facts, git, connection);
    history.scrub_environment = Some(environment);
    derive_core_step_with_history(facts, &history, harness_tables)
}

fn derive_core_step_with_history(
    facts: &ClaimFacts,
    history: &dyn thala_domain::ports::GitHistoryPort,
    harness_tables: &[HarnessCommandTable],
) -> Derivation {
    let initial = thala_domain::next_step::derive_next_step(facts, history, &DeterministicFallback);
    let Derivation::Continue(step) = initial else {
        return initial;
    };
    // Exit evidence allows retries in the domain, but a job's successful result
    // may still be awaiting this tick's harvest (planner: plan adoption; builder
    // or reviewer: candidate／evidence). For every persona keep only that stage
    // waiting until collection (#111); do not reorder the tick phases.
    let mut awaiting_collection = None;
    for (i, action) in step.actions().iter().enumerate() {
        if let NextAction::ReadyJob(ready) = action {
            if let Some(job) = facts.jobs.iter().find(|job| {
                job.current
                    && job.stage == ready.stage
                    && matches!(
                        job.state,
                        JobState::Launched(_) | JobState::Terminal { collected: false }
                    )
            }) {
                let actions = awaiting_collection.get_or_insert_with(|| step.actions().to_vec());
                actions[i] = NextAction::Waiting(
                    thala_domain::next_step::WaitingCondition::RunningJob(job.r#ref.clone()),
                );
            }
        }
    }
    if let Some(actions) = awaiting_collection {
        let mut actions = actions.into_iter();
        let mut waiting = NextStep::new(
            actions.next().expect("已找到等待收取的 job"),
            actions.collect(),
            step.diagnostics,
            step.trace,
        );
        waiting.selection_traces = step.selection_traces;
        return Derivation::Continue(waiting);
    }
    if let Some(name) = broken_required_skill_name(facts) {
        return Derivation::Continue(NextStep::new(
            NextAction::Blocked {
                reason: BlockedReason::RequiredSkillInvalid { name },
            },
            Vec::new(),
            step.diagnostics,
            step.trace,
        ));
    }
    let required_skill_stages = step
        .actions()
        .iter()
        .filter_map(|action| match action {
            NextAction::ReadyJob(ready) => {
                thala_domain::next_step::stage_for_ready_job(facts, &ready.stage)
                    .filter(|stage| {
                        !stage.required_skill_digests.is_empty()
                            || !stage.required_skill_names.is_empty()
                    })
                    .map(|stage| (stage, &ready.agent_model))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    if required_skill_stages.is_empty()
        || required_skill_stages.iter().all(|(stage, model)| {
            model_reports_required_skills(facts, harness_tables, stage, model)
        })
    {
        return Derivation::Continue(step);
    }

    let mut eligible_facts = facts.clone();
    for authorization in std::iter::once(&mut eligible_facts.authorization)
        .chain(eligible_facts.latest_authorization.as_mut())
    {
        authorization.allowed_agent_models.retain(|model| {
            required_skill_stages.iter().all(|(stage, _)| {
                model_reports_required_skills(facts, harness_tables, stage, model)
            })
        });
    }
    thala_domain::next_step::derive_next_step(&eligible_facts, history, &DeterministicFallback)
}

/// How often a persistent, identical lookup failure is summarized on stderr.
const LOOKUP_FAILURE_SUMMARY_INTERVAL: Duration = Duration::from_secs(60);
const LOOKUP_FAILURE_CAPACITY: usize = 256;
const LOOKUP_FAILURE_ERROR_CHARS: usize = 400;

fn lookup_failure_summary(error: &str) -> String {
    error
        .split_whitespace()
        .flat_map(|word| std::iter::once(' ').chain(word.chars()))
        .skip(1)
        .take(LOOKUP_FAILURE_ERROR_CHARS)
        .collect()
}

/// One stderr line for a candidate commit lookup failure. `error` should already be scrubbed; it
/// is collapsed to a single line and bounded here. `suppressed` is the number of identical
/// failures since the previous line.
fn commit_lookup_failure_line(
    claim: &thala_domain::ids::ClaimId,
    candidate: &str,
    error: &str,
    suppressed: u64,
) -> String {
    let summary = lookup_failure_summary(error);
    let repeated = if suppressed > 0 {
        format!("（自上次記錄起另有 {suppressed} 次相同失敗）")
    } else {
        String::new()
    };
    format!(
        "Core 推導的 git 查詢失敗，下一個 tick 重試：操作=commit_of_candidate claim={claim} candidate={candidate} 原因={summary}{repeated}"
    )
}

struct LookupFailureEntry {
    error: String,
    error_hash: u64,
    last_logged: Instant,
    last_updated: Instant,
    suppressed: u64,
}

/// Deduplicates the stderr diagnostic per (claim, candidate): the first failure, a changed error
/// and the recovery are logged at once; a persistent identical failure only once per
/// `LOOKUP_FAILURE_SUMMARY_INTERVAL`.
struct LookupFailureLog {
    entries: BTreeMap<(String, String), LookupFailureEntry>,
}

impl LookupFailureLog {
    const fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }

    fn failure(
        &mut self,
        claim: &thala_domain::ids::ClaimId,
        candidate: &str,
        error: &str,
        now: Instant,
    ) -> Option<String> {
        use std::hash::{Hash, Hasher};
        // Compare the whole scrubbed error without retaining its unbounded tail.
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for word in error.split_whitespace() {
            word.hash(&mut hasher);
        }
        let error_hash = hasher.finish();
        let normalized = lookup_failure_summary(error);
        let key = (claim.to_string(), candidate.to_owned());
        match self.entries.get_mut(&key) {
            Some(entry)
                if entry.error_hash == error_hash
                    && entry.error == normalized
                    && now.saturating_duration_since(entry.last_logged)
                        < LOOKUP_FAILURE_SUMMARY_INTERVAL =>
            {
                entry.last_updated = now;
                entry.suppressed = entry.suppressed.saturating_add(1);
                None
            }
            Some(entry) => {
                let suppressed = if entry.error_hash == error_hash && entry.error == normalized {
                    entry.suppressed
                } else {
                    0
                };
                entry.error = normalized;
                entry.error_hash = error_hash;
                entry.last_logged = now;
                entry.last_updated = now;
                entry.suppressed = 0;
                Some(commit_lookup_failure_line(
                    claim, candidate, error, suppressed,
                ))
            }
            None => {
                if self.entries.len() >= LOOKUP_FAILURE_CAPACITY {
                    if let Some(oldest) = self
                        .entries
                        .iter()
                        .min_by_key(|(_, entry)| entry.last_updated)
                        .map(|(key, _)| key.clone())
                    {
                        self.entries.remove(&oldest);
                    }
                }
                self.entries.insert(
                    key,
                    LookupFailureEntry {
                        error: normalized,
                        error_hash,
                        last_logged: now,
                        last_updated: now,
                        suppressed: 0,
                    },
                );
                Some(commit_lookup_failure_line(claim, candidate, error, 0))
            }
        }
    }

    fn recovered(&mut self, claim: &thala_domain::ids::ClaimId, candidate: &str) -> Option<String> {
        let entry = self
            .entries
            .remove(&(claim.to_string(), candidate.to_owned()))?;
        Some(format!(
            "Core 推導的 git 查詢已恢復：操作=commit_of_candidate claim={claim} candidate={candidate}（自上次記錄起另有 {} 次相同失敗）",
            entry.suppressed
        ))
    }
}

static LOOKUP_FAILURES: std::sync::Mutex<LookupFailureLog> =
    std::sync::Mutex::new(LookupFailureLog::new());

struct ConflictPreviewHistory<'a> {
    git: &'a GitCli,
    query_error: Cell<Option<GitCliError>>,
    scrub_environment: Option<&'a BTreeMap<String, String>>,
    connection: Option<&'a Connection>,
    merge_intent: io::Result<Option<thala_domain::merge_queue::MergeIntentRecord>>,
    unverified_conflict_trees: std::collections::BTreeSet<thala_domain::ids::TreeId>,
    /// R102-F20: context for the stderr line written when a candidate commit lookup fails.
    claim: thala_domain::ids::ClaimId,
    candidate_ids: Vec<(
        thala_domain::candidate::CandidateIdentity,
        thala_domain::ids::CandidateId,
    )>,
}

impl<'a> ConflictPreviewHistory<'a> {
    fn new(facts: &ClaimFacts, git: &'a GitCli, connection: Option<&'a Connection>) -> Self {
        use thala_domain::candidate::CandidateOrigin;
        // Both M1 derivation and queue admission reconcile the latest Merge. Bind their
        // receipt-less history lookup to its durable intent, including while still pending.
        let operation = facts
            .git_operations
            .iter()
            .filter(|operation| operation.kind == GitOperationKind::Merge)
            .max_by(|a, b| (a.requested_seq, &a.id).cmp(&(b.requested_seq, &b.id)));
        let mut history = Self::for_merge(facts, git, connection, operation);
        let resolution_ship_ids = facts
            .candidates
            .iter()
            .filter_map(|candidate| match &candidate.lineage.origin {
                CandidateOrigin::ConflictResolution { ship_candidate, .. } => Some(ship_candidate),
                _ => None,
            })
            .collect::<std::collections::BTreeSet<_>>();
        history.unverified_conflict_trees = facts
            .ship_candidates
            .iter()
            .filter(|ship| ship.conflict.is_some() && resolution_ship_ids.contains(&ship.id))
            .filter_map(|ship| {
                let valid = facts
                    .candidates
                    .iter()
                    .find(|candidate| candidate.id == ship.source)
                    .and_then(|candidate| {
                        history
                            .query(git.candidate_commit_query(&candidate.identity))
                            .flatten()
                    })
                    .and_then(|source| {
                        if connection.is_some_and(|connection| {
                            !crate::gates::git_effects_open(connection).unwrap_or(false)
                        }) {
                            return None;
                        }
                        history.query(git.conflict_preview_matches(
                            &source,
                            &ship.expected_target.commit,
                            &ship.result_tree,
                            ship.conflict.as_ref(),
                        ))
                    })
                    .unwrap_or(false);
                (!valid).then(|| ship.result_tree.clone())
            })
            .collect();
        history
    }

    fn for_merge(
        facts: &ClaimFacts,
        git: &'a GitCli,
        connection: Option<&'a Connection>,
        operation: Option<&GitOperation>,
    ) -> Self {
        let merge_intent = match (connection, operation) {
            (Some(connection), Some(operation)) => {
                thala_store::facts::load_merge_intent(connection, &operation.id)
                    .map_err(store_error)
            }
            _ => Ok(None),
        };
        Self {
            git,
            query_error: Cell::new(None),
            scrub_environment: None,
            connection,
            merge_intent,
            unverified_conflict_trees: BTreeSet::new(),
            claim: facts.claim.id.clone(),
            candidate_ids: facts
                .candidates
                .iter()
                .map(|candidate| (candidate.identity.clone(), candidate.id.clone()))
                .collect(),
        }
    }

    fn record_error(&self, error: GitCliError) {
        self.query_error
            .set(self.query_error.take().or(Some(error)));
    }

    fn query<T>(&self, result: Result<T, GitCliError>) -> Option<T> {
        result.map_err(|error| self.record_error(error)).ok()
    }

    fn check_queries(&self) -> io::Result<()> {
        if let Err(error) = &self.merge_intent {
            return Err(io::Error::other(error.to_string()));
        }
        self.query_error
            .take()
            .map_or(Ok(()), |error| Err(git_error(error)))
    }
}

impl thala_domain::ports::GitHistoryPort for ConflictPreviewHistory<'_> {
    fn tip(
        &self,
        _repo: &thala_domain::ids::RepoId,
        branch: &thala_domain::ids::BranchName,
    ) -> thala_domain::ids::CommitId {
        self.query(self.git.branch_tip(branch))
            .unwrap_or_else(|| thala_domain::ids::CommitId::from(""))
    }

    fn contains(
        &self,
        _repo: &thala_domain::ids::RepoId,
        branch: &thala_domain::ids::BranchName,
        commit: &thala_domain::ids::CommitId,
    ) -> bool {
        self.query(self.git.branch_contains(branch, commit))
            .unwrap_or(false)
    }

    fn tree_of(&self, commit: &thala_domain::ids::CommitId) -> Option<thala_domain::ids::TreeId> {
        // reconcile_merge 在 contains 成功後要求一定有 tree。查詢失敗時以空值維持
        // 該契約，check_queries 會在寫入前捨棄整次推導。
        Some(
            self.query(self.git.tree_id_of(commit))
                .unwrap_or_else(|| thala_domain::ids::TreeId::from("")),
        )
    }

    fn parents(
        &self,
        commit: &thala_domain::ids::CommitId,
    ) -> Option<Vec<thala_domain::ids::CommitId>> {
        self.query(self.git.parents_checked(commit)).flatten()
    }

    fn relation_to_tip(
        &self,
        repo: &thala_domain::ids::RepoId,
        branch: &thala_domain::ids::BranchName,
        commit: &thala_domain::ids::CommitId,
    ) -> thala_domain::ports::Relation {
        use thala_domain::ports::Relation;
        if self.tip(repo, branch) == *commit {
            Relation::IsTip
        } else if self.contains(repo, branch, commit) {
            Relation::Ancestor
        } else {
            Relation::NotInHistory
        }
    }

    fn merge_preview(
        &self,
        target: &thala_domain::ship_candidate::TargetTip,
        source: &thala_domain::ids::CommitId,
        strategy: thala_domain::ship_candidate::MergeStrategy,
    ) -> thala_domain::ports::MergePreview {
        let empty = || thala_domain::ports::MergePreview {
            result_tree: thala_domain::ids::TreeId::from(""),
            conflicts: Vec::new(),
        };
        if self
            .connection
            .is_some_and(|connection| !crate::gates::git_effects_open(connection).unwrap_or(false))
        {
            return empty();
        }
        self.query(self.git.merge_preview_checked(target, source, strategy))
            .unwrap_or_else(empty)
    }

    fn find_by_expected_result(
        &self,
        _repo: &thala_domain::ids::RepoId,
        branch: &thala_domain::ids::BranchName,
        expected_target: &thala_domain::ids::CommitId,
        expected_source: Option<&thala_domain::ids::CommitId>,
        strategy: thala_domain::ship_candidate::MergeStrategy,
        expected: &thala_domain::git_operation::ExpectedResult,
    ) -> Option<thala_domain::ids::CommitId> {
        // A failed intent read cannot authorize falling back to a matching tree.
        let intent_result = self
            .merge_intent
            .as_ref()
            .ok()?
            .as_ref()
            .map(|intent| ExpectedResult::MergeCommit(intent.planned_commit.clone()));
        self.query(self.git.find_by_expected_result_checked(
            branch,
            expected_target,
            expected_source,
            strategy,
            intent_result.as_ref().unwrap_or(expected),
        ))
        .flatten()
    }

    fn commit_of_candidate(
        &self,
        candidate: &thala_domain::candidate::CandidateIdentity,
    ) -> Option<thala_domain::ids::CommitId> {
        self.query(self.git.candidate_commit_query(candidate))
            .flatten()
    }

    fn commit_of_candidate_checked(
        &self,
        candidate: &thala_domain::candidate::CandidateIdentity,
    ) -> Result<Option<thala_domain::ids::CommitId>, String> {
        // R102-F20 已把正常啟動後的掃描錯誤轉為 Waiting 診斷。程序無法啟動則中止整輪。
        let result = self.git.candidate_commit_query(candidate).map_err(|error| {
            let message = error.to_string();
            if matches!(error, GitCliError::Start { .. }) {
                self.record_error(error);
            }
            message
        });
        let candidate_id = self
            .candidate_ids
            .iter()
            .find(|(identity, _)| identity == candidate)
            .map_or("unknown", |(_, id)| id.as_ref());
        let line = {
            let mut log = LOOKUP_FAILURES
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match &result {
                Err(error) => {
                    // Same inherited environment source as harvest; library code never reads env.
                    let empty = BTreeMap::new();
                    let scrubbed =
                        crate::feedback::scrub(error, self.scrub_environment.unwrap_or(&empty));
                    log.failure(&self.claim, candidate_id, &scrubbed, Instant::now())
                }
                Ok(_) => log.recovered(&self.claim, candidate_id),
            }
        };
        if let Some(line) = line {
            eprintln!("{line}");
        }
        result
    }

    fn resolution_diff(
        &self,
        auto_merge: &thala_domain::ids::TreeId,
        resolved: &thala_domain::ids::TreeId,
    ) -> thala_domain::ship_candidate::ResolutionDiff {
        self.resolution_diff_checked(auto_merge, resolved)
            .unwrap_or_else(|_| thala_domain::ship_candidate::ResolutionDiff {
                regions: vec![thala_domain::ship_candidate::DiffRegion {
                    file: String::new(),
                    start: 0,
                    end: 0,
                }],
            })
    }

    fn resolution_diff_checked(
        &self,
        auto_merge: &thala_domain::ids::TreeId,
        resolved: &thala_domain::ids::TreeId,
    ) -> Result<thala_domain::ship_candidate::ResolutionDiff, String> {
        if self.unverified_conflict_trees.contains(auto_merge) {
            return Err(format!(
                "conflict preview reconstruction did not match persisted facts for tree {auto_merge}"
            ));
        }
        self.git
            .resolution_diff_query(auto_merge, resolved)
            .map_err(|error| {
                let message = error.to_string();
                self.record_error(error);
                message
            })?
    }

    fn changed_paths(
        &self,
        base: &thala_domain::ids::CommitId,
        commit: &thala_domain::ids::CommitId,
    ) -> Option<std::collections::BTreeSet<String>> {
        self.query(self.git.changed_paths_checked(base, commit))
            .flatten()
    }

    fn reachable(&self, commit: &thala_domain::ids::CommitId) -> Option<bool> {
        self.query(self.git.reachable_checked(commit))
    }
}

fn broken_required_skill_name(facts: &ClaimFacts) -> Option<String> {
    let plan = facts.plan.as_ref()?;
    if !facts.decisions.iter().any(|decision| {
        decision.claim.as_ref() == Some(&facts.claim.id)
            && matches!(
                &decision.kind,
                thala_domain::decision::DecisionKind::PlanAdopted { plan: adopted, revision, .. }
                    if adopted == &plan.id && *revision == plan.revision
            )
    }) {
        return None;
    }
    let current =
        facts
            .snapshots
            .get(&SnapshotKind::SkillList)
            .and_then(|snapshot| match &snapshot.body {
                SnapshotBody::SkillList(list) => Some(list),
                _ => None,
            })?;
    let adopted = facts.adopted_skill_list.as_ref();
    for stage in &plan.stages {
        for name in &stage.required_skill_names {
            if current.entries.iter().any(|entry| {
                entry.name == *name
                    && matches!(
                        entry.validation,
                        thala_domain::skill::SkillValidation::Invalid { .. }
                    )
            }) {
                return Some(name.clone());
            }
        }
        for digest in &stage.required_skill_digests {
            let previous_name = adopted
                .and_then(|list| list.entries.iter().find(|entry| entry.digest == *digest))
                .map(|entry| entry.name.as_str());
            if let Some(entry) = current
                .entries
                .iter()
                .find(|entry| entry.digest == *digest || previous_name == Some(entry.name.as_str()))
            {
                if matches!(
                    entry.validation,
                    thala_domain::skill::SkillValidation::Invalid { .. }
                ) {
                    return Some(entry.name.clone());
                }
            }
        }
    }
    None
}

fn model_reports_required_skills(
    facts: &ClaimFacts,
    harness_tables: &[HarnessCommandTable],
    stage: &thala_domain::plan::Stage,
    model: &thala_domain::authorization::AgentModel,
) -> bool {
    if model.harness == "local" {
        return true;
    }
    let harness = match model.harness.as_str() {
        "codex" => thala_domain::agent::HarnessKind::Codex,
        "claude" => thala_domain::agent::HarnessKind::Claude,
        "agy" => thala_domain::agent::HarnessKind::Agy,
        "pi" => thala_domain::agent::HarnessKind::Pi,
        "copilot" => thala_domain::agent::HarnessKind::Copilot,
        _ => return false,
    };
    let Some(table) = harness_tables.iter().find(|table| table.harness == harness) else {
        return false;
    };
    let discovered_supports_skills = facts
        .snapshots
        .get(&SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            SnapshotBody::AgentCapability { discovered, .. } => {
                discovered.iter().find(|record| record.harness == harness)
            }
            _ => None,
        })
        .is_some_and(|record| {
            record.skill_support == thala_domain::agent::SkillSupport::MaterializedDirectory
        });
    table.dispatch_enabled
        && table.skill_usage_reporting
        && table.skill_support == thala_domain::agent::SkillSupport::MaterializedDirectory
        && discovered_supports_skills
        && (!stage.required_skill_digests.is_empty() || !stage.required_skill_names.is_empty())
}

fn persist_facts_unavailable_view(
    connection: &Connection,
    claim: &thala_domain::ids::ClaimId,
    now: u64,
    error: &io::Error,
) -> io::Result<()> {
    eprintln!("狀態資料無法載入，見 doctor：claim {claim}: {error}");
    let mut view = facts_unavailable_projection(
        claim.clone(),
        current_facts_seq(connection).unwrap_or(Seq(0)),
        now,
    );
    view.rendered.projection_errors = Some(vec![thala_domain::projection::ProjectionError {
        code: "facts_unavailable".into(),
        job: None,
        cause_code: None,
        detail: "狀態資料無法載入，見 doctor".into(),
    }]);
    thala_store::write::persist_derived_view(connection, &view).map_err(store_error)?;
    Ok(())
}

fn persist_planner_adoption_failure_view(
    connection: &Connection,
    claim: &thala_domain::ids::ClaimId,
    now: u64,
    error: &crate::harvest::PlannerAdoptionFailure,
) -> io::Result<()> {
    let message = format!("目前受阻：planner plan 採納失敗：{error}");
    eprintln!("claim {claim}：{message}");
    let mut view = facts_unavailable_projection(claim.clone(), current_facts_seq(connection)?, now);
    let cause = match error.cause {
        crate::harvest::PlannerAdoptionCause::Parse => "parse_failed",
        crate::harvest::PlannerAdoptionCause::Validation => "validation_failed",
        crate::harvest::PlannerAdoptionCause::Adoption => "adoption_failed",
    };
    view.rendered.projection_errors = Some(vec![thala_domain::projection::ProjectionError {
        code: "planner_adoption_failed".into(),
        job: error.job.clone(),
        cause_code: Some(cause.into()),
        detail: format!("planner plan 採納失敗：{cause}"),
    }]);
    view.rendered.blocked_reasons = Some(vec![BlockedReason::NoLegalPath {
        diagnostics: vec![thala_domain::next_step::Diagnostic::ResourcePolicy(
            message.clone(),
        )],
    }]);
    view.rendered.actions = vec![message];
    thala_store::write::persist_derived_view(connection, &view).map_err(store_error)?;
    Ok(())
}

fn claim_is_closed(
    connection: &Connection,
    claim: &thala_domain::ids::ClaimId,
) -> io::Result<bool> {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM claims WHERE claim_id = ?1 AND closure_kind IS NOT NULL)",
            [claim.as_ref()],
            |row| row.get(0),
        )
        .map_err(store_error)
}

fn persist_parent_done_cascade_failure_view(
    connection: &Connection,
    claim: &thala_domain::ids::ClaimId,
    now: u64,
    error: &impl std::fmt::Display,
) -> io::Result<()> {
    let message = format!("目前受阻：父 claim 結案級聯失敗：{error}");
    eprintln!("claim {claim}：{message}");
    let mut view = facts_unavailable_projection(claim.clone(), current_facts_seq(connection)?, now);
    view.rendered.projection_errors = Some(vec![thala_domain::projection::ProjectionError {
        code: "parent_done_cascade_failed".into(),
        job: None,
        cause_code: None,
        detail: message.clone(),
    }]);
    view.rendered.blocked_reasons = Some(vec![BlockedReason::NoLegalPath {
        diagnostics: vec![thala_domain::next_step::Diagnostic::ResourcePolicy(
            message.clone(),
        )],
    }]);
    view.rendered.actions = vec![message];
    thala_store::write::persist_derived_view(connection, &view).map_err(store_error)?;
    Ok(())
}

fn persist_terminal_view(
    connection: &Connection,
    claim: &thala_domain::ids::ClaimId,
    now: u64,
) -> io::Result<()> {
    if !claim_is_closed(connection, claim)? {
        return Ok(());
    }
    let facts = thala_store::facts::load_claim_facts(connection, claim).map_err(store_error)?;
    let mut view = facts_unavailable_projection(claim.clone(), current_facts_seq(connection)?, now);
    view.rendered = thala_domain::projection::NextStepView {
        actions: Vec::new(),
        action_attempts: Vec::new(),
        selection_traces: std::collections::BTreeMap::new(),
        blocked_reasons: None,
        waiting_conditions: None,
        projection_errors: None,
    };
    view.questions.clear();
    view.progress = thala_domain::projection::workflow_progress(&facts.workflow, &facts);
    view.closed = facts.claim.closure.is_some();
    // 終局 view 已載入完整 facts：身分欄位照 store 填入，與一般 view 同源。
    view.repo = Some(facts.claim.repo.clone());
    view.workflow_identity = Some(facts.claim.workflow.clone());
    view.workflow_kind = Some(facts.workflow.kind);
    view.target_branch = Some(facts.claim.target_branch.clone());
    view.issue = facts.claim.issue.clone();
    view.parent = facts.claim.parent.clone();
    view.root = Some(facts.claim.root.clone());
    thala_store::write::persist_derived_view(connection, &view).map_err(store_error)?;
    Ok(())
}

fn load_claim_facts_for_tick(
    connection: &Connection,
    claim: &thala_domain::ids::ClaimId,
    runtime_instance_id: &str,
    now: u64,
    config: &DaemonConfig,
) -> io::Result<ClaimFacts> {
    let mut facts = match thala_store::facts::load_claim_facts_with_runtime_and_quota_ttl(
        connection,
        claim,
        runtime_instance_id,
        now,
        config.weekly_quota_ttl_secs,
    ) {
        Ok(facts) => facts,
        Err(error) => {
            let snapshot = match &error {
                thala_store::connection::StoreError::InvalidData(message) => {
                    snapshot_id_from_invalid_data(message)
                }
                _ => None,
            };
            let Some(snapshot) = snapshot else {
                return Err(store_error(error));
            };
            thala_store::write::isolate_snapshot(
                connection,
                &SnapshotId::from(snapshot),
                "Core 在 facts 載入時發現無效 snapshot",
            )
            .map_err(store_error)?;
            thala_store::facts::load_claim_facts_with_runtime_and_quota_ttl(
                connection,
                claim,
                runtime_instance_id,
                now,
                config.weekly_quota_ttl_secs,
            )
            .map_err(store_error)?
        }
    };
    fallback::apply_api_budget_config(connection, &mut facts, config)?;
    m5_concurrency::apply(connection, &mut facts, config)?;
    crate::tier_set::apply_tier_facts(connection, &mut facts, config)?;
    facts.scheduling = thala_store::facts::load_active_scheduling_policy(connection)
        .map_err(store_error)?
        .map(|activation| {
            thala_domain::scheduling::SchedulingSelectionFacts::new(
                activation,
                crate::agents::adapter_supported_models(&config.harness_tables),
                crate::agents::dispatch_disabled_harnesses(&config.harness_tables),
            )
        });
    apply_policy_slot_caps(&mut facts, now);
    Ok(facts)
}

/// 啟用策略時，以各候選模型自己的額度觀測計算分級並行格數（與 store 派工交易共用
/// `thala_domain::scheduling::subscription_slot_cap`），存入 `policy_slot_caps`；
/// 選模時由 `m5_actual_limit_hook` 對該模型的每訂閱上限取最小值（只縮小）。
fn apply_policy_slot_caps(facts: &mut ClaimFacts, now: u64) {
    let Some(scheduling) = facts.scheduling.as_ref() else {
        return;
    };
    let caps: Vec<(thala_domain::authorization::AgentModel, u32)> = facts
        .resources
        .subscriptions
        .iter()
        .filter_map(|observed| {
            thala_domain::scheduling::subscription_slot_cap(
                &scheduling.policy,
                &observed.subscription,
                Some(observed),
                now,
            )
            .map(|cap| (observed.agent_model.clone(), cap))
        })
        .collect();
    // 同一訂閱的上限（concurrency_limits）取各模型格數的最大值（僅當該訂閱每個候選模型都命中時；
    // 授權允許但沒有觀測的模型視為 Fixed，不得被其他模型的格數污染），
    // 各模型自己的格數留在 policy_slot_caps，由選模再取最小值。
    let mut models_by_subscription: std::collections::BTreeMap<
        String,
        std::collections::BTreeSet<thala_domain::authorization::AgentModel>,
    > = std::collections::BTreeMap::new();
    for observed in &facts.resources.subscriptions {
        models_by_subscription
            .entry(observed.subscription.clone())
            .or_default()
            .insert(observed.agent_model.clone());
    }
    for model in &thala_domain::child_claim::effective_authorization(facts).allowed_agent_models {
        if let Some(models) = models_by_subscription.get_mut(&model.harness) {
            models.insert(model.clone());
        }
    }
    let folded_caps: std::collections::BTreeMap<String, u32> = models_by_subscription
        .into_iter()
        .filter_map(|(subscription, models)| {
            let mut max = 0;
            for model in &models {
                let (_, cap) = caps.iter().find(|(m, _)| m == model)?;
                max = max.max(*cap);
            }
            (!models.is_empty()).then_some((subscription, max))
        })
        .collect();
    facts.resources.concurrency_limits = thala_domain::scheduling::fold_slot_caps(
        facts.resources.concurrency_limits.as_ref(),
        &folded_caps,
    );
    facts.resources.policy_slot_caps = caps;
}

fn snapshot_id_from_invalid_data(message: &str) -> Option<String> {
    let (_, tail) = message.split_once("snapshot ")?;
    let id = tail.split_whitespace().next()?;
    (id.len() == 64 && id.bytes().all(|byte| byte.is_ascii_hexdigit())).then(|| id.to_owned())
}

fn facts_unavailable_projection(
    claim: thala_domain::ids::ClaimId,
    facts_seq: Seq,
    now: u64,
) -> thala_domain::projection::DerivedViewRecord {
    use std::collections::BTreeMap;
    use thala_domain::ids::CommitId;
    use thala_domain::next_step::{
        DefinitionStatus, DerivationTrace, Diagnostic, ReconcileSummary,
    };
    use thala_domain::projection::{DerivedViewRecord, WorkflowProgress};

    let message = "狀態資料無法載入，見 doctor";
    let diagnostic = Diagnostic::ResourcePolicy(message.to_owned());
    let step = NextStep::new(
        NextAction::Blocked {
            reason: BlockedReason::NoLegalPath {
                diagnostics: vec![diagnostic.clone()],
            },
        },
        Vec::new(),
        vec![diagnostic],
        DerivationTrace {
            reconciled: ReconcileSummary {
                applied_results: Vec::new(),
                history_only: Vec::new(),
                pending_git_ops: Vec::new(),
                target_moved_to: None,
                merge_reconciliation: None,
                current_tip: CommitId::from("unavailable"),
                current_source: None,
                active_ship: None,
                children_terminal: BTreeMap::new(),
                running_current: Vec::new(),
                retry_counts: BTreeMap::new(),
                adversarial_rounds: 0,
            },
            definitions: DefinitionStatus {
                ok: false,
                problems: Vec::new(),
                low_confidence: Vec::new(),
            },
            criteria: Vec::new(),
            producers: Vec::new(),
            authorized: Vec::new(),
            removed: Vec::new(),
            scheduled: Vec::new(),
            judgments: Vec::new(),
            queue_event: None,
            derived_approval: None,
        },
    );
    DerivedViewRecord {
        claim,
        facts_seq,
        rendered: thala_domain::projection::next_step_view(&step),
        questions: Vec::new(),
        progress: WorkflowProgress::Criteria {
            satisfied: 0,
            total: 0,
        },
        closed: false,
        derived_unix: now,
        repo: None,
        workflow_identity: None,
        workflow_kind: None,
        target_branch: None,
        issue: None,
        parent: None,
        root: None,
    }
}

fn current_facts_seq(connection: &Connection) -> io::Result<Seq> {
    let next: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .map_err(store_error)?;
    u64::try_from(next.saturating_sub(1))
        .map(Seq)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "facts sequence 超出範圍"))
}

fn core_generated_job_id(identity: &Digest) -> JobId {
    let identity = identity.to_string();
    JobId::from(format!("j-{}", &identity[..16]))
}

#[cfg(test)]
fn dispatch_ready(
    connection: &Connection,
    config: &DaemonConfig,
    facts: &ClaimFacts,
    ready: &thala_domain::next_step::ReadyJob,
    now: u64,
) -> io::Result<()> {
    let trace = fallback::selection_trace(config, facts, ready);
    dispatch_ready_with_trace(connection, config, facts, ready, now, Some(&trace), None)
}

/// 由推導出的 ReadyJob 建立派工紀錄與 pi 的 API profile；一般派工與重選後繼共用。
fn build_dispatch_record<'a>(
    connection: &Connection,
    config: &'a DaemonConfig,
    facts: &ClaimFacts,
    ready: &thala_domain::next_step::ReadyJob,
) -> io::Result<(
    DispatchRecord,
    Option<&'a thala_domain::agent::ApiProfileRecord>,
)> {
    // Same resolution as the daemon's launch (m3-wp10-r2-rulings): a planning ReadyJob without a
    // valid plan resolves to the bootstrap planner instead of failing the dispatch.
    let stage = thala_domain::next_step::stage_for_ready_job(facts, &ready.stage)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "ReadyJob stage 不存在"))?;
    let identity = Digest::of(&(&facts.claim.id, &ready.stage, ready.stage_contract_digest));
    let job_id = core_generated_job_id(&identity);
    let job_ref = JobRef {
        job: job_id.clone(),
        attempt: ready.attempt,
    };
    let reservation = ReservationId::from(format!("r-{job_id}@{}", ready.attempt));
    let previous = facts
        .jobs
        .iter()
        .filter(|job| job.stage == ready.stage)
        .max_by_key(|job| job.r#ref.attempt);
    let generation = previous.map_or(0, |previous| {
        if facts.exited_process_trees.contains(&previous.r#ref) {
            // The durable process-tree exit reason distinguishes a new runtime generation.
            let changed = thala_store::facts::load_process_tree_exits(connection, &facts.claim.id)
                .ok()
                .and_then(|exits| exits.get(&previous.r#ref).cloned())
                .is_some_and(|reason| reason == "runtime_instance_changed");
            if changed {
                generation_after(previous.generation, &RuntimeEvent::ConfirmedAbsent)
            } else {
                previous.generation
            }
        } else {
            previous.generation
        }
    });
    let shell = if cfg!(windows) {
        Shell::PowerShell
    } else {
        Shell::Bash
    };
    // 已存在的 attempt 沿用當初附上的經驗。
    let memory_bundle = match facts.jobs.iter().find(|job| job.r#ref == job_ref) {
        Some(existing) => existing.input.memory_bundle,
        None if ready.agent_model.is_local_gate() => None,
        None => crate::experience::attach(connection, facts, stage.persona),
    };
    let job = Job {
        r#ref: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: ready.stage.clone(),
        persona: stage.persona,
        agent_model: ready.agent_model.clone(),
        shell,
        stage_contract_digest: ready.stage_contract_digest,
        input: thala_domain::job::InputManifest {
            memory_bundle,
            ..ready.input.clone()
        },
        reservation: reservation.clone(),
        generation,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: true,
    };
    let budget = facts
        .budgets
        .iter()
        .find(|budget| match &budget.owner {
            BudgetOwner::Claim(claim) => claim == &facts.claim.id,
            BudgetOwner::Round { claim, .. } => claim == &facts.claim.id,
            _ => false,
        })
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "claim budget 不存在"))?;
    let make_entry = |suffix: &str, kind| LedgerEntry {
        id: LedgerEntryId::from(format!("{job_id}:{}:{suffix}", ready.attempt)),
        budget: budget.id.clone(),
        reservation: reservation.clone(),
        kind,
        amount: ready.estimated_units,
        job: None,
        settlement_key: None,
        seq: Seq(0),
    };
    let record = DispatchRecord {
        job,
        estimate: make_entry("estimate", LedgerKind::Estimate),
        reserve: make_entry("reserve", LedgerKind::Reserve),
    };
    let api_profile = if ready.agent_model.harness == "pi" {
        thala_domain::agent::api_profile_for_model(&config.api_profiles, &ready.agent_model.model)
    } else {
        None
    };
    Ok((record, api_profile))
}

fn dispatch_ready_with_trace(
    connection: &Connection,
    config: &DaemonConfig,
    facts: &ClaimFacts,
    ready: &thala_domain::next_step::ReadyJob,
    now: u64,
    trace: Option<&thala_domain::resource::FallbackTrace>,
    diagnostic: Option<&thala_domain::projection::DerivedViewRecord>,
) -> io::Result<()> {
    if !crate::gates::dispatch_open(connection)? {
        return Ok(());
    }
    if ready.agent_model.harness == "pi"
        && !fallback::pi_dispatch_available(connection, config, &ready.agent_model)?
    {
        return Ok(());
    }
    if m5_concurrency::provider_capacity_full(facts, &ready.agent_model) {
        return Ok(());
    }
    let (record, api_profile) = build_dispatch_record(connection, config, facts, ready)?;
    let job_ref = record.job.r#ref.clone();
    // 序號取自推導時的 facts；交易內若策略或授權已變動，以新資料下一輪重新推導。
    let preparation = thala_store::write::DispatchPreparationRecord {
        policy_activated_seq: facts.scheduling.as_ref().map(|policy| policy.activated_seq),
        authorization_latest_seq: facts.authorization_latest_seq,
    };
    let report = crash_before_commit(connection, CrashPoint::CoreDispatchBeforeCommit, || {
        thala_store::write::dispatch_job_prepared(
            connection,
            &record,
            config.worktree_capacity,
            now,
            api_profile.map(|profile| profile.profile.as_str()),
            api_profile.map(|profile| profile.reserve_units_per_job),
            trace.filter(|_| !facts.jobs.iter().any(|job| job.r#ref == job_ref)),
            &config.quota_reservation_pct,
            diagnostic,
            config.weekly_quota_ttl_secs,
            m5_concurrency::configured_limits(config).as_ref(),
            &facts.resources.provider_of_model,
            &preparation,
        )
    })
    .map_err(store_error)?;
    if report.refusal == Some(thala_store::write::DispatchRefusalKind::PreparationStale) {
        eprintln!(
            "派工準備已過期（策略或授權在推導後變動），下一輪重新推導：claim {} stage {}",
            facts.claim.id, ready.stage
        );
        return Ok(());
    }
    let outcome = report.outcome;
    if outcome == thala_store::write::DispatchOutcome::Dispatched {
        crate::crash_point::crash_point(crate::crash_point::CrashPoint::CoreDispatchAfterCommit);
        m5_shadow_after_dispatch();
    }
    match outcome {
        thala_store::write::DispatchOutcome::Dispatched
        | thala_store::write::DispatchOutcome::AlreadyDispatched
        | thala_store::write::DispatchOutcome::CapacityFull
        | thala_store::write::DispatchOutcome::StageOccupied
        | thala_store::write::DispatchOutcome::BudgetExhausted => Ok(()),
    }
}

#[cfg(test)]
fn run_git_operation(
    connection: &Connection,
    git: &mut GitCli,
    facts: &ClaimFacts,
    intent: &GitOperationIntent,
) -> io::Result<()> {
    run_git_operation_with_state(connection, git, facts, intent, None)
}

fn run_git_operation_with_state(
    connection: &Connection,
    git: &mut GitCli,
    facts: &ClaimFacts,
    intent: &GitOperationIntent,
    reconciliation_path: Option<&Path>,
) -> io::Result<()> {
    ensure_git_io_outside_store_transaction(connection)?;
    // D-27 also covers preparation: merge-tree --write-tree writes Git objects.
    // Defer before any Git I/O or intent persistence so the next tick can retry.
    if !crate::gates::git_effects_open(connection)? {
        return Ok(());
    }
    let seq = next_facts_seq(connection)?;
    let mut ship_candidate_fact = None;
    let operation_digest = Digest::of(&(&facts.claim.id, intent, seq)).to_string();
    let operation_id = OperationId::from(format!("go-{}", &operation_digest[..16]));
    let mut operation = match intent {
        GitOperationIntent::Resync {
            source,
            source_commit,
            new_base,
        } => {
            let candidate = facts
                .candidates
                .iter()
                .find(|candidate| &candidate.id == source)
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::NotFound, "Resync candidate 不存在")
                })?;
            let Some(operation) = prepare_resync_operation(
                git,
                &facts.claim.id,
                candidate,
                source_commit,
                new_base,
                operation_id,
                seq,
            )?
            else {
                return Ok(());
            };
            operation
        }
        GitOperationIntent::CreateCandidateRef {
            candidate,
            source_commit,
        } => {
            // The 0003 guard requires the result tree that the candidate row records, so the
            // operation carries the tree of this candidate's own identity.
            let tree = facts
                .candidates
                .iter()
                .find(|record| &record.id == candidate)
                .and_then(|record| match &record.identity {
                    CandidateIdentity::Git { tree, .. } => Some(tree.clone()),
                    CandidateIdentity::Blob { .. } => None,
                })
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "candidate ref 需要 Git candidate 的 result tree",
                    )
                })?;
            GitOperation {
                id: operation_id,
                claim: facts.claim.id.clone(),
                kind: GitOperationKind::CreateCandidateRef,
                expected_source: Some(source_commit.clone()),
                expected_target: None,
                strategy: None,
                expected_result: Some(ExpectedResult::ResultTree(tree)),
                ship_candidate: None,
                candidate: Some(candidate.clone()),
                child_candidate: None,
                requested_seq: seq,
                result: None,
            }
        }
        GitOperationIntent::FormShipCandidate {
            source,
            source_commit,
            target,
            strategy,
        } => {
            let source_candidate = facts
                .candidates
                .iter()
                .find(|candidate| &candidate.id == source)
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::NotFound, "FormShipCandidate source 不存在")
                })?;
            let target_tip = TargetTip {
                repo: facts.claim.repo.clone(),
                branch: facts.claim.target_branch.clone(),
                commit: target.commit.clone(),
            };
            let preview = git
                .form_ship_candidate_preview_with_conflicts(source_commit, &target.commit)
                .map_err(git_error)?;
            let (tree, conflict) = preview;
            let ship_candidate = ShipCandidate::new(
                facts.claim.id.clone(),
                source_candidate.id.clone(),
                target_tip.clone(),
                *strategy,
                tree.clone(),
                conflict.clone(),
                seq,
            );
            ship_candidate_fact = Some(ship_candidate.clone());
            GitOperation {
                id: operation_id,
                claim: facts.claim.id.clone(),
                kind: GitOperationKind::FormShipCandidate,
                expected_source: Some(source_commit.clone()),
                expected_target: Some(target_tip),
                strategy: Some(*strategy),
                expected_result: Some(ExpectedResult::ResultTree(tree)),
                ship_candidate: Some(ship_candidate.id),
                candidate: Some(source.clone()),
                child_candidate: None,
                requested_seq: seq,
                result: None,
            }
        }
        GitOperationIntent::Merge(binding) => {
            GitOperation::merge(operation_id, facts.claim.id.clone(), binding, seq)
        }
        _ => return Ok(()),
    };
    // Avoid persisting a request while the gate is already open. If it opens after this
    // check, the existing reconciliation sidecar preserves the not-started request.
    if !crate::gates::git_effects_open(connection)? {
        return Ok(());
    }
    if operation.kind == GitOperationKind::CreateCandidateRef {
        crate::crash_point::crash_point(
            crate::crash_point::CrashPoint::CoreCandidateAcceptedBeforeRefIntent,
        );
    }
    if let Some(path) = reconciliation_path {
        record_git_operation_requested(path, &operation.id, GIT_OPERATION_NOT_STARTED)?;
    }
    thala_store::write::insert_git_operation(connection, &operation).map_err(store_error)?;
    if let Some(result) =
        execute_core_git_operation(connection, git, &operation, reconciliation_path)?
    {
        if operation.kind == GitOperationKind::CreateCandidateRef
            && matches!(
                result,
                thala_domain::git_operation::GitOperationResult::Succeeded { .. }
            )
        {
            crate::crash_point::crash_point(
                crate::crash_point::CrashPoint::GitAfterRefUpdateBeforeResult,
            );
        }
        operation.result = Some(result.clone());
        let ship_candidate_for_result = ship_candidate_fact.as_ref().filter(|candidate| {
            matches!(
                &result,
                thala_domain::git_operation::GitOperationResult::Succeeded {
                    ship_candidate: Some(id),
                    ..
                } if id == &candidate.id
            ) || matches!(
                &result,
                thala_domain::git_operation::GitOperationResult::Failed {
                    failure: thala_domain::git_operation::GitOperationFailure::Conflict,
                    ..
                }
            )
        });
        record_core_git_result(connection, &operation, &result, ship_candidate_for_result)?;
        if let Some(path) = reconciliation_path {
            forget_git_operation(path, &operation.id)?;
        }
    }
    Ok(())
}

fn execute_core_git_operation(
    connection: &Connection,
    git: &GitCli,
    operation: &GitOperation,
    reconciliation_path: Option<&Path>,
) -> io::Result<Option<thala_domain::git_operation::GitOperationResult>> {
    ensure_git_io_outside_store_transaction(connection)?;
    if !crate::gates::git_effects_open(connection)? {
        return Ok(None);
    }
    // Commit the start boundary before any Git execution. After a crash an attempted
    // operation remains observation-only; only a proven not-started request may resume.
    if let Some(path) = reconciliation_path {
        let mut state = load_git_reconciliation_state(path)?;
        if let Some(entry) = state.operations.get_mut(operation.id.as_ref()) {
            if entry.requested_at_unix == GIT_OPERATION_NOT_STARTED {
                entry.requested_at_unix = unix_now();
                write_git_reconciliation_state(path, &state)?;
            }
        }
    }
    if operation.kind != GitOperationKind::Merge {
        return Ok(git.clone().execute(operation).ok());
    }
    let intent =
        thala_store::facts::load_merge_intent(connection, &operation.id).map_err(store_error)?;
    let mut persist_error = None;
    let result = git.execute_merge_with_intent(operation, intent.as_ref(), |record| {
        if let Err(error) = thala_store::write::record_merge_intent(connection, record) {
            persist_error = Some(store_error(error));
            return Err(thala_domain::git_operation::OutcomeUnknown);
        }
        crate::crash_point::crash_point(
            crate::crash_point::CrashPoint::GitMergeAfterIntentBeforeCas,
        );
        Ok(())
    });
    if let Some(error) = persist_error {
        return Err(error);
    }
    if matches!(
        &result,
        Ok(thala_domain::git_operation::GitOperationResult::Succeeded { .. })
    ) {
        crate::crash_point::crash_point(
            crate::crash_point::CrashPoint::GitAfterRefUpdateBeforeResult,
        );
    }
    Ok(result.ok())
}

/// FormShipCandidate's result, candidate and ref registration share one SQLite commit.
fn record_core_git_result(
    connection: &Connection,
    operation: &GitOperation,
    result: &thala_domain::git_operation::GitOperationResult,
    ship: Option<&ShipCandidate>,
) -> io::Result<()> {
    if let Some(ship) = ship {
        // The content-addressed ship id may be observed by a later operation. Its
        // original ref creation sequence stays authoritative on that replay.
        let record = thala_store::facts::load_ship_refs(connection, false)
            .map_err(store_error)?
            .into_iter()
            .find(|record| record.ship_candidate == ship.id)
            .unwrap_or_else(|| thala_domain::ship_candidate::ShipRefRecord {
                ship_candidate: ship.id.clone(),
                claim: ship.claim.clone(),
                reference: format!("refs/thala/ship/{}/{}", ship.claim, ship.id),
                created_seq: ship.created_seq,
                recycled_seq: None,
            });
        thala_store::write::record_git_operation_result_with_ship_candidate_and_ref(
            connection,
            &operation.id,
            result,
            ship,
            &record,
        )
        .map_err(store_error)
    } else {
        thala_store::write::record_git_operation_result_with_ship_candidate(
            connection,
            &operation.id,
            result,
            ship,
        )
        .map_err(store_error)
    }
}

/// Reconcile Core-owned operations whose intent was committed without a result. The Core inspects
/// only the requested canonical ref and records a definitive result. A request proven not
/// started by the sidecar can resume; ambiguous non-Merge operations stay observation-only.
#[cfg(test)]
fn reconcile_pending_git_operations(
    connection: &Connection,
    git: &GitCli,
    facts: &ClaimFacts,
) -> io::Result<bool> {
    reconcile_pending_git_operations_with_state(connection, git, facts, None, unix_now(), 120)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CoreGitReconciliationState {
    operations: std::collections::BTreeMap<String, CoreGitReconciliationEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CoreGitReconciliationEntry {
    requested_at_unix: u64,
    missing_ref_attempts: u32,
}

// An execution has no start time until it actually crosses execute's gate. Reuse the
// existing sidecar timestamp field; old entries have real times and remain conservative.
const GIT_OPERATION_NOT_STARTED: u64 = u64::MAX;

fn load_git_reconciliation_state(path: &Path) -> io::Result<CoreGitReconciliationState> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Ok(CoreGitReconciliationState::default())
        }
        Err(error) => Err(error),
    }
}

fn write_git_reconciliation_state(
    path: &Path,
    state: &CoreGitReconciliationState,
) -> io::Result<()> {
    crate::envelope_io::write_json_atomic(path, state)
}

fn record_git_operation_requested(
    path: &Path,
    operation: &OperationId,
    now: u64,
) -> io::Result<()> {
    let mut state = load_git_reconciliation_state(path)?;
    state
        .operations
        .entry(operation.to_string())
        .or_insert(CoreGitReconciliationEntry {
            requested_at_unix: now,
            missing_ref_attempts: 0,
        });
    write_git_reconciliation_state(path, &state)
}

fn forget_git_operation(path: &Path, operation: &OperationId) -> io::Result<()> {
    let mut state = load_git_reconciliation_state(path)?;
    if state.operations.remove(operation.as_ref()).is_some() {
        write_git_reconciliation_state(path, &state)?;
    }
    Ok(())
}

fn missing_ref_grace_elapsed(
    path: &Path,
    operation: &GitOperation,
    now: u64,
    grace_secs: u64,
) -> io::Result<bool> {
    let mut state = load_git_reconciliation_state(path)?;
    let entry =
        state
            .operations
            .entry(operation.id.to_string())
            .or_insert(CoreGitReconciliationEntry {
                // Old pending rows have no sidecar. Start conservatively at first observation.
                requested_at_unix: now,
                missing_ref_attempts: 0,
            });
    entry.missing_ref_attempts = entry.missing_ref_attempts.saturating_add(1);
    let elapsed = now.saturating_sub(entry.requested_at_unix) > grace_secs;
    let expired = elapsed && entry.missing_ref_attempts >= 3;
    write_git_reconciliation_state(path, &state)?;
    Ok(expired)
}

fn operation_ref_is_missing(
    git: &GitCli,
    _facts: &ClaimFacts,
    operation: &GitOperation,
) -> io::Result<Option<bool>> {
    let reference =
        match operation.kind {
            GitOperationKind::CreateCandidateRef => operation.candidate.as_ref().map(|candidate| {
                format!("refs/thala/candidates/{}/{}", operation.claim, candidate)
            }),
            GitOperationKind::Resync => operation.child_candidate.as_ref().map(|candidate| {
                format!("refs/thala/candidates/{}/{}", operation.claim, candidate)
            }),
            GitOperationKind::FormShipCandidate => operation
                .ship_candidate
                .as_ref()
                .map(|candidate| format!("refs/thala/ship/{}/{}", operation.claim, candidate)),
            _ => return Ok(None),
        };
    let Some(reference) = reference else {
        return Ok(Some(false));
    };
    Ok(Some(commit_at_ref(git, &reference)?.is_none()))
}

// 獨立復原只回報是否寫入結果。查詢失敗時保留原先的 pending 狀態。
#[cfg(test)]
fn reconcile_pending_git_operations_with_state(
    connection: &Connection,
    git: &GitCli,
    facts: &ClaimFacts,
    state_path: Option<&Path>,
    now: u64,
    grace_secs: u64,
) -> io::Result<bool> {
    Ok(reconcile_pending_git_operations_for_tick(
        connection, git, facts, state_path, now, grace_secs,
    )?
    .unwrap_or(false))
}

/// None 表示 Git 查詢未完成，整輪應等待下一次 tick。
fn reconcile_pending_git_operations_for_tick(
    connection: &Connection,
    git: &GitCli,
    facts: &ClaimFacts,
    state_path: Option<&Path>,
    now: u64,
    grace_secs: u64,
) -> io::Result<Option<bool>> {
    if !crate::gates::git_effects_open(connection)? {
        return Ok(Some(false));
    }
    let mut changed = false;
    for operation in &facts.git_operations {
        if operation.kind == GitOperationKind::CreateCandidateRef
            && matches!(
                operation.result,
                Some(thala_domain::git_operation::GitOperationResult::Succeeded { .. })
            )
            && repair_succeeded_candidate_ref(connection, git, facts, operation)?
        {
            changed = true;
        }
        if operation.result.is_some() {
            continue;
        }
        if operation.kind == GitOperationKind::Merge {
            let Some(ship) = operation
                .ship_candidate
                .as_ref()
                .and_then(|id| facts.ship_candidates.iter().find(|ship| &ship.id == id))
            else {
                continue;
            };
            use thala_domain::git_operation::{
                reconcile_merge, GitOperationResult, MergeReconciliation,
            };
            // A durable intent identifies the exact CAS commit. A different commit with
            // the same tree and parents cannot settle it (D-15 / m4-wp9-r10 (a)). Keep
            // M1's expected-tree recovery only for operations without an M4 intent.
            let history =
                ConflictPreviewHistory::for_merge(facts, git, Some(connection), Some(operation));
            let reconciliation = reconcile_merge(operation, ship, &history);
            if history.query_error.take().is_some() {
                return Ok(None);
            }
            history.check_queries()?;
            let result = match reconciliation {
                MergeReconciliation::Done { .. }
                | MergeReconciliation::ReceiptMissingRecovered { .. } => {
                    // Keep the missing-receipt V8 path observable, while settling the requested
                    // operation so drain no longer counts an already completed CAS as pending.
                    Some(GitOperationResult::Succeeded {
                        receipt: None,
                        ship_candidate: None,
                        pr_number: None,
                        resync: None,
                        archive: None,
                        completed_seq: next_facts_seq(connection)?,
                    })
                }
                MergeReconciliation::Pending => {
                    execute_core_git_operation(connection, git, operation, state_path)?
                }
                _ => None,
            };
            if let Some(result) = result {
                thala_store::write::record_git_operation_result(connection, &operation.id, &result)
                    .map_err(store_error)?;
                if let Some(path) = state_path {
                    forget_git_operation(path, &operation.id)?;
                }
                changed = true;
            }
            continue;
        }
        let missing_preview_input = if operation.kind == GitOperationKind::FormShipCandidate {
            missing_ship_preview_input(git, operation)?
        } else {
            None
        };
        let not_started = state_path
            .map(load_git_reconciliation_state)
            .transpose()?
            .and_then(|state| state.operations.get(operation.id.as_ref()).cloned())
            .is_some_and(|entry| entry.requested_at_unix == GIT_OPERATION_NOT_STARTED);
        let result = if not_started {
            execute_core_git_operation(connection, git, operation, state_path)?
        } else if let Some(message) = missing_preview_input {
            let completed_seq = next_facts_seq(connection)?;
            Some(thala_domain::git_operation::GitOperationResult::Failed {
                failure: thala_domain::git_operation::GitOperationFailure::ProviderRejected {
                    code: "core-preview-input-missing".into(),
                    message,
                },
                completed_seq,
            })
        } else if operation_ref_is_missing(git, facts, operation)? == Some(true) {
            let expired = match state_path {
                Some(path) => missing_ref_grace_elapsed(path, operation, now, grace_secs)?,
                None => false,
            };
            if !expired {
                continue;
            }
            let completed_seq = next_facts_seq(connection)?;
            Some(thala_domain::git_operation::GitOperationResult::Failed {
                failure: thala_domain::git_operation::GitOperationFailure::ProviderRejected {
                    code: "core-ref-not-observed".into(),
                    message: "canonical ref 在寬限期與三次對帳後仍不存在".into(),
                },
                completed_seq,
            })
        } else {
            reconcile_git_operation(connection, git, facts, operation)?
        };
        let Some(result) = result else {
            continue;
        };
        let needs_ship_facts = matches!(
            &result,
            thala_domain::git_operation::GitOperationResult::Succeeded {
                ship_candidate: Some(_),
                ..
            } | thala_domain::git_operation::GitOperationResult::Failed {
                failure: thala_domain::git_operation::GitOperationFailure::Conflict,
                ..
            }
        );
        let ship_candidate = if operation.kind == GitOperationKind::FormShipCandidate
            && needs_ship_facts
        {
            ship_candidate_from_operation(connection, git, facts, operation)?.filter(|candidate| {
                matches!(
                    &result,
                    thala_domain::git_operation::GitOperationResult::Succeeded {
                        ship_candidate: Some(id),
                        ..
                    } if id == &candidate.id && candidate.conflict.is_none()
                ) || matches!(
                    &result,
                    thala_domain::git_operation::GitOperationResult::Failed {
                        failure: thala_domain::git_operation::GitOperationFailure::Conflict,
                        ..
                    } if candidate.conflict.is_some()
                )
            })
        } else {
            None
        };
        if operation.kind == GitOperationKind::FormShipCandidate
            && needs_ship_facts
            && ship_candidate.is_none()
        {
            // The gate may have opened after observing the ref. Reconstruct and register
            // its ShipCandidate on a later tick, before publishing a terminal result.
            continue;
        }
        record_core_git_result(connection, operation, &result, ship_candidate.as_ref())?;
        if let Some(path) = state_path {
            forget_git_operation(path, &operation.id)?;
        }
        changed = true;
    }
    Ok(Some(changed))
}

fn repair_succeeded_candidate_ref(
    connection: &Connection,
    git: &GitCli,
    facts: &ClaimFacts,
    operation: &GitOperation,
) -> io::Result<bool> {
    let Some(candidate) = operation.candidate.as_ref() else {
        return Ok(false);
    };
    if facts
        .candidate_refs
        .iter()
        .any(|record| record.candidate == *candidate && record.recycled_by.is_none())
    {
        return Ok(false);
    }
    let (Some(expected_commit), Some(ExpectedResult::ResultTree(expected_tree))) = (
        operation.expected_source.as_ref(),
        operation.expected_result.as_ref(),
    ) else {
        return Ok(false);
    };
    let ref_name = format!("refs/thala/candidates/{}/{}", operation.claim, candidate);
    let actual_commit = commit_at_ref(git, &ref_name)?;
    let Some(actual_commit) = actual_commit else {
        return Ok(false);
    };
    if &actual_commit != expected_commit {
        return Ok(false);
    }
    let actual_tree = match git
        .candidate_identity_of(&operation.claim, &actual_commit, &actual_commit)
        .map_err(git_error)?
    {
        CandidateIdentity::Git { tree, .. } => tree,
        CandidateIdentity::Blob { .. } => return Ok(false),
    };
    if &actual_tree != expected_tree {
        return Ok(false);
    }
    thala_store::write::insert_candidate_ref(
        connection,
        &thala_domain::candidate::CandidateRefRecord {
            claim: operation.claim.clone(),
            candidate: candidate.clone(),
            ref_name,
            created_by: operation.id.clone(),
            recycled_by: None,
            retain_until_unix: None,
        },
    )
    .map_err(store_error)?;
    Ok(true)
}

fn ship_candidate_from_operation(
    connection: &Connection,
    git: &GitCli,
    facts: &ClaimFacts,
    operation: &GitOperation,
) -> io::Result<Option<ShipCandidate>> {
    if !crate::gates::git_effects_open(connection)? {
        return Ok(None);
    }
    let Some(source) = operation.candidate.as_ref() else {
        return Ok(None);
    };
    let source_candidate = facts
        .candidates
        .iter()
        .find(|candidate| &candidate.id == source);
    let Some(source_candidate) = source_candidate else {
        return Ok(None);
    };
    let (Some(source_commit), Some(target), Some(strategy), Some(expected)) = (
        operation.expected_source.as_ref(),
        operation.expected_target.as_ref(),
        operation.strategy,
        operation.expected_result.as_ref(),
    ) else {
        return Ok(None);
    };
    let ExpectedResult::ResultTree(expected_tree) = expected else {
        return Ok(None);
    };
    let (tree, conflict) = git
        .form_ship_candidate_preview_with_conflicts(source_commit, &target.commit)
        .map_err(git_error)?;
    if &tree != expected_tree {
        return Ok(None);
    }
    Ok(Some(ShipCandidate::new(
        facts.claim.id.clone(),
        source_candidate.id.clone(),
        target.clone(),
        strategy,
        tree,
        conflict,
        operation.requested_seq,
    )))
}

fn missing_ship_preview_input(
    git: &GitCli,
    operation: &GitOperation,
) -> io::Result<Option<String>> {
    let (Some(source), Some(target), Some(candidate)) = (
        operation.expected_source.as_ref(),
        operation.expected_target.as_ref(),
        operation.candidate.as_ref(),
    ) else {
        return Ok(None);
    };
    let source_ref = format!("refs/thala/candidates/{}/{}", operation.claim, candidate);
    let target_ref = format!("refs/heads/{}", target.branch);
    let mut missing = Vec::new();
    for (label, commit, reference) in [
        ("source", source, source_ref),
        ("target", &target.commit, target_ref),
    ] {
        if !git.commit_object_exists(commit).map_err(git_error)?
            && git.resolve_ref(&reference).map_err(git_error)?.as_ref() != Some(commit)
        {
            missing.push(format!(
                "FormShipCandidate {label} object {commit} is missing and {reference} no longer points to it"
            ));
        }
    }
    Ok((!missing.is_empty()).then(|| missing.join("; ")))
}

fn reconcile_git_operation(
    connection: &Connection,
    git: &GitCli,
    facts: &ClaimFacts,
    operation: &GitOperation,
) -> io::Result<Option<thala_domain::git_operation::GitOperationResult>> {
    ensure_git_io_outside_store_transaction(connection)?;
    use thala_domain::git_operation::{
        ExpectedResult, GitOperationFailure, GitOperationResult, ResyncReceipt,
    };

    let completed_seq = || -> io::Result<Seq> { next_facts_seq(connection) };
    let failure = |code: &str, message: &str| -> io::Result<GitOperationResult> {
        Ok(GitOperationResult::Failed {
            failure: GitOperationFailure::ProviderRejected {
                code: code.to_owned(),
                message: message.to_owned(),
            },
            completed_seq: completed_seq()?,
        })
    };

    match operation.kind {
        GitOperationKind::CreateCandidateRef => {
            let Some(candidate) = operation.candidate.as_ref() else {
                return Ok(Some(failure(
                    "core-reconcile-invalid-intent",
                    "CreateCandidateRef intent 缺少 candidate",
                )?));
            };
            let Some(expected_commit) = operation.expected_source.as_ref() else {
                return Ok(Some(failure(
                    "core-reconcile-invalid-intent",
                    "CreateCandidateRef intent 缺少 source commit",
                )?));
            };
            let reference = format!("refs/thala/candidates/{}/{}", operation.claim, candidate);
            let actual = commit_at_ref(git, &reference)?;
            let expected_tree = match operation.expected_result.as_ref() {
                Some(ExpectedResult::ResultTree(tree)) => Some(tree),
                _ => None,
            };
            let actual_tree = actual
                .as_ref()
                .map(|commit| git.candidate_identity_of(&operation.claim, commit, commit))
                .transpose()
                .map_err(git_error)?
                .and_then(|identity| match identity {
                    CandidateIdentity::Git { tree, .. } => Some(tree),
                    CandidateIdentity::Blob { .. } => None,
                });
            if actual.as_ref() == Some(expected_commit)
                && expected_tree.is_some_and(|expected| Some(expected) == actual_tree.as_ref())
            {
                Ok(Some(GitOperationResult::Succeeded {
                    receipt: None,
                    ship_candidate: None,
                    pr_number: None,
                    resync: None,
                    archive: None,
                    completed_seq: completed_seq()?,
                }))
            } else {
                match actual {
                    None => Ok(None),
                    Some(commit) => Ok(Some(failure(
                        "core-ref-content-mismatch",
                        &format!(
                            "CreateCandidateRef 實際 ref={commit} tree={actual_tree:?}，expected commit={expected_commit} tree={expected_tree:?}"
                        ),
                    )?)),
                }
            }
        }
        GitOperationKind::FormShipCandidate => {
            if !crate::gates::git_effects_open(connection)? {
                return Ok(None);
            }
            let (
                Some(expected_source),
                Some(target),
                Some(strategy),
                Some(ship_candidate),
                Some(ExpectedResult::ResultTree(expected_tree)),
            ) = (
                operation.expected_source.as_ref(),
                operation.expected_target.as_ref(),
                operation.strategy,
                operation.ship_candidate.as_ref(),
                operation.expected_result.as_ref(),
            )
            else {
                return Ok(Some(failure(
                    "core-reconcile-invalid-intent",
                    "FormShipCandidate intent 身分欄位不完整",
                )?));
            };
            if !facts
                .candidates
                .iter()
                .any(|candidate| Some(&candidate.id) == operation.candidate.as_ref())
            {
                return Ok(Some(failure(
                    "core-reconcile-invalid-intent",
                    "FormShipCandidate source candidate 不存在",
                )?));
            }
            if let Some(message) = missing_ship_preview_input(git, operation)? {
                return Ok(Some(failure("core-preview-input-missing", &message)?));
            }
            let (preview_tree, conflict) = match git
                .form_ship_candidate_preview_with_conflicts(expected_source, &target.commit)
            {
                Ok(preview) => preview,
                Err(_) => return Ok(None),
            };
            if &preview_tree != expected_tree {
                return Ok(Some(failure(
                    "core-reconcile-preview-mismatch",
                    &format!(
                        "FormShipCandidate 重做 preview 得到 tree={preview_tree}，expected tree={expected_tree}"
                    ),
                )?));
            }
            let reference = format!("refs/thala/ship/{}/{}", operation.claim, ship_candidate);
            let actual = commit_at_ref(git, &reference)?;
            if conflict.is_some() {
                return match actual {
                    None => Ok(None),
                    Some(commit) if &commit == expected_source => {
                        Ok(Some(GitOperationResult::Failed {
                            failure: GitOperationFailure::Conflict,
                            completed_seq: completed_seq()?,
                        }))
                    }
                    Some(commit) => Ok(Some(failure(
                        "core-ref-content-mismatch",
                        &format!(
                            "FormShipCandidate 衝突 ref={commit}，expected source commit={expected_source}"
                        ),
                    )?)),
                };
            }
            let actual_tree = actual
                .as_ref()
                .and_then(|commit| thala_domain::ports::GitHistoryPort::tree_of(git, commit));
            let actual_parents = actual
                .as_ref()
                .and_then(|commit| thala_domain::ports::GitHistoryPort::parents(git, commit));
            let expected_parents = match strategy {
                thala_domain::ship_candidate::MergeStrategy::MergeCommit => {
                    Some(vec![target.commit.clone(), expected_source.clone()])
                }

                thala_domain::ship_candidate::MergeStrategy::Squash
                | thala_domain::ship_candidate::MergeStrategy::Rebase => {
                    Some(vec![target.commit.clone()])
                }
            };
            if actual.is_some()
                && actual_tree.as_ref() == Some(expected_tree)
                && actual_parents == expected_parents
            {
                Ok(Some(GitOperationResult::Succeeded {
                    receipt: None,
                    ship_candidate: Some(ship_candidate.clone()),
                    pr_number: None,
                    resync: None,
                    archive: None,
                    completed_seq: completed_seq()?,
                }))
            } else {
                match actual {
                    None => Ok(None),
                    Some(commit) => Ok(Some(failure(
                        "core-ref-content-mismatch",
                        &format!(
                            "FormShipCandidate 實際 ref={commit} tree={actual_tree:?}，expected tree={expected_tree:?}"
                        ),
                    )?)),
                }
            }
        }
        GitOperationKind::Resync => {
            let (Some(source), Some(source_commit), Some(target), Some(child)) = (
                operation.candidate.as_ref(),
                operation.expected_source.as_ref(),
                operation.expected_target.as_ref(),
                operation.child_candidate.as_ref(),
            ) else {
                return Ok(Some(failure(
                    "core-reconcile-invalid-intent",
                    "Resync intent 身分欄位不完整",
                )?));
            };
            let reference = format!("refs/thala/candidates/{}/{}", operation.claim, child);
            let actual = commit_at_ref(git, &reference)?;
            let Some(commit) = actual else {
                return Ok(None);
            };
            let Some(source_candidate) = facts
                .candidates
                .iter()
                .find(|candidate| &candidate.id == source)
            else {
                return Ok(Some(failure(
                    "core-reconcile-invalid-intent",
                    "Resync source candidate 不存在",
                )?));
            };
            let (source_base, expected_work_diff) = match &source_candidate.identity {
                CandidateIdentity::Git {
                    base, work_diff, ..
                } => (base, work_diff),
                CandidateIdentity::Blob { .. } => {
                    return Ok(Some(failure(
                        "core-reconcile-invalid-intent",
                        "Resync source candidate 不是 Git candidate",
                    )?));
                }
            };
            let (preview_tree, preview_work_diff, merge_base) = git
                .resync_preview(source_commit, &target.commit)
                .map_err(git_error)?;
            if &merge_base != source_base {
                return Ok(Some(failure(
                    "core-reconcile-base-mismatch",
                    &resync_base_mismatch_diagnostic(&merge_base, source_base),
                )?));
            }
            let identity = git
                .candidate_identity_of(&operation.claim, &commit, &target.commit)
                .map_err(git_error)?;
            let parents = thala_domain::ports::GitHistoryPort::parents(git, &commit);
            let CandidateIdentity::Git {
                tree, work_diff, ..
            } = identity
            else {
                return Ok(Some(failure(
                    "core-ref-not-observed",
                    "Resync child ref 的 commit identity 無效；不重送操作",
                )?));
            };
            let expected_tree = match operation.expected_result.as_ref() {
                Some(ExpectedResult::ResultTree(tree)) => Some(tree),
                _ => None,
            };
            if expected_tree != Some(&tree)
                || expected_tree != Some(&preview_tree)
                || expected_work_diff != &work_diff
                || expected_work_diff != &preview_work_diff
                || parents != Some(vec![target.commit.clone()])
            {
                return Ok(Some(failure(
                    "core-ref-content-mismatch",
                    &format!(
                        "Resync 實際 ref={commit} tree={tree} work_diff={work_diff} parents={parents:?}，expected tree={expected_tree:?} work_diff={expected_work_diff} parent={}；不重送操作",
                        target.commit
                    ),
                )?));
            }
            let receipt = ResyncReceipt {
                commit: commit.clone(),
                tree,
                work_diff,
                touched_paths: git
                    .touched_paths(&commit, &target.commit)
                    .map_err(git_error)?,
            };
            Ok(Some(GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: None,
                pr_number: None,
                resync: Some(receipt),
                archive: None,
                completed_seq: completed_seq()?,
            }))
        }
        GitOperationKind::CreatePullRequest
        | GitOperationKind::Merge
        | GitOperationKind::CloseIssue
        | GitOperationKind::Archive
        | GitOperationKind::RecycleCandidateRef
        | GitOperationKind::DeleteBranch => Ok(None),
    }
}

fn ensure_git_io_outside_store_transaction(connection: &Connection) -> io::Result<()> {
    if connection.is_autocommit() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Core Git process must run outside a store transaction",
        ))
    }
}

fn commit_at_ref(git: &GitCli, reference: &str) -> io::Result<Option<thala_domain::ids::CommitId>> {
    Ok(git
        .for_each_ref(reference)
        .map_err(git_error)?
        .into_iter()
        .find_map(|(name, commit)| (name == reference).then_some(commit)))
}

fn git_error(error: thala_git::cli::GitCliError) -> io::Error {
    io::Error::other(error)
}

fn prepare_resync_operation(
    git: &GitCli,
    claim: &thala_domain::ids::ClaimId,
    source: &Candidate,
    source_commit: &thala_domain::ids::CommitId,
    new_base: &thala_domain::ship_candidate::TargetTip,
    operation_id: OperationId,
    seq: Seq,
) -> io::Result<Option<GitOperation>> {
    let Some((child, tree)) = preview_resync_candidate(git, source, source_commit, new_base)?
    else {
        return Ok(None);
    };
    Ok(Some(GitOperation {
        id: operation_id,
        claim: claim.clone(),
        kind: GitOperationKind::Resync,
        expected_source: Some(source_commit.clone()),
        expected_target: Some(new_base.clone()),
        strategy: None,
        expected_result: Some(ExpectedResult::ResultTree(tree)),
        ship_candidate: None,
        candidate: Some(source.id.clone()),
        child_candidate: Some(child.id),
        requested_seq: seq,
        result: None,
    }))
}

fn preview_resync_candidate(
    git: &GitCli,
    source: &Candidate,
    source_commit: &thala_domain::ids::CommitId,
    new_base: &thala_domain::ship_candidate::TargetTip,
) -> io::Result<Option<(Candidate, thala_domain::ids::TreeId)>> {
    let source_base = match &source.identity {
        CandidateIdentity::Git { base, .. } => base,
        CandidateIdentity::Blob { .. } => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Resync source candidate 必須是 Git candidate",
            ));
        }
    };
    let (tree, work_diff, merge_base) = git
        .resync_preview(source_commit, &new_base.commit)
        .map_err(|error| io::Error::other(error.to_string()))?;
    if &merge_base != source_base {
        eprintln!(
            "{}",
            resync_base_mismatch_diagnostic(&merge_base, source_base)
        );
        return Ok(None);
    }
    let child = Candidate::new(
        source.claim.clone(),
        CandidateIdentity::Git {
            tree: tree.clone(),
            base: new_base.commit.clone(),
            work_diff,
        },
        source.spec_version,
        Lineage {
            parent: Some(source.id.clone()),
            origin: CandidateOrigin::Resync {
                from: source.id.clone(),
                new_base: new_base.commit.clone(),
            },
        },
        None,
    );
    Ok(Some((child, tree)))
}

fn resync_base_mismatch_diagnostic(
    merge_base: &thala_domain::ids::CommitId,
    candidate_base: &thala_domain::ids::CommitId,
) -> String {
    format!("merge base 與 candidate base 不符：{merge_base} != {candidate_base}")
}

fn bootstrap_gates(
    connection: &Connection,
    git: &GitCli,
    claim: &thala_domain::ids::ClaimId,
    listed: bool,
) -> io::Result<Vec<String>> {
    let facts = thala_store::facts::load_claim_facts(connection, claim).map_err(store_error)?;
    let (base, gates, mut warnings) = target_gates(git, &facts, listed)?;
    for gate in gates {
        let record = GateRecord {
            content_digest: Digest::of(&gate),
            gate,
            source_commit: base.clone(),
            created_seq: next_facts_seq(connection)?,
        };
        if listed {
            thala_store::write::insert_repo_gate(connection, &facts.claim.repo, &record)
                .map_err(store_error)?;
        } else if let Err(error) = thala_store::write::insert_gate(connection, &record) {
            warnings.push(format!(
                "claim {claim} 無法登記 gate .thala/gates/{}.json：{error}",
                record.gate.id
            ));
        }
    }
    Ok(warnings)
}

/// Core 在寫入前核對同一份目標歷史。daemon 在啟動已派工的 job 前重讀，
/// 避免沿用已被同版改寫的 gate。合法的新版本不更改舊 plan 的 pin。
pub(crate) fn target_gates(
    git: &GitCli,
    facts: &ClaimFacts,
    listed: bool,
) -> io::Result<(thala_domain::ids::CommitId, Vec<Gate>, Vec<String>)> {
    let base = git
        .branch_tip(&facts.claim.target_branch)
        .map_err(git_error)?;
    if base.as_ref().is_empty() {
        return Err(io::Error::other(format!(
            "目標分支 {} 不存在",
            facts.claim.target_branch
        )));
    }
    let mut gates = Vec::new();
    let mut warnings = Vec::new();
    for path in git.list_tree_at(&base, ".thala/gates").map_err(git_error)? {
        let Some(filename) = path.strip_prefix(".thala/gates/") else {
            continue;
        };
        if filename.contains('/') || !filename.ends_with(".json") {
            continue;
        }
        let Some(bytes) = git.read_blob_at(&base, &path).map_err(git_error)? else {
            if listed {
                return Err(io::Error::other(format!("無法讀取 gate {path}")));
            }
            continue;
        };
        let parsed = parse_gate_definition(filename.trim_end_matches(".json"), &bytes);
        let gate = match parsed {
            Ok(gate) => gate,
            Err(error) if listed => return Err(io::Error::other(format!("{path}：{error}"))),
            Err(error) => {
                warnings.push(format!("{path}：{error}（claim {}）", facts.claim.id));
                continue;
            }
        };
        if listed
            && facts.gates.iter().any(|original| {
                original.id == gate.id && original.revision == gate.revision && original != &gate
            })
        {
            return Err(io::Error::other(format!("{path} 的內容與已登記的版本不符")));
        }
        gates.push(gate);
    }
    Ok((base, gates, warnings))
}

fn parse_gate_definition(expected_id: &str, bytes: &[u8]) -> io::Result<Gate> {
    let gate: Gate = serde_json::from_slice(bytes).map_err(io::Error::other)?;
    if gate.id.as_ref() != expected_id || gate.validate().is_err() {
        return Err(io::Error::other("gate 識別或定義不符"));
    }
    if gate
        .required_environment
        .lines()
        .any(|line| line.trim() == "runner=cargo-test")
        && crate::gate_runner::validate_cargo_test_definition(
            &gate.how_to_execute,
            &gate.required_environment,
        )
        .is_err()
    {
        return Err(io::Error::other("gate 命令無法由 runner 忠實執行"));
    }
    Ok(gate)
}

/// Remembers, per claim, whether the last tick could not read the target-branch tip. The
/// diagnostic is printed when that state changes, not on every tick.
#[derive(Default)]
struct TargetTipWatch {
    unreadable: BTreeSet<thala_domain::ids::ClaimId>,
    messages: BTreeSet<String>,
}

/// Keeps the claim's `GitTargetTip` snapshot equal to the live tip of its (repo, branch) every tick
/// (m1 §6.2-3: the live tip is authority; the snapshot is the hint that facts and launch read).
/// Core's `insert_snapshot_if_changed` drops an equal digest, so an unchanged tip writes nothing.
/// The tick loop checks claim.repo against config.repo_id before calling this function.
fn sync_target_tip(
    connection: &Connection,
    git: &GitCli,
    claim: &thala_domain::claim::Claim,
    now: u64,
    watch: &mut TargetTipWatch,
) -> io::Result<()> {
    let live = thala_domain::ports::GitHistoryPort::tip(git, &claim.repo, &claim.target_branch);
    if live.as_ref().is_empty() {
        if watch.unreadable.insert(claim.id.clone()) {
            eprintln!(
                "無法讀取目標分支 tip（分支不存在或 git 失敗）：{}/{}（claim {}）；略過同步，不寫入 snapshot",
                claim.repo, claim.target_branch, claim.id
            );
        }
        return Ok(());
    }
    watch.unreadable.remove(&claim.id);
    let body = SnapshotBody::GitTargetTip(TargetTip {
        repo: claim.repo.clone(),
        branch: claim.target_branch.clone(),
        commit: live,
    });
    thala_store::write::insert_snapshot_if_changed(
        connection,
        SnapshotKind::GitTargetTip,
        body,
        now,
    )
    .map(|_| ())
    .map_err(store_error)
}

fn scan_skills(
    connection: &Connection,
    config: &DaemonConfig,
    _now: u64,
) -> io::Result<SkillListSnapshot> {
    let sequence = next_facts_seq(connection)?;
    crate::skills::scan_skill_root(
        Path::new(&config.paths.skills_root),
        Path::new(&config.paths.skill_cache_root),
        sequence,
    )
}

fn insert_skill_snapshot(
    connection: &Connection,
    snapshot: SkillListSnapshot,
    now: u64,
) -> io::Result<()> {
    thala_store::write::insert_snapshot_if_changed(
        connection,
        SnapshotKind::SkillList,
        SnapshotBody::SkillList(snapshot),
        now,
    )
    .map(|_| ())
    .map_err(store_error)
}

fn has_ready_action(step: &NextStep) -> bool {
    step.actions()
        .iter()
        .any(|action| matches!(action, NextAction::ReadyJob(_)))
}

/// 啟動中（launch pending）的 current Ready job：自動還原不得讓它被取代。
/// 以預留時凍結的授權版本（`launching_frozen_revision`）重新推導；結果中有綁定相同的 ReadyJob 時，
/// 以它取代 actions 與 binding_actions 中同 stage 的 ReadyJob（binding_actions 沒有就加入）。
/// 沒有相同綁定時不改，照原規則處理（綁定真的改變時仍取代）。沒有還原紀錄時不做任何推導。
#[allow(clippy::too_many_arguments)]
fn keep_launching_across_restore(
    connection: &Connection,
    facts: &ClaimFacts,
    git: &mut GitCli,
    config: &DaemonConfig,
    now: u64,
    isolation: JobIsolation,
    actions: &mut [NextAction],
    binding_actions: &mut Vec<NextAction>,
) -> io::Result<()> {
    for job in &facts.jobs {
        let Some(frozen) = thala_domain::agent::launching_frozen_revision(facts, job, isolation)
        else {
            continue;
        };
        let mut frozen_facts = thala_domain::job::capacity_neutral_facts(facts);
        frozen_facts.authorization_latest_version = frozen.authorization.version;
        frozen_facts.latest_authorization = Some(frozen.authorization.clone());
        frozen_facts.authorization_latest_seq = Some(frozen.seq);
        let Derivation::Continue(step) =
            derive_core_step_for_tick(connection, &frozen_facts, git, config, now)?
        else {
            continue;
        };
        let Some(kept) = step.actions().iter().find_map(|action| match action {
            NextAction::ReadyJob(ready) if thala_domain::job::ready_binding_eq(job, ready) => {
                Some(ready.clone())
            }
            _ => None,
        }) else {
            continue;
        };
        let same_stage = |action: &NextAction| matches!(action, NextAction::ReadyJob(ready) if ready.stage == kept.stage);
        for action in actions.iter_mut().filter(|action| same_stage(action)) {
            *action = NextAction::ReadyJob(kept.clone());
        }
        let mut replaced = false;
        for action in binding_actions
            .iter_mut()
            .filter(|action| same_stage(action))
        {
            *action = NextAction::ReadyJob(kept.clone());
            replaced = true;
        }
        if !replaced {
            binding_actions.push(NextAction::ReadyJob(kept));
        }
    }
    Ok(())
}

fn block_unauthorized_ready_actions(
    actions: &mut [NextAction],
    binding_actions: &mut [NextAction],
) -> bool {
    let mut blocked = false;
    for action in actions.iter_mut().chain(binding_actions.iter_mut()) {
        if matches!(action, NextAction::ReadyJob(_)) {
            *action = NextAction::Blocked {
                reason: BlockedReason::NoEligibleAgentModel,
            };
            blocked = true;
        }
    }
    blocked
}

fn next_facts_seq(connection: &Connection) -> io::Result<Seq> {
    let next: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .map_err(store_error)?;
    u64::try_from(next)
        .map(Seq)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "facts sequence 超出範圍"))
}

fn open_core_lock(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
}

/// Removes a `core-stop` flag left in `state_dir` by an earlier Core generation and returns whether
/// one was removed. Ownership: the flag asks one Core to stop, and whoever stops a Core writes it
/// (the daemon at its own Windows shutdown, or a test helper). A flag found before a new Core spawns
/// is therefore stale, and a Core that reads it publishes its identity and then exits at its first
/// stop check. The daemon calls this before every Core spawn.
pub fn clear_stale_stop_flag(state_dir: &str) -> io::Result<bool> {
    match std::fs::remove_file(Path::new(state_dir).join("core-stop")) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Whether this Core was asked to stop: a SIGTERM/SIGINT flag on Linux, the `core-stop` flag file on
/// Windows. Checked at every tick phase boundary and inside the tick sleep.
pub(crate) fn stop_requested(state_dir: &str) -> bool {
    #[cfg(target_os = "linux")]
    if crate::platform::unix::shutdown_requested() {
        return true;
    }
    #[cfg(windows)]
    if Path::new(state_dir).join("core-stop").exists() {
        return true;
    }
    let _ = state_dir;
    false
}

#[cfg(feature = "test-support")]
fn wait_before_harvest(
    pause_path: &Path,
    mut should_stop: impl FnMut() -> bool,
    mut on_poll: impl FnMut(),
) -> io::Result<bool> {
    loop {
        on_poll();
        if should_stop() {
            return Ok(false);
        }
        match std::fs::symlink_metadata(pause_path) {
            Ok(_) => thread::sleep(Duration::from_millis(10)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
            Err(error) => return Err(error),
        }
    }
}

fn data_version(connection: &Connection) -> io::Result<i64> {
    connection
        .pragma_query_value(None, "data_version", |row| row.get(0))
        .map_err(store_error)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs())
        .unwrap_or_default()
}

fn duration_millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut value = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        value.push(HEX[(byte >> 4) as usize] as char);
        value.push(HEX[(byte & 0x0f) as usize] as char);
    }
    value
}

/// 對 keep_pending 的 job，以已提交的選模紀錄取代本輪推導的紀錄（畫面與預留一致）；
/// 讀不到時沿用本輪推導的紀錄。
fn use_committed_selection_traces(
    connection: &Connection,
    facts: &ClaimFacts,
    keep_pending: &[JobRef],
    traces: &mut std::collections::BTreeMap<
        thala_domain::ids::StageId,
        thala_domain::resource::FallbackTrace,
    >,
) {
    for job in facts
        .jobs
        .iter()
        .filter(|job| keep_pending.contains(&job.r#ref))
    {
        if let Ok(Some(committed)) =
            thala_store::facts::load_job_selection_trace(connection, &job.r#ref)
        {
            traces.insert(job.stage.clone(), committed);
        }
    }
}

/// 對帳列入 supersede 的 job：預留後策略或授權已變動者收進重選清單，其餘沿用原取代流程。
/// 回 None 代表 facts 已過期（取代未生效），本輪應結束。
fn supersede_or_collect_reselect(
    connection: &Connection,
    facts: &ClaimFacts,
    supersede: &[JobRef],
    now: u64,
) -> io::Result<Option<Vec<JobRef>>> {
    let mut reselect_old: Vec<JobRef> = Vec::new();
    for old in supersede {
        #[cfg(feature = "test-support")]
        BEFORE_SUPERSEDE.with(|slot| {
            if let Some(hook) = slot.borrow_mut().take() {
                hook(connection, old);
            }
        });
        // 預留後策略或授權已變動的 job 改走同交易重選；其餘 supersede 沿用原流程。
        if facts.scheduling.is_some()
            && facts.jobs.iter().any(|job| {
                job.r#ref == *old && thala_domain::job::ready_reselect_reason(facts, job).is_some()
            })
        {
            reselect_old.push(old.clone());
            continue;
        }
        if !thala_store::write::supersede_ready_job_if_current(connection, old, now)
            .map_err(store_error)?
        {
            return Ok(None);
        }
    }
    Ok(Some(reselect_old))
}

/// 逐一重選；回傳本輪已重選的 stage（不得再走一般派工）。Stale 回 None，下一輪重新推導。
fn run_reselects(
    connection: &Connection,
    config: &DaemonConfig,
    facts: &ClaimFacts,
    effective_step: &NextStep,
    view: &thala_domain::projection::DerivedViewRecord,
    reselect_old: &[JobRef],
    now: u64,
) -> io::Result<Option<std::collections::BTreeSet<thala_domain::ids::StageId>>> {
    let mut reselected_stages = std::collections::BTreeSet::new();
    for old in reselect_old {
        let Some(stage) = facts
            .jobs
            .iter()
            .find(|job| job.r#ref == *old)
            .map(|job| job.stage.clone())
        else {
            continue;
        };
        let successor_stage = reselected_stages.insert(stage.clone()).then_some(&stage);
        let outcome = reselect_stage(
            connection,
            config,
            facts,
            effective_step,
            view,
            old,
            successor_stage,
            now,
        )?;
        if outcome == thala_store::write::ReselectOutcome::Stale {
            return Ok(None);
        }
    }
    Ok(Some(reselected_stages))
}

/// 一般派工：保留中或本輪已重選的 stage 不派。
#[allow(clippy::too_many_arguments)]
fn dispatch_ready_action(
    connection: &Connection,
    config: &DaemonConfig,
    facts: &ClaimFacts,
    effective_step: &NextStep,
    view: &thala_domain::projection::DerivedViewRecord,
    action: &NextAction,
    ready: &thala_domain::next_step::ReadyJob,
    kept_stages: &std::collections::BTreeSet<thala_domain::ids::StageId>,
    reselected_stages: &std::collections::BTreeSet<thala_domain::ids::StageId>,
    now: u64,
) {
    if kept_stages.contains(&ready.stage) || reselected_stages.contains(&ready.stage) {
        return;
    }
    let requested = Ok(Box::new(action.clone()));
    if thala_store::write::admit(connection, facts, effective_step, &requested).is_ok() {
        if let Err(error) = dispatch_ready_with_trace(
            connection,
            config,
            facts,
            ready,
            now,
            effective_step.selection_traces.get(&ready.stage),
            Some(view),
        ) {
            eprintln!("Core dispatch failed for {}: {error}", facts.claim.id);
        }
    }
}

/// 對一個預留後策略或授權已變動的 Ready job 執行同交易重選。
/// 同 stage 有本輪推導的 ReadyJob 時帶入後繼（維持一般派工的 admit、gate 與 pi 檢查）；沒有時不帶。
#[allow(clippy::too_many_arguments)]
fn reselect_stage(
    connection: &Connection,
    config: &DaemonConfig,
    facts: &ClaimFacts,
    step: &NextStep,
    view: &thala_domain::projection::DerivedViewRecord,
    old: &JobRef,
    successor_stage: Option<&thala_domain::ids::StageId>,
    now: u64,
) -> io::Result<thala_store::write::ReselectOutcome> {
    let ready = successor_stage.and_then(|stage| {
        step.actions().iter().find_map(|action| match action {
            NextAction::ReadyJob(ready) if ready.stage == *stage => Some((action, ready)),
            _ => None,
        })
    });
    let mut prepared = None;
    if let Some((action, ready)) = ready {
        let requested = Ok(Box::new(action.clone()));
        let admitted = thala_store::write::admit(connection, facts, step, &requested).is_ok();
        let pi_ok = ready.agent_model.harness != "pi"
            || fallback::pi_dispatch_available(connection, config, &ready.agent_model)?;
        if admitted && pi_ok && crate::gates::dispatch_open(connection)? {
            prepared = Some((
                ready,
                build_dispatch_record(connection, config, facts, ready)?,
            ));
        }
    }
    let preparation = thala_store::write::DispatchPreparationRecord {
        policy_activated_seq: facts.scheduling.as_ref().map(|policy| policy.activated_seq),
        authorization_latest_seq: facts.authorization_latest_seq,
    };
    let successor = prepared.as_ref().map(|(_, (record, _))| record);
    let api_profile = prepared.as_ref().and_then(|(_, (_, profile))| *profile);
    let trace = prepared.as_ref().and_then(|(ready, (record, _))| {
        step.selection_traces
            .get(&ready.stage)
            .filter(|_| !facts.jobs.iter().any(|job| job.r#ref == record.job.r#ref))
    });
    let outcome = crash_before_commit(connection, CrashPoint::CoreDispatchBeforeCommit, || {
        thala_store::write::reselect_ready_job(
            connection,
            old,
            successor,
            config.worktree_capacity,
            now,
            api_profile.map(|profile| profile.profile.as_str()),
            api_profile.map(|profile| profile.reserve_units_per_job),
            trace,
            &config.quota_reservation_pct,
            Some(view),
            config.weekly_quota_ttl_secs,
            m5_concurrency::configured_limits(config).as_ref(),
            &facts.resources.provider_of_model,
            &preparation,
        )
    })
    .map_err(store_error)?;
    match &outcome {
        thala_store::write::ReselectOutcome::Stale => eprintln!(
            "重選準備已過期（策略、授權或 job 狀態在推導後變動），下一輪重新推導：job {}",
            old.job
        ),
        thala_store::write::ReselectOutcome::Reselected(_) => {
            crate::crash_point::crash_point(
                crate::crash_point::CrashPoint::CoreDispatchAfterCommit,
            );
            m5_shadow_after_dispatch();
        }
        thala_store::write::ReselectOutcome::Waiting(_) => {
            crate::crash_point::crash_point(
                crate::crash_point::CrashPoint::CoreDispatchAfterCommit,
            );
        }
    }
    Ok(outcome)
}

/// Stages whose existing pending Ready row reconciliation kept (the row is not superseded).
fn kept_pending_stages(
    jobs: &[Job],
    keep_pending: &[JobRef],
) -> std::collections::BTreeSet<thala_domain::ids::StageId> {
    jobs.iter()
        .filter(|job| keep_pending.contains(&job.r#ref))
        .map(|job| job.stage.clone())
        .collect()
}

fn crash_before_commit<T>(
    connection: &Connection,
    point: CrashPoint,
    operation: impl FnOnce() -> T,
) -> T {
    #[cfg(feature = "test-support")]
    connection.commit_hook(Some(move || {
        crate::crash_point::crash_point(point);
        false
    }));
    #[cfg(not(feature = "test-support"))]
    let _ = (connection, point);
    let result = operation();
    #[cfg(feature = "test-support")]
    connection.commit_hook(None::<fn() -> bool>);
    result
}

fn store_error(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    include!("../tests/fixtures/m5_throttle_dispatch.rs");
    use std::collections::{BTreeMap, BTreeSet};
    use std::process::Command;
    use thala_domain::authorization::AgentModel;
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
    use thala_domain::ids::{BranchName, BudgetId, ClaimId, CommitId, RepoId, StageId};
    use thala_domain::job::InputManifest;
    use thala_domain::next_step::ReadyJob;
    use thala_domain::persona::Persona;

    pub(super) fn m4_ship_fixture() -> (
        thala_git::fixture::RepoFixture,
        Connection,
        ClaimFacts,
        GitOperationIntent,
    ) {
        use thala_domain::ids::{BranchName, ClaimId};
        use thala_domain::ports::GitHistoryPort;
        use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};
        let fixture = thala_git::fixture::RepoFixture::init(false);
        let target = fixture.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
        let source = fixture.commit_file("source.txt", b"verified source\n", "source");
        fixture.branch("source", &source);
        fixture.branch("main", &target);
        let identity = fixture
            .cli
            .candidate_identity_of(&ClaimId::from("wp9"), &source, &target)
            .unwrap();
        let mut facts = ClaimFactsBuilder::new("wp9")
            .accepted_candidate_identity(identity)
            .build();
        facts.claim.target_branch = BranchName::from("main");
        facts.merge_queue.current_tip = target.clone();
        facts
            .gate_sources
            .values_mut()
            .for_each(|value| *value = target.clone());
        let tip = TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: target,
        };
        facts.snapshots.insert(
            SnapshotKind::GitTargetTip,
            thala_domain::snapshot::Snapshot::new(
                SnapshotKind::GitTargetTip,
                Seq(1),
                SnapshotBody::GitTargetTip(tip.clone()),
            )
            .unwrap(),
        );
        let intent = GitOperationIntent::FormShipCandidate {
            source: facts.candidates[0].id.clone(),
            source_commit: source,
            target: tip,
            strategy: thala_domain::ship_candidate::MergeStrategy::MergeCommit,
        };
        // Keep the history side real; the fixture store has only accepted claim facts.
        assert!(fixture
            .cli
            .tree_of(&facts.merge_queue.current_tip)
            .is_some());
        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        write_claim_facts_fixture(&connection, &facts).unwrap();
        (fixture, connection, facts, intent)
    }

    #[test]
    fn s7_form_ship_candidate_registers_ref_in_result_transaction() {
        let (mut fixture, connection, facts, intent) = m4_ship_fixture();
        run_git_operation(&connection, &mut fixture.cli, &facts, &intent).unwrap();
        let refs = thala_store::facts::load_ship_refs(&connection, false).unwrap();
        assert_eq!(
            refs.len(),
            1,
            "FormShipCandidate result must register its ref"
        );
        assert_eq!(refs[0].claim, facts.claim.id);
        assert!(fixture
            .cli
            .resolve_ref(&refs[0].reference)
            .unwrap()
            .is_some());
        let persisted = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        assert_eq!(refs[0].ship_candidate, persisted.ship_candidates[0].id);
        assert_eq!(refs[0].recycled_seq, None);
    }

    #[test]
    fn s7_release_switch_gate_holds_git_effects_until_closed() {
        let (mut fixture, connection, facts, intent) = m4_ship_fixture();
        crate::gates::set_gate(&connection, "ReleaseSwitch", true).unwrap();
        let git_bin = fixture.cli.git_bin.clone();
        fixture.cli.git_bin = fixture.dir.path().join("gate-must-prevent-git-spawn");
        run_git_operation(&connection, &mut fixture.cli, &facts, &intent).unwrap();
        fixture.cli.git_bin = git_bin;
        assert!(fixture
            .cli
            .for_each_ref("refs/thala/ship/")
            .unwrap()
            .is_empty());
        assert!(
            thala_store::facts::load_claim_facts(&connection, &facts.claim.id)
                .unwrap()
                .git_operations
                .iter()
                .all(|op| op.kind != GitOperationKind::FormShipCandidate)
        );
        crate::gates::set_gate(&connection, "ReleaseSwitch", false).unwrap();
        run_git_operation(&connection, &mut fixture.cli, &facts, &intent).unwrap();
        assert_eq!(
            thala_store::facts::load_ship_refs(&connection, false)
                .unwrap()
                .len(),
            1
        );
    }

    fn m4_pending_merge() -> (
        thala_git::fixture::RepoFixture,
        Connection,
        ClaimFacts,
        GitOperation,
    ) {
        let (mut fixture, connection, facts, form) = m4_ship_fixture();
        run_git_operation(&connection, &mut fixture.cli, &facts, &form).unwrap();
        let facts = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        let ship = &facts.ship_candidates[0];
        let source = match form {
            GitOperationIntent::FormShipCandidate { source_commit, .. } => source_commit,
            _ => unreachable!(),
        };
        let operation = GitOperation {
            id: OperationId::from("wp9-merge"),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::Merge,
            expected_source: Some(source),
            expected_target: Some(ship.expected_target.clone()),
            strategy: Some(ship.strategy),
            expected_result: Some(ExpectedResult::ResultTree(ship.result_tree.clone())),
            ship_candidate: Some(ship.id.clone()),
            candidate: None,
            child_candidate: None,
            requested_seq: next_facts_seq(&connection).unwrap(),
            result: None,
        };
        thala_store::write::insert_git_operation(&connection, &operation).unwrap();
        let facts = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        (fixture, connection, facts, operation)
    }

    #[cfg(unix)]
    fn m4_trace_git(fixture: &mut thala_git::fixture::RepoFixture) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let output = Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap();
        assert!(output.status.success());
        let git = String::from_utf8(output.stdout).unwrap();
        let trace = fixture.dir.path().join("git-calls");
        let wrapper = fixture.dir.path().join("trace-git");
        let quote = |value: &str| format!("'{}'", value.replace('\'', "'\\''"));
        std::fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> {}\nexec {} \"$@\"\n",
                quote(trace.to_str().unwrap()),
                quote(git.trim()),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
        fixture.cli.git_bin = wrapper;
        trace
    }

    // F-MQ10 / m4-wp9-r10 (a): recovering by tree alone must not settle a different commit.
    #[test]
    fn s7_merge_intent_reused_after_kill_before_cas_rejects_same_tree_commit() {
        use thala_domain::git_operation::{
            reconcile_merge, GitOperationFailure, GitOperationResult, MergeReconciliation,
            OutcomeUnknown,
        };
        use thala_domain::ports::GitHistoryPort;

        for has_intent in [true, false] {
            let (fixture, connection, facts, operation) = m4_pending_merge();
            let ship = &facts.ship_candidates[0];
            let reference = format!("refs/thala/ship/{}/{}", facts.claim.id, ship.id);
            let planned = fixture.cli.resolve_ref(&reference).unwrap().unwrap();
            if has_intent {
                // Stop at the crash boundary: the transaction commits, but CAS never runs.
                assert_eq!(
                    fixture
                        .cli
                        .execute_merge_with_intent(&operation, None, |intent| {
                            thala_store::write::record_merge_intent(&connection, intent).unwrap();
                            Err(OutcomeUnknown)
                        }),
                    Err(OutcomeUnknown)
                );
            }
            assert_eq!(
                fixture.cli.resolve_ref("refs/heads/main").unwrap(),
                Some(ship.expected_target.commit.clone())
            );
            let output = fixture
                .cli
                .run_with_timeout(
                    [
                        "commit-tree",
                        ship.result_tree.as_ref(),
                        "-p",
                        ship.expected_target.commit.as_ref(),
                        "-p",
                        operation.expected_source.as_ref().unwrap().as_ref(),
                        "-m",
                        "external commit with the same tree and parents",
                    ],
                    Duration::from_secs(10),
                )
                .unwrap();
            let external = CommitId::from(String::from_utf8(output.stdout).unwrap().trim());
            assert_ne!(external, planned);
            assert_eq!(
                fixture.cli.tree_of(&external),
                fixture.cli.tree_of(&planned)
            );
            assert_eq!(
                fixture.cli.parents(&external),
                fixture.cli.parents(&planned)
            );
            fixture.branch("main", &external);
            assert!(!fixture
                .cli
                .contains(&facts.claim.repo, &facts.claim.target_branch, &planned));
            // This is a valid M1 tree match, but cannot satisfy a durable M4 intent for C.
            assert_eq!(
                reconcile_merge(&operation, ship, &fixture.cli),
                MergeReconciliation::ReceiptMissingRecovered {
                    merge_commit: external.clone()
                }
            );
            let database = fixture.dir.path().join("intent-recovery.db");
            connection
                .execute("VACUUM INTO ?1", [database.to_str().unwrap()])
                .unwrap();
            drop(connection);
            let connection = thala_store::connection::open_path(&database).unwrap();
            let intent_before =
                thala_store::facts::load_merge_intent(&connection, &operation.id).unwrap();
            assert_eq!(intent_before.is_some(), has_intent);
            let pending =
                thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
            if has_intent {
                // Queue admission and next-step derivation share this history adapter.
                // They must also stay pending if the intent cannot yet be settled.
                assert_eq!(
                    reconcile_merge(
                        &operation,
                        ship,
                        &ConflictPreviewHistory::new(&pending, &fixture.cli, Some(&connection))
                    ),
                    MergeReconciliation::Pending
                );
                admit_merged_queue(&connection, &pending, &fixture.cli).unwrap();
                assert_eq!(
                    thala_store::facts::load_claim_facts(&connection, &facts.claim.id)
                        .unwrap()
                        .merge_queue
                        .position,
                    Some(0)
                );
            }
            assert!(reconcile_pending_git_operations(&connection, &fixture.cli, &pending).unwrap());
            let recovered =
                thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
            let result = &recovered
                .git_operations
                .iter()
                .find(|op| op.id == operation.id)
                .unwrap()
                .result;
            if has_intent {
                assert!(
                    matches!(result, Some(GitOperationResult::Failed {
                        failure: GitOperationFailure::ExpectedTargetMismatch { actual }, ..
                    }) if actual == &external),
                    "a different commit must not settle the durable intent: {result:?}"
                );
            } else {
                assert!(matches!(result, Some(GitOperationResult::Succeeded { .. })));
            }
            admit_merged_queue(&connection, &recovered, &fixture.cli).unwrap();
            let after = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
            assert_eq!(after.merge_queue.position, has_intent.then_some(0));
            assert_eq!(
                fixture.cli.resolve_ref("refs/heads/main").unwrap(),
                Some(external)
            );
            assert_eq!(
                thala_store::facts::load_merge_intent(&connection, &operation.id).unwrap(),
                intent_before
            );
        }
    }

    // F-MQ4 / r10: a transient read error after CAS must not become an immutable failure.
    #[cfg(unix)]
    #[test]
    fn v8_r2_live_receipt_lost_read_failure_recovers_without_remerge() {
        for failure in ["tree", "parents", "shallow"] {
            let (mut fixture, connection, facts, operation) = m4_pending_merge();
            let trace = m4_trace_git(&mut fixture);
            let result = execute_core_git_operation(&connection, &fixture.cli, &operation, None)
                .unwrap()
                .unwrap();
            assert!(matches!(
                result,
                thala_domain::git_operation::GitOperationResult::Succeeded { .. }
            ));
            // Simulate losing the result after the real CAS and durable intent.
            let intent = thala_store::facts::load_merge_intent(&connection, &operation.id)
                .unwrap()
                .unwrap();
            let wrapper = &fixture.cli.git_bin;
            let script = std::fs::read_to_string(wrapper).unwrap();
            let pattern = match failure {
                "tree" => "*'^{tree}'*",
                "parents" => "*'rev-list --parents'*",
                "shallow" => "*'rev-parse --is-shallow-repository'*",
                _ => unreachable!(),
            };
            // Hide history and fail exactly the validation read being exercised. All
            // other commands still run real Git; no process-wide environment changes.
            let injection = format!(
                "case \"$*\" in *'rev-list --end-of-options'*|{pattern}) exit 128 ;; esac\nexec "
            );
            std::fs::write(wrapper, script.replacen("exec ", &injection, 1)).unwrap();
            assert!(
                !reconcile_pending_git_operations(&connection, &fixture.cli, &facts).unwrap(),
                "{failure} read failure must leave the merge pending"
            );
            let pending =
                thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
            assert!(pending
                .git_operations
                .iter()
                .find(|op| op.id == operation.id)
                .unwrap()
                .result
                .is_none());
            assert_eq!(pending.merge_queue.position, Some(0));

            std::fs::write(wrapper, script).unwrap();
            assert!(reconcile_pending_git_operations(&connection, &fixture.cli, &pending).unwrap());
            let recovered =
                thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
            assert!(matches!(
                recovered
                    .git_operations
                    .iter()
                    .find(|op| op.id == operation.id)
                    .unwrap()
                    .result,
                Some(thala_domain::git_operation::GitOperationResult::Succeeded {
                    receipt: None,
                    ..
                })
            ));
            admit_merged_queue(&connection, &recovered, &fixture.cli).unwrap();
            let merged =
                thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
            assert_eq!(merged.merge_queue.position, None);
            let seq = next_facts_seq(&connection).unwrap();
            admit_merged_queue(&connection, &recovered, &fixture.cli).unwrap();
            assert!(!reconcile_pending_git_operations(&connection, &fixture.cli, &merged).unwrap());
            assert_eq!(
                next_facts_seq(&connection).unwrap(),
                seq,
                "HeadMerged occurs once"
            );
            assert_eq!(
                fixture.cli.resolve_ref("refs/heads/main").unwrap(),
                Some(intent.planned_commit)
            );
            let calls = std::fs::read_to_string(trace).unwrap();
            assert_eq!(
                calls
                    .lines()
                    .filter(|line| line.contains("update-ref --no-deref refs/heads/main "))
                    .count(),
                1,
                "recovery must not repeat the successful CAS"
            );
        }
    }

    // F-MQ12: both normal derivation and observation of an executed-but-unrecorded form
    // used to write merge-tree objects while ReleaseSwitch was open.
    #[cfg(unix)]
    #[test]
    fn s7_release_switch_run_tick_defers_preview_and_form_reconciliation() {
        for pending_form in [false, true] {
            let (mut fixture, connection, facts, form) = m4_ship_fixture();
            if pending_form {
                run_git_operation(&connection, &mut fixture.cli, &facts, &form).unwrap();
                let mut operation =
                    thala_store::facts::load_claim_facts(&connection, &facts.claim.id)
                        .unwrap()
                        .git_operations
                        .into_iter()
                        .find(|op| op.kind == GitOperationKind::FormShipCandidate)
                        .unwrap();
                operation.id = OperationId::from("form-with-lost-result");
                operation.result = None;
                thala_store::write::insert_git_operation(&connection, &operation).unwrap();
            } else {
                let moved = fixture.commit_file("target.txt", b"target advance\n", "advance");
                fixture.branch("main", &moved);
            }
            let config = m4_fixture_config(&fixture, &facts);
            let trace = m4_trace_git(&mut fixture);
            crate::gates::set_gate(&connection, "ReleaseSwitch", true).unwrap();
            for _ in 0..4 {
                run_tick(
                    &connection,
                    &config,
                    "runtime",
                    JobIsolation::UidSeparated,
                    &mut fixture.cli,
                    &mut TargetTipWatch::default(),
                )
                .unwrap();
            }
            let calls = std::fs::read_to_string(&trace).unwrap_or_default();
            assert!(
                !calls.contains("merge-tree"),
                "gate must cover every preview: {calls}"
            );
            if pending_form {
                let loaded =
                    thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
                assert!(loaded
                    .git_operations
                    .iter()
                    .find(|op| op.id.as_ref() == "form-with-lost-result")
                    .unwrap()
                    .result
                    .is_none());
            }
            crate::gates::set_gate(&connection, "ReleaseSwitch", false).unwrap();
            run_tick(
                &connection,
                &config,
                "runtime",
                JobIsolation::UidSeparated,
                &mut fixture.cli,
                &mut TargetTipWatch::default(),
            )
            .unwrap();
            assert!(
                std::fs::read_to_string(trace)
                    .unwrap()
                    .contains("merge-tree"),
                "closing the gate must resume the pending preview"
            );
            if pending_form {
                let loaded =
                    thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
                assert!(loaded
                    .git_operations
                    .iter()
                    .find(|op| op.id.as_ref() == "form-with-lost-result")
                    .unwrap()
                    .result
                    .is_some());
            }
        }
    }

    // F-MQ12: commit the gate at the exact insert/execute boundary, without a timing race.
    #[test]
    fn s7_release_switch_after_insert_resumes_unexecuted_non_merge() {
        for create_ref in [false, true] {
            let (mut fixture, memory, facts, form) = m4_ship_fixture();
            let db = fixture.dir.path().join("gate-race.db");
            memory
                .execute("VACUUM INTO ?1", [db.to_str().unwrap()])
                .unwrap();
            let connection = thala_store::connection::open_path(&db).unwrap();
            let config = m4_fixture_config(&fixture, &facts);
            std::fs::create_dir_all(&config.paths.state_dir).unwrap();
            let state =
                Path::new(&config.paths.state_dir).join("core-git-operation-reconciliation.json");
            let intent = if create_ref {
                let GitOperationIntent::FormShipCandidate {
                    source,
                    source_commit,
                    ..
                } = form
                else {
                    unreachable!()
                };
                GitOperationIntent::CreateCandidateRef {
                    candidate: source,
                    source_commit,
                }
            } else {
                form
            };
            connection.execute_batch(
                "CREATE TRIGGER gate_after_requested AFTER INSERT ON git_operations
                 BEGIN INSERT INTO dispatch_gates(gate_id, reason, origin, detail, opened_seq)
                 VALUES ('insert-execute-gate', 'release_switch', 'daemon', 'interleaving', NEW.requested_seq); END;"
            ).unwrap();
            run_git_operation_with_state(
                &connection,
                &mut fixture.cli,
                &facts,
                &intent,
                Some(&state),
            )
            .unwrap();
            connection
                .execute_batch("DROP TRIGGER gate_after_requested")
                .unwrap();
            let pending =
                thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
            let operation = pending
                .git_operations
                .iter()
                .max_by_key(|op| op.requested_seq)
                .unwrap()
                .clone();
            assert!(operation.result.is_none());
            // Force an elapsed grace period: maintenance must not turn this into a failure.
            for now in [unix_now() + 130, unix_now() + 140, unix_now() + 150] {
                reconcile_pending_git_operations_with_state(
                    &connection,
                    &fixture.cli,
                    &pending,
                    Some(&state),
                    now,
                    120,
                )
                .unwrap();
            }
            assert!(
                thala_store::facts::load_claim_facts(&connection, &facts.claim.id)
                    .unwrap()
                    .git_operations
                    .iter()
                    .find(|op| op.id == operation.id)
                    .unwrap()
                    .result
                    .is_none()
            );
            drop(connection); // Recovery must not depend on an in-memory deferred-operation list.
            let connection = thala_store::connection::open_path(&db).unwrap();
            crate::gates::set_gate(&connection, "ReleaseSwitch", false).unwrap();
            run_tick(
                &connection,
                &config,
                "runtime",
                JobIsolation::UidSeparated,
                &mut fixture.cli,
                &mut TargetTipWatch::default(),
            )
            .unwrap();
            let loaded =
                thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
            assert!(
                matches!(
                    loaded
                        .git_operations
                        .iter()
                        .find(|op| op.id == operation.id)
                        .unwrap()
                        .result,
                    Some(thala_domain::git_operation::GitOperationResult::Succeeded { .. })
                ),
                "the original requested operation must resume after maintenance"
            );
        }
    }

    // F-MQ8: a conflict creates a real ship ref too, including the lost-result path.
    #[test]
    fn s17f_6_conflict_ship_ref_recycled_after_reject_and_delete_crash() {
        use thala_domain::closure::Closure;
        use thala_domain::ids::{DecisionId, NonEmptyString};
        for lost_result in [false, true] {
            for deleted_before_bookkeeping in [false, true] {
                let (mut fixture, memory, facts, mut form) = m4_ship_fixture();
                let database = fixture.dir.path().join("conflict-cleanup.db");
                memory
                    .execute("VACUUM INTO ?1", [database.to_str().unwrap()])
                    .unwrap();
                let mut connection = thala_store::connection::open_path(&database).unwrap();
                let target = fixture.commit_file("source.txt", b"conflicting target\n", "target");
                let GitOperationIntent::FormShipCandidate {
                    target: expected, ..
                } = &mut form
                else {
                    unreachable!()
                };
                expected.commit = target;
                if lost_result {
                    // Interrupt result persistence after execute, leaving both the ref and request.
                    connection.execute_batch("CREATE TRIGGER stop_result BEFORE UPDATE OF result_kind ON git_operations BEGIN SELECT RAISE(ABORT, 'lost result'); END;").unwrap();
                    assert!(
                        run_git_operation(&connection, &mut fixture.cli, &facts, &form).is_err()
                    );
                    connection
                        .execute_batch("DROP TRIGGER stop_result")
                        .unwrap();
                    let pending =
                        thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
                    reconcile_pending_git_operations(&connection, &fixture.cli, &pending).unwrap();
                } else {
                    run_git_operation(&connection, &mut fixture.cli, &facts, &form).unwrap();
                }
                let refs = thala_store::facts::load_ship_refs(&connection, true).unwrap();
                assert_eq!(
                    refs.len(),
                    1,
                    "conflict result and ref must be registered atomically"
                );
                let ship_ref = &refs[0];
                assert!(fixture
                    .cli
                    .resolve_ref(&ship_ref.reference)
                    .unwrap()
                    .is_some());
                let loaded =
                    thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
                assert!(loaded
                    .ship_candidates
                    .iter()
                    .any(|ship| ship.id == ship_ref.ship_candidate && ship.conflict.is_some()));
                thala_store::write::close_claim(
                    &connection,
                    &facts.claim.id,
                    &Closure::Reject {
                        reason: NonEmptyString::new("reject conflict").unwrap(),
                        decided_by: DecisionId::from("owner"),
                    },
                    100,
                    0,
                )
                .unwrap();
                let config = m4_fixture_config(&fixture, &facts);
                crate::gates::set_gate(&connection, "Drain", true).unwrap();
                if deleted_before_bookkeeping {
                    // Interrupt the real deleter at its SQLite half, then reopen the DB.
                    connection.execute_batch("CREATE TRIGGER stop_recycle BEFORE UPDATE OF recycled_seq ON ship_refs BEGIN SELECT RAISE(ABORT, 'crash after delete'); END;").unwrap();
                    crate::worktree::worktree_reconcile(&config, &connection, 101);
                    assert!(fixture
                        .cli
                        .resolve_ref(&ship_ref.reference)
                        .unwrap()
                        .is_none());
                    assert!(
                        thala_store::facts::load_ship_refs(&connection, false).unwrap()[0]
                            .recycled_seq
                            .is_none()
                    );
                    drop(connection);
                    connection = thala_store::connection::open_path(&database).unwrap();
                    connection
                        .execute_batch("DROP TRIGGER stop_recycle")
                        .unwrap();
                }
                crate::worktree::worktree_reconcile(&config, &connection, 101);
                assert!(fixture
                    .cli
                    .resolve_ref(&ship_ref.reference)
                    .unwrap()
                    .is_none());
                let recycled = thala_store::facts::load_ship_refs(&connection, false).unwrap();
                assert_eq!(recycled.len(), 1);
                assert!(recycled[0].recycled_seq.is_some());
                crate::worktree::worktree_reconcile(&config, &connection, 102);
                assert_eq!(
                    thala_store::facts::load_ship_refs(&connection, false).unwrap(),
                    recycled
                );
            }
        }
    }

    pub(super) fn m4_fixture_config(
        fixture: &thala_git::fixture::RepoFixture,
        facts: &ClaimFacts,
    ) -> DaemonConfig {
        let (_, _, config, _) = core_api_fixture("config-only", 1, 1);
        let mut value = serde_json::to_value(config).unwrap();
        for (key, path) in value["paths"].as_object_mut().unwrap() {
            *path = serde_json::json!(fixture.dir.path().join(format!("fixture-{key}")));
        }
        let mut config: DaemonConfig = serde_json::from_value(value).unwrap();
        config.repo_dir = fixture.dir.path().to_string_lossy().into_owned();
        config.repo_id = facts.claim.repo.to_string();
        config.api_profiles.clear();
        config
    }

    #[test]
    fn queued_pause_follows_recovery_of_a_merge_before_and_after_branch_update() {
        use thala_domain::git_operation::{GitOperationResult, OutcomeUnknown};
        use thala_domain::projection::{PauseKey, PauseStateKind};
        use thala_store::write::{pauses, record_merge_intent};
        for update in [false, true] {
            let (mut fixture, db, facts, op) = m4_pending_merge();
            let config = m4_fixture_config(&fixture, &facts);
            let scope = PauseKey::Repo(facts.claim.repo.clone());
            let before = fixture.cli.resolve_ref("refs/heads/main").unwrap();
            let result = fixture.cli.execute_merge_with_intent(&op, None, |intent| {
                record_merge_intent(&db, intent).unwrap();
                let request = pauses::pause(&db, &scope, "cli", "等待合併").unwrap();
                assert_eq!(request.active[0].state, PauseStateKind::Queued);
                assert_eq!(
                    request.active[0].pending.git_operations,
                    std::slice::from_ref(&op.id)
                );
                if update {
                    Ok(())
                } else {
                    Err(OutcomeUnknown)
                }
            });
            assert_eq!(result.is_ok(), update);
            assert_eq!(
                fixture.cli.resolve_ref("refs/heads/main").unwrap() != before,
                update
            );
            // 即使分支已更新也不寫收據，讓下一輪依原路徑對帳。
            run_tick(
                &db,
                &config,
                "restart",
                JobIsolation::UidSeparated,
                &mut fixture.cli,
                &mut TargetTipWatch::default(),
            )
            .unwrap();
            let requests = pauses::active(&db, None).unwrap();
            assert_eq!(requests[0].state, PauseStateKind::Paused);
            let fresh = thala_store::facts::load_claim_facts(&db, &facts.claim.id).unwrap();
            let merged = fresh.git_operations.iter().find(|g| g.id == op.id).unwrap();
            let Some(GitOperationResult::Succeeded { completed_seq, .. }) = &merged.result else {
                panic!("{merged:?}");
            };
            assert!(*completed_seq < requests[0].applied_seq.unwrap());
            assert_ne!(fixture.cli.resolve_ref("refs/heads/main").unwrap(), before);
            assert!(fresh.claim.closure.is_none());
        }
    }

    #[test]
    fn s7_merge_intent_durable_before_cas_and_release_gate_defers_pending_merge() {
        let (fixture, connection, facts, operation) = m4_pending_merge();
        let initial = operation.expected_target.as_ref().unwrap().commit.clone();
        crate::gates::set_gate(&connection, "ReleaseSwitch", true).unwrap();
        reconcile_pending_git_operations(&connection, &fixture.cli, &facts).unwrap();
        assert_eq!(
            fixture.cli.resolve_ref("refs/heads/main").unwrap(),
            Some(initial)
        );
        assert!(
            thala_store::facts::load_merge_intent(&connection, &operation.id)
                .unwrap()
                .is_none()
        );
        assert!(
            thala_store::facts::load_claim_facts(&connection, &facts.claim.id)
                .unwrap()
                .git_operations
                .iter()
                .find(|op| op.id == operation.id)
                .unwrap()
                .result
                .is_none()
        );
        crate::gates::set_gate(&connection, "ReleaseSwitch", false).unwrap();
        assert!(reconcile_pending_git_operations(&connection, &fixture.cli, &facts).unwrap());
        let intent = thala_store::facts::load_merge_intent(&connection, &operation.id)
            .unwrap()
            .expect("Merge intent must be committed before CAS");
        assert_eq!(
            fixture.cli.resolve_ref("refs/heads/main").unwrap(),
            Some(intent.planned_commit)
        );
    }

    #[test]
    fn s12a_head_merged_advances_queue_next_claim_reevaluates() {
        use thala_domain::candidate::Surface;
        use thala_domain::evidence::{Applicability, EvidenceProducer, EvidenceSubject};
        use thala_domain::ports::GitOperationPort;
        use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};
        let (mut fixture, connection, facts, operation) = m4_pending_merge();
        let initial = operation.expected_target.as_ref().unwrap().commit.clone();
        let mut old_b = None;
        for name in ["wp9-b", "wp9-c"] {
            fixture
                .cli
                .run_with_timeout(
                    ["checkout", "--detach", "-f", initial.as_ref()],
                    Duration::from_secs(10),
                )
                .unwrap();
            let source = fixture.commit_file(&format!("{name}.txt"), name.as_bytes(), name);
            fixture.branch(name, &source);
            let identity = fixture
                .cli
                .candidate_identity_of(&ClaimId::from(name), &source, &initial)
                .unwrap();
            let mut other = ClaimFactsBuilder::new(name)
                .accepted_candidate_identity(identity)
                .build();
            // The builder uses short job/evidence IDs. Give each independent claim its own
            // origin IDs without changing the candidate or evidence contracts.
            fn qualify(value: &mut serde_json::Value, claim: &str) {
                match value {
                    serde_json::Value::String(text)
                        if ["job-", "ev-", "reservation-"]
                            .iter()
                            .any(|prefix| text.starts_with(prefix)) =>
                    {
                        *text = format!("{claim}-{text}")
                    }
                    serde_json::Value::Array(values) => {
                        values.iter_mut().for_each(|value| qualify(value, claim))
                    }
                    serde_json::Value::Object(values) => {
                        values.values_mut().for_each(|value| qualify(value, claim))
                    }
                    _ => {}
                }
            }
            let mut json = serde_json::to_value(other).unwrap();
            qualify(&mut json, name);
            other = serde_json::from_value(json).unwrap();
            other.budgets.push(
                Budget::new(
                    BudgetId::from(format!("{name}-budget")),
                    BudgetScope::Claim,
                    BudgetOwner::Claim(other.claim.id.clone()),
                    Units(100),
                )
                .unwrap(),
            );
            other.claim.target_branch = BranchName::from("main");
            other.merge_queue.current_tip = initial.clone();
            other
                .gate_sources
                .values_mut()
                .for_each(|tip| *tip = initial.clone());
            let target = TargetTip {
                repo: other.claim.repo.clone(),
                branch: other.claim.target_branch.clone(),
                commit: initial.clone(),
            };
            for (kind, snapshot) in &mut other.snapshots {
                let body = if *kind == SnapshotKind::GitTargetTip {
                    SnapshotBody::GitTargetTip(target.clone())
                } else {
                    snapshot.body.clone()
                };
                *snapshot = thala_domain::snapshot::Snapshot::new(
                    *kind,
                    next_facts_seq(&connection).unwrap(),
                    body,
                )
                .unwrap();
            }
            if name == "wp9-b" {
                let (tree, conflict) = fixture
                    .cli
                    .form_ship_candidate_preview_with_conflicts(&source, &initial)
                    .unwrap();
                let ship = ShipCandidate::new(
                    other.claim.id.clone(),
                    other.candidates[0].id.clone(),
                    target.clone(),
                    thala_domain::ship_candidate::MergeStrategy::MergeCommit,
                    tree.clone(),
                    conflict,
                    Seq(110),
                );
                let mut form = GitOperation {
                    id: OperationId::from("b-old-form"),
                    claim: other.claim.id.clone(),
                    kind: GitOperationKind::FormShipCandidate,
                    expected_source: Some(source),
                    expected_target: Some(target),
                    strategy: Some(ship.strategy),
                    expected_result: Some(ExpectedResult::ResultTree(tree)),
                    ship_candidate: Some(ship.id.clone()),
                    candidate: Some(ship.source.clone()),
                    child_candidate: None,
                    requested_seq: ship.created_seq,
                    result: None,
                };
                form.result = Some(fixture.cli.execute(&form).unwrap());
                let mut evidence = other.evidence[0].clone();
                evidence.id = thala_domain::ids::EvidenceId::from("b-old-integration");
                evidence.subject = EvidenceSubject::ShipCandidate(ship.id.clone());
                evidence.producer = EvidenceProducer::Gate {
                    identity: other
                        .gates
                        .iter()
                        .find(|gate| gate.evidence_surfaces.contains(&Surface::IntegrationTree))
                        .unwrap()
                        .identity(),
                };
                evidence.criteria = [thala_domain::ids::AcceptanceCriterionId::from("AC-3")].into();
                evidence.required_surfaces = ship
                    .surfaces(&other.candidates[0], other.spec.content_digest())
                    .surfaces;
                evidence.origin.job = thala_domain::ids::JobId::from("b-old-integration-job");
                other.ship_candidates.push(ship.clone());
                other.git_operations.push(form);
                other.evidence.push(evidence.clone());
                old_b = Some((ship, evidence));
            }
            write_claim_facts_fixture(&connection, &other).unwrap();
        }
        let config = m4_fixture_config(&fixture, &facts);
        std::fs::create_dir_all(&config.paths.skills_root).unwrap();
        std::fs::create_dir_all(&config.paths.skill_cache_root).unwrap();
        let load = |id: &str| {
            thala_store::facts::load_claim_facts(&connection, &ClaimId::from(id)).unwrap()
        };
        assert_eq!(
            load("wp9-b").merge_queue.ahead,
            vec![facts.claim.id.clone()]
        );
        assert_eq!(
            load("wp9-c").merge_queue.ahead,
            vec![facts.claim.id.clone(), ClaimId::from("wp9-b")]
        );
        let mut tips = TargetTipWatch::default();
        // A is still requested here. Only the production tick may execute its CAS.
        assert_eq!(
            fixture.cli.resolve_ref("refs/heads/main").unwrap(),
            Some(initial.clone())
        );
        for _ in 0..3 {
            run_tick(
                &connection,
                &config,
                "runtime",
                JobIsolation::UidSeparated,
                &mut fixture.cli,
                &mut tips,
            )
            .unwrap();
        }
        let merged = thala_store::facts::load_merge_intent(&connection, &operation.id)
            .unwrap()
            .unwrap()
            .planned_commit;
        assert_eq!(
            fixture.cli.resolve_ref("refs/heads/main").unwrap(),
            Some(merged.clone())
        );
        let remaining: i64 = connection
            .query_row(
                "SELECT count(*) FROM merge_queue WHERE claim_id = ?1",
                [facts.claim.id.as_ref()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(remaining, 0, "V8 Done must apply HeadMerged before closure");
        let b = load("wp9-b");
        assert!(b.merge_queue.is_head, "B must take A's place");
        assert_eq!(b.merge_queue.current_tip, merged);
        let (old, evidence) = old_b.unwrap();
        let new = b
            .ship_candidates
            .iter()
            .find(|ship| ship.expected_target.commit == merged)
            .expect("B must rebuild its ship candidate on A's merged tip");
        assert_ne!(new.id, old.id);
        assert_ne!(new.result_tree, old.result_tree);
        assert_eq!(new.source, old.source);
        let current = new.surfaces(&b.candidates[0], b.spec.content_digest());
        let pins = b
            .gates
            .iter()
            .map(|gate| gate.identity())
            .collect::<Vec<_>>();
        assert!(
            matches!(
                thala_domain::evidence::evidence_applicability(
                    &evidence,
                    &evidence.subject,
                    &current,
                    &pins
                ),
                Applicability::NotApplicable(_)
            ),
            "old base-dependent integration evidence must be invalidated"
        );
        assert!(b.jobs.iter().any(|job| job.current && job.input.ship_candidate_input.as_ref() == Some(&new.id)), "the replacement integration job must bind the new ship candidate: jobs={:?}; view={:?}", b.jobs, thala_store::facts::load_derived_view(&connection, &b.claim.id).unwrap());
        let c = load("wp9-c");
        assert!(!c.merge_queue.is_head);
        assert_eq!(c.merge_queue.ahead, vec![b.claim.id.clone()]);
        assert!(
            !c.git_operations.iter().any(|operation| matches!(
                operation.kind,
                GitOperationKind::FormShipCandidate | GitOperationKind::Merge
            )),
            "C must not take B's place"
        );
    }

    // F-MQ7: enqueue is derived alongside a Waiting action, with no job or Git action
    // whose admission could incidentally persist ClaimReady.
    #[test]
    fn s12a_ready_waiting_action_enters_merge_queue() {
        let (mut fixture, connection, facts, _) = m4_ship_fixture();
        let key = thala_store::merge_queue::key_for(
            facts.claim.repo.clone(),
            facts.claim.target_branch.clone(),
        );
        thala_store::merge_queue::apply_event(
            &connection,
            &key,
            &thala_domain::merge_queue::MergeQueueEvent::ClaimNotReady(facts.claim.id.clone()),
        )
        .unwrap();
        let config = m4_fixture_config(&fixture, &facts);
        run_tick(
            &connection,
            &config,
            "runtime",
            JobIsolation::UidSeparated,
            &mut fixture.cli,
            &mut TargetTipWatch::default(),
        )
        .unwrap();
        let entries: i64 = connection
            .query_row(
                "SELECT count(*) FROM merge_queue WHERE claim_id = ?1",
                [facts.claim.id.as_ref()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            entries, 1,
            "a ready claim must enter the queue even when its only action is Waiting"
        );
    }

    #[test]
    fn s17f_6_cleanup_zero_includes_ship_refs_after_done() {
        use thala_domain::closure::{Closure, DoneRecord};
        use thala_domain::ids::{DecisionId, NonEmptyString};
        for reject in [false, true] {
            for missing in [false, true] {
                let (fixture, connection, facts, operation) = m4_pending_merge();
                let config = m4_fixture_config(&fixture, &facts);
                let record = thala_store::facts::load_ship_refs(&connection, true)
                    .unwrap()
                    .remove(0);
                let commit = fixture.cli.resolve_ref(&record.reference).unwrap().unwrap();
                let closure = if reject {
                    Closure::Reject {
                        reason: NonEmptyString::new("rejected").unwrap(),
                        decided_by: DecisionId::from("owner"),
                    }
                } else {
                    Closure::Done(DoneRecord {
                        ship_candidate: record.ship_candidate.clone(),
                        merge_operation: operation.id,
                        merge_commit: commit,
                        closing_operations: Vec::new(),
                    })
                };
                thala_store::write::close_claim(&connection, &facts.claim.id, &closure, 100, 100)
                    .unwrap();
                if missing {
                    fixture
                        .cli
                        .run_with_timeout(
                            ["update-ref", "-d", &record.reference],
                            Duration::from_secs(10),
                        )
                        .unwrap();
                }
                crate::gates::set_gate(&connection, "ReleaseSwitch", true).unwrap();
                crate::worktree::worktree_reconcile(&config, &connection, 100);
                assert!(
                    thala_store::facts::load_ship_refs(&connection, false).unwrap()[0]
                        .recycled_seq
                        .is_none()
                );
                assert_eq!(
                    fixture
                        .cli
                        .resolve_ref(&record.reference)
                        .unwrap()
                        .is_none(),
                    missing
                );
                crate::gates::set_gate(&connection, "ReleaseSwitch", false).unwrap();
                crate::worktree::worktree_reconcile(&config, &connection, 101);
                assert!(fixture
                    .cli
                    .resolve_ref(&record.reference)
                    .unwrap()
                    .is_none());
                let recycled = thala_store::facts::load_ship_refs(&connection, false).unwrap()[0]
                    .recycled_seq
                    .expect("deleted or already absent refs must be recorded");
                crate::worktree::worktree_reconcile(&config, &connection, 102);
                assert_eq!(
                    thala_store::facts::load_ship_refs(&connection, false).unwrap()[0].recycled_seq,
                    Some(recycled)
                );
            }
        }
    }

    // F-MQ8 / m4-wp9-r6 (a): a completed M3 FormShipCandidate has no ship_refs row.
    #[test]
    fn s17f_6_cleanup_existing_m3_ship_ref_after_upgrade_and_reject() {
        use thala_domain::closure::Closure;
        use thala_domain::ids::{DecisionId, NonEmptyString};
        use thala_domain::ports::GitOperationPort;
        for interrupt_bookkeeping in [false, true] {
            let (mut fixture, mut connection, facts, form) = m4_ship_fixture();
            // Retain the M3 facts but remove the additive M4 schema, before creating the
            // ship. Applying the actual 0005 below must start with an empty ship_refs.
            connection
                .pragma_update(None, "foreign_keys", false)
                .unwrap();
            // 移除 0005 之後各 migration 建立的表與觸發器，才能重跑 migration。
            // store 連線另有 TEMP 稽核觸發器，須先移除。
            for table in thala_store::immutability::MUTATION_ATTEST_TABLES {
                for op in ["insert", "update", "delete"] {
                    connection
                        .execute_batch(&format!(
                            "DROP TRIGGER IF EXISTS temp.{table}_mutation_attest_{op}"
                        ))
                        .unwrap();
                }
            }
            for (_, sql) in thala_store::migrate::MIGRATIONS[5..].iter().rev() {
                for trigger in sql
                    .lines()
                    .filter_map(|line| line.strip_prefix("CREATE TRIGGER "))
                    .filter_map(|line| line.split_whitespace().next())
                {
                    connection
                        .execute_batch(&format!("DROP TRIGGER {trigger}"))
                        .unwrap();
                }
                let tables = sql
                    .lines()
                    .filter_map(|line| line.strip_prefix("CREATE TABLE "))
                    .filter_map(|line| line.split_whitespace().next())
                    .collect::<Vec<_>>();
                for table in tables.into_iter().rev() {
                    connection
                        .execute_batch(&format!("DROP TABLE {table}"))
                        .unwrap();
                }
            }
            let tables = thala_store::migrate::MIGRATIONS[4]
                .1
                .lines()
                .filter_map(|line| line.strip_prefix("CREATE TABLE "))
                .filter_map(|line| line.split_whitespace().next())
                .collect::<Vec<_>>();
            for table in tables.into_iter().rev() {
                connection
                    .execute_batch(&format!("DROP TABLE {table}"))
                    .unwrap();
            }
            connection
                .execute_batch(
                    "ALTER TABLE budgets DROP COLUMN unit_kind; PRAGMA user_version = 4;",
                )
                .unwrap();
            connection
                .pragma_update(None, "foreign_keys", true)
                .unwrap();
            let GitOperationIntent::FormShipCandidate {
                source,
                source_commit,
                target,
                strategy,
            } = form
            else {
                unreachable!()
            };
            let preview = fixture
                .cli
                .form_ship_candidate_preview_with_conflicts(&source_commit, &target.commit)
                .unwrap();
            let seq = next_facts_seq(&connection).unwrap();
            let ship = ShipCandidate::new(
                facts.claim.id.clone(),
                source.clone(),
                target.clone(),
                strategy,
                preview.0.clone(),
                None,
                seq,
            );
            let operation = GitOperation {
                id: OperationId::from("m3-completed-form"),
                claim: facts.claim.id.clone(),
                kind: GitOperationKind::FormShipCandidate,
                expected_source: Some(source_commit),
                expected_target: Some(target),
                strategy: Some(strategy),
                expected_result: Some(ExpectedResult::ResultTree(preview.0)),
                ship_candidate: Some(ship.id.clone()),
                candidate: Some(source),
                child_candidate: None,
                requested_seq: seq,
                result: None,
            };
            thala_store::write::insert_git_operation(&connection, &operation).unwrap();
            let result = fixture.cli.execute(&operation).unwrap();
            thala_store::write::record_git_operation_result_with_ship_candidate(
                &connection,
                &operation.id,
                &result,
                Some(&ship),
            )
            .unwrap();
            thala_store::migrate::migrate(&mut connection).unwrap();
            assert!(thala_store::facts::load_ship_refs(&connection, false)
                .unwrap()
                .is_empty());
            let reference = format!("refs/thala/ship/{}/{}", facts.claim.id, ship.id);
            assert!(fixture.cli.resolve_ref(&reference).unwrap().is_some());
            thala_store::write::close_claim(
                &connection,
                &facts.claim.id,
                &Closure::Reject {
                    reason: NonEmptyString::new("reject after upgrade").unwrap(),
                    decided_by: DecisionId::from("owner"),
                },
                100,
                0,
            )
            .unwrap();
            let config = m4_fixture_config(&fixture, &facts);
            let original = fixture.cli.resolve_ref(&reference).unwrap().unwrap();
            let unknown = format!("refs/thala/ship/{}/unknown", facts.claim.id);
            fixture
                .cli
                .run_with_timeout(
                    ["update-ref", &unknown, original.as_ref()],
                    Duration::from_secs(10),
                )
                .unwrap();
            fixture
                .cli
                .run_with_timeout(
                    [
                        "update-ref",
                        &reference,
                        ship.expected_target.commit.as_ref(),
                    ],
                    Duration::from_secs(10),
                )
                .unwrap();
            // A closed claim owns the whole prefix, including refs with no candidate
            // row and canonical refs whose value changed after FormShipCandidate.
            crate::gates::set_gate(&connection, "ReleaseSwitch", true).unwrap();
            crate::worktree::worktree_reconcile(&config, &connection, 100);
            assert!(fixture.cli.resolve_ref(&reference).unwrap().is_some());
            assert!(fixture.cli.resolve_ref(&unknown).unwrap().is_some());
            assert!(thala_store::facts::load_ship_refs(&connection, false)
                .unwrap()
                .is_empty());
            crate::gates::set_gate(&connection, "ReleaseSwitch", false).unwrap();
            crate::gates::set_gate(&connection, "Drain", true).unwrap();
            let before_cleanup = unix_now();
            let mut cleanup_report = Vec::new();
            if interrupt_bookkeeping {
                connection.execute_batch("CREATE TRIGGER stop_existing_recycle BEFORE UPDATE OF recycled_seq ON ship_refs BEGIN SELECT RAISE(ABORT, 'crash after delete'); END;").unwrap();
                cleanup_report.extend(crate::worktree::worktree_reconcile(
                    &config,
                    &connection,
                    101,
                ));
                assert!(fixture.cli.resolve_ref(&reference).unwrap().is_none());
                assert!(
                    fixture.cli.resolve_ref(&unknown).unwrap().is_none(),
                    "failed bookkeeping must not prevent cleanup of remaining refs"
                );
                assert!(
                    thala_store::facts::load_ship_refs(&connection, false)
                        .unwrap()
                        .is_empty(),
                    "backfill and recycling must roll back together"
                );
                connection
                    .execute_batch("DROP TRIGGER stop_existing_recycle")
                    .unwrap();
            }
            cleanup_report.extend(crate::worktree::worktree_reconcile(
                &config,
                &connection,
                102,
            ));
            assert!(fixture.cli.resolve_ref(&reference).unwrap().is_none());
            assert!(fixture.cli.resolve_ref(&unknown).unwrap().is_none());
            // m4-wp9-r9: orphan refs have no candidate FK. Each deletion must instead
            // appear in cleanup's doctor entries, with its ref and deletion time.
            let prefix = format!("孤兒 ship ref 已刪除：{unknown}；deleted_unix=");
            let deletions = cleanup_report
                .iter()
                .filter_map(|entry| {
                    entry.detail.strip_prefix(&prefix).map(|time| {
                        assert_eq!(
                            entry.kind,
                            thala_domain::projection::DoctorKind::TemporaryRefResidual
                        );
                        assert_eq!(entry.claim.as_ref(), Some(&facts.claim.id));
                        time.parse::<u64>().unwrap()
                    })
                })
                .collect::<Vec<_>>();
            assert_eq!(
                deletions.len(),
                1,
                "each deleted orphan must be reported once"
            );
            assert!((before_cleanup..=unix_now()).contains(&deletions[0]));
            let recycled = thala_store::facts::load_ship_refs(&connection, false).unwrap();
            assert_eq!(
                recycled.len(),
                1,
                "the historical candidate ref must be accounted for"
            );
            assert_eq!(recycled[0].ship_candidate, ship.id);
            assert_eq!(recycled[0].created_seq, ship.created_seq);
            assert!(recycled[0].recycled_seq.is_some());
            crate::worktree::worktree_reconcile(&config, &connection, 103);
            assert_eq!(
                thala_store::facts::load_ship_refs(&connection, false).unwrap(),
                recycled
            );
        }
    }

    #[cfg(all(feature = "test-support", target_os = "linux"))]
    #[test]
    fn s7_merge_intent_reused_after_kill_before_cas() {
        use thala_domain::ports::GitHistoryPort;
        // The child runs inside the temporary fixture repo with its persisted database.
        if Path::new("restart.db").is_file() {
            let directory = Path::new(".");
            let connection =
                thala_store::connection::open_path(&directory.join("restart.db")).unwrap();
            let git = GitCli::open(directory).unwrap();
            let facts = thala_store::facts::load_claim_facts(
                &connection,
                &thala_domain::ids::ClaimId::from("wp9"),
            )
            .unwrap();
            let point = serde_json::from_reader(std::io::stdin()).unwrap();
            crate::crash_point::arm(Some(point));
            reconcile_pending_git_operations(&connection, &git, &facts).unwrap();
            return;
        }
        for point in [
            "git_merge_after_intent_before_cas",
            "git_after_ref_update_before_result",
        ] {
            let (fixture, connection, facts, operation) = m4_pending_merge();
            let db = fixture.dir.path().join("restart.db");
            connection
                .execute("VACUUM INTO ?1", [db.to_str().unwrap()])
                .unwrap();
            drop(connection);
            // F-MQ10 is Linux-only. Re-exec the running binary without copying it, which
            // also avoids ETXTBSY from another test thread inheriting the copy's writer.
            let mut child = std::process::Command::new("/proc/self/exe")
                .current_dir(fixture.dir.path())
                .args([
                    "--exact",
                    "core_loop::tests::s7_merge_intent_reused_after_kill_before_cas",
                    "--nocapture",
                ])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            serde_json::to_writer(child.stdin.take().unwrap(), point).unwrap();
            let output = child.wait_with_output().unwrap();
            assert!(!output.status.success(), "Core must stop at {point}");
            let connection = thala_store::connection::open_path(&db).unwrap();
            let intent = thala_store::facts::load_merge_intent(&connection, &operation.id)
                .unwrap()
                .unwrap_or_else(|| {
                    panic!(
                        "intent must survive {point}: {}",
                        String::from_utf8_lossy(&output.stderr)
                    )
                });
            let expected = if point == "git_merge_after_intent_before_cas" {
                intent.expected_old.clone()
            } else {
                intent.planned_commit.clone()
            };
            assert_eq!(
                fixture.cli.resolve_ref("refs/heads/main").unwrap(),
                Some(expected)
            );
            let ship_ref = thala_store::facts::load_ship_refs(&connection, true)
                .unwrap()
                .remove(0);
            fixture
                .cli
                .run_with_timeout(
                    ["update-ref", "-d", &ship_ref.reference],
                    Duration::from_secs(10),
                )
                .unwrap();
            let fresh = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
            assert!(reconcile_pending_git_operations(&connection, &fixture.cli, &fresh).unwrap());
            assert_eq!(
                thala_store::facts::load_merge_intent(&connection, &operation.id).unwrap(),
                Some(intent.clone())
            );
            assert_eq!(
                fixture.cli.resolve_ref("refs/heads/main").unwrap(),
                Some(intent.planned_commit.clone())
            );
            assert_eq!(
                fixture.cli.tree_of(&intent.planned_commit),
                Some(intent.planned_tree)
            );
            let fresh = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
            admit_merged_queue(&connection, &fresh, &fixture.cli).unwrap();
            let seq = next_facts_seq(&connection).unwrap();
            admit_merged_queue(&connection, &fresh, &fixture.cli).unwrap();
            assert_eq!(
                next_facts_seq(&connection).unwrap(),
                seq,
                "HeadMerged replay must be a no-op"
            );
            let history = fixture
                .cli
                .run_with_timeout(
                    ["reflog", "show", "--format=%H", "refs/heads/main"],
                    Duration::from_secs(10),
                )
                .unwrap();
            assert_eq!(
                String::from_utf8(history.stdout)
                    .unwrap()
                    .lines()
                    .filter(|commit| *commit == intent.planned_commit.as_ref())
                    .count(),
                1,
                "CAS must advance the target exactly once"
            );
        }
    }

    fn m4_submit_with_repo_id(repo_id: Option<&str>) -> (u8, i64) {
        use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
        use thala_domain::ids::BudgetId;
        use thala_domain::projection::SubmitRecord;
        let (fixture, _, facts, _) = m4_ship_fixture();
        let mut config = m4_fixture_config(&fixture, &facts);
        if let Some(repo_id) = repo_id {
            config.repo_id = repo_id.into();
        }
        let connection =
            thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
        let record = SubmitRecord {
            claim: facts.claim.id.clone(),
            issue: None,
            repo: facts.claim.repo.to_string(),
            target_branch: facts.claim.target_branch.to_string(),
            spec: facts.spec,
            authorization: facts.authorization,
            budget: Budget::new(
                BudgetId::from("submit-budget"),
                BudgetScope::Claim,
                BudgetOwner::Claim(facts.claim.id),
                Units(100),
            )
            .unwrap(),
            workflow: facts.workflow.kind,
        };
        let input = fixture.dir.path().join("submit.json");
        let config_path = fixture.dir.path().join("config.json");
        std::fs::write(&input, serde_json::to_vec(&record).unwrap()).unwrap();
        std::fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
        let code = crate::cli::run(
            [
                std::ffi::OsString::from("submit"),
                "--file".into(),
                input.into_os_string(),
            ],
            Some(config_path.into_os_string()),
            BTreeMap::new(),
        );
        let count = connection
            .query_row("SELECT count(*) FROM claims", [], |row| row.get(0))
            .unwrap();
        (code, count)
    }

    #[test]
    fn s12a_claim_repo_mismatch_fail_closed() {
        assert_eq!(m4_submit_with_repo_id(Some("different-repo")), (2, 0));
        assert_eq!(m4_submit_with_repo_id(None), (0, 1));
    }

    #[test]
    fn s12a_submit_without_repo_id_keeps_m1_m3_behavior() {
        assert_eq!(m4_submit_with_repo_id(Some("")), (0, 1));
    }

    #[test]
    fn cleanup_prefilter_keeps_managed_deleted_branch_worktrees() {
        let connection = thala_store::connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "DROP TABLE IF EXISTS worktrees; DROP TABLE IF EXISTS jobs; DROP TABLE IF EXISTS claims; CREATE TABLE claims (claim_id TEXT PRIMARY KEY); CREATE TABLE jobs (job_id TEXT NOT NULL, attempt INTEGER NOT NULL, claim_id TEXT NOT NULL, PRIMARY KEY (job_id, attempt), FOREIGN KEY (claim_id) REFERENCES claims(claim_id)); CREATE TABLE worktrees (worktree_id TEXT PRIMARY KEY, job_id TEXT NOT NULL, attempt INTEGER NOT NULL, claim_id TEXT NOT NULL, path TEXT NOT NULL, branch TEXT, created_seq INTEGER NOT NULL, deleted_seq INTEGER, FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt), FOREIGN KEY (claim_id) REFERENCES claims(claim_id));",
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO claims (claim_id) VALUES (?1), (?2), (?3), (?4)",
                rusqlite::params![
                    "claim-managed",
                    "claim-ignored",
                    "claim-managed-2",
                    "claim-missing-branch"
                ],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO jobs (job_id, attempt, claim_id) VALUES (?1, ?2, ?3), (?4, ?5, ?6), (?7, ?8, ?9), (?10, ?11, ?12)",
                rusqlite::params![
                    "job-managed",
                    1,
                    "claim-managed",
                    "job-ignored",
                    2,
                    "claim-ignored",
                    "job-managed-2",
                    3,
                    "claim-managed-2",
                    "job-missing-branch",
                    4,
                    "claim-missing-branch",
                ],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO worktrees (worktree_id, job_id, attempt, claim_id, path, branch, created_seq, deleted_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8), (?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16), (?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24), (?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32)",
                rusqlite::params![
                    "wt-managed",
                    "job-managed",
                    1,
                    "claim-managed",
                    "/worktrees/managed",
                    "thala/claim-managed/feature",
                    10,
                    100,
                    "wt-ignored",
                    "job-ignored",
                    2,
                    "claim-ignored",
                    "/worktrees/ignored",
                    "other/claim-ignored",
                    11,
                    101,
                    "wt-managed-2",
                    "job-managed-2",
                    3,
                    "claim-managed-2",
                    "/worktrees/managed-2",
                    "thala/claim-managed-2/feature",
                    12,
                    102,
                    "wt-missing-branch",
                    "job-missing-branch",
                    4,
                    "claim-missing-branch",
                    "/worktrees/missing-branch",
                    None::<String>,
                    13,
                    103,
                ],
            )
            .unwrap();

        let actual: Vec<String> = connection
            .prepare(
                "SELECT DISTINCT claim_id FROM worktrees WHERE deleted_seq IS NOT NULL AND branch IS NOT NULL AND branch LIKE 'thala/%' ORDER BY claim_id",
            )
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();

        assert_eq!(
            actual,
            vec!["claim-managed".to_owned(), "claim-managed-2".to_owned()]
        );
    }

    #[test]
    fn s12a_core_without_repo_id_reads_target_tip() {
        let (mut fixture, connection, facts, _) = m4_ship_fixture();
        let mut config = m4_fixture_config(&fixture, &facts);
        config.repo_id.clear();
        let moved = fixture.commit_file("external.txt", b"external advance\n", "external advance");
        fixture.branch("main", &moved);
        run_tick(
            &connection,
            &config,
            "runtime",
            JobIsolation::UidSeparated,
            &mut fixture.cli,
            &mut TargetTipWatch::default(),
        )
        .unwrap();
        let stored = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        assert_eq!(stored.merge_queue.current_tip, moved);
    }

    #[test]
    fn s12a_core_repo_mismatch_does_not_read_target_tip() {
        let (mut fixture, connection, facts, _) = m4_ship_fixture();
        let mut config = m4_fixture_config(&fixture, &facts);
        config.repo_id = "another-repo".into();
        let before = facts.merge_queue.current_tip.clone();
        let moved = fixture.commit_file("external.txt", b"external advance\n", "external advance");
        fixture.branch("main", &moved);
        run_tick(
            &connection,
            &config,
            "runtime",
            JobIsolation::UidSeparated,
            &mut fixture.cli,
            &mut TargetTipWatch::default(),
        )
        .unwrap();
        let stored = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        assert_eq!(stored.merge_queue.current_tip, before);
    }

    pub(super) fn m4_approve_ship(connection: &Connection, facts: &ClaimFacts) -> ClaimFacts {
        use thala_domain::candidate::Surface;
        use thala_domain::decision::{Decision, DecisionKind, FinalApproval};
        use thala_domain::evidence::{EvidenceProducer, EvidenceSubject};
        use thala_domain::ids::{AcceptanceCriterionId, BuildId, DecisionId, EvidenceId, JobId};
        use thala_domain::job::{JobOutcome, JobResult, JobResultBinding, ResultAcceptance};
        let ship = &facts.ship_candidates[0];
        let source = &facts.candidates[0];
        let gate = facts
            .gates
            .iter()
            .find(|gate| gate.evidence_surfaces.contains(&Surface::IntegrationTree))
            .unwrap();
        let mut evidence = facts
            .evidence
            .iter()
            .find(|evidence| matches!(evidence.producer, EvidenceProducer::Reviewer { .. }))
            .unwrap()
            .clone();
        evidence.id = EvidenceId::from("wp9-integration-pass");
        evidence.subject = EvidenceSubject::ShipCandidate(ship.id.clone());
        evidence.producer = EvidenceProducer::Gate {
            identity: gate.identity(),
        };
        evidence.criteria = BTreeSet::from([AcceptanceCriterionId::from("AC-3")]);
        evidence.required_surfaces = ship.surfaces(source, facts.spec.content_digest()).surfaces;
        let mut job = facts
            .jobs
            .iter()
            .find(|job| job.r#ref == evidence.origin)
            .unwrap()
            .clone();
        job.r#ref.job = JobId::from("wp9-integration-job");
        job.last_runtime_envelope.as_mut().unwrap().nonce = "wp9-integration".into();
        job.agent_model = thala_domain::authorization::AgentModel::local_gate();
        job.input.candidate_input = None;
        job.input.ship_candidate_input = Some(ship.id.clone());
        job.input.expected_build = Some(BuildId::of_integration_tree(&ship.result_tree));
        evidence.origin = job.r#ref.clone();
        evidence.provenance.agent_model = job.agent_model.clone();
        thala_store::write::insert_job(connection, &job).unwrap();
        // C4 requires the gate's matching, applied exit-0 result before its evidence.
        let result = JobResult {
            binding: JobResultBinding {
                job: job.r#ref.clone(),
                stage_contract_digest: job.stage_contract_digest,
                input_manifest_digest: job.input.digest(),
                runtime_instance_id: job
                    .last_runtime_envelope
                    .as_ref()
                    .unwrap()
                    .runtime_instance_id
                    .clone(),
                resolved_agent_model: job.agent_model.clone(),
                actual_build: job.input.expected_build,
            },
            outcome: JobOutcome::Completed {
                payload: serde_json::json!({}),
            },
            used_skills: Vec::new(),
            result_seq: next_facts_seq(connection).unwrap(),
            terminal_exit: Some(0),
        };
        assert_eq!(
            thala_store::write::accept_job_result(connection, &job, &result).unwrap(),
            ResultAcceptance::Applied
        );
        thala_store::write::insert_evidence(connection, &evidence).unwrap();
        let CandidateIdentity::Git { work_diff, .. } = &source.identity else {
            unreachable!()
        };
        thala_store::write::insert_decision(
            connection,
            &Decision {
                id: DecisionId::from("wp9-final-approval"),
                claim: Some(facts.claim.id.clone()),
                kind: DecisionKind::FinalApproval(FinalApproval {
                    work_diff: work_diff.clone(),
                    spec_version: facts.spec.version,
                    source_candidate: source.id.clone(),
                    ship_candidate_id: None,
                }),
                seq: next_facts_seq(connection).unwrap(),
            },
        )
        .unwrap();
        thala_store::facts::load_claim_facts(connection, &facts.claim.id).unwrap()
    }

    #[test]
    fn s7_ship_ref_recycle_after_close_keeps_merge_reconcile_by_expected_result() {
        use thala_domain::git_operation::{reconcile_merge, MergeReconciliation};
        let (mut fixture, connection, initial, form) = m4_ship_fixture();
        run_git_operation(&connection, &mut fixture.cli, &initial, &form).unwrap();
        let formed = thala_store::facts::load_claim_facts(&connection, &initial.claim.id).unwrap();
        let facts = m4_approve_ship(&connection, &formed);
        let Derivation::Continue(step) = derive_core_step(&facts, &mut fixture.cli, &[]) else {
            panic!("Merge has not run");
        };
        let merge = step
            .actions()
            .iter()
            .find_map(|action| match action {
                NextAction::GitOperation(intent @ GitOperationIntent::Merge(_)) => {
                    Some(intent.clone())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("approved tested ship must derive Merge: {step:#?}"));
        run_git_operation(&connection, &mut fixture.cli, &facts, &merge).unwrap();
        let merged = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        let mut operation = merged
            .git_operations
            .iter()
            .find(|op| op.kind == GitOperationKind::Merge)
            .unwrap()
            .clone();
        let ship = &merged.ship_candidates[0];
        assert!(
            thala_store::facts::load_merge_intent(&connection, &operation.id)
                .unwrap()
                .is_some()
        );
        let config = m4_fixture_config(&fixture, &facts);
        process_claim(
            &connection,
            &config,
            "runtime",
            JobIsolation::UidSeparated,
            &mut fixture.cli,
            &facts.claim.id,
            100,
        )
        .unwrap();
        let closed = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        assert!(matches!(
            closed.claim.closure,
            Some(thala_domain::closure::Closure::Done(_))
        ));
        crate::worktree::worktree_reconcile(&config, &connection, 101);
        let records = thala_store::facts::load_ship_refs(&connection, false).unwrap();
        assert!(records[0].recycled_seq.is_some());
        assert!(fixture
            .cli
            .resolve_ref(&records[0].reference)
            .unwrap()
            .is_none());
        assert!(matches!(
            reconcile_merge(&operation, ship, &fixture.cli),
            MergeReconciliation::Done { .. }
        ));
        operation.result = None;
        assert!(matches!(
            reconcile_merge(&operation, ship, &fixture.cli),
            MergeReconciliation::ReceiptMissingRecovered { .. }
        ));
    }

    #[test]
    fn m4_wp3_core_api_budget_threshold_uses_current_profile_configuration() {
        let profile = |reserve| {
            serde_json::from_value::<thala_domain::agent::ApiProfileRecord>(serde_json::json!({
                "profile": "p",
                "endpoint": "azure_open_ai",
                "base_url": "https://example.invalid",
                "models": ["model"],
                "key_file": "key",
                "unit_kind": "kilo_tokens",
                "reserve_units_per_job": reserve,
                "budget_version": 1
            }))
            .unwrap()
        };
        let remaining = BTreeMap::from([("p".to_owned(), thala_domain::budget::Units(420))]);

        assert_eq!(
            api_budget_remaining_for_profiles(&remaining, &[profile(500)]),
            0,
            "raising the configured per-job reserve must block dispatch"
        );
        assert_eq!(
            api_budget_remaining_for_profiles(&remaining, &[profile(100)]),
            420,
            "lowering the configured reserve must restore remaining budget"
        );
        assert_eq!(
            api_budget_remaining_for_profiles(&BTreeMap::new(), &[profile(100)]),
            0,
            "a profile without historical budget rows has no dispatchable amount"
        );
    }

    pub(super) fn core_api_fixture(
        claim_id: &str,
        reserve_units: u64,
        api_limit: u64,
    ) -> (
        Connection,
        thala_domain::facts::ClaimFacts,
        DaemonConfig,
        ReadyJob,
    ) {
        use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
        use thala_domain::ids::BudgetId;
        use thala_domain::job::InputManifest;
        use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

        let connection = thala_store::connection::open_fixture_in_memory().unwrap();
        let facts = ClaimFactsBuilder::new(claim_id).build();
        write_claim_facts_fixture(&connection, &facts).unwrap();
        let claim_budget = Budget::new(
            BudgetId::from(format!("{claim_id}-claim-budget")),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .unwrap();
        thala_store::write::insert_budget(&connection, &claim_budget).unwrap();
        let api_budget = Budget::new(
            BudgetId::from("api:pi:p:v1"),
            BudgetScope::Api,
            BudgetOwner::Api {
                provider: "pi:p".into(),
            },
            Units(api_limit),
        )
        .unwrap();
        thala_store::write::insert_budget(&connection, &api_budget).unwrap();
        let profile = serde_json::json!({
            "profile": "p",
            "endpoint": "azure_open_ai",
            "base_url": "https://example.invalid",
            "models": ["model"],
            "key_file": "key",
            "unit_kind": "kilo_tokens",
            "reserve_units_per_job": reserve_units,
            "budget_version": 1
        });
        let config: DaemonConfig = serde_json::from_value(serde_json::json!({
            "paths": {
                "state_dir": "fixture-state",
                "state_db": "fixture-state.db",
                "runtime_root": "fixture-runtime",
                "worktree_root": "fixture-worktrees",
                "isolation_root": "fixture-isolation",
                "job_home_root": "fixture-homes",
                "skill_mount_root": "fixture-skills",
                "skills_root": "fixture-skills",
                "skill_cache_root": "fixture-skill-cache",
                "credential_source_home": "fixture-credentials",
                "monitor_endpoint": "fixture-monitor"
            },
            "repo_dir": "fixture-repository",
            "harness_tables": [],
            "persona_uids": {},
            "core_uid": null,
            "same_uid_execution_enabled": false,
            "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 3600,
            "job_timeout_secs": {},
            "gate_timeout_secs": 1,
            "straggler_grace_secs": 1,
            "kill_grace_secs": 1,
            "retention_secs": 1,
            "tick_interval_ms": 10,
            "worktree_capacity": 8,
            "job_git_identity": ["Core Test", "core-test@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {},
            "toolchain_executables": {},
            "api_profiles": [profile]
        }))
        .unwrap();
        let stage = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id.as_ref() == "build")
            .unwrap();
        let ready = ReadyJob {
            stage: stage.id.clone(),
            persona: stage.persona,
            attempt: 1,
            agent_model: AgentModel {
                harness: "pi".into(),
                model: "model".into(),
            },
            input: InputManifest {
                skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
                required_skill_digests: BTreeSet::new(),
                seed_inputs: BTreeMap::new(),
                candidate_input: None,
                ship_candidate_input: None,
                memory_bundle: None,
                expected_build: None,
                child_inputs: BTreeMap::new(),
            },
            stage_contract_digest: stage.contract_digest(),
            estimated_units: Units(1),
        };
        thala_store::write::persist_discovery_batch(
            &connection,
            &SnapshotBody::AgentCapability {
                available: vec![ready.agent_model.clone()],
                discovered: vec![DiscoveryRecord {
                    harness: HarnessKind::Pi,
                    unavailable_reason: None,
                    cli_present: true,
                    version: Some("fixture".into()),
                    available_models: vec![ready.agent_model.model.clone()],
                    login: LoginState::LoggedIn,
                    quota_readable: false,
                    skill_support: thala_domain::agent::SkillSupport::Unknown,
                    signals: BTreeSet::new(),
                    observed_unix: 1,
                    login_failure_valid_until_unix: None,
                }],
            },
            None,
            1,
        )
        .unwrap();
        (connection, facts, config, ready)
    }

    #[test]
    fn m4_wp3_core_pi_dispatch_uses_loaded_facts_and_current_profile_budget() {
        let (connection, persisted, mut config, ready) =
            core_api_fixture("core-pi-budget", 50, 100);
        let facts = load_claim_facts_for_tick(
            &connection,
            &persisted.claim.id,
            "core-pi-runtime",
            10,
            &config,
        )
        .unwrap();
        assert_eq!(
            facts.resources.api_budget_remaining,
            thala_domain::budget::Units(100)
        );
        dispatch_ready(&connection, &config, &facts, &ready, 10).unwrap();
        assert_eq!(
            connection
                .query_row(
                    "SELECT count(*) FROM jobs WHERE claim_id = 'core-pi-budget' AND agent_harness = 'pi'",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap(),
            1
        );
        assert_eq!(
            connection
                .query_row(
                    "SELECT count(*) FROM job_api_reservations r JOIN jobs j USING(job_id, attempt)
                     WHERE j.claim_id = 'core-pi-budget' AND r.profile = 'p'",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap(),
            1
        );

        config.api_profiles[0].reserve_units_per_job = thala_domain::budget::Units(101);
        let raised_threshold =
            load_claim_facts_for_tick(&connection, &facts.claim.id, "core-pi-runtime", 11, &config)
                .unwrap();
        assert_eq!(
            raised_threshold.resources.api_budget_remaining,
            thala_domain::budget::Units(0),
            "raising the configured reserve above profile remaining must close the API lane"
        );
        config.api_profiles[0].reserve_units_per_job = thala_domain::budget::Units(25);
        let lowered_threshold =
            load_claim_facts_for_tick(&connection, &facts.claim.id, "core-pi-runtime", 12, &config)
                .unwrap();
        assert_eq!(
            lowered_threshold.resources.api_budget_remaining,
            thala_domain::budget::Units(50),
            "lowering the configured reserve must restore the reloaded profile remaining"
        );

        let (insufficient, insufficient_facts, insufficient_config, insufficient_ready) =
            core_api_fixture("core-pi-insufficient", 101, 100);
        let insufficient_facts = load_claim_facts_for_tick(
            &insufficient,
            &insufficient_facts.claim.id,
            "core-pi-insufficient-runtime",
            10,
            &insufficient_config,
        )
        .unwrap();
        assert_eq!(
            insufficient_facts.resources.api_budget_remaining,
            thala_domain::budget::Units(0)
        );
        dispatch_ready(
            &insufficient,
            &insufficient_config,
            &insufficient_facts,
            &insufficient_ready,
            10,
        )
        .unwrap();
        assert_eq!(
            insufficient
                .query_row(
                    "SELECT (SELECT count(*) FROM jobs WHERE claim_id = 'core-pi-insufficient'),
                            (SELECT count(*) FROM job_api_reservations r JOIN jobs j USING(job_id, attempt)
                             WHERE j.claim_id = 'core-pi-insufficient')",
                    [],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
                )
                .unwrap(),
            (0, 0),
            "the authoritative dispatch transaction must reject insufficient budget"
        );
    }

    #[test]
    fn s17_1_pi_reserve_lands_on_selected_profile_budget() {
        use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState};
        use thala_domain::budget::{api_budget_provider, Units};
        use thala_domain::snapshot::SnapshotBody;

        let (connection, persisted, mut config, ready) =
            core_api_fixture("core-pi-dual-profile", 10, 100);

        let anthropic_profile =
            serde_json::from_value::<thala_domain::agent::ApiProfileRecord>(serde_json::json!({
                "profile": "anthropic",
                "endpoint": "anthropic",
                "base_url": "https://api.anthropic.com",
                "models": ["claude-haiku-5-5"],
                "key_file": "pi/key",
                "unit_kind": "kilo_tokens",
                "reserve_units_per_job": 10,
                "budget_version": 1
            }))
            .unwrap();

        let vertex_profile =
            serde_json::from_value::<thala_domain::agent::ApiProfileRecord>(serde_json::json!({
                "profile": "google-vertex",
                "endpoint": "google_vertex",
                "base_url": "https://aiplatform.googleapis.com",
                "models": ["gemini-4-argon"],
                "key_file": "pi/vertex-key",
                "unit_kind": "kilo_tokens",
                "reserve_units_per_job": 20,
                "budget_version": 1
            }))
            .unwrap();

        config.api_profiles = vec![anthropic_profile.clone(), vertex_profile.clone()];
        config
            .api_budget_limits
            .insert("anthropic".into(), Units(100));
        config
            .api_budget_limits
            .insert("google-vertex".into(), Units(200));

        thala_store::write::persist_discovery_batch(
            &connection,
            &SnapshotBody::AgentCapability {
                available: vec![
                    AgentModel {
                        harness: "pi".into(),
                        model: "claude-haiku-5-5".into(),
                    },
                    AgentModel {
                        harness: "pi".into(),
                        model: "gemini-4-argon".into(),
                    },
                ],
                discovered: vec![DiscoveryRecord {
                    harness: HarnessKind::Pi,
                    unavailable_reason: None,
                    cli_present: true,
                    version: Some("fixture".into()),
                    available_models: vec!["claude-haiku-5-5".into(), "gemini-4-argon".into()],
                    login: LoginState::LoggedIn,
                    quota_readable: false,
                    skill_support: thala_domain::agent::SkillSupport::Unknown,
                    signals: BTreeSet::new(),
                    observed_unix: 2,
                    login_failure_valid_until_unix: None,
                }],
            },
            None,
            2,
        )
        .unwrap();

        let facts = load_claim_facts_for_tick(
            &connection,
            &persisted.claim.id,
            "core-pi-runtime",
            10,
            &config,
        )
        .unwrap();

        let remaining_initial =
            thala_store::facts::load_api_budget_remaining_by_profile(&connection).unwrap();
        assert_eq!(remaining_initial.get("anthropic"), Some(&Units(100)));
        assert_eq!(remaining_initial.get("google-vertex"), Some(&Units(200)));

        // 1. 派 gemini-4-argon：預留落在 google-vertex profile，anthropic profile 的 remaining 不變
        let mut ready_argon = ready.clone();
        ready_argon.agent_model = AgentModel {
            harness: "pi".into(),
            model: "gemini-4-argon".into(),
        };
        dispatch_ready(&connection, &config, &facts, &ready_argon, 10).unwrap();

        let (argon_provider, argon_profile): (String, String) = connection
            .query_row(
                "SELECT b.provider, r.profile
                 FROM job_api_reservations r
                 JOIN jobs j USING(job_id, attempt)
                 JOIN budgets b USING(budget_id)
                 WHERE j.claim_id = ?1 AND j.stage_id = 'build'",
                [persisted.claim.id.as_ref()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(argon_profile, "google-vertex");
        assert_eq!(argon_provider, api_budget_provider("google-vertex"));

        let remaining_after_argon =
            thala_store::facts::load_api_budget_remaining_by_profile(&connection).unwrap();
        assert_eq!(
            remaining_after_argon.get("anthropic"),
            Some(&Units(100)),
            "派 gemini-4-argon 後，anthropic profile 的 remaining 不變"
        );
        assert_eq!(
            remaining_after_argon.get("google-vertex"),
            Some(&Units(180)),
            "派 gemini-4-argon 後，google-vertex profile 扣減 20 單位"
        );

        // 2. 派 claude-haiku-5-5：預留落在 anthropic profile，google-vertex profile 的 remaining 不變
        // 將前一個 job 轉為 terminal 釋放 subscription 并行 slot，但保留其 reservation 與 ledger 記錄
        connection
            .execute(
                "UPDATE jobs SET state = 'launched' WHERE claim_id = ?1",
                [persisted.claim.id.as_ref()],
            )
            .unwrap();
        connection
            .execute(
                "UPDATE jobs SET state = 'terminal', is_current = 0 WHERE claim_id = ?1",
                [persisted.claim.id.as_ref()],
            )
            .unwrap();

        let review_stage = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id.as_ref() == "review")
            .unwrap();
        let mut ready_haiku = ready.clone();
        ready_haiku.stage = review_stage.id.clone();
        ready_haiku.persona = review_stage.persona;
        ready_haiku.stage_contract_digest = review_stage.contract_digest();
        ready_haiku.agent_model = AgentModel {
            harness: "pi".into(),
            model: "claude-haiku-5-5".into(),
        };

        dispatch_ready(&connection, &config, &facts, &ready_haiku, 11).unwrap();

        let (haiku_provider, haiku_profile): (String, String) = connection
            .query_row(
                "SELECT b.provider, r.profile
                 FROM job_api_reservations r
                 JOIN jobs j USING(job_id, attempt)
                 JOIN budgets b USING(budget_id)
                 WHERE j.claim_id = ?1 AND j.stage_id = 'review'",
                [persisted.claim.id.as_ref()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(haiku_profile, "anthropic");
        assert_eq!(haiku_provider, api_budget_provider("anthropic"));

        let remaining_after_haiku =
            thala_store::facts::load_api_budget_remaining_by_profile(&connection).unwrap();
        assert_eq!(
            remaining_after_haiku.get("anthropic"),
            Some(&Units(90)),
            "派 claude-haiku-5-5 後，anthropic profile 扣減 10 單位"
        );
        assert_eq!(
            remaining_after_haiku.get("google-vertex"),
            Some(&Units(180)),
            "派 claude-haiku-5-5 後，google-vertex profile 的 remaining 不變（反例：扣錯 profile）"
        );

        // 3. 反例與邊界：重複 model 時，api_profile_for_model 回傳 None，dispatch 拒絕
        let (ambiguous_conn, ambiguous_persisted, mut ambiguous_config, ambiguous_ready) =
            core_api_fixture("core-pi-ambiguous", 10, 100);
        ambiguous_config.api_profiles = vec![anthropic_profile.clone(), vertex_profile.clone()];
        ambiguous_config.api_profiles[0].models = vec!["shared-model".into()];
        ambiguous_config.api_profiles[1].models = vec!["shared-model".into()];
        ambiguous_config
            .api_budget_limits
            .insert("anthropic".into(), Units(100));
        ambiguous_config
            .api_budget_limits
            .insert("google-vertex".into(), Units(200));

        thala_store::write::persist_discovery_batch(
            &ambiguous_conn,
            &SnapshotBody::AgentCapability {
                available: vec![AgentModel {
                    harness: "pi".into(),
                    model: "shared-model".into(),
                }],
                discovered: vec![DiscoveryRecord {
                    harness: HarnessKind::Pi,
                    unavailable_reason: None,
                    cli_present: true,
                    version: Some("fixture".into()),
                    available_models: vec!["shared-model".into()],
                    login: LoginState::LoggedIn,
                    quota_readable: false,
                    skill_support: thala_domain::agent::SkillSupport::Unknown,
                    signals: BTreeSet::new(),
                    observed_unix: 3,
                    login_failure_valid_until_unix: None,
                }],
            },
            None,
            3,
        )
        .unwrap();

        let ambiguous_facts = load_claim_facts_for_tick(
            &ambiguous_conn,
            &ambiguous_persisted.claim.id,
            "core-pi-runtime-ambiguous",
            10,
            &ambiguous_config,
        )
        .unwrap();

        let mut ready_ambiguous = ambiguous_ready;
        ready_ambiguous.agent_model = AgentModel {
            harness: "pi".into(),
            model: "shared-model".into(),
        };
        dispatch_ready(
            &ambiguous_conn,
            &ambiguous_config,
            &ambiguous_facts,
            &ready_ambiguous,
            10,
        )
        .unwrap();
        let ambiguous_dispatched: i64 = ambiguous_conn
            .query_row(
                "SELECT count(*) FROM jobs WHERE claim_id = 'core-pi-ambiguous'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            ambiguous_dispatched, 0,
            "重複 model 的 profile 無法唯一決定，dispatch 必須 fail-closed 拒絕派工"
        );

        // 4. 邊界：vertex 的 api_budget_limits 缺 limit 時，fail-closed 為不可派
        let (no_limit_conn, no_limit_persisted, mut no_limit_config, no_limit_ready) =
            core_api_fixture("core-pi-no-limit", 20, 100);
        no_limit_config.api_profiles = vec![anthropic_profile, vertex_profile];
        no_limit_config
            .api_budget_limits
            .insert("anthropic".into(), Units(100));
        no_limit_config.api_budget_limits.remove("google-vertex");

        thala_store::write::persist_discovery_batch(
            &no_limit_conn,
            &SnapshotBody::AgentCapability {
                available: vec![AgentModel {
                    harness: "pi".into(),
                    model: "gemini-4-argon".into(),
                }],
                discovered: vec![DiscoveryRecord {
                    harness: HarnessKind::Pi,
                    unavailable_reason: None,
                    cli_present: true,
                    version: Some("fixture".into()),
                    available_models: vec!["gemini-4-argon".into()],
                    login: LoginState::LoggedIn,
                    quota_readable: false,
                    skill_support: thala_domain::agent::SkillSupport::Unknown,
                    signals: BTreeSet::new(),
                    observed_unix: 4,
                    login_failure_valid_until_unix: None,
                }],
            },
            None,
            4,
        )
        .unwrap();

        let no_limit_facts = load_claim_facts_for_tick(
            &no_limit_conn,
            &no_limit_persisted.claim.id,
            "core-pi-runtime-no-limit",
            10,
            &no_limit_config,
        )
        .unwrap();

        let mut ready_vertex_no_limit = no_limit_ready;
        ready_vertex_no_limit.agent_model = AgentModel {
            harness: "pi".into(),
            model: "gemini-4-argon".into(),
        };
        dispatch_ready(
            &no_limit_conn,
            &no_limit_config,
            &no_limit_facts,
            &ready_vertex_no_limit,
            10,
        )
        .unwrap();
        let no_limit_dispatched: i64 = no_limit_conn
            .query_row(
                "SELECT count(*) FROM jobs WHERE claim_id = 'core-pi-no-limit'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            no_limit_dispatched, 0,
            "vertex profile 缺 api_budget_limits 時必須 fail-closed 不得派工"
        );
    }

    #[test]
    fn m3_wp4_r2_store_transactions_do_not_spawn_processes_core_half() {
        let connection = thala_store::connection::open_in_memory().unwrap();
        assert!(connection.is_autocommit());
        ensure_git_io_outside_store_transaction(&connection)
            .expect("Core Git operations may run outside store transactions");

        connection.execute_batch("BEGIN IMMEDIATE").unwrap();
        let error = ensure_git_io_outside_store_transaction(&connection)
            .expect_err("Core must refuse Git process work inside an active store transaction");
        assert!(error.to_string().contains("outside a store transaction"));
        connection.execute_batch("ROLLBACK").unwrap();
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn m3_wp13_pause_before_harvest_rechecks_marker_and_stop() {
        use std::cell::Cell;
        use std::sync::mpsc;

        let runtime = tempfile::tempdir().unwrap();
        let pause_path = runtime.path().join("pause-before-harvest");
        std::fs::write(&pause_path, b"pause").unwrap();
        let (polled_tx, polled_rx) = mpsc::channel();
        let worker_path = pause_path.clone();
        let worker = thread::spawn(move || {
            wait_before_harvest(
                &worker_path,
                || false,
                || {
                    let _ = polled_tx.send(());
                },
            )
            .unwrap()
        });
        polled_rx.recv().expect("Core checks the pause marker");
        std::fs::remove_file(&pause_path).unwrap();
        assert!(
            worker.join().unwrap(),
            "removing the marker resumes harvest"
        );

        std::fs::write(&pause_path, b"pause").unwrap();
        let (polled_tx, polled_rx) = mpsc::channel();
        let worker_path = pause_path.clone();
        let worker = thread::spawn(move || {
            let polls = Cell::new(0);
            wait_before_harvest(
                &worker_path,
                || polls.get() > 0,
                || {
                    polls.set(polls.get() + 1);
                    let _ = polled_tx.send(());
                },
            )
            .unwrap()
        });
        polled_rx.recv().expect("Core checks for a stop request");
        assert!(!worker.join().unwrap(), "stop ends the wait before harvest");
    }

    #[test]
    fn wp10_kept_pending_ready_stage_is_not_dispatched_again() {
        let job = |job_id: &str, stage: &str| Job {
            r#ref: JobRef {
                job: JobId::from(job_id),
                attempt: 1,
            },
            claim: thala_domain::ids::ClaimId::from("claim-kept"),
            stage: StageId::from(stage),
            persona: Persona::Builder,
            agent_model: AgentModel {
                harness: "local".into(),
                model: "gate".into(),
            },
            shell: Shell::Bash,
            stage_contract_digest: Digest::of(&"contract"),
            input: InputManifest {
                skill_list_digest: Digest::of(&"skills"),
                required_skill_digests: BTreeSet::new(),
                seed_inputs: BTreeMap::new(),
                candidate_input: None,
                ship_candidate_input: None,
                memory_bundle: None,
                expected_build: None,
                child_inputs: BTreeMap::new(),
            },
            reservation: ReservationId::from("r-test"),
            generation: 0,
            state: JobState::Ready,
            last_runtime_envelope: None,
            current: true,
        };
        let jobs = vec![job("job-fixture", "unit-gate"), job("job-other", "review")];
        let kept = vec![JobRef {
            job: JobId::from("job-fixture"),
            attempt: 1,
        }];

        let stages = kept_pending_stages(&jobs, &kept);

        assert_eq!(stages, BTreeSet::from([StageId::from("unit-gate")]));
        assert!(kept_pending_stages(&jobs, &[]).is_empty());
    }

    #[test]
    fn s11_6_same_uid_opt_in_blocks_both_dispatch_and_binding_actions() {
        let ready = ReadyJob {
            stage: StageId::from("builder"),
            persona: Persona::Builder,
            attempt: 1,
            agent_model: AgentModel {
                harness: "codex".into(),
                model: "m-test".into(),
            },
            input: InputManifest {
                skill_list_digest: Digest::of(&"skills"),
                required_skill_digests: BTreeSet::new(),
                seed_inputs: BTreeMap::new(),
                candidate_input: None,
                ship_candidate_input: None,
                memory_bundle: None,
                expected_build: None,
                child_inputs: BTreeMap::new(),
            },
            stage_contract_digest: Digest::of(&"contract"),
            estimated_units: Units(1),
        };
        let mut actions = vec![NextAction::ReadyJob(ready.clone())];
        let mut binding_actions = vec![NextAction::ReadyJob(ready)];

        let blocked = block_unauthorized_ready_actions(&mut actions, &mut binding_actions);

        assert!(blocked);
        assert!(actions.iter().all(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::NoEligibleAgentModel
            }
        )));
        assert!(binding_actions.iter().all(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::NoEligibleAgentModel
            }
        )));
    }

    /// N-9: copilot must consult the command table. The shipped table reports no skill
    /// usage, so the result stays false; enabling reporting on a copy must flip it.
    #[test]
    fn copilot_required_skill_reporting_consults_command_table() {
        use thala_domain::agent::SkillSupport;
        use thala_domain::snapshot::Snapshot;

        let discovered = DiscoveryRecord {
            harness: HarnessKind::Copilot,
            unavailable_reason: None,
            cli_present: true,
            version: Some("copilot fixture".into()),
            available_models: vec!["mai-code-1.1-flash".into()],
            login: LoginState::LoggedIn,
            quota_readable: false,
            skill_support: SkillSupport::MaterializedDirectory,
            signals: BTreeSet::new(),
            observed_unix: 100,
            login_failure_valid_until_unix: None,
        };
        let mut facts = thala_testkit::builders::ClaimFactsBuilder::development_m2().build();
        facts.snapshots.insert(
            SnapshotKind::AgentCapability,
            Snapshot::new(
                SnapshotKind::AgentCapability,
                facts.observed_seq,
                SnapshotBody::AgentCapability {
                    available: Vec::new(),
                    discovered: vec![discovered.clone()],
                },
            )
            .expect("agent capability snapshot"),
        );
        let mut stage = facts
            .plan
            .as_ref()
            .expect("development plan")
            .stages
            .first()
            .expect("plan stage")
            .clone();
        stage.required_skill_names.insert("fixture-skill".into());
        let model = AgentModel {
            harness: "copilot".into(),
            model: "mai-code-1.1-flash".into(),
        };
        let mut table = crate::agents::load_harness_command_table(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness/copilot.json"
        ))
        .expect("shipped copilot table");
        assert!(
            !model_reports_required_skills(&facts, std::slice::from_ref(&table), &stage, &model),
            "shipped copilot table does not report skill usage"
        );

        table.dispatch_enabled = true;
        table.skill_usage_reporting = true;
        table.skill_support = SkillSupport::MaterializedDirectory;
        assert!(
            model_reports_required_skills(&facts, std::slice::from_ref(&table), &stage, &model),
            "copilot must follow the command table once reporting is enabled"
        );

        let mut unknown_support = facts.clone();
        unknown_support.snapshots.insert(
            SnapshotKind::AgentCapability,
            Snapshot::new(
                SnapshotKind::AgentCapability,
                facts.observed_seq,
                SnapshotBody::AgentCapability {
                    available: Vec::new(),
                    discovered: vec![DiscoveryRecord {
                        skill_support: SkillSupport::Unknown,
                        ..discovered
                    }],
                },
            )
            .expect("unknown skill support snapshot"),
        );
        assert!(
            !model_reports_required_skills(
                &unknown_support,
                std::slice::from_ref(&table),
                &stage,
                &model
            ),
            "discovery must still prove materialized skill support"
        );

        stage.required_skill_names.clear();
        stage.required_skill_digests.clear();
        assert!(
            !model_reports_required_skills(&facts, std::slice::from_ref(&table), &stage, &model),
            "a stage without required skills does not ask for a usage report"
        );
    }

    #[test]
    fn s9_6_unreported_usage_harness_ineligible_for_required_skill_stage() {
        let repository = tempfile::tempdir().expect("temporary Git repository");
        git_output(repository.path(), &["init", "--quiet"]);
        git_output(repository.path(), &["config", "user.name", "Core Test"]);
        git_output(
            repository.path(),
            &["config", "user.email", "core-test@example.invalid"],
        );
        std::fs::write(repository.path().join("README.md"), "core fixture\n")
            .expect("write target commit fixture");
        git_output(repository.path(), &["add", "--all"]);
        git_output(repository.path(), &["commit", "--quiet", "-m", "target"]);
        git_output(repository.path(), &["branch", "-m", "main"]);
        let mut git = GitCli::open(repository.path()).expect("open temporary Git repository");
        let head = git
            .head_commit(repository.path())
            .expect("read target commit")
            .expect("target commit exists");

        let mut facts = thala_testkit::builders::ClaimFactsBuilder::development_m2().build();
        facts.authorization.same_uid_opt_in = true;
        facts.merge_queue.current_tip = head.clone();
        facts
            .gate_sources
            .values_mut()
            .for_each(|source| *source = head.clone());
        let target_snapshot = facts
            .snapshots
            .get(&SnapshotKind::GitTargetTip)
            .expect("target tip snapshot");
        let SnapshotBody::GitTargetTip(mut target) = target_snapshot.body.clone() else {
            panic!("target tip snapshot has the declared body");
        };
        target.commit = head;
        facts.snapshots.insert(
            SnapshotKind::GitTargetTip,
            thala_domain::snapshot::Snapshot::new(
                SnapshotKind::GitTargetTip,
                target_snapshot.observed_seq,
                SnapshotBody::GitTargetTip(target),
            )
            .expect("updated target-tip snapshot"),
        );
        let skill_list = facts
            .snapshots
            .get(&SnapshotKind::SkillList)
            .and_then(|snapshot| match &snapshot.body {
                SnapshotBody::SkillList(list) => Some(list.clone()),
                _ => None,
            })
            .expect("skill-list snapshot");
        let skill_digest = skill_list.entries[0].digest;
        let plan = facts.plan.as_mut().expect("development plan");
        plan.skill_list_digest = skill_list.list_digest();
        let builder = plan
            .stages
            .iter_mut()
            .find(|stage| {
                stage.persona == Persona::Builder
                    && stage
                        .outputs
                        .contains(&thala_domain::plan::StageOutput::Candidate)
            })
            .expect("builder stage");
        builder
            .required_skill_names
            .insert("paulsha-conventions".into());
        builder.required_skill_digests = BTreeSet::from([skill_digest]);
        facts.budgets.push(
            Budget::new(
                BudgetId::from("s9-6-unreported-budget"),
                BudgetScope::Claim,
                BudgetOwner::Claim(facts.claim.id.clone()),
                Units(100),
            )
            .expect("valid test claim budget"),
        );
        let codex = facts
            .authorization
            .allowed_agent_models
            .iter()
            .find(|model| model.harness == "codex")
            .expect("Codex is initially authorized")
            .clone();
        facts.authorization.allowed_agent_models = vec![codex];

        let mut tables = crate::agents::load_harness_command_tables(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness"
        ))
        .expect("load harness command tables");
        tables
            .iter_mut()
            .find(|table| table.harness == thala_domain::agent::HarnessKind::Codex)
            .expect("Codex table")
            .skill_usage_reporting = false;

        let derived = derive_core_step(&facts, &mut git, &tables);
        let Derivation::Continue(step) = derived else {
            panic!("open claim unexpectedly closed: {derived:?}");
        };
        assert!(
            step.actions().iter().any(|action| matches!(
                action,
                NextAction::Blocked {
                    reason: BlockedReason::NoEligibleAgentModel
                }
            )),
            "{step:#?}"
        );
        assert!(step.actions().iter().all(|action| !matches!(
            action,
            NextAction::ReadyJob(ready) if ready.stage.as_ref() == "build"
        )));
        let view = thala_domain::projection::derived_view_for(
            &step,
            &facts,
            &facts.workflow,
            facts.observed_seq.0,
        );
        assert!(view
            .rendered
            .actions
            .iter()
            .any(|action| action.contains("沒有可用的 agent model")));
    }

    #[test]
    fn s9_6_1_broken_required_skill_is_reported_in_core_projection() {
        let repository = tempfile::tempdir().expect("temporary Git repository");
        git_output(repository.path(), &["init", "--quiet"]);
        git_output(repository.path(), &["config", "user.name", "Core Test"]);
        git_output(
            repository.path(),
            &["config", "user.email", "core-test@example.invalid"],
        );
        std::fs::write(repository.path().join("README.md"), "core fixture\n")
            .expect("write target commit fixture");
        git_output(repository.path(), &["add", "--all"]);
        git_output(repository.path(), &["commit", "--quiet", "-m", "target"]);
        git_output(repository.path(), &["branch", "-m", "main"]);
        let mut git = GitCli::open(repository.path()).expect("open temporary Git repository");
        let head = git
            .head_commit(repository.path())
            .expect("read target commit")
            .expect("target commit exists");

        let mut facts = thala_testkit::builders::ClaimFactsBuilder::development_m2().build();
        facts.authorization.same_uid_opt_in = true;
        facts.merge_queue.current_tip = head.clone();
        facts
            .gate_sources
            .values_mut()
            .for_each(|source| *source = head.clone());
        let target_snapshot = facts
            .snapshots
            .get(&SnapshotKind::GitTargetTip)
            .expect("target tip snapshot");
        let SnapshotBody::GitTargetTip(mut target) = target_snapshot.body.clone() else {
            panic!("target tip snapshot has its declared body");
        };
        target.commit = head;
        facts.snapshots.insert(
            SnapshotKind::GitTargetTip,
            thala_domain::snapshot::Snapshot::new(
                SnapshotKind::GitTargetTip,
                target_snapshot.observed_seq,
                SnapshotBody::GitTargetTip(target),
            )
            .expect("updated target-tip snapshot"),
        );
        let mut skill_list = facts
            .snapshots
            .get(&SnapshotKind::SkillList)
            .and_then(|snapshot| match &snapshot.body {
                SnapshotBody::SkillList(list) => Some(list.clone()),
                _ => None,
            })
            .expect("skill-list snapshot");
        let adopted_skill_list = skill_list.clone();
        let required_skill = skill_list.entries.first_mut().expect("fixture skill");
        let skill_name = required_skill.name.clone();
        let skill_digest = required_skill.digest;
        required_skill.validation = thala_domain::skill::SkillValidation::Invalid {
            reason: "corrupted required skill".into(),
        };
        facts.snapshots.insert(
            SnapshotKind::SkillList,
            thala_domain::snapshot::Snapshot::new(
                SnapshotKind::SkillList,
                skill_list.scanned_seq,
                SnapshotBody::SkillList(skill_list.clone()),
            )
            .expect("invalid skill-list snapshot"),
        );
        let plan = facts.plan.as_mut().expect("development plan");
        let builder = plan
            .stages
            .iter_mut()
            .find(|stage| {
                stage.persona == Persona::Builder
                    && stage
                        .outputs
                        .contains(&thala_domain::plan::StageOutput::Candidate)
            })
            .expect("builder stage");
        builder.required_skill_names.insert(skill_name.clone());
        builder.required_skill_digests = BTreeSet::from([skill_digest]);
        let plan_identity = (plan.id.clone(), plan.revision);
        facts.adopted_skill_list = Some(adopted_skill_list);
        facts.decisions.push(thala_domain::decision::Decision {
            id: thala_domain::ids::DecisionId::from("s9-6-broken-skill-plan-adopted"),
            claim: Some(facts.claim.id.clone()),
            kind: thala_domain::decision::DecisionKind::PlanAdopted {
                plan: plan_identity.0,
                revision: plan_identity.1,
                plan_review: None,
            },
            seq: Seq(facts.observed_seq.0.saturating_add(1)),
        });
        facts.budgets.push(
            Budget::new(
                BudgetId::from("s9-6-broken-skill-budget"),
                BudgetScope::Claim,
                BudgetOwner::Claim(facts.claim.id.clone()),
                Units(100),
            )
            .expect("valid test claim budget"),
        );
        let tables = crate::agents::load_harness_command_tables(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness"
        ))
        .expect("load harness command tables");

        let derived = derive_core_step(&facts, &mut git, &tables);
        let Derivation::Continue(step) = derived else {
            panic!("open claim unexpectedly closed: {derived:?}");
        };
        assert!(
            step.actions().iter().any(|action| matches!(
                action,
                NextAction::Blocked {
                    reason: BlockedReason::RequiredSkillInvalid { name }
                } if name == &skill_name
            )),
            "{step:#?}"
        );
        let view = thala_domain::projection::derived_view_for(
            &step,
            &facts,
            &facts.workflow,
            facts.observed_seq.0,
        );
        assert!(view
            .rendered
            .actions
            .iter()
            .any(|action| action.contains(&format!("必要 skill {skill_name} 無效"))));
    }

    #[test]
    fn s7_1_timeout_requires_elapsed_time_to_exceed_configured_deadline() {
        assert!(!timeout_elapsed(1_000, 1_060, 60));
        assert!(timeout_elapsed(1_000, 1_061, 60));
        assert!(!timeout_elapsed(2_000, 1_000, 1));
    }

    #[test]
    fn m3_wp11_slow_tick_streak_counts_only_ticks_over_five_seconds() {
        assert_eq!(next_slow_tick_streak(0, Duration::from_secs(5)), 0);
        assert_eq!(
            next_slow_tick_streak(2, Duration::from_secs(5) + Duration::from_nanos(1)),
            3
        );
        assert_eq!(
            next_slow_tick_streak(u32::MAX, Duration::from_secs(6)),
            u32::MAX
        );
        assert_eq!(next_slow_tick_streak(3, Duration::from_secs(4)), 0);
    }

    #[test]
    fn m5_wp5_witness_scan_runs_once_per_sixty_seconds_across_ticks() {
        let mut pacer = WitnessScanPacer::default();
        let start = Instant::now();
        let scans = std::cell::Cell::new(0_u32);
        let mut scan_at = |offset_secs: u64| {
            witness_scan_paced(&mut pacer, start + Duration::from_secs(offset_secs), || {
                scans.set(scans.get() + 1);
                Ok(())
            });
            scans.get()
        };
        assert_eq!(scan_at(0), 1, "first tick scans immediately");
        assert_eq!(scan_at(59), 1, "59 seconds later is still throttled");
        assert_eq!(scan_at(60), 2, "60 seconds later scans again");
        assert_eq!(
            scan_at(61),
            2,
            "61 seconds after the last scan is throttled"
        );
        assert_eq!(scan_at(120), 3, "two intervals after the last scan scans");
    }

    #[test]
    fn m5_wp5_witness_scan_failure_does_not_block_the_next_due_scan() {
        let mut pacer = WitnessScanPacer::default();
        let start = Instant::now();
        let attempts = std::cell::Cell::new(0_u32);
        witness_scan_paced(&mut pacer, start, || {
            attempts.set(attempts.get() + 1);
            Err(thala_store::connection::StoreError::InvalidData(
                "witness 掃描失敗（測試）".into(),
            ))
        });
        witness_scan_paced(&mut pacer, start + Duration::from_secs(30), || {
            attempts.set(attempts.get() + 1);
            Ok(())
        });
        assert_eq!(
            attempts.get(),
            1,
            "a failed attempt still paces the next one"
        );
        witness_scan_paced(&mut pacer, start + Duration::from_secs(60), || {
            attempts.set(attempts.get() + 1);
            Ok(())
        });
        assert_eq!(
            attempts.get(),
            2,
            "the scan runs again once 60 seconds passed"
        );
    }

    #[test]
    fn m3_wp7_r9_core_generated_job_id_is_a_safe_path_component() {
        let id = core_generated_job_id(&Digest::of(&"core-job-identity"));
        let value = id.as_ref();
        assert!((1..=128).contains(&value.len()));
        assert!(!value.starts_with('.'));
        assert!(value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte)));
    }

    #[test]
    fn m3_wp5_resync_preview_requires_candidate_base_and_populates_child_candidate() {
        let repository = tempfile::tempdir().expect("temporary git repository");
        git_output(repository.path(), &["init", "--quiet"]);
        git_output(repository.path(), &["config", "user.name", "Core Test"]);
        git_output(
            repository.path(),
            &["config", "user.email", "core-test@example.invalid"],
        );
        std::fs::write(repository.path().join("base.txt"), "base\n").unwrap();
        git_output(repository.path(), &["add", "--all"]);
        git_output(repository.path(), &["commit", "--quiet", "-m", "base"]);
        let base = CommitId::from(git_output(repository.path(), &["rev-parse", "HEAD"]));

        std::fs::write(repository.path().join("candidate.txt"), "candidate\n").unwrap();
        git_output(repository.path(), &["add", "--all"]);
        git_output(repository.path(), &["commit", "--quiet", "-m", "candidate"]);
        let source_commit = CommitId::from(git_output(repository.path(), &["rev-parse", "HEAD"]));

        git_output(repository.path(), &["reset", "--hard", base.as_ref()]);
        std::fs::write(repository.path().join("target.txt"), "target\n").unwrap();
        git_output(repository.path(), &["add", "--all"]);
        git_output(repository.path(), &["commit", "--quiet", "-m", "target"]);
        let target_commit = CommitId::from(git_output(repository.path(), &["rev-parse", "HEAD"]));

        let claim = ClaimId::from("claim-resync-preview");
        let git = GitCli::open(repository.path()).expect("open GitCli");
        let identity = git
            .candidate_identity_of(&claim, &source_commit, &base)
            .expect("candidate identity from source commit");
        let candidate = Candidate::new(
            claim,
            identity,
            1,
            Lineage {
                parent: None,
                origin: CandidateOrigin::Imported,
            },
            None,
        );
        let target = thala_domain::ship_candidate::TargetTip {
            repo: RepoId::from("repo-resync-preview"),
            branch: BranchName::from("main"),
            commit: target_commit.clone(),
        };

        let operation = prepare_resync_operation(
            &git,
            &candidate.claim,
            &candidate,
            &source_commit,
            &target,
            OperationId::from("resync-matching-base"),
            Seq(3),
        )
        .expect("preview succeeds")
        .expect("candidate base matches the preview merge base");
        assert_eq!(operation.kind, GitOperationKind::Resync);
        assert_eq!(operation.candidate.as_ref(), Some(&candidate.id));
        assert!(operation.child_candidate.is_some());
        assert_eq!(operation.requested_seq, Seq(3));

        let mismatched_identity = git
            .candidate_identity_of(&candidate.claim, &source_commit, &target_commit)
            .expect("candidate identity with mismatched base");
        let mismatched = Candidate::new(
            candidate.claim.clone(),
            mismatched_identity,
            candidate.spec_version,
            candidate.lineage.clone(),
            None,
        );
        assert!(prepare_resync_operation(
            &git,
            &mismatched.claim,
            &mismatched,
            &source_commit,
            &target,
            OperationId::from("resync-mismatched-base"),
            Seq(4),
        )
        .expect("preview succeeds")
        .is_none());
        assert_eq!(
            resync_base_mismatch_diagnostic(&base, &target_commit),
            format!("merge base 與 candidate base 不符：{base} != {target_commit}")
        );
    }

    #[test]
    fn m3_wp10_form_ship_candidate_persists_identity_and_dispatches_integration_gate() {
        use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
        use thala_domain::candidate::CandidateIdentity;
        use thala_domain::ids::{BranchName, BudgetId};
        use thala_domain::next_step::GitOperationIntent;
        use thala_domain::ship_candidate::{MergeStrategy, TargetTip};
        use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

        let repository = tempfile::tempdir().expect("temporary Git repository");
        git_output(repository.path(), &["init", "--quiet"]);
        git_output(repository.path(), &["config", "user.name", "Core Test"]);
        git_output(
            repository.path(),
            &["config", "user.email", "core-test@example.invalid"],
        );
        std::fs::write(repository.path().join("README.md"), "accepted source\n")
            .expect("write accepted source");
        git_output(repository.path(), &["add", "--all"]);
        git_output(
            repository.path(),
            &["commit", "--quiet", "-m", "accepted source"],
        );
        git_output(repository.path(), &["branch", "-m", "main"]);
        let mut git = GitCli::open(repository.path()).expect("open temporary Git repository");
        let target = git
            .head_commit(repository.path())
            .expect("read target commit")
            .expect("target commit exists");
        let tree = git
            .head_tree(repository.path())
            .expect("read target tree")
            .expect("target tree exists");

        let mut facts = ClaimFactsBuilder::development_m2()
            .accepted_candidate(tree.as_ref(), target.as_ref())
            .build();
        facts.claim.target_branch = BranchName::from("main");
        facts.merge_queue.current_tip = target.clone();
        facts
            .gate_sources
            .values_mut()
            .for_each(|source| *source = target.clone());
        let target_snapshot = facts
            .snapshots
            .get(&SnapshotKind::GitTargetTip)
            .expect("fixture target-tip snapshot")
            .clone();
        let SnapshotBody::GitTargetTip(mut target_body) = target_snapshot.body else {
            panic!("fixture target-tip snapshot has the declared body");
        };
        target_body.commit = target.clone();
        facts.snapshots.insert(
            SnapshotKind::GitTargetTip,
            thala_domain::snapshot::Snapshot::new(
                SnapshotKind::GitTargetTip,
                target_snapshot.observed_seq,
                SnapshotBody::GitTargetTip(target_body),
            )
            .expect("updated target snapshot is valid"),
        );
        facts.budgets.push(
            Budget::new(
                BudgetId::from("m3-wp10-form-ship-budget"),
                BudgetScope::Claim,
                BudgetOwner::Claim(facts.claim.id.clone()),
                Units(100),
            )
            .expect("valid claim budget"),
        );
        facts
            .authorization
            .allowed_git_operations
            .insert(GitOperationKind::FormShipCandidate);
        let candidate = facts.candidates[0].clone();
        assert!(matches!(candidate.identity, CandidateIdentity::Git { .. }));

        let connection = thala_store::connection::open_in_memory().unwrap();
        write_claim_facts_fixture(&connection, &facts).expect("persist accepted source facts");
        let intent = GitOperationIntent::FormShipCandidate {
            source: candidate.id.clone(),
            source_commit: target.clone(),
            target: TargetTip {
                repo: facts.claim.repo.clone(),
                branch: facts.claim.target_branch.clone(),
                commit: target.clone(),
            },
            strategy: MergeStrategy::MergeCommit,
        };
        run_git_operation(&connection, &mut git, &facts, &intent)
            .expect("Core forms a ship candidate with a previewed result tree");

        let loaded = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        let ship = loaded
            .ship_candidates
            .iter()
            .find(|ship| ship.source == candidate.id)
            .expect("Core persists the M2 ShipCandidate identity");
        let operation = loaded
            .git_operations
            .iter()
            .find(|operation| operation.kind == GitOperationKind::FormShipCandidate)
            .expect("Core persists the FormShipCandidate operation");
        assert_eq!(operation.ship_candidate.as_ref(), Some(&ship.id));
        assert!(matches!(
            operation.expected_result,
            Some(ExpectedResult::ResultTree(ref tree)) if tree == &ship.result_tree
        ));
        assert!(matches!(
            operation.result,
            Some(thala_domain::git_operation::GitOperationResult::Succeeded {
                ship_candidate: Some(ref id), ..
            }) if id == &ship.id
        ));
        assert!(git
            .for_each_ref("refs/thala/ship/")
            .unwrap()
            .iter()
            .any(|(name, _)| name == &format!("refs/thala/ship/{}/{}", facts.claim.id, ship.id)));

        let tables = crate::agents::load_harness_command_tables(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness"
        ))
        .expect("load harness command tables");
        let Derivation::Continue(step) = derive_core_step(&loaded, &mut git, &tables) else {
            panic!("claim unexpectedly closed after ship candidate formation");
        };
        assert!(
            step.actions().iter().any(|action| matches!(
                action,
                NextAction::ReadyJob(ready)
                    if ready.stage.as_ref() == "integration-gate"
                        && ready.input.ship_candidate_input.as_ref() == Some(&ship.id)
            )),
            "Core must dispatch the integration gate against the formed ship candidate: {step:#?}"
        );
    }

    #[test]
    fn m3_wp10_r12_binary_conflict_is_persisted_and_dispatches_resolution_builder() {
        use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
        use thala_domain::candidate::CandidateIdentity;
        use thala_domain::git_operation::GitOperationKind;
        use thala_domain::ids::{BranchName, BudgetId, CommitId, TreeId};
        use thala_domain::next_step::{GitOperationIntent, NextAction};
        use thala_domain::ship_candidate::{MergeStrategy, TargetTip};
        use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
        use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

        let repository = tempfile::tempdir().expect("temporary Git repository");
        git_output(
            repository.path(),
            &["init", "--quiet", "--initial-branch=main"],
        );
        git_output(repository.path(), &["config", "user.name", "Core Test"]);
        git_output(
            repository.path(),
            &["config", "user.email", "core-test@example.invalid"],
        );
        std::fs::write(repository.path().join("binary.dat"), [0, 0xff, 2, 3])
            .expect("write binary base");
        git_output(repository.path(), &["add", "--all"]);
        git_output(repository.path(), &["commit", "--quiet", "-m", "base"]);
        let base = CommitId::from(git_output(repository.path(), &["rev-parse", "HEAD"]));
        git_output(repository.path(), &["checkout", "--quiet", "-b", "source"]);
        std::fs::write(repository.path().join("binary.dat"), [0, 0xfe, 4, 5])
            .expect("write binary source side");
        git_output(repository.path(), &["commit", "--quiet", "-am", "source"]);
        let source_commit = CommitId::from(git_output(repository.path(), &["rev-parse", "HEAD"]));
        let source_tree =
            TreeId::from(git_output(repository.path(), &["rev-parse", "HEAD^{tree}"]));
        git_output(repository.path(), &["checkout", "--quiet", "main"]);
        std::fs::write(repository.path().join("binary.dat"), [0, 0xfd, 7, 8])
            .expect("write binary target side");
        git_output(repository.path(), &["commit", "--quiet", "-am", "target"]);
        let target_commit = CommitId::from(git_output(repository.path(), &["rev-parse", "HEAD"]));

        let mut git = GitCli::open(repository.path()).expect("open GitCli");
        let mut facts = ClaimFactsBuilder::development_m2()
            .accepted_candidate(source_tree.as_ref(), base.as_ref())
            .build();
        facts.claim.target_branch = BranchName::from("main");
        facts.merge_queue.current_tip = target_commit.clone();
        facts.merge_queue.position = Some(0);
        facts.merge_queue.is_head = true;
        facts.merge_queue.ahead.clear();
        facts
            .gate_sources
            .values_mut()
            .for_each(|source| *source = target_commit.clone());
        let target_snapshot = facts.snapshots[&SnapshotKind::GitTargetTip].clone();
        let SnapshotBody::GitTargetTip(mut target_snapshot_body) = target_snapshot.body else {
            panic!("fixture target snapshot has Git target-tip data");
        };
        target_snapshot_body.commit = target_commit.clone();
        facts.snapshots.insert(
            SnapshotKind::GitTargetTip,
            Snapshot::new(
                SnapshotKind::GitTargetTip,
                target_snapshot.observed_seq,
                SnapshotBody::GitTargetTip(target_snapshot_body),
            )
            .expect("updated target-tip snapshot is valid"),
        );
        for budget in &mut facts.budgets {
            budget.limit = Units(1_000);
        }
        facts.budgets.push(
            Budget::new(
                BudgetId::from("wp10-r12-binary-conflict-budget"),
                BudgetScope::Claim,
                BudgetOwner::Claim(facts.claim.id.clone()),
                Units(1_000),
            )
            .expect("valid conflict-builder budget"),
        );
        facts
            .plan
            .as_mut()
            .expect("development plan")
            .stages
            .iter_mut()
            .find(|stage| stage.id.as_ref() == "build")
            .expect("builder stage")
            .inputs
            .push(thala_domain::plan::StageInput::ShipCandidate);
        facts
            .authorization
            .allowed_git_operations
            .insert(GitOperationKind::FormShipCandidate);
        let source = facts.candidates[0].clone();
        assert!(matches!(source.identity, CandidateIdentity::Git { .. }));
        let connection = thala_store::connection::open_in_memory().unwrap();
        write_claim_facts_fixture(&connection, &facts).expect("persist accepted source facts");
        let intent = GitOperationIntent::FormShipCandidate {
            source: source.id.clone(),
            source_commit: source_commit.clone(),
            target: TargetTip {
                repo: facts.claim.repo.clone(),
                branch: facts.claim.target_branch.clone(),
                commit: target_commit,
            },
            strategy: MergeStrategy::MergeCommit,
        };
        run_git_operation(&connection, &mut git, &facts, &intent)
            .expect("Core records a binary conflict instead of retrying preview");
        let loaded = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        let ship = loaded
            .ship_candidates
            .iter()
            .find(|ship| ship.conflict.is_some())
            .expect("Core persisted the conflict ship candidate");
        assert_eq!(
            ship.conflict.as_ref().unwrap().hunks,
            vec![thala_domain::ship_candidate::ConflictHunk {
                file: "binary.dat".into(),
                start: 0,
                end: 0,
            }]
        );
        let tables = crate::agents::load_harness_command_tables(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness"
        ))
        .expect("load harness command tables");
        let Derivation::Continue(step) = derive_core_step(&loaded, &mut git, &tables) else {
            panic!("conflicted claim remains open");
        };
        let conflict_job = step.actions().iter().find_map(|action| match action {
            NextAction::ReadyJob(ready)
                if ready.input.ship_candidate_input.as_ref() == Some(&ship.id) =>
            {
                Some(ready)
            }
            _ => None,
        });
        let conflict_job =
            conflict_job.expect("Core dispatches a ShipCandidate job for the unresolved conflict");
        assert_eq!(conflict_job.stage.as_ref(), "build");
        let builder_stage = loaded
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id == conflict_job.stage)
            .expect("conflict job stage exists in the plan");
        assert_eq!(
            builder_stage.persona,
            thala_domain::persona::Persona::Builder
        );
        assert_eq!(
            conflict_job.input.expected_build,
            Some(thala_domain::ids::BuildId::of_integration_tree(
                &source_tree
            )),
            "conflict builder is bound to the conflict ship's source tree"
        );
        assert!(
            loaded.evidence.iter().all(|evidence| {
                evidence.subject
                    != thala_domain::evidence::EvidenceSubject::ShipCandidate(ship.id.clone())
                    || !matches!(
                        evidence.producer,
                        thala_domain::evidence::EvidenceProducer::Gate { .. }
                    )
                    || !matches!(
                        evidence.verdict,
                        thala_domain::evidence::EvidenceVerdict::Pass
                    )
            }),
            "conflict detection must not preseed a passing ship gate"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_m3_wp10_r13_target_advance_with_unreadable_old_object_stays_retryable() {
        use std::os::unix::fs::PermissionsExt;
        use thala_domain::git_operation::{ExpectedResult, GitOperation, GitOperationKind};
        use thala_domain::ids::{
            BranchName, CandidateId, ClaimId, OperationId, RepoId, Seq, ShipCandidateId, TreeId,
        };
        use thala_domain::ship_candidate::{MergeStrategy, TargetTip};

        let repository = tempfile::tempdir().expect("temporary Git repository");
        git_output(
            repository.path(),
            &["init", "--quiet", "--initial-branch=main"],
        );
        git_output(repository.path(), &["config", "user.name", "Core Test"]);
        git_output(
            repository.path(),
            &["config", "user.email", "core-test@example.invalid"],
        );
        std::fs::write(repository.path().join("source.txt"), "original source\n")
            .expect("write original source");
        git_output(repository.path(), &["add", "--all"]);
        git_output(
            repository.path(),
            &["commit", "--quiet", "-m", "original source"],
        );
        let old_commit = CommitId::from(git_output(repository.path(), &["rev-parse", "HEAD"]));
        git_output(
            repository.path(),
            &[
                "update-ref",
                "refs/thala/candidates/claim-r13/candidate-r13",
                old_commit.as_ref(),
            ],
        );
        std::fs::write(repository.path().join("source.txt"), "advanced target\n")
            .expect("write advanced target");
        git_output(repository.path(), &["add", "--all"]);
        git_output(
            repository.path(),
            &["commit", "--quiet", "-m", "advance target"],
        );
        let advanced_target = CommitId::from(git_output(repository.path(), &["rev-parse", "HEAD"]));
        assert_ne!(
            old_commit, advanced_target,
            "target branch advanced in the fixture"
        );

        let unreadable_git = repository.path().join("git-unreadable-object");
        std::fs::write(
            &unreadable_git,
            "#!/bin/sh\nfor arg do if [ \"$arg\" = \"cat-file\" ]; then cat >/dev/null; echo 'fatal: temporary object read error' >&2; exit 128; fi; done\nexec git \"$@\"\n",
        )
        .expect("write Git object-read fault injector");
        let mut permissions = std::fs::metadata(&unreadable_git)
            .expect("read fault injector metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&unreadable_git, permissions)
            .expect("make fault injector executable");
        let git = GitCli {
            repo_dir: repository.path().to_path_buf(),
            git_bin: unreadable_git,
        };
        let operation = GitOperation {
            id: OperationId::from("r13-unreadable-old-object"),
            claim: ClaimId::from("claim-r13"),
            kind: GitOperationKind::FormShipCandidate,
            expected_source: Some(old_commit.clone()),
            expected_target: Some(TargetTip {
                repo: RepoId::from("repo-r13"),
                branch: BranchName::from("main"),
                commit: old_commit,
            }),
            strategy: Some(MergeStrategy::MergeCommit),
            expected_result: Some(ExpectedResult::ResultTree(TreeId::from("tree-r13"))),
            ship_candidate: Some(ShipCandidateId::from("ship-r13")),
            candidate: Some(CandidateId::from("candidate-r13")),
            child_candidate: None,
            requested_seq: Seq(1),
            result: None,
        };

        let error = missing_ship_preview_input(&git, &operation)
            .expect_err("an unreadable object must remain retryable after the target advances");
        assert!(
            error.to_string().contains("temporary object read error"),
            "the Git read error remains visible to reconciliation: {error}"
        );
    }

    #[test]
    fn m3_wp10_r10_absent_ref_stays_pending_then_observed_mismatch_reports_actual_content() {
        use thala_domain::candidate::CandidateIdentity;
        use thala_domain::git_operation::{ExpectedResult, GitOperation};
        use thala_domain::ids::OperationId;
        use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

        let repository = tempfile::tempdir().expect("temporary Git repository");
        git_output(repository.path(), &["init", "--quiet"]);
        git_output(repository.path(), &["config", "user.name", "Core Test"]);
        git_output(
            repository.path(),
            &["config", "user.email", "core-test@example.invalid"],
        );
        std::fs::write(repository.path().join("README.md"), "candidate source\n")
            .expect("write source tree");
        git_output(repository.path(), &["add", "--all"]);
        git_output(repository.path(), &["commit", "--quiet", "-m", "source"]);
        git_output(repository.path(), &["branch", "-m", "main"]);
        let git = GitCli::open(repository.path()).expect("open temporary Git repository");
        let source_commit = git
            .head_commit(repository.path())
            .expect("read source commit")
            .expect("source commit exists");
        let source_tree = git
            .head_tree(repository.path())
            .expect("read source tree")
            .expect("source tree exists");
        let facts = ClaimFactsBuilder::development_m3()
            .accepted_candidate(source_tree.as_ref(), source_commit.as_ref())
            .build();
        let candidate = facts.candidates[0].clone();
        let CandidateIdentity::Git { tree, .. } = &candidate.identity else {
            panic!("fixture candidate is a Git identity");
        };
        let connection = thala_store::connection::open_in_memory().unwrap();
        write_claim_facts_fixture(&connection, &facts).expect("persist candidate facts");
        let requested_seq = next_facts_seq(&connection).unwrap();
        let intent = GitOperation {
            id: OperationId::from("wp10-intent-before-execution"),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::CreateCandidateRef,
            expected_source: Some(source_commit),
            expected_target: None,
            strategy: None,
            expected_result: Some(ExpectedResult::ResultTree(tree.clone())),
            ship_candidate: None,
            candidate: Some(candidate.id.clone()),
            child_candidate: None,
            requested_seq,
            result: None,
        };
        thala_store::write::insert_git_operation(&connection, &intent).unwrap();
        let pending = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();

        assert!(!reconcile_pending_git_operations(&connection, &git, &pending).unwrap());
        let persisted = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        let operation = persisted
            .git_operations
            .iter()
            .find(|operation| operation.id == intent.id)
            .unwrap();
        assert!(
            operation.result.is_none(),
            "an absent ref is still ambiguous"
        );
        assert!(git
            .for_each_ref("refs/thala/candidates/")
            .unwrap()
            .is_empty());
        let candidate_ref_count: i64 = connection
            .query_row(
                "SELECT count(*) FROM candidate_refs WHERE claim_id = ?1",
                [facts.claim.id.as_ref()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(candidate_ref_count, 0);
        assert!(!reconcile_pending_git_operations(&connection, &git, &persisted).unwrap());
        assert!(git
            .for_each_ref("refs/thala/candidates/")
            .unwrap()
            .is_empty());

        std::fs::write(
            repository.path().join("README.md"),
            "different ref content\n",
        )
        .expect("write mismatching ref commit");
        git_output(
            repository.path(),
            &["commit", "--quiet", "-am", "mismatching ref"],
        );
        let actual_commit = git
            .head_commit(repository.path())
            .expect("read mismatching commit")
            .expect("mismatching commit exists");
        let reference = format!("refs/thala/candidates/{}/{}", facts.claim.id, candidate.id);
        git_output(
            repository.path(),
            &["update-ref", &reference, actual_commit.as_ref()],
        );
        let mismatched =
            thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        assert!(reconcile_pending_git_operations(&connection, &git, &mismatched).unwrap());
        let finished = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        let result = finished
            .git_operations
            .iter()
            .find(|operation| operation.id == intent.id)
            .and_then(|operation| operation.result.as_ref())
            .expect("observed mismatching ref becomes definitive");
        assert!(matches!(
            result,
            thala_domain::git_operation::GitOperationResult::Failed {
                failure: thala_domain::git_operation::GitOperationFailure::ProviderRejected { message, .. },
                ..
            } if message.contains(actual_commit.as_ref()) && message.contains("tree=")
        ));
    }

    #[test]
    fn m3_wp10_r12_unreconstructed_conflict_preview_requires_final_approval() {
        use thala_domain::candidate::{
            AcceptanceRecord, Candidate, CandidateChecks, CandidateIdentity, CandidateOrigin,
            Lineage,
        };
        use thala_domain::ids::{CommitId, JobId, Seq, TreeId, WorkDiffId};
        use thala_domain::next_step::{NextAction, Question};
        use thala_domain::ship_candidate::{
            ConflictHunk, ConflictInfo, MergeStrategy, ShipCandidate, TargetTip,
        };
        use thala_testkit::builders::ClaimFactsBuilder;

        let repository = tempfile::tempdir().expect("temporary Git repository");
        git_output(
            repository.path(),
            &["init", "--quiet", "--initial-branch=main"],
        );
        git_output(repository.path(), &["config", "user.name", "Core Test"]);
        git_output(
            repository.path(),
            &["config", "user.email", "core-test@example.invalid"],
        );
        std::fs::write(repository.path().join("source.txt"), "source\n").unwrap();
        git_output(repository.path(), &["add", "--all"]);
        git_output(repository.path(), &["commit", "--quiet", "-m", "source"]);
        let target_commit = CommitId::from(git_output(repository.path(), &["rev-parse", "HEAD"]));
        let source_tree =
            TreeId::from(git_output(repository.path(), &["rev-parse", "HEAD^{tree}"]));
        let mut git = GitCli::open(repository.path()).expect("open GitCli");
        let mut facts = ClaimFactsBuilder::development_m2()
            .accepted_candidate(source_tree.as_ref(), target_commit.as_ref())
            .build();
        facts.claim.target_branch = BranchName::from("main");
        facts.merge_queue.current_tip = target_commit.clone();
        facts.merge_queue.position = Some(0);
        facts.merge_queue.is_head = true;
        facts.merge_queue.ahead.clear();
        facts
            .gate_sources
            .values_mut()
            .for_each(|source| *source = target_commit.clone());
        let target_snapshot = facts.snapshots[&SnapshotKind::GitTargetTip].clone();
        let SnapshotBody::GitTargetTip(mut target_snapshot_body) = target_snapshot.body else {
            panic!("fixture target-tip snapshot has Git target-tip data");
        };
        target_snapshot_body.commit = target_commit.clone();
        facts.snapshots.insert(
            SnapshotKind::GitTargetTip,
            thala_domain::snapshot::Snapshot::new(
                SnapshotKind::GitTargetTip,
                target_snapshot.observed_seq,
                SnapshotBody::GitTargetTip(target_snapshot_body),
            )
            .expect("updated target-tip snapshot is valid"),
        );
        let source = facts.candidates[0].clone();
        let ship = ShipCandidate::new(
            facts.claim.id.clone(),
            source.id.clone(),
            TargetTip {
                repo: facts.claim.repo.clone(),
                branch: facts.claim.target_branch.clone(),
                commit: target_commit.clone(),
            },
            MergeStrategy::MergeCommit,
            TreeId::from("unreconstructed-conflict-tree"),
            Some(ConflictInfo {
                hunks: vec![ConflictHunk {
                    file: "source.txt".into(),
                    start: 1,
                    end: 1,
                }],
            }),
            Seq(facts.observed_seq.0 + 1),
        );
        facts.ship_candidates.push(ship.clone());
        facts.candidate_touched_paths.insert(
            source.id.clone(),
            BTreeSet::from(["src/main.rs".to_owned()]),
        );
        let ship_surfaces = ship.surfaces(&source, facts.spec.content_digest()).surfaces;
        for (gate_id, criterion_id) in [
            ("integration", "AC-3"),
            ("conventions", "AC-4"),
            ("preflight-ci", "AC-5"),
        ] {
            let gate = facts
                .gates
                .iter()
                .find(|gate| gate.id.as_ref() == gate_id)
                .expect("ship gate in development fixture");
            let mut evidence = facts.evidence[0].clone();
            evidence.id =
                thala_domain::ids::EvidenceId::from(format!("wp10-r12-ship-gate-{gate_id}"));
            evidence.subject =
                thala_domain::evidence::EvidenceSubject::ShipCandidate(ship.id.clone());
            evidence.producer = thala_domain::evidence::EvidenceProducer::Gate {
                identity: gate.identity(),
            };
            evidence.criteria =
                std::collections::BTreeSet::from([thala_domain::ids::AcceptanceCriterionId::from(
                    criterion_id,
                )]);
            evidence.required_surfaces = gate
                .evidence_surfaces
                .iter()
                .filter_map(|surface| ship_surfaces.get(surface).map(|digest| (*surface, *digest)))
                .collect();
            evidence.verdict = thala_domain::evidence::EvidenceVerdict::Pass;
            facts.evidence.push(evidence);
        }
        let job = JobRef {
            job: JobId::from("wp10-r12-conflict-builder"),
            attempt: 1,
        };
        let resolution = Candidate::new(
            facts.claim.id.clone(),
            CandidateIdentity::Git {
                tree: TreeId::from("resolved-tree"),
                base: target_commit,
                work_diff: WorkDiffId::from("resolved-work-diff"),
            },
            facts.spec.version,
            Lineage {
                parent: Some(source.id.clone()),
                origin: CandidateOrigin::ConflictResolution {
                    from: source.id.clone(),
                    ship_candidate: ship.id.clone(),
                },
            },
            Some(
                AcceptanceRecord::new(
                    Some(job),
                    None,
                    Seq(facts.observed_seq.0 + 2),
                    CandidateChecks {
                        commit_exists: true,
                        lineage_ok: true,
                        within_allowed_scope: true,
                        branch_rules_ok: true,
                        terminal_collected: true,
                    },
                )
                .unwrap(),
            ),
        );
        let resolution_surfaces = resolution.surfaces(facts.spec.content_digest()).surfaces;
        let resolution_evidence = facts
            .evidence
            .iter()
            .filter(|evidence| {
                evidence.subject
                    == thala_domain::evidence::EvidenceSubject::Candidate(source.id.clone())
            })
            .enumerate()
            .map(|(index, evidence)| {
                let mut evidence = evidence.clone();
                evidence.id = thala_domain::ids::EvidenceId::from(format!(
                    "wp10-r12-resolution-evidence-{index}"
                ));
                evidence.subject =
                    thala_domain::evidence::EvidenceSubject::Candidate(resolution.id.clone());
                evidence.required_surfaces = resolution_surfaces.clone();
                evidence
            })
            .collect::<Vec<_>>();
        facts.evidence.extend(resolution_evidence);
        facts.candidates.push(resolution);

        let Derivation::Continue(step) = derive_core_step(&facts, &mut git, &[]) else {
            panic!("unverified conflict should ask for approval, not close");
        };
        assert!(
            step.actions().iter().any(|action| matches!(
                action,
                NextAction::AskMainAgent(Question::ConflictScopeNeedsApproval {
                    ship_candidate_id: id,
                    ..
                }) if id == &ship.id
            )),
            "unreconstructed conflict must fail closed to the main agent: {step:#?}"
        );
        assert!(
            step.diagnostics.iter().any(|diagnostic| matches!(
                diagnostic,
                thala_domain::next_step::Diagnostic::ResourcePolicy(message)
                    if message.contains("conflict preview reconstruction did not match")
            )),
            "the reason for conservative approval must be projected: {step:#?}"
        );
    }

    #[test]
    fn m3_wp10_r12_pending_ship_preview_with_rewritten_refs_and_gc_fails_then_derives() {
        use thala_domain::git_operation::{ExpectedResult, GitOperation};
        use thala_domain::ids::{OperationId, ShipCandidateId, TreeId};
        use thala_domain::ship_candidate::{MergeStrategy, TargetTip};
        use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

        let repository = tempfile::tempdir().expect("temporary Git repository");
        git_output(
            repository.path(),
            &["init", "--quiet", "--initial-branch=main"],
        );
        git_output(repository.path(), &["config", "user.name", "Core Test"]);
        git_output(
            repository.path(),
            &["config", "user.email", "core-test@example.invalid"],
        );
        std::fs::write(repository.path().join("conflict.txt"), "base\n").unwrap();
        git_output(repository.path(), &["add", "--all"]);
        git_output(repository.path(), &["commit", "--quiet", "-m", "base"]);
        let base = CommitId::from(git_output(repository.path(), &["rev-parse", "HEAD"]));
        git_output(repository.path(), &["checkout", "--quiet", "-b", "source"]);
        std::fs::write(repository.path().join("conflict.txt"), "source\n").unwrap();
        git_output(repository.path(), &["commit", "--quiet", "-am", "source"]);
        let source_commit = CommitId::from(git_output(repository.path(), &["rev-parse", "HEAD"]));
        let source_tree =
            TreeId::from(git_output(repository.path(), &["rev-parse", "HEAD^{tree}"]));
        git_output(repository.path(), &["checkout", "--quiet", "main"]);
        std::fs::write(repository.path().join("conflict.txt"), "target\n").unwrap();
        git_output(repository.path(), &["commit", "--quiet", "-am", "target"]);
        let target_commit = CommitId::from(git_output(repository.path(), &["rev-parse", "HEAD"]));
        let mut git = GitCli::open(repository.path()).expect("open GitCli");
        let (preview_tree, conflict) = git
            .form_ship_candidate_preview_with_conflicts(&source_commit, &target_commit)
            .expect("preview conflict before interruption");
        assert!(conflict.is_some());

        let mut facts = ClaimFactsBuilder::development_m2()
            .accepted_candidate(source_tree.as_ref(), base.as_ref())
            .build();
        facts.claim.target_branch = BranchName::from("main");
        facts.merge_queue.current_tip = target_commit.clone();
        let target_snapshot = facts.snapshots[&SnapshotKind::GitTargetTip].clone();
        let SnapshotBody::GitTargetTip(mut target_body) = target_snapshot.body else {
            panic!("fixture target-tip snapshot has Git target-tip data");
        };
        target_body.commit = target_commit.clone();
        facts.snapshots.insert(
            SnapshotKind::GitTargetTip,
            thala_domain::snapshot::Snapshot::new(
                SnapshotKind::GitTargetTip,
                target_snapshot.observed_seq,
                SnapshotBody::GitTargetTip(target_body),
            )
            .unwrap(),
        );
        let source_candidate = facts.candidates[0].clone();
        let operation = GitOperation {
            id: OperationId::from("wp10-r12-interrupted-ship-preview"),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::FormShipCandidate,
            expected_source: Some(source_commit.clone()),
            expected_target: Some(TargetTip {
                repo: facts.claim.repo.clone(),
                branch: facts.claim.target_branch.clone(),
                commit: target_commit.clone(),
            }),
            strategy: Some(MergeStrategy::MergeCommit),
            expected_result: Some(ExpectedResult::ResultTree(preview_tree)),
            ship_candidate: Some(ShipCandidateId::from("wp10-r12-interrupted-ship")),
            candidate: Some(source_candidate.id.clone()),
            child_candidate: None,
            requested_seq: Seq(facts.observed_seq.0 + 1),
            result: None,
        };
        let candidate_ref = format!(
            "refs/thala/candidates/{}/{}",
            facts.claim.id, source_candidate.id
        );
        let ship_ref = format!(
            "refs/thala/ship/{}/{}",
            facts.claim.id,
            operation.ship_candidate.as_ref().unwrap()
        );
        git_output(
            repository.path(),
            &["update-ref", &candidate_ref, source_commit.as_ref()],
        );
        git_output(
            repository.path(),
            &["update-ref", &ship_ref, source_commit.as_ref()],
        );
        let connection = thala_store::connection::open_in_memory().unwrap();
        write_claim_facts_fixture(&connection, &facts).unwrap();
        let requested_seq = next_facts_seq(&connection).unwrap();
        let mut operation = operation;
        operation.requested_seq = requested_seq;
        thala_store::write::insert_git_operation(&connection, &operation).unwrap();

        git_output(
            repository.path(),
            &["checkout", "--quiet", "--orphan", "replacement"],
        );
        std::fs::remove_file(repository.path().join("conflict.txt")).unwrap();
        std::fs::write(repository.path().join("replacement.txt"), "replacement\n").unwrap();
        git_output(repository.path(), &["add", "--all"]);
        git_output(
            repository.path(),
            &["commit", "--quiet", "-m", "replacement"],
        );
        let replacement = CommitId::from(git_output(repository.path(), &["rev-parse", "HEAD"]));
        git_output(
            repository.path(),
            &[
                "update-ref",
                "refs/heads/main",
                replacement.as_ref(),
                target_commit.as_ref(),
            ],
        );
        git_output(
            repository.path(),
            &["update-ref", &candidate_ref, replacement.as_ref()],
        );
        git_output(
            repository.path(),
            &["update-ref", &ship_ref, replacement.as_ref()],
        );
        git_output(
            repository.path(),
            &["update-ref", "-d", "refs/heads/source"],
        );
        git_output(repository.path(), &["checkout", "--quiet", "main"]);
        git_output(
            repository.path(),
            &["update-ref", "-d", "refs/heads/replacement"],
        );
        git_output(
            repository.path(),
            &["reflog", "expire", "--expire=now", "--all"],
        );
        git_output(repository.path(), &["gc", "--prune=now", "--quiet"]);
        assert!(!git.commit_object_exists(&source_commit).unwrap());
        assert!(!git.commit_object_exists(&target_commit).unwrap());

        let pending = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        let pending_operation = pending
            .git_operations
            .iter()
            .find(|operation| operation.id.as_ref() == "wp10-r12-interrupted-ship-preview")
            .expect("interrupted preview is present in claim facts");
        assert!(
            missing_ship_preview_input(&git, pending_operation)
                .unwrap()
                .is_some(),
            "missing source/target objects with rewritten refs are terminal"
        );
        assert!(pending_operation.result.is_none());
        assert_eq!(
            operation_ref_is_missing(&git, &pending, pending_operation).unwrap(),
            Some(true)
        );
        assert!(
            reconcile_pending_git_operations(&connection, &git, &pending).unwrap(),
            "pending operations: {:#?}",
            pending.git_operations
        );
        let reconciled =
            thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        let result = reconciled
            .git_operations
            .iter()
            .find(|operation| operation.id.as_ref() == "wp10-r12-interrupted-ship-preview")
            .expect("interrupted preview remains in claim facts");
        assert!(matches!(
            &result.result,
            Some(thala_domain::git_operation::GitOperationResult::Failed {
                failure: thala_domain::git_operation::GitOperationFailure::ProviderRejected {
                    code,
                    message,
                },
                ..
            }) if code == "core-preview-input-missing"
                && message.contains("source object")
                && message.contains("target object")
        ));
        assert!(
            matches!(
                derive_core_step(&reconciled, &mut git, &[]),
                Derivation::Continue(_)
            ),
            "failed preview reconciliation must leave Core able to derive this claim's next step"
        );
    }

    #[test]
    fn m3_wp10_r10_succeeded_candidate_ref_without_registration_is_repaired() {
        use thala_domain::candidate::CandidateIdentity;
        use thala_domain::git_operation::{ExpectedResult, GitOperation};
        use thala_domain::ids::OperationId;
        use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

        let repository = tempfile::tempdir().expect("temporary Git repository");
        git_output(repository.path(), &["init", "--quiet"]);
        git_output(repository.path(), &["config", "user.name", "Core Test"]);
        git_output(
            repository.path(),
            &["config", "user.email", "core-test@example.invalid"],
        );
        std::fs::write(repository.path().join("README.md"), "accepted source\n")
            .expect("write accepted source");
        git_output(repository.path(), &["add", "--all"]);
        git_output(
            repository.path(),
            &["commit", "--quiet", "-m", "accepted source"],
        );
        let source_commit = CommitId::from(git_output(repository.path(), &["rev-parse", "HEAD"]));
        let tree = thala_domain::ids::TreeId::from(git_output(
            repository.path(),
            &["rev-parse", "HEAD^{tree}"],
        ));
        let facts = ClaimFactsBuilder::development_m3()
            .accepted_candidate(tree.as_ref(), source_commit.as_ref())
            .build();
        let candidate = facts.candidates[0].clone();
        assert!(matches!(candidate.identity, CandidateIdentity::Git { .. }));
        let operation_id = OperationId::from("wp10-r10-old-succeeded-candidate-ref");
        let connection = thala_store::connection::open_in_memory().unwrap();
        write_claim_facts_fixture(&connection, &facts).expect("persist claim facts");
        let git = GitCli::open(repository.path()).expect("open GitCli");
        let reference = format!("refs/thala/candidates/{}/{}", facts.claim.id, candidate.id);
        git_output(
            repository.path(),
            &["update-ref", &reference, source_commit.as_ref()],
        );
        let intent = GitOperation {
            id: operation_id.clone(),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::CreateCandidateRef,
            expected_source: Some(source_commit),
            expected_target: None,
            strategy: None,
            expected_result: Some(ExpectedResult::ResultTree(tree)),
            ship_candidate: None,
            candidate: Some(candidate.id.clone()),
            child_candidate: None,
            requested_seq: next_facts_seq(&connection).unwrap(),
            result: None,
        };
        thala_store::write::insert_git_operation(&connection, &intent).unwrap();
        // Model an old installation where the immutable operation result was persisted before
        // candidate_refs became transactionally coupled to CreateCandidateRef.
        connection
            .execute(
                "UPDATE git_operations SET result_kind = 'succeeded', completed_seq = 10000
                 WHERE operation_id = ?1",
                [operation_id.as_ref()],
            )
            .unwrap();
        assert_eq!(
            connection
                .query_row(
                    "SELECT count(*) FROM candidate_refs WHERE created_by = ?1",
                    [operation_id.as_ref()],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap(),
            0
        );

        let persisted = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        assert!(
            reconcile_pending_git_operations(&connection, &git, &persisted).unwrap(),
            "Core must repair a matching ref registration from a prior successful result"
        );
        let (registered_ref, created_by): (String, String) = connection
            .query_row(
                "SELECT ref_name, created_by FROM candidate_refs WHERE candidate_id = ?1",
                [candidate.id.as_ref()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("the candidate ref is restored");
        assert_eq!(registered_ref, reference);
        assert_eq!(created_by, operation_id.as_ref());
        let repaired = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        assert!(
            !reconcile_pending_git_operations(&connection, &git, &repaired).unwrap(),
            "reconciling an already registered ref is idempotent"
        );
    }

    /// m3-wp10-r14-rulings (a): three observations inside the grace window must not expire the
    /// operation. Dropping the elapsed-time condition makes the first assertion below fail.
    #[test]
    fn m3_wp10_r14_missing_ref_grace_holds_until_window_elapses() {
        use thala_domain::git_operation::GitOperation;
        use thala_domain::ids::OperationId;

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("core-git-reconciliation.json");
        let operation = GitOperation {
            id: OperationId::from("wp10-r14-grace-elapsed"),
            claim: thala_domain::ids::ClaimId::from("claim-wp10-r14-grace"),
            kind: GitOperationKind::CreateCandidateRef,
            expected_source: Some(CommitId::from("expected-commit")),
            expected_target: None,
            strategy: None,
            expected_result: Some(ExpectedResult::ResultTree(thala_domain::ids::TreeId::from(
                "expected-tree",
            ))),
            ship_candidate: None,
            candidate: Some(thala_domain::ids::CandidateId::from("candidate")),
            child_candidate: None,
            requested_seq: Seq(10),
            result: None,
        };
        record_git_operation_requested(&path, &operation.id, 1_000).unwrap();

        // The third observation reaches the attempt threshold at 1_010, but 120 s have not elapsed.
        assert!(!missing_ref_grace_elapsed(&path, &operation, 1_010, 120).unwrap());
        assert!(!missing_ref_grace_elapsed(&path, &operation, 1_050, 120).unwrap());
        assert!(!missing_ref_grace_elapsed(&path, &operation, 1_120, 120).unwrap());
        let state = load_git_reconciliation_state(&path).unwrap();
        let entry = state.operations.get(operation.id.as_ref()).unwrap();
        assert_eq!(entry.missing_ref_attempts, 3);

        assert!(missing_ref_grace_elapsed(&path, &operation, 1_121, 120).unwrap());
    }

    #[test]
    fn m3_wp10_r10_missing_ref_reconciliation_persists_grace_and_attempts() {
        use thala_domain::git_operation::GitOperation;
        use thala_domain::ids::OperationId;
        use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("core-git-reconciliation.json");
        let operation = GitOperation {
            id: OperationId::from("wp10-r10-grace-window"),
            claim: thala_domain::ids::ClaimId::from("claim-wp10-r10-grace"),
            kind: GitOperationKind::CreateCandidateRef,
            expected_source: Some(CommitId::from("expected-commit")),
            expected_target: None,
            strategy: None,
            expected_result: Some(ExpectedResult::ResultTree(thala_domain::ids::TreeId::from(
                "expected-tree",
            ))),
            ship_candidate: None,
            candidate: Some(thala_domain::ids::CandidateId::from("candidate")),
            child_candidate: None,
            requested_seq: Seq(10),
            result: None,
        };
        record_git_operation_requested(&path, &operation.id, 1_000).unwrap();

        assert!(!missing_ref_grace_elapsed(&path, &operation, 1_120, 120).unwrap());
        assert!(!missing_ref_grace_elapsed(&path, &operation, 1_121, 120).unwrap());
        assert!(missing_ref_grace_elapsed(&path, &operation, 1_122, 120).unwrap());

        let state = load_git_reconciliation_state(&path).unwrap();
        let entry = state.operations.get(operation.id.as_ref()).unwrap();
        assert_eq!(entry.requested_at_unix, 1_000);
        assert_eq!(entry.missing_ref_attempts, 3);

        let repository = directory.path().join("git-repository");
        std::fs::create_dir_all(&repository).unwrap();
        git_output(&repository, &["init", "--quiet"]);
        git_output(&repository, &["config", "user.name", "Core Test"]);
        git_output(
            &repository,
            &["config", "user.email", "core-test@example.invalid"],
        );
        std::fs::write(repository.join("README.md"), "pending candidate\n").unwrap();
        git_output(&repository, &["add", "--all"]);
        git_output(&repository, &["commit", "--quiet", "-m", "candidate"]);
        let source_commit = CommitId::from(git_output(&repository, &["rev-parse", "HEAD"]));
        let tree =
            thala_domain::ids::TreeId::from(git_output(&repository, &["rev-parse", "HEAD^{tree}"]));
        let facts = ClaimFactsBuilder::development_m3()
            .accepted_candidate(tree.as_ref(), source_commit.as_ref())
            .build();
        let candidate = facts.candidates[0].clone();
        let connection = thala_store::connection::open_in_memory().unwrap();
        write_claim_facts_fixture(&connection, &facts).unwrap();
        let operation = GitOperation {
            id: OperationId::from("wp10-r10-real-pending-ref"),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::CreateCandidateRef,
            expected_source: Some(source_commit),
            expected_target: None,
            strategy: None,
            expected_result: Some(ExpectedResult::ResultTree(tree)),
            ship_candidate: None,
            candidate: Some(candidate.id),
            child_candidate: None,
            requested_seq: next_facts_seq(&connection).unwrap(),
            result: None,
        };
        let state_path = directory.path().join("real-pending-state.json");
        record_git_operation_requested(&state_path, &operation.id, 1_000).unwrap();
        thala_store::write::insert_git_operation(&connection, &operation).unwrap();
        let git = GitCli::open(&repository).unwrap();
        for now in [1_000, 1_120] {
            let pending =
                thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
            assert!(!reconcile_pending_git_operations_with_state(
                &connection,
                &git,
                &pending,
                Some(&state_path),
                now,
                120,
            )
            .unwrap());
            assert!(
                thala_store::facts::load_claim_facts(&connection, &facts.claim.id)
                    .unwrap()
                    .git_operations[0]
                    .result
                    .is_none()
            );
        }
        let pending = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        assert!(reconcile_pending_git_operations_with_state(
            &connection,
            &git,
            &pending,
            Some(&state_path),
            1_121,
            120,
        )
        .unwrap());
        let failed = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        assert!(matches!(
            failed.git_operations[0].result,
            Some(thala_domain::git_operation::GitOperationResult::Failed {
                failure: thala_domain::git_operation::GitOperationFailure::ProviderRejected {
                    ref code,
                    ..
                },
                ..
            }) if code == "core-ref-not-observed"
        ));
    }

    #[test]
    fn m3_wp10_r10_ship_candidate_facts_follow_successful_operation_result() {
        use thala_domain::git_operation::{ExpectedResult, GitOperation, GitOperationResult};
        use thala_domain::ship_candidate::{MergeStrategy, ShipCandidate, TargetTip};
        use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

        let repository = tempfile::tempdir().expect("temporary Git repository");
        git_output(repository.path(), &["init", "--quiet"]);
        git_output(repository.path(), &["config", "user.name", "Core Test"]);
        git_output(
            repository.path(),
            &["config", "user.email", "core-test@example.invalid"],
        );
        std::fs::write(repository.path().join("README.md"), "accepted source\n")
            .expect("write accepted source");
        git_output(repository.path(), &["add", "--all"]);
        git_output(
            repository.path(),
            &["commit", "--quiet", "-m", "accepted source"],
        );
        let source_commit = CommitId::from(git_output(repository.path(), &["rev-parse", "HEAD"]));
        let tree = thala_domain::ids::TreeId::from(git_output(
            repository.path(),
            &["rev-parse", "HEAD^{tree}"],
        ));
        let facts = ClaimFactsBuilder::development_m3()
            .accepted_candidate(tree.as_ref(), source_commit.as_ref())
            .build();
        let source = facts.candidates[0].clone();
        let connection = thala_store::connection::open_in_memory().unwrap();
        write_claim_facts_fixture(&connection, &facts).expect("persist source candidate");
        let requested_seq = next_facts_seq(&connection).unwrap();
        let target = TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: source_commit.clone(),
        };
        let ship = ShipCandidate::new(
            facts.claim.id.clone(),
            source.id.clone(),
            target.clone(),
            MergeStrategy::MergeCommit,
            tree.clone(),
            None,
            requested_seq,
        );
        let operation = GitOperation {
            id: thala_domain::ids::OperationId::from("wp10-r10-ship-intent-boundary"),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::FormShipCandidate,
            expected_source: Some(source_commit),
            expected_target: Some(target),
            strategy: Some(MergeStrategy::MergeCommit),
            expected_result: Some(ExpectedResult::ResultTree(tree)),
            ship_candidate: Some(ship.id.clone()),
            candidate: Some(source.id),
            child_candidate: None,
            requested_seq,
            result: None,
        };
        thala_store::write::insert_git_operation(&connection, &operation).unwrap();
        let request_ship_id: Option<String> = connection
            .query_row(
                "SELECT ship_candidate_id FROM git_operations WHERE operation_id = ?1",
                [operation.id.as_ref()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            request_ship_id, None,
            "the frozen immediate FK cannot reference an unformed fact"
        );
        let pending_facts =
            thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        assert_eq!(
            pending_facts.git_operations[0].ship_candidate,
            Some(ship.id.clone())
        );
        assert!(
            pending_facts.ship_candidates.is_empty(),
            "an intent alone must not publish an active ShipCandidate"
        );
        let rejected_result = GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: Some(thala_domain::ids::ShipCandidateId::from(
                "not-the-requested-ship-candidate",
            )),
            pr_number: None,
            resync: None,
            archive: None,
            completed_seq: Seq(requested_seq.0 + 1),
        };
        assert!(
            thala_store::write::record_git_operation_result_with_ship_candidate(
                &connection,
                &operation.id,
                &rejected_result,
                Some(&ship),
            )
            .is_err()
        );
        let after_rejected =
            thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        assert!(after_rejected.ship_candidates.is_empty());
        assert!(after_rejected.git_operations[0].result.is_none());

        thala_store::write::record_git_operation_result_with_ship_candidate(
            &connection,
            &operation.id,
            &GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: Some(ship.id.clone()),
                pr_number: None,
                resync: None,
                archive: None,
                completed_seq: Seq(requested_seq.0 + 1),
            },
            Some(&ship),
        )
        .unwrap();
        let persisted = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        assert_eq!(persisted.ship_candidates, vec![ship]);
        assert!(matches!(
            persisted.git_operations[0].result,
            Some(GitOperationResult::Succeeded {
                ship_candidate: Some(_),
                ..
            })
        ));
    }

    #[test]
    fn m3_wp10_r10_reconcile_mismatched_ship_ref_records_failure_without_ship_facts() {
        use thala_domain::git_operation::{ExpectedResult, GitOperation, GitOperationResult};
        use thala_domain::ship_candidate::{MergeStrategy, ShipCandidate, TargetTip};
        use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

        let repository = tempfile::tempdir().expect("temporary Git repository");
        git_output(repository.path(), &["init", "--quiet"]);
        git_output(repository.path(), &["config", "user.name", "Core Test"]);
        git_output(
            repository.path(),
            &["config", "user.email", "core-test@example.invalid"],
        );
        std::fs::write(repository.path().join("README.md"), "expected source\n")
            .expect("write source commit");
        git_output(repository.path(), &["add", "--all"]);
        git_output(repository.path(), &["commit", "--quiet", "-m", "source"]);
        let source_commit = CommitId::from(git_output(repository.path(), &["rev-parse", "HEAD"]));
        let source_tree = thala_domain::ids::TreeId::from(git_output(
            repository.path(),
            &["rev-parse", "HEAD^{tree}"],
        ));
        std::fs::write(repository.path().join("README.md"), "wrong ship ref\n")
            .expect("write mismatching ship commit");
        git_output(
            repository.path(),
            &["commit", "--quiet", "-am", "wrong ship ref"],
        );
        let wrong_commit = CommitId::from(git_output(repository.path(), &["rev-parse", "HEAD"]));

        let facts = ClaimFactsBuilder::development_m3()
            .accepted_candidate(source_tree.as_ref(), source_commit.as_ref())
            .build();
        let source = facts.candidates[0].clone();
        let target = TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: source_commit.clone(),
        };
        let requested_seq = Seq(30_100);
        let ship = ShipCandidate::new(
            facts.claim.id.clone(),
            source.id.clone(),
            target.clone(),
            MergeStrategy::MergeCommit,
            source_tree.clone(),
            None,
            requested_seq,
        );
        let operation = GitOperation {
            id: thala_domain::ids::OperationId::from("wp10-r10-ship-mismatch"),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::FormShipCandidate,
            expected_source: Some(source_commit),
            expected_target: Some(target),
            strategy: Some(MergeStrategy::MergeCommit),
            expected_result: Some(ExpectedResult::ResultTree(source_tree)),
            ship_candidate: Some(ship.id.clone()),
            candidate: Some(source.id),
            child_candidate: None,
            requested_seq,
            result: None,
        };
        let ship_ref = format!("refs/thala/ship/{}/{}", facts.claim.id, ship.id);
        git_output(
            repository.path(),
            &["update-ref", &ship_ref, wrong_commit.as_ref()],
        );
        let connection = thala_store::connection::open_in_memory().unwrap();
        write_claim_facts_fixture(&connection, &facts).expect("persist source facts");
        thala_store::write::insert_git_operation(&connection, &operation)
            .expect("persist pending ship operation");
        let git = GitCli::open(repository.path()).expect("open GitCli");
        let pending = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        assert!(reconcile_pending_git_operations(&connection, &git, &pending).unwrap());

        let persisted = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        assert!(persisted.ship_candidates.is_empty());
        assert!(matches!(
            &persisted.git_operations[0].result,
            Some(GitOperationResult::Failed {
                failure: thala_domain::git_operation::GitOperationFailure::ProviderRejected {
                    code,
                    message,
                },
                ..
            }) if code == "core-ref-content-mismatch"
                && message.contains(wrong_commit.as_ref())
        ));
    }

    #[test]
    fn m3_wp10_r10_form_ship_conflict_is_persisted_and_derives_a_next_action() {
        use thala_domain::candidate::CandidateIdentity;
        use thala_domain::git_operation::{
            ExpectedResult, GitOperationFailure, GitOperationResult,
        };
        use thala_domain::ids::TreeId;
        use thala_domain::next_step::GitOperationIntent;
        use thala_domain::ship_candidate::{MergeStrategy, TargetTip};
        use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

        let repository = tempfile::tempdir().expect("temporary Git repository");
        git_output(
            repository.path(),
            &["init", "--quiet", "--initial-branch=main"],
        );
        git_output(repository.path(), &["config", "user.name", "Core Test"]);
        git_output(
            repository.path(),
            &["config", "user.email", "core-test@example.invalid"],
        );
        std::fs::write(repository.path().join("conflict.txt"), "base\n")
            .expect("write common base");
        git_output(repository.path(), &["add", "--all"]);
        git_output(repository.path(), &["commit", "--quiet", "-m", "base"]);
        git_output(repository.path(), &["checkout", "--quiet", "-b", "source"]);
        std::fs::write(repository.path().join("conflict.txt"), "source version\n")
            .expect("write source change");
        git_output(repository.path(), &["commit", "--quiet", "-am", "source"]);
        let source_commit = CommitId::from(git_output(repository.path(), &["rev-parse", "HEAD"]));
        let source_tree =
            TreeId::from(git_output(repository.path(), &["rev-parse", "HEAD^{tree}"]));
        git_output(repository.path(), &["checkout", "--quiet", "main"]);
        std::fs::write(repository.path().join("conflict.txt"), "target version\n")
            .expect("write target change");
        git_output(repository.path(), &["commit", "--quiet", "-am", "target"]);
        let target_commit = CommitId::from(git_output(repository.path(), &["rev-parse", "HEAD"]));

        let mut git = GitCli::open(repository.path()).expect("open GitCli");
        let mut facts = ClaimFactsBuilder::development_m2()
            .accepted_candidate(source_tree.as_ref(), source_commit.as_ref())
            .build();
        facts
            .plan
            .as_mut()
            .expect("development fixture plan")
            .stages
            .iter_mut()
            .find(|stage| stage.id.as_ref() == "build")
            .expect("development builder stage")
            .inputs
            .push(thala_domain::plan::StageInput::ShipCandidate);
        for budget in &mut facts.budgets {
            budget.limit = thala_domain::budget::Units(1_000);
        }
        facts.budgets.push(
            thala_domain::budget::Budget::new(
                thala_domain::ids::BudgetId::from("wp10-conflict-builder-budget"),
                thala_domain::budget::BudgetScope::Claim,
                thala_domain::budget::BudgetOwner::Claim(facts.claim.id.clone()),
                thala_domain::budget::Units(1_000),
            )
            .expect("conflict builder has its own fixture budget"),
        );
        facts.claim.target_branch = BranchName::from("main");
        facts.merge_queue.current_tip = target_commit.clone();
        facts.merge_queue.position = Some(0);
        facts.merge_queue.is_head = true;
        facts.merge_queue.ahead.clear();
        facts
            .gate_sources
            .values_mut()
            .for_each(|source| *source = target_commit.clone());
        let target_snapshot = facts
            .snapshots
            .get(&SnapshotKind::GitTargetTip)
            .expect("fixture target-tip snapshot")
            .clone();
        let SnapshotBody::GitTargetTip(mut target_body) = target_snapshot.body else {
            panic!("fixture has a Git target-tip body");
        };
        target_body.commit = target_commit.clone();
        facts.snapshots.insert(
            SnapshotKind::GitTargetTip,
            thala_domain::snapshot::Snapshot::new(
                SnapshotKind::GitTargetTip,
                target_snapshot.observed_seq,
                SnapshotBody::GitTargetTip(target_body),
            )
            .expect("target snapshot matches its kind"),
        );
        facts
            .authorization
            .allowed_git_operations
            .insert(GitOperationKind::FormShipCandidate);
        assert!(matches!(
            facts.candidates[0].identity,
            CandidateIdentity::Git { .. }
        ));
        let source = facts.candidates[0].clone();
        let connection = thala_store::connection::open_in_memory().unwrap();
        write_claim_facts_fixture(&connection, &facts).expect("persist source facts");
        let intent = GitOperationIntent::FormShipCandidate {
            source: source.id.clone(),
            source_commit: source_commit.clone(),
            target: TargetTip {
                repo: facts.claim.repo.clone(),
                branch: facts.claim.target_branch.clone(),
                commit: target_commit.clone(),
            },
            strategy: MergeStrategy::MergeCommit,
        };

        run_git_operation(&connection, &mut git, &facts, &intent)
            .expect("Core persists the definitive conflict result");

        let mut persisted =
            thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        let operation = persisted
            .git_operations
            .iter()
            .find(|operation| operation.kind == GitOperationKind::FormShipCandidate)
            .expect("conflicted preview leaves a durable operation result");
        let expected_tree = match operation.expected_result.as_ref() {
            Some(ExpectedResult::ResultTree(tree)) => tree.clone(),
            other => panic!("conflict intent must retain its preview tree: {other:?}"),
        };
        assert!(matches!(
            operation.result,
            Some(GitOperationResult::Failed {
                failure: GitOperationFailure::Conflict,
                ..
            })
        ));
        let ship = persisted
            .ship_candidates
            .iter()
            .find(|ship| ship.source == facts.candidates[0].id)
            .expect("conflict facts are stored as an M2 ShipCandidate")
            .clone();
        assert_eq!(ship.result_tree, expected_tree);
        let conflict = ship
            .conflict
            .as_ref()
            .expect("ShipCandidate records conflicts");
        assert!(conflict
            .hunks
            .iter()
            .any(|hunk| hunk.file == "conflict.txt" && hunk.start > 0 && hunk.end >= hunk.start));
        let ship_ref = format!("refs/thala/ship/{}/{}", facts.claim.id, ship.id);
        assert_eq!(
            git.resolve_ref(&ship_ref)
                .expect("read conflict checkout ref"),
            Some(source_commit.clone()),
            "the conflict builder checkout ref points at the source candidate"
        );

        let source_candidate = persisted
            .candidates
            .iter()
            .find(|candidate| candidate.id == ship.source)
            .expect("ship candidate source exists")
            .clone();
        persisted.candidate_touched_paths.insert(
            source_candidate.id.clone(),
            BTreeSet::from(["src/main.rs".to_owned()]),
        );
        let spec_digest = persisted
            .latest_spec
            .as_ref()
            .unwrap_or(&persisted.spec)
            .content_digest();
        let surfaces = ship.surfaces(&source_candidate, spec_digest).surfaces;
        for (gate_id, criterion_id) in [
            ("integration", "AC-3"),
            ("conventions", "AC-4"),
            ("preflight-ci", "AC-5"),
        ] {
            let gate = persisted
                .gates
                .iter()
                .find(|gate| gate.id.as_ref() == gate_id)
                .expect("ship gate definition");
            let required_surfaces = gate
                .evidence_surfaces
                .iter()
                .map(|surface| {
                    (
                        *surface,
                        *surfaces.get(surface).expect("ship surface is available"),
                    )
                })
                .collect();
            let mut evidence = persisted.evidence[0].clone();
            evidence.id = thala_domain::ids::EvidenceId::from(format!("ship-gate-{gate_id}"));
            evidence.subject =
                thala_domain::evidence::EvidenceSubject::ShipCandidate(ship.id.clone());
            evidence.producer = thala_domain::evidence::EvidenceProducer::Gate {
                identity: gate.identity(),
            };
            evidence.origin = thala_domain::job::JobRef {
                job: JobId::from("ship-gate-fixture"),
                attempt: 1,
            };
            evidence.criteria =
                BTreeSet::from([thala_domain::ids::AcceptanceCriterionId::from(criterion_id)]);
            evidence.required_surfaces = required_surfaces;
            evidence.verdict = thala_domain::evidence::EvidenceVerdict::Pass;
            evidence.accepted = true;
            persisted.evidence.push(evidence);
        }

        let tables = crate::agents::load_harness_command_tables(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness"
        ))
        .expect("load harness command tables");
        let Derivation::Continue(step) = derive_core_step(&persisted, &mut git, &tables) else {
            panic!("conflicted claim remains open");
        };
        assert!(
            step.actions().iter().any(|action| matches!(
                action,
                NextAction::ReadyJob(ready)
                    if ready.input.ship_candidate_input.as_ref() == Some(&ship.id)
            )),
            "the conflict action must reach an actual ship-candidate builder checkout: {step:#?}"
        );
        let conflict_builder = step
            .actions()
            .iter()
            .find_map(|action| match action {
                NextAction::ReadyJob(ready)
                    if ready.input.ship_candidate_input.as_ref() == Some(&ship.id) =>
                {
                    Some(ready)
                }
                _ => None,
            })
            .expect("conflict builder action");
        assert_eq!(
            conflict_builder.input.expected_build,
            Some(thala_domain::ids::BuildId::of_integration_tree(
                &source_tree
            )),
            "a conflict builder checks out the source candidate commit tree"
        );
        assert!(
            !step.actions().is_empty(),
            "M2 derives a concrete next action"
        );

        let requested_seq = next_facts_seq(&connection).unwrap();
        let (_, reconcile_conflict) = git
            .form_ship_candidate_preview_with_conflicts(&source_commit, &target_commit)
            .expect("redo the conflict preview for the simulated crash");
        let reconcile_ship = ShipCandidate::new(
            facts.claim.id.clone(),
            source.id.clone(),
            TargetTip {
                repo: facts.claim.repo.clone(),
                branch: facts.claim.target_branch.clone(),
                commit: target_commit.clone(),
            },
            MergeStrategy::MergeCommit,
            expected_tree.clone(),
            reconcile_conflict,
            requested_seq,
        )
        .id;
        let pending = GitOperation {
            id: OperationId::from("form-conflict-ship-reconcile"),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::FormShipCandidate,
            expected_source: Some(source_commit.clone()),
            expected_target: Some(TargetTip {
                repo: facts.claim.repo.clone(),
                branch: facts.claim.target_branch.clone(),
                commit: target_commit.clone(),
            }),
            strategy: Some(MergeStrategy::MergeCommit),
            expected_result: Some(ExpectedResult::ResultTree(expected_tree.clone())),
            ship_candidate: Some(reconcile_ship.clone()),
            candidate: Some(source.id.clone()),
            child_candidate: None,
            requested_seq,
            result: None,
        };
        thala_store::write::insert_git_operation(&connection, &pending)
            .expect("persist intent before the simulated crash boundary");
        let reconcile_ref = format!("refs/thala/ship/{}/{}", facts.claim.id, reconcile_ship);
        git_output(
            repository.path(),
            &["update-ref", &reconcile_ref, source_commit.as_ref()],
        );
        let before_reconcile =
            thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        assert!(reconcile_pending_git_operations(&connection, &git, &before_reconcile).unwrap());
        let after_reconcile =
            thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        let reconciled = after_reconcile
            .git_operations
            .iter()
            .find(|operation| operation.id == pending.id)
            .expect("pending conflict operation remains addressable");
        assert!(
            matches!(
                reconciled.result,
                Some(GitOperationResult::Failed {
                    failure: GitOperationFailure::Conflict,
                    ..
                })
            ),
            "reconciliation redoes the preview and records Conflict instead of invalid-intent"
        );
        assert!(after_reconcile
            .ship_candidates
            .iter()
            .any(|candidate| candidate.id == reconcile_ship && candidate.conflict.is_some()));
    }

    fn git_output(directory: &std::path::Path, arguments: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(directory)
            .args(arguments)
            .output()
            .expect("git executable is available");
        assert!(
            output.status.success(),
            "git {arguments:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .expect("git output is UTF-8")
            .trim()
            .to_owned()
    }

    #[test]
    fn c6_invalid_snapshot_error_identifies_only_a_concrete_snapshot_id() {
        let id = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        assert_eq!(
            snapshot_id_from_invalid_data(&format!("snapshot {id} 無法載入：bad JSON")),
            Some(id.to_owned())
        );
        assert_eq!(
            snapshot_id_from_invalid_data("snapshot id 不符合 body"),
            None
        );
        assert_eq!(
            snapshot_id_from_invalid_data("facts row is malformed"),
            None
        );
    }

    #[test]
    fn c6_facts_load_failure_projection_is_nonempty_and_blocked() {
        let view = facts_unavailable_projection(
            thala_domain::ids::ClaimId::from("claim-facts-unavailable"),
            Seq(17),
            1_800_000_000,
        );

        assert_eq!(view.facts_seq, Seq(17));
        assert_eq!(view.rendered.actions.len(), 1);
        assert_eq!(view.rendered.actions[0], "目前受阻：目前找不到合法的下一步");
        assert!(view.questions.is_empty());
    }

    fn unavailable(harness: &str, model: &str) -> thala_domain::resource::SubscriptionAvailability {
        thala_domain::resource::SubscriptionAvailability {
            subscription: harness.to_owned(),
            agent_model: AgentModel {
                harness: harness.to_owned(),
                model: model.to_owned(),
            },
            weekly_remaining_pct: Some(50),
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: None,
            credential_ok: false,
            cli_present: true,
            weekly_reset_unix: None,
            five_hour_reset_unix: None,
            observed_unix: None,
            valid_until_unix: None,
            weekly_observed_unix: None,
            five_hour_observed_unix: None,
        }
    }

    #[test]
    fn s17_2_empty_subscription_candidates_enter_api_lane_with_guards_after_pi_discovery() {
        use thala_domain::agent::SkillSupport;
        use thala_domain::authorization::ApiFallback;
        for (policy, limit, allowed) in [
            (ApiFallback::Forbidden, 1000, false),
            (ApiFallback::AllowedAfterSubscriptions, 0, false),
            (ApiFallback::AllowedAfterSubscriptions, 1000, true),
        ] {
            let (connection, persisted, config, pi) = core_api_fixture("pi-discovery", 100, limit);
            let codex = thala_testkit::builders::builder_model();
            let discoveries = [
                (HarnessKind::Codex, codex.clone(), LoginState::LoggedOut),
                (
                    HarnessKind::Pi,
                    pi.agent_model.clone(),
                    LoginState::LoggedIn,
                ),
            ]
            .into_iter()
            .map(|(harness, model, login)| DiscoveryRecord {
                harness,
                unavailable_reason: None,
                cli_present: true,
                version: Some("fixture".into()),
                available_models: vec![model.model],
                login,
                quota_readable: false,
                skill_support: SkillSupport::Unknown,
                signals: BTreeSet::new(),
                observed_unix: 1000,
                login_failure_valid_until_unix: None,
            })
            .collect();
            thala_store::write::persist_discovery_batch(
                &connection,
                &SnapshotBody::AgentCapability {
                    available: vec![codex.clone(), pi.agent_model.clone()],
                    discovered: discoveries,
                },
                None,
                1000,
            )
            .unwrap();
            let mut facts = load_claim_facts_for_tick(
                &connection,
                &persisted.claim.id,
                "runtime",
                1001,
                &config,
            )
            .unwrap();
            facts.authorization.allowed_agent_models = vec![codex, pi.agent_model.clone()];
            facts.authorization.api_fallback = policy;
            assert!(facts
                .resources
                .subscriptions
                .iter()
                .all(|sub| sub.agent_model.harness != "pi"));
            let (discovered, _) =
                thala_store::facts::load_runtime_agent_observations(&connection).unwrap();
            assert!(discovered
                .iter()
                .any(|record| record.harness == HarnessKind::Pi));
            assert!(thala_store::facts::load_runtime_status(&connection, 1001)
                .unwrap()
                .agents
                .iter()
                .any(|agent| agent
                    .discovery
                    .as_ref()
                    .is_some_and(|record| record.harness == HarnessKind::Pi)));
            let git = thala_testkit::builders::facts_git_for_test(&facts);
            let Derivation::Continue(step) =
                thala_domain::next_step::derive_next_step(&facts, &git, &DeterministicFallback)
            else {
                panic!("open claim")
            };
            let ready: Vec<_> = step
                .actions()
                .iter()
                .filter_map(|action| match action {
                    NextAction::ReadyJob(ready) => Some(ready),
                    _ => None,
                })
                .collect();
            assert_eq!(!ready.is_empty(), allowed, "{policy:?}: {step:?}");
            for ready in ready {
                assert_eq!(ready.agent_model, pi.agent_model);
            }
        }
    }

    /// WP11 接線：discovery 的 copilot 記錄（含 owner_disabled）與 harvest 寫入的限流冷卻，
    /// 經 Core 載入 facts 後決定 next_step 實際選到哪個 harness。
    #[test]
    fn wp11_copilot_discovery_and_cooldown_drive_next_step_selection() {
        use thala_domain::agent::{SkillSupport, UnavailableReasonKind};
        use thala_domain::resource::SubscriptionAvailability;

        let (connection, persisted, config, _pi) = core_api_fixture("copilot-chain", 100, 0);
        let codex = thala_testkit::builders::builder_model();
        let copilot = AgentModel {
            harness: "copilot".into(),
            model: "mai-code-1.1-flash".into(),
        };
        let record =
            |harness: HarnessKind, model: &AgentModel, owner_disabled: bool| DiscoveryRecord {
                harness,
                unavailable_reason: owner_disabled.then_some(UnavailableReasonKind::OwnerDisabled),
                cli_present: true,
                version: Some("fixture".into()),
                available_models: if owner_disabled {
                    Vec::new()
                } else {
                    vec![model.model.clone()]
                },
                login: LoginState::LoggedIn,
                quota_readable: false,
                skill_support: SkillSupport::Unknown,
                signals: BTreeSet::new(),
                observed_unix: 1000,
                login_failure_valid_until_unix: None,
            };
        let persist = |owner_disabled: bool, quota: Option<&SubscriptionAvailability>| {
            let discovered = vec![
                record(HarnessKind::Codex, &codex, false),
                record(HarnessKind::Copilot, &copilot, owner_disabled),
            ];
            let available = discovered
                .iter()
                .flat_map(|record| {
                    record.available_models.iter().map(|model| AgentModel {
                        harness: match record.harness {
                            HarnessKind::Copilot => "copilot".into(),
                            _ => "codex".into(),
                        },
                        model: model.clone(),
                    })
                })
                .collect();
            thala_store::write::persist_discovery_batch(
                &connection,
                &SnapshotBody::AgentCapability {
                    available,
                    discovered,
                },
                quota,
                1000,
            )
            .unwrap();
        };
        let ready_models = |allowed: Vec<AgentModel>| -> Vec<AgentModel> {
            let mut facts = load_claim_facts_for_tick(
                &connection,
                &persisted.claim.id,
                "runtime",
                1001,
                &config,
            )
            .unwrap();
            facts.authorization.allowed_agent_models = allowed;
            let git = thala_testkit::builders::facts_git_for_test(&facts);
            let Derivation::Continue(step) =
                thala_domain::next_step::derive_next_step(&facts, &git, &DeterministicFallback)
            else {
                panic!("open claim")
            };
            step.actions()
                .iter()
                .filter_map(|action| match action {
                    NextAction::ReadyJob(ready) => Some(ready.agent_model.clone()),
                    _ => None,
                })
                .collect()
        };

        // owner_disabled：discovery 記錄含不可用原因，且不列入可用模型。
        persist(true, None);
        let discovered = thala_store::facts::load_runtime_agent_observations(&connection)
            .unwrap()
            .0;
        assert!(discovered
            .iter()
            .any(|record| record.harness == HarnessKind::Copilot
                && record.unavailable_reason == Some(UnavailableReasonKind::OwnerDisabled)));
        // 已知缺口（回報 spec_gaps）：owner_disabled 目前只清空 available 與擋 discovery 的
        // eligible 判斷，next_step 與 launch recheck 尚未讀 unavailable_reason，故此處不斷言選模。
        assert!(discovered
            .iter()
            .any(|record| record.harness == HarnessKind::Copilot
                && record.available_models.is_empty()));

        // 可用：只授權 copilot 時 next_step 選到 copilot。
        persist(false, None);
        assert_eq!(ready_models(vec![copilot.clone()]), vec![copilot.clone()]);

        // 429 逾時後 harvest 寫入的冷卻：copilot 不再被選，下一 tick 改選 codex。
        let cooled = SubscriptionAvailability {
            subscription: "copilot".into(),
            agent_model: copilot.clone(),
            weekly_remaining_pct: None,
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: Some(3600),
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: None,
            five_hour_reset_unix: None,
            observed_unix: Some(1000),
            valid_until_unix: Some(4600),
            weekly_observed_unix: None,
            five_hour_observed_unix: None,
        };
        persist(false, Some(&cooled));
        assert!(ready_models(vec![copilot.clone()]).is_empty());
        // 已知缺口（回報 spec_gaps）：next_step 以授權清單第一個模型為候選，冷卻中的 copilot
        // 排第一時整體等待（Waiting RateLimitRetryAfter），不會自動改選 codex；
        // 改選屬 domain next_step 的選模段（WP12），WP11 無授權修改。
        assert_eq!(ready_models(vec![codex.clone()]), vec![codex]);
    }

    #[test]
    fn s17_2_pi_unavailable_blocks_before_reserving() {
        use thala_domain::agent::SkillSupport;
        use thala_domain::authorization::ApiFallback;
        for case in ["logged_out", "missing_cli", "invalid_profile"] {
            let (connection, persisted, mut config, pi) = core_api_fixture(case, 100, 1000);
            let codex = thala_testkit::builders::builder_model();
            // An older successful discovery must not mask the newest failure.
            for failed in [false, true] {
                let discovered = [
                    (HarnessKind::Codex, codex.clone()),
                    (HarnessKind::Pi, pi.agent_model.clone()),
                ]
                .into_iter()
                .map(|(harness, model)| DiscoveryRecord {
                    harness,
                    unavailable_reason: None,
                    cli_present: !(failed && harness == HarnessKind::Pi && case == "missing_cli"),
                    version: Some("fixture".into()),
                    available_models: vec![model.model],
                    login: if harness == HarnessKind::Codex || (failed && case == "logged_out") {
                        LoginState::LoggedOut
                    } else {
                        LoginState::LoggedIn
                    },
                    quota_readable: false,
                    skill_support: SkillSupport::Unknown,
                    signals: BTreeSet::new(),
                    observed_unix: if failed { 2000 } else { 1000 },
                    login_failure_valid_until_unix: None,
                })
                .collect();
                thala_store::write::persist_discovery_batch(
                    &connection,
                    &SnapshotBody::AgentCapability {
                        available: vec![codex.clone(), pi.agent_model.clone()],
                        discovered,
                    },
                    None,
                    if failed { 2000 } else { 1000 },
                )
                .unwrap();
            }
            if case == "invalid_profile" {
                config.api_profiles[0].models.clear();
            }
            let mut facts = load_claim_facts_for_tick(
                &connection,
                &persisted.claim.id,
                "runtime",
                2000,
                &config,
            )
            .unwrap();
            facts.authorization.allowed_agent_models = vec![codex, pi.agent_model.clone()];
            facts.authorization.api_fallback = ApiFallback::AllowedAfterSubscriptions;
            assert!(facts
                .resources
                .subscriptions
                .iter()
                .all(|sub| sub.agent_model.harness != "pi"));
            let git = thala_testkit::builders::facts_git_for_test(&facts);
            let Derivation::Continue(mut step) =
                thala_domain::next_step::derive_next_step(&facts, &git, &DeterministicFallback)
            else {
                panic!("open claim")
            };
            let traces = std::mem::take(&mut step.selection_traces);
            fallback::apply_selection(&mut step, traces, &config, &connection).unwrap();
            let view =
                thala_domain::projection::derived_view_for(&step, &facts, &facts.workflow, 2000);
            thala_store::write::persist_derived_view(&connection, &view).unwrap();
            for action in step.actions() {
                if let NextAction::ReadyJob(ready) = action {
                    dispatch_ready_with_trace(
                        &connection,
                        &config,
                        &facts,
                        ready,
                        2000,
                        step.selection_traces.get(&ready.stage),
                        Some(&view),
                    )
                    .unwrap();
                }
            }
            assert!(
                step.actions().iter().any(|action| matches!(
                    action,
                    NextAction::Blocked {
                        reason: BlockedReason::NoEligibleAgentModel
                    }
                )),
                "{case}: {step:?}"
            );
            let trace = step.selection_traces.values().next().unwrap();
            assert_eq!(trace.refusal.as_deref(), Some("pi 不可用"), "{case}");
            assert!(trace.selected.is_none());
            assert!(!trace.entered_api);
            let counts: (i64, i64, i64, i64) = connection.query_row("SELECT (SELECT count(*) FROM jobs), (SELECT count(*) FROM budget_ledger WHERE kind='reserve'), (SELECT count(*) FROM job_api_reservations), (SELECT count(*) FROM subscription_reservations)", [], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?))).unwrap();
            assert_eq!(counts, (0, 0, 0, 0), "{case}");
        }
    }

    #[test]
    fn s17_2_configured_quota_ttl_survives_reload_and_dispatch() {
        use thala_domain::resource::{
            merge_quota_windows, QuotaSourceKind, QuotaWindowKind, QuotaWindowRecord,
        };
        for (ttl, now, remaining, expected_jobs) in
            [(3600, 5000, None, 1), (50000, 30000, Some(65), 0)]
        {
            let (connection, persisted, mut config, mut ready) =
                core_api_fixture("quota-ttl", 100, 1000);
            config.weekly_quota_ttl_secs = ttl;
            config
                .quota_reservation_pct
                .insert(thala_domain::persona::Persona::Builder, 60);
            ready.agent_model = thala_testkit::builders::builder_model();
            let mut previous = unavailable(&ready.agent_model.harness, &ready.agent_model.model);
            previous.credential_ok = true;
            let quota = merge_quota_windows(
                &previous,
                &[QuotaWindowRecord {
                    window: QuotaWindowKind::Weekly,
                    used_pct: Some(35),
                    resets_at_unix: Some(100000),
                    source: QuotaSourceKind::RealJobEvent,
                    observed_unix: 1000,
                }],
                1000,
                config.weekly_quota_ttl_secs,
            );
            assert_eq!(quota.valid_until_unix, Some(1000 + ttl));
            thala_store::write::insert_snapshot(
                &connection,
                &thala_domain::snapshot::Snapshot::new(
                    SnapshotKind::Quota,
                    Seq(1000),
                    SnapshotBody::Quota(quota),
                )
                .unwrap(),
            )
            .unwrap();
            let facts = load_claim_facts_for_tick(
                &connection,
                &persisted.claim.id,
                "runtime",
                now,
                &config,
            )
            .unwrap();
            let loaded = facts
                .resources
                .subscriptions
                .iter()
                .find(|sub| sub.agent_model == ready.agent_model)
                .unwrap();
            assert_eq!(loaded.weekly_remaining_pct, remaining, "TTL {ttl}");
            // Also exercise the transaction recheck: a 60-point reservation is refused only
            // while the 65% observation is still current (65 - 60 < 10).
            dispatch_ready(&connection, &config, &facts, &ready, now).unwrap();
            let jobs: i64 = connection
                .query_row("SELECT count(*) FROM jobs", [], |row| row.get(0))
                .unwrap();
            assert_eq!(jobs, expected_jobs, "dispatch TTL {ttl}");
        }
    }

    #[test]
    fn s17_2_rpm_tpm_waits_not_pi_dispatch_and_claim_diagnostic() {
        use thala_domain::authorization::ApiFallback;
        let (connection, persisted, config, pi) = core_api_fixture("rpm-wait", 100, 1000);
        let mut facts =
            load_claim_facts_for_tick(&connection, &persisted.claim.id, "rpm-runtime", 10, &config)
                .unwrap();
        let codex = thala_testkit::builders::builder_model();
        facts.authorization.allowed_agent_models = vec![codex.clone(), pi.agent_model.clone()];
        facts.authorization.api_fallback = ApiFallback::AllowedAfterSubscriptions;
        let mut quota = unavailable(&codex.harness, &codex.model);
        quota.credential_ok = true;
        quota.rate_limited_retry_after_secs = Some(30);
        facts.resources.subscriptions = vec![quota];
        let git = thala_testkit::builders::facts_git_for_test(&facts);
        let Derivation::Continue(mut step) =
            thala_domain::next_step::derive_next_step(&facts, &git, &DeterministicFallback)
        else {
            panic!("open claim")
        };
        assert!(
            step.actions().iter().any(|action| matches!(
                action,
                NextAction::Waiting(
                    thala_domain::next_step::WaitingCondition::RateLimitRetryAfter { .. }
                )
            )),
            "{step:?}"
        );
        let traces = std::mem::take(&mut step.selection_traces);
        fallback::apply_selection(&mut step, traces, &config, &connection).unwrap();
        let view = thala_domain::projection::derived_view_for(&step, &facts, &facts.workflow, 10);
        thala_store::write::persist_derived_view(&connection, &view).unwrap();
        for action in step.actions() {
            if let NextAction::ReadyJob(ready) = action {
                dispatch_ready_with_trace(
                    &connection,
                    &config,
                    &facts,
                    ready,
                    10,
                    step.selection_traces.get(&ready.stage),
                    Some(&view),
                )
                .unwrap();
            }
        }
        let jobs: i64 = connection
            .query_row("SELECT count(*) FROM jobs", [], |row| row.get(0))
            .unwrap();
        assert_eq!(
            jobs, 0,
            "waiting creates neither alternative subscription nor pi job"
        );
        let stored = thala_store::facts::load_derived_view(&connection, &facts.claim.id)
            .unwrap()
            .unwrap();
        let trace = stored.rendered.selection_traces.values().next().unwrap();
        assert!(trace.selected.is_none());
        assert!(!trace.entered_api);
        assert_eq!(trace.api_estimate, Some(Units(100)));
        let root = tempfile::tempdir().unwrap();
        let reply = crate::monitor::server::query(
            &connection,
            &thala_domain::projection::MonitorQuery::Status {
                claim: Some(facts.claim.id.clone()),
            },
            root.path(),
            root.path(),
        );
        let thala_domain::projection::MonitorReply::Status(status) = reply else {
            panic!("{reply:?}")
        };
        assert_eq!(status.claims[0].fallback.as_ref(), Some(trace));
    }

    #[test]
    fn s17_1_five_hour_reset_survives_derivation_dispatch_status_and_inspect() {
        use thala_domain::projection::{InspectTarget, InspectView, MonitorQuery, MonitorReply};
        for weekly_reset in [Some(700000), None] {
            let (connection, persisted, config, pi) =
                core_api_fixture("five-hour-trace", 100, 1000);
            let mut facts = load_claim_facts_for_tick(
                &connection,
                &persisted.claim.id,
                "runtime",
                1000,
                &config,
            )
            .unwrap();
            let codex = thala_testkit::builders::builder_model();
            facts.authorization.allowed_agent_models = vec![codex.clone(), pi.agent_model];
            facts.authorization.api_fallback =
                thala_domain::authorization::ApiFallback::AllowedAfterSubscriptions;
            let mut quota = unavailable(&codex.harness, &codex.model);
            quota.credential_ok = true;
            quota.weekly_remaining_pct = Some(65);
            quota.five_hour_exhausted = true;
            quota.weekly_reset_unix = weekly_reset;
            quota.five_hour_reset_unix = Some(10000);
            facts.resources.subscriptions = vec![quota];
            let git = thala_testkit::builders::facts_git_for_test(&facts);
            let Derivation::Continue(step) =
                thala_domain::next_step::derive_next_step(&facts, &git, &DeterministicFallback)
            else {
                panic!("open claim")
            };
            let ready = step
                .actions()
                .iter()
                .find_map(|action| match action {
                    NextAction::ReadyJob(ready) => Some(ready),
                    _ => None,
                })
                .unwrap();
            let trace = &step.selection_traces[&ready.stage];
            assert_eq!(trace.skipped[0].reset_unix, Some(10000));
            let view =
                thala_domain::projection::derived_view_for(&step, &facts, &facts.workflow, 1000);
            dispatch_ready_with_trace(
                &connection,
                &config,
                &facts,
                ready,
                1000,
                Some(trace),
                Some(&view),
            )
            .unwrap();
            let job = thala_store::facts::load_jobs(&connection, &facts.claim.id)
                .unwrap()
                .remove(0);
            let root = tempfile::tempdir().unwrap();
            let status = crate::monitor::server::query(
                &connection,
                &MonitorQuery::Status {
                    claim: Some(facts.claim.id.clone()),
                },
                root.path(),
                root.path(),
            );
            let MonitorReply::Status(status) = status else {
                panic!("{status:?}")
            };
            assert_eq!(
                status.claims[0].fallback.as_ref().unwrap().skipped[0].reset_unix,
                Some(10000)
            );
            let inspect = crate::monitor::server::query(
                &connection,
                &MonitorQuery::Inspect {
                    claim: job.claim,
                    target: InspectTarget::Job(job.r#ref),
                },
                root.path(),
                root.path(),
            );
            let MonitorReply::Inspect(InspectView::Job {
                trace: Some(trace), ..
            }) = inspect
            else {
                panic!("{inspect:?}")
            };
            assert_eq!(trace.skipped[0].reset_unix, Some(10000));
        }
    }

    #[test]
    fn s17_2_pi_blocked_claim_keeps_same_derivation_refusal() {
        let (connection, persisted, config, pi) =
            core_api_fixture("pi-blocked-diagnostic", 101, 100);
        let mut facts = load_claim_facts_for_tick(
            &connection,
            &persisted.claim.id,
            "blocked-runtime",
            10,
            &config,
        )
        .unwrap();
        facts.authorization.allowed_agent_models = vec![pi.agent_model];
        facts.authorization.api_fallback =
            thala_domain::authorization::ApiFallback::AllowedAfterSubscriptions;
        let git = thala_testkit::builders::facts_git_for_test(&facts);
        let Derivation::Continue(mut step) =
            thala_domain::next_step::derive_next_step(&facts, &git, &DeterministicFallback)
        else {
            panic!("open claim")
        };
        assert!(
            step.actions()
                .iter()
                .any(|action| matches!(action, NextAction::Blocked { .. })),
            "{step:?}"
        );
        let traces = std::mem::take(&mut step.selection_traces);
        fallback::apply_selection(&mut step, traces, &config, &connection).unwrap();
        thala_store::write::persist_derived_view(
            &connection,
            &thala_domain::projection::derived_view_for(&step, &facts, &facts.workflow, 10),
        )
        .unwrap();
        let stored = thala_store::facts::load_derived_view(&connection, &facts.claim.id)
            .unwrap()
            .unwrap();
        let trace = stored.rendered.selection_traces.values().next().unwrap();
        assert_eq!(trace.refusal.as_deref(), Some("API budget 不足"));
        assert!(trace.selected.is_none());
        assert!(!trace.entered_api);
        let root = tempfile::tempdir().unwrap();
        let reply = crate::monitor::server::query(
            &connection,
            &thala_domain::projection::MonitorQuery::Doctor,
            root.path(),
            root.path(),
        );
        let thala_domain::projection::MonitorReply::Doctor(view) = reply else {
            panic!("{reply:?}")
        };
        assert!(view
            .entries
            .iter()
            .any(|entry| entry.kind == thala_domain::projection::DoctorKind::ApiBudgetExhausted));
    }
    #[test]
    fn s12a_core_dispatch_uses_configured_quota_reservation() {
        let (connection, persisted, mut config, mut ready) =
            core_api_fixture("custom-reserve", 100, 1000);
        ready.agent_model = thala_testkit::builders::builder_model();
        config
            .quota_reservation_pct
            .insert(thala_domain::persona::Persona::Builder, 20);
        let mut quota = unavailable(&ready.agent_model.harness, &ready.agent_model.model);
        quota.credential_ok = true;
        quota.weekly_remaining_pct = Some(25);
        quota.observed_unix = Some(10);
        thala_store::write::insert_snapshot(
            &connection,
            &thala_domain::snapshot::Snapshot::new(
                SnapshotKind::Quota,
                Seq(10),
                SnapshotBody::Quota(quota),
            )
            .unwrap(),
        )
        .unwrap();
        let facts =
            load_claim_facts_for_tick(&connection, &persisted.claim.id, "runtime", 10, &config)
                .unwrap();
        dispatch_ready(&connection, &config, &facts, &ready, 10).unwrap();
        let count: i64 = connection
            .query_row("SELECT count(*) FROM jobs", [], |row| row.get(0))
            .unwrap();
        assert_eq!(
            count, 0,
            "25 - configured 20 < 10: no dispatch or ledger reserve"
        );
        let count: i64 = connection
            .query_row("SELECT count(*) FROM budget_ledger", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);
        let trace = selection_trace(&config, &facts, &ready);
        let mut diagnostic =
            facts_unavailable_projection(facts.claim.id.clone(), facts.observed_seq, 10);
        diagnostic.rendered.actions = vec![format!("啟動 job {}", ready.stage)];
        diagnostic.rendered.action_attempts = vec![Some(ready.attempt)];
        diagnostic
            .rendered
            .selection_traces
            .insert(ready.stage.clone(), trace.clone());
        dispatch_ready_with_trace(
            &connection,
            &config,
            &facts,
            &ready,
            10,
            Some(&trace),
            Some(&diagnostic),
        )
        .unwrap();
        let view = thala_store::facts::load_derived_view(&connection, &facts.claim.id)
            .unwrap()
            .expect("reservation refusal persists waiting diagnostic");
        assert_eq!(view.rendered.actions, vec!["等待 agent 容量"]);
        let trace = &view.rendered.selection_traces[&ready.stage];
        assert!(trace.selected.is_none());
        assert!(!trace.entered_api);
    }
    #[test]
    fn m8_existing_attempt_keeps_its_experience() {
        let (connection, persisted, config, ready) = core_api_fixture("m8-experience", 50, 100);
        let mut facts =
            load_claim_facts_for_tick(&connection, &persisted.claim.id, "runtime", 10, &config)
                .unwrap();
        let build = |facts: &ClaimFacts| {
            build_dispatch_record(&connection, &config, facts, &ready)
                .unwrap()
                .0
                .job
        };
        let mut job = build(&facts);
        assert_eq!(job.input.memory_bundle, None, "沒有同案紀錄");
        job.input.memory_bundle = Some(Digest::of("當時附上的"));
        facts.jobs.push(job.clone());
        assert_eq!(build(&facts).input, job.input);
    }
    #[test]
    fn s17_2_empty_subscription_set_dispatches_pi_within_api_budget() {
        use thala_domain::authorization::ApiFallback;
        use thala_domain::job::JobRef;
        use thala_domain::resource::AvailabilityDecision;
        use thala_store::facts::load_job_selection_trace;

        let (connection, persisted, config, ready) = core_api_fixture("core-pi-fallback", 50, 100);
        let mut facts = load_claim_facts_for_tick(
            &connection,
            &persisted.claim.id,
            "core-pi-fallback-runtime",
            10,
            &config,
        )
        .unwrap();
        let skipped = [
            unavailable("claude", "opus"),
            unavailable("claude", "sonnet"),
            unavailable("codex", "gpt"),
        ];
        facts.authorization.api_fallback = ApiFallback::AllowedAfterSubscriptions;
        facts.authorization.allowed_agent_models = skipped
            .iter()
            .map(|subscription| subscription.agent_model.clone())
            .chain(std::iter::once(ready.agent_model.clone()))
            .collect();
        facts.resources.subscriptions = skipped.to_vec();
        dispatch_ready(&connection, &config, &facts, &ready, 10).unwrap();
        let job_id: String = connection
            .query_row(
                "SELECT job_id FROM jobs WHERE claim_id = 'core-pi-fallback'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let trace = load_job_selection_trace(
            &connection,
            &JobRef {
                job: thala_domain::ids::JobId::from(job_id),
                attempt: 1,
            },
        )
        .unwrap()
        .expect("dispatch records the fallback trace");
        assert_eq!(trace.skipped.len(), 3);
        assert!(trace
            .skipped
            .iter()
            .all(|skip| skip.decision == AvailabilityDecision::UnavailableDoctor));
        assert_eq!(trace.selected.as_ref(), Some(&ready.agent_model));
        assert!(trace.entered_api);
        assert_eq!(trace.refusal, None);
        let reserves: i64 = connection
            .query_row(
                "SELECT count(*) FROM budget_ledger WHERE kind = 'reserve'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(reserves, 2, "claim budget 與 API budget 各一筆 Reserve");
        let api_rows: i64 = connection
            .query_row("SELECT count(*) FROM job_api_reservations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(api_rows, 1);
    }

    #[test]
    fn s17_2_pi_refused_when_api_budget_insufficient() {
        use thala_domain::authorization::ApiFallback;

        let (connection, persisted, config, ready) = core_api_fixture("core-pi-refused", 101, 100);
        let mut facts = load_claim_facts_for_tick(
            &connection,
            &persisted.claim.id,
            "core-pi-refused-runtime",
            10,
            &config,
        )
        .unwrap();
        assert_eq!(facts.resources.api_budget_remaining, Units(0));
        facts.authorization.api_fallback = ApiFallback::AllowedAfterSubscriptions;
        facts.authorization.allowed_agent_models = vec![ready.agent_model.clone()];
        let trace = selection_trace(&config, &facts, &ready);
        assert_eq!(trace.refusal.as_deref(), Some("API budget 不足"));
        assert!(!trace.entered_api);
        assert!(trace.selected.is_none());
        dispatch_ready(&connection, &config, &facts, &ready, 10).unwrap();
        let jobs: i64 = connection
            .query_row(
                "SELECT count(*) FROM jobs WHERE claim_id = 'core-pi-refused'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(jobs, 0);
    }

    #[test]
    fn s12_api_budget_created_from_config_versioned_skips_existing_id() {
        let (connection, persisted, mut config, _) =
            core_api_fixture("core-api-idempotent", 50, 100);
        config.api_budget_limits.insert("p".into(), Units(5));
        config.api_budget_limits.insert("q".into(), Units(80));
        let mut extra = config.api_profiles[0].clone();
        extra.profile = "q".into();
        config.api_profiles.push(extra);
        let mut skipped = config.api_profiles[0].clone();
        skipped.profile = "zero".into();
        skipped.budget_version = 0;
        config.api_profiles.push(skipped);
        config.api_budget_limits.insert("zero".into(), Units(9));
        load_claim_facts_for_tick(
            &connection,
            &persisted.claim.id,
            "core-api-idempotent-runtime",
            10,
            &config,
        )
        .unwrap();
        let limits = connection
            .query_row(
                "SELECT
                    (SELECT limit_units FROM budgets WHERE budget_id = 'api:pi:p:v1'),
                    (SELECT limit_units FROM budgets WHERE budget_id = 'api:pi:q:v1'),
                    (SELECT count(*) FROM budgets WHERE provider = 'pi:zero')",
                [],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(limits, (100, 80, 0));
        load_claim_facts_for_tick(
            &connection,
            &persisted.claim.id,
            "core-api-idempotent-runtime",
            11,
            &config,
        )
        .unwrap();
        let q_rows: i64 = connection
            .query_row(
                "SELECT count(*) FROM budgets WHERE budget_id = 'api:pi:q:v1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(q_rows, 1);
    }

    #[test]
    fn scheduling_facts_follow_activation_for_tick() {
        use thala_domain::ids::NonEmptyString;
        use thala_domain::scheduling::{ProfileNameKind, SchedulingPolicyRecord};
        let (connection, persisted, config, _) = core_api_fixture("scheduling-facts", 50, 100);
        let load = || {
            load_claim_facts_for_tick(&connection, &persisted.claim.id, "runtime", 10, &config)
                .unwrap()
                .scheduling
        };
        assert!(load().is_none());
        let policy =
            SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
        thala_store::write::record_scheduling_policy_version(&connection, &policy, 1).unwrap();
        let reason = NonEmptyString::new("測試").unwrap();
        thala_store::write::activate_scheduling_policy(
            &connection,
            &policy.revision,
            ProfileNameKind::Fast,
            None,
            &reason,
            2,
        )
        .unwrap();
        let first = load().unwrap();
        let activation = thala_store::facts::load_active_scheduling_policy(&connection)
            .unwrap()
            .unwrap();
        assert_eq!(first.revision, policy.revision);
        assert_eq!(first.policy_digest, policy.digest());
        assert_eq!(first.profile, ProfileNameKind::Fast);
        assert_eq!(first.activated_seq, activation.activated_seq);
        assert_eq!(
            first.adapter_supported,
            crate::agents::adapter_supported_models(&config.harness_tables)
        );
        assert_eq!(
            first.dispatch_disabled_harnesses,
            crate::agents::dispatch_disabled_harnesses(&config.harness_tables)
        );
        thala_store::write::activate_scheduling_policy(
            &connection,
            &policy.revision,
            ProfileNameKind::Stable,
            Some(first.activated_seq),
            &reason,
            3,
        )
        .unwrap();
        let second = load().unwrap();
        assert_eq!(second.profile, ProfileNameKind::Stable);
        assert!(second.activated_seq > first.activated_seq);
    }

    #[test]
    fn m5_tier_facts_loaded_for_tick_from_config() {
        use thala_domain::authorization::AgentModel;
        use thala_domain::capability::{
            CapabilityEvidenceKind, CapabilityTierKind, CapabilityTierSetRecord,
            ModelCapabilityRecord, ReviewerTierRuleKind,
        };

        let (connection, persisted, mut config, _) = core_api_fixture("core-tier-facts", 50, 100);
        let claim = &persisted.claim.id;

        // 設定無表：與 M4 相同（None＋Disabled）。
        let facts = load_claim_facts_for_tick(&connection, claim, "core-tier-runtime", 10, &config)
            .unwrap();
        assert_eq!(facts.resources.capability_tiers, None);
        assert_eq!(
            facts.resources.reviewer_tier_rule,
            ReviewerTierRuleKind::Disabled
        );

        // 設定帶表並依啟動流程載入 → facts 帶同一份表與規則。
        let table = CapabilityTierSetRecord {
            revision: "m5-owner-63".into(),
            entries: vec![ModelCapabilityRecord {
                agent_model: AgentModel {
                    harness: "claude".into(),
                    model: "claude-haiku-5-5".into(),
                },
                tier: CapabilityTierKind::Tier1,
                evidence_source: CapabilityEvidenceKind::OwnerAssignment,
                evidence_revision: "m5-owner-63".into(),
            }],
        };
        config.capability_tiers = Some(table.clone());
        config.reviewer_tier_rule = ReviewerTierRuleKind::ReviewerAboveBuilder;
        assert_eq!(
            crate::tier_set::record_configured_tier_set(&connection, &config, 11).unwrap(),
            None
        );
        let facts = load_claim_facts_for_tick(&connection, claim, "core-tier-runtime", 12, &config)
            .unwrap();
        assert_eq!(facts.resources.capability_tiers, Some(table));
        assert_eq!(
            facts.resources.reviewer_tier_rule,
            ReviewerTierRuleKind::ReviewerAboveBuilder
        );
    }
}

mod cleanup {
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::io;
    use std::path::Path;

    use thala_domain::digest::Digest;
    use thala_domain::git_operation::{
        GitOperation, GitOperationFailure, GitOperationKind, GitOperationResult,
    };
    use thala_domain::ids::{OperationId, Seq};
    use thala_domain::ports::GitOperationPort;
    use thala_domain::ship_candidate::TargetTip;
    use thala_git::cli::GitCli;
    use thala_store::connection::Connection;

    use super::TickGit;
    use crate::config::DaemonConfig;
    use crate::worktree::WorktreeRoots;

    const DELETE_BRANCH_RETRYABLE_CODE: &str = "delete-branch-retryable";

    #[cfg(feature = "test-support")]
    pub fn run_for_test(
        connection: &Connection,
        config: &DaemonConfig,
        _runtime_instance_id: &str,
        _now_unix: u64,
    ) -> io::Result<()> {
        // 保留舊簽章只為不動既有測試呼叫端；清理已不需要 runtime 資源。
        let mut single = super::single_git(config)?;
        run(
            connection,
            config,
            &mut TickGit::open(config, single.as_mut())?,
        )
    }

    pub(super) fn pending_branch_claims(
        connection: &Connection,
        checkouts: &mut TickGit,
    ) -> io::Result<Vec<String>> {
        // 每個分支只看最後一筆，排序與 load_git_operations 一致。未完成或可重試
        // 的操作即使分支已消失也要對帳，只有從未發出操作的分支才先看 Git。
        let mut statement = connection
            .prepare(
                "SELECT w.claim_id, c.repo, CASE WHEN g.operation_id IS NULL THEN w.branch END
                 FROM worktrees w JOIN claims c ON c.claim_id = w.claim_id
                 LEFT JOIN git_operations g ON g.operation_id = (
                     SELECT op.operation_id FROM git_operations op
                     WHERE op.claim_id = w.claim_id AND op.kind = 'delete_branch'
                       AND op.target_branch = w.branch
                     ORDER BY op.requested_seq DESC, op.operation_id DESC LIMIT 1
                 )
                 WHERE w.deleted_seq IS NOT NULL
                   AND instr(w.branch, 'thala/' || w.claim_id || '/') = 1
                   AND (g.result_kind IS NULL OR (g.result_kind = 'failed' AND
                       CASE WHEN json_valid(g.failure_json)
                            THEN json_extract(g.failure_json, '$.provider_rejected.code') = ?1
                            ELSE 1 END))",
            )
            .map_err(store_error)?;
        let rows = statement
            .query_map([DELETE_BRANCH_RETRYABLE_CODE], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            })
            .map_err(store_error)?;
        let mut pending = BTreeSet::new();
        let mut unattempted = BTreeMap::<_, Vec<_>>::new();
        for row in rows {
            let (claim, repo, branch) = row.map_err(store_error)?;
            if let Some(branch) = branch {
                unattempted.entry(repo).or_default().push((claim, branch));
            } else {
                pending.insert(claim);
            }
        }
        for (repo, branches) in unattempted {
            let Some((git, _access)) = checkouts.for_repo(&repo) else {
                continue;
            };
            let live = git.for_each_ref("refs/heads/thala/").map(|refs| {
                refs.into_iter()
                    .map(|(name, _)| name)
                    .collect::<BTreeSet<_>>()
            });
            for (claim, branch) in branches {
                // 列舉失敗時保留原本逐筆確認的行為，只有確定不存在才略過。
                if live
                    .as_ref()
                    .map_or(true, |refs| refs.contains(&format!("refs/heads/{branch}")))
                {
                    pending.insert(claim);
                }
            }
        }
        Ok(pending.into_iter().collect())
    }

    /// Apply Core-owned Git operations after the daemon has durably retired and removed a worktree.
    pub(super) fn run(
        connection: &Connection,
        config: &DaemonConfig,
        checkouts: &mut TickGit,
    ) -> io::Result<()> {
        let claims = pending_branch_claims(connection, checkouts)?;
        reconcile_pending_candidate_refs(connection, checkouts)?;
        for claim in claims {
            let claim = thala_domain::ids::ClaimId::from(claim);
            let facts = match thala_store::facts::load_claim_facts(connection, &claim) {
                Ok(facts) => facts,
                Err(error) => {
                    eprintln!("Core could not load worktree cleanup facts for {claim}: {error}");
                    continue;
                }
            };
            let Some((git, _access)) = checkouts.for_claim(&facts.claim) else {
                continue;
            };
            let scoped = if config.repos.is_empty() {
                std::borrow::Cow::Borrowed(config)
            } else {
                let Ok(scoped) = config.for_repo(facts.claim.repo.as_ref()) else {
                    continue;
                };
                scoped
            };
            let roots = WorktreeRoots {
                current: Path::new(&scoped.paths.worktree_root),
                legacy: (!config.repos.is_empty()).then(|| Path::new(&config.paths.worktree_root)),
            };
            for record in &facts.worktrees {
                if !record.is_deleted() {
                    continue;
                }
                let Ok(path) = roots.registered(&record.intent) else {
                    continue;
                };
                if !matches!(fs::symlink_metadata(&path), Err(error) if error.kind() == io::ErrorKind::NotFound)
                {
                    continue;
                }
                let Some(branch) = record.intent.branch.as_ref() else {
                    continue;
                };
                let prefix = format!("thala/{}/", record.intent.claim);
                if !branch.as_ref().starts_with(&prefix) {
                    continue;
                }
                let matching_operations = facts
                    .git_operations
                    .iter()
                    .filter(|operation| {
                        operation.kind == GitOperationKind::DeleteBranch
                            && operation
                                .expected_target
                                .as_ref()
                                .is_some_and(|target| target.branch == *branch)
                    })
                    .collect::<Vec<_>>();
                let prior = matching_operations.last().copied();
                let retrying_temporary_failure = prior.is_some_and(|operation| {
                    matches!(
                        operation.result.as_ref(),
                        Some(GitOperationResult::Failed {
                            failure: GitOperationFailure::ProviderRejected { code, .. },
                            ..
                        }) if code == DELETE_BRANCH_RETRYABLE_CODE
                    )
                });
                if prior.is_some_and(|operation| {
                    operation.result.is_some() && !retrying_temporary_failure
                }) {
                    continue;
                }
                let reference = format!("refs/heads/{branch}");
                let current = git
                    .for_each_ref(&reference)
                    .map_err(|error| io::Error::other(error.to_string()))?
                    .into_iter()
                    .find_map(|(name, commit)| (name == reference).then_some(commit));
                if let Some(operation) = prior {
                    if operation.result.is_none() && current.is_none() {
                        let completed_seq = next_facts_seq(connection)?;
                        let result = GitOperationResult::Succeeded {
                            receipt: None,
                            ship_candidate: None,
                            pr_number: None,
                            resync: None,
                            archive: None,
                            completed_seq,
                        };
                        thala_store::write::record_git_operation_result(
                            connection,
                            &operation.id,
                            &result,
                        )
                        .map_err(store_error)?;
                        continue;
                    }
                    if operation.result.is_none() {
                        execute_delete_branch(connection, git, (*operation).clone())?;
                        continue;
                    }
                }
                let commit = prior
                    .and_then(|operation| operation.expected_target.as_ref())
                    .map(|target| target.commit.clone())
                    .or(current);
                let Some(commit) = commit else {
                    continue;
                };
                let requested_seq = next_facts_seq(connection)?;
                let digest = Digest::of(&(
                    &record.intent.claim,
                    &record.intent.id,
                    branch,
                    requested_seq,
                ))
                .to_string();
                let operation = GitOperation {
                    id: OperationId::from(format!("go-{}", &digest[..16])),
                    claim: record.intent.claim.clone(),
                    kind: GitOperationKind::DeleteBranch,
                    expected_source: None,
                    expected_target: Some(TargetTip {
                        repo: facts.claim.repo.clone(),
                        branch: branch.clone(),
                        commit,
                    }),
                    strategy: None,
                    expected_result: None,
                    ship_candidate: None,
                    candidate: None,
                    child_candidate: None,
                    requested_seq,
                    result: None,
                };
                thala_store::write::insert_git_operation(connection, &operation)
                    .map_err(store_error)?;
                execute_delete_branch(connection, git, operation)?;
            }
        }
        Ok(())
    }

    /// Resolve a candidate-ref intent whose Git update may have completed before Core persisted
    /// its result. GitCli re-reads the canonical ref and returns Succeeded when it already points
    /// at the expected source commit, so replay never creates a second ref.
    fn reconcile_pending_candidate_refs(
        connection: &Connection,
        checkouts: &mut TickGit,
    ) -> io::Result<()> {
        let claims = {
            let mut statement = connection
                .prepare(
                    "SELECT DISTINCT claim_id FROM git_operations
                     WHERE kind = 'create_candidate_ref' AND result_kind IS NULL
                     ORDER BY claim_id",
                )
                .map_err(store_error)?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(store_error)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(store_error)?
        };
        for claim in claims {
            let claim = thala_domain::ids::ClaimId::from(claim);
            let facts = match thala_store::facts::load_claim_facts(connection, &claim) {
                Ok(facts) => facts,
                Err(error) => {
                    eprintln!("claim {claim} 無法讀取 candidate ref 清理資料：{error}");
                    continue;
                }
            };
            let Some((git, _access)) = checkouts.for_claim(&facts.claim) else {
                continue;
            };
            for operation in facts.git_operations.iter().filter(|operation| {
                operation.kind == GitOperationKind::CreateCandidateRef && operation.result.is_none()
            }) {
                if !crate::gates::git_effects_open(connection)? {
                    continue;
                }
                match git.execute(operation) {
                    Ok(result) => {
                        thala_store::write::record_git_operation_result(
                            connection,
                            &operation.id,
                            &result,
                        )
                        .map_err(store_error)?;
                    }
                    Err(error) => eprintln!(
                        "Core candidate-ref outcome remains unknown for {}: {error:?}",
                        operation.id
                    ),
                }
            }
        }
        Ok(())
    }

    fn execute_delete_branch(
        connection: &Connection,
        git: &mut GitCli,
        operation: GitOperation,
    ) -> io::Result<()> {
        if !crate::gates::git_effects_open(connection)? {
            return Ok(());
        }
        let attempted = git.execute(&operation);
        let target = operation
            .expected_target
            .as_ref()
            .ok_or_else(|| io::Error::other("DeleteBranch 缺少 expected target"))?;
        let reference = format!("refs/heads/{}", target.branch);
        let current = match git.for_each_ref(&reference) {
            Ok(refs) => refs
                .into_iter()
                .find_map(|(name, commit)| (name == reference).then_some(commit)),
            Err(error) => {
                let result = GitOperationResult::Failed {
                    failure: GitOperationFailure::ProviderRejected {
                        code: DELETE_BRANCH_RETRYABLE_CODE.to_owned(),
                        message: format!("ref observation failed after DeleteBranch: {error}"),
                    },
                    completed_seq: next_facts_seq(connection)?,
                };
                return thala_store::write::record_git_operation_result(
                    connection,
                    &operation.id,
                    &result,
                )
                .map_err(store_error);
            }
        };
        let result = match current {
            None => GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: None,
                pr_number: None,
                resync: None,
                archive: None,
                completed_seq: next_facts_seq(connection)?,
            },
            Some(actual) if actual != target.commit => GitOperationResult::Failed {
                failure: GitOperationFailure::ExpectedTargetMismatch { actual },
                completed_seq: next_facts_seq(connection)?,
            },
            Some(_) => match attempted {
                Ok(GitOperationResult::Succeeded { .. }) => GitOperationResult::Failed {
                    failure: GitOperationFailure::ProviderRejected {
                        code: DELETE_BRANCH_RETRYABLE_CODE.to_owned(),
                        message:
                            "DeleteBranch returned success but the expected ref is still present"
                                .into(),
                    },
                    completed_seq: next_facts_seq(connection)?,
                },
                Ok(GitOperationResult::Failed { failure, .. }) => match failure {
                    GitOperationFailure::ProviderRejected { code, message } => {
                        GitOperationResult::Failed {
                            failure: GitOperationFailure::ProviderRejected {
                                code: DELETE_BRANCH_RETRYABLE_CODE.to_owned(),
                                message: format!("{code}: {message}"),
                            },
                            completed_seq: next_facts_seq(connection)?,
                        }
                    }
                    failure => GitOperationResult::Failed {
                        failure,
                        completed_seq: next_facts_seq(connection)?,
                    },
                },
                Err(error) => GitOperationResult::Failed {
                    failure: GitOperationFailure::ProviderRejected {
                        code: DELETE_BRANCH_RETRYABLE_CODE.to_owned(),
                        message: format!("GitOperationPort outcome unknown: {error:?}"),
                    },
                    completed_seq: next_facts_seq(connection)?,
                },
            },
        };
        thala_store::write::record_git_operation_result(connection, &operation.id, &result)
            .map_err(store_error)
    }

    /// 暫時性失敗：下一輪以新的 GitOperation 重試（比照 DeleteBranch 的可重試代碼）。
    const RECYCLE_CANDIDATE_REF_RETRYABLE_CODE: &str = "recycle-candidate-ref-retryable";
    /// candidate ref 指向建立時以外的 commit：永久失敗，只留紀錄，不再每個 tick 新增操作。
    const RECYCLE_CANDIDATE_REF_CONTENT_MISMATCH_CODE: &str = "candidate-ref-content-mismatch";

    /// owner R62（§17F.7、§11.4）：Core 對「claim 已結案、已過 `retain_until`、
    /// `candidate_ref_recyclable` 回 Ok」的 candidate ref 自動回收；這是 Core 的清理職責，不需逐 claim 授權。
    ///
    /// 沿用既有 git 操作契約：先寫入 `RecycleCandidateRef` 意圖，再執行 Git，依執行後觀測到的 ref
    /// 狀態記錄結果，成功後才以 `write::recycle_candidate_ref` 登記 `recycled_by`（該函式在交易內
    /// 以同一個 `now` 重新判定）。中斷後重啟從三種中間狀態接續、不新增操作。單一 ref 的錯誤只記 log，
    /// 不影響其他 ref 與 claim。每個 tick 只對「結案、未回收、已到期」的 ref 所屬 claim 與有未完成
    /// 回收操作的 claim 載入 facts。
    pub(super) fn recycle_for_repos(
        connection: &Connection,
        checkouts: &mut TickGit,
        now_unix: u64,
    ) {
        let now = i64::try_from(now_unix).unwrap_or(i64::MAX);
        match crate::gates::git_effects_open(connection) {
            Ok(true) => {}
            Ok(false) => return,
            Err(error) => {
                eprintln!("Core 無法讀取 git 效果閘門，暫停回收 candidate ref：{error}");
                return;
            }
        }
        let claims = match expired_candidate_ref_claims(connection, now) {
            Ok(claims) => claims,
            Err(error) => {
                eprintln!("Core 無法列出到期的 candidate ref：{error}");
                return;
            }
        };
        for claim in claims {
            if let Err(error) = recycle_claim_candidate_refs(connection, checkouts, &claim, now) {
                eprintln!("Core 無法回收 claim {claim} 的到期 candidate ref：{error}");
            }
        }
    }

    #[cfg(test)]
    pub(super) fn recycle_expired_candidate_refs(
        connection: &Connection,
        git: &mut GitCli,
        now_unix: u64,
    ) {
        recycle_for_repos(connection, &mut TickGit::Single(git, false), now_unix)
    }

    fn expired_candidate_ref_claims(
        connection: &Connection,
        now: i64,
    ) -> io::Result<Vec<thala_domain::ids::ClaimId>> {
        // evidence 引用永久保留。逐 ref 排除，不能略過同一張 claim 上的其他 ref。
        // 未完成的操作獨立列出，即使後來多了引用，也要從 Git 現況完成對帳。
        let mut statement = connection
            .prepare(
                "SELECT r.claim_id FROM candidate_refs r JOIN claims c ON c.claim_id = r.claim_id
                 WHERE r.recycled_by IS NULL AND c.closure_kind IS NOT NULL
                   AND r.retain_until_unix IS NOT NULL AND r.retain_until_unix <= ?1
                   AND NOT EXISTS (
                       SELECT 1 FROM evidence e WHERE e.claim_id = r.claim_id AND (
                           (e.subject_kind IN ('candidate','candidate_pair') AND e.subject_id = r.candidate_id)
                           OR (e.subject_kind = 'candidate_pair' AND e.subject_right_id = r.candidate_id)
                           OR (e.subject_kind = 'ship_candidate' AND (
                               EXISTS (
                                   SELECT 1 FROM ship_candidates s
                                   WHERE s.ship_candidate_id = e.subject_id AND s.claim_id = r.claim_id
                                     AND s.source_candidate_id = r.candidate_id
                               )
                               OR CASE WHEN json_valid(e.provenance_json) THEN
                                   json_extract(e.provenance_json, '$.candidate_origin.kind') = 'conflict_resolution'
                                   AND json_extract(e.provenance_json, '$.candidate_origin.data.from') = r.candidate_id
                                   AND json_extract(e.provenance_json, '$.candidate_origin.data.ship_candidate') = e.subject_id
                               END
                           ))
                       )
                   )
                 UNION
                 SELECT claim_id FROM git_operations
                 WHERE kind = 'recycle_candidate_ref' AND result_kind IS NULL
                 ORDER BY 1",
            )
            .map_err(store_error)?;
        let rows = statement
            .query_map([now], |row| row.get::<_, String>(0))
            .map_err(store_error)?;
        rows.map(|row| row.map(thala_domain::ids::ClaimId::from))
            .collect::<Result<Vec<_>, _>>()
            .map_err(store_error)
    }

    fn recycle_claim_candidate_refs(
        connection: &Connection,
        checkouts: &mut TickGit,
        claim: &thala_domain::ids::ClaimId,
        now: i64,
    ) -> io::Result<()> {
        // 與 `write::recycle_candidate_ref` 交易內的判定使用同一組輸入：store facts、claims 表的
        // 父 claim 結案狀態與同一個 now。判定較寬會先刪掉 store 拒絕登記的 ref。
        let facts = thala_store::facts::load_claim_facts(connection, claim).map_err(store_error)?;
        let Some((git, _access)) = checkouts.for_claim(&facts.claim) else {
            return Ok(());
        };
        let parent_closed = match facts.claim.parent.as_ref() {
            Some(parent) => Some(
                connection
                    .query_row(
                        "SELECT closure_kind IS NOT NULL FROM claims WHERE claim_id = ?1",
                        [parent.as_ref()],
                        |row| row.get::<_, bool>(0),
                    )
                    .map_err(store_error)?,
            ),
            None => None,
        };
        for record in facts
            .candidate_refs
            .iter()
            .filter(|record| record.recycled_by.is_none())
        {
            if let Err(error) =
                recycle_candidate_ref_once(connection, git, &facts, record, parent_closed, now)
            {
                eprintln!("Core 無法回收 candidate ref {}：{error}", record.ref_name);
            }
        }
        Ok(())
    }

    fn recycle_candidate_ref_once(
        connection: &Connection,
        git: &mut GitCli,
        facts: &thala_domain::facts::ClaimFacts,
        record: &thala_domain::candidate::CandidateRefRecord,
        parent_closed: Option<bool>,
        now: i64,
    ) -> io::Result<()> {
        // 另一張 claim 的未收取 job 仍以此 candidate 為輸入時延後（與 worktree 刪除同一事實）。
        let used_by_live_job = facts
            .cleanup_candidate_references
            .contains(&record.candidate);
        // M5 出關整合修正包 P8b：產出此 candidate 的 worktree 尚未持久標記刪除時延後。worktree 清理
        // （`worktree_condition` 的 output_preserved）要求已採信的 builder 產出仍有未回收的 ref；先回收
        // ref 會讓該 worktree 永遠 `OutputNotPreserved`。延後時：未完成的操作只觀測（ref 仍在記可重試
        // 失敗、已刪記成功但不登記 `recycled_by`），不新增操作；worktree 標記刪除後照常回收或補登記。
        let worktree_pending = output_worktree_pending(facts, &record.candidate);
        let recyclable = !used_by_live_job
            && !worktree_pending
            && thala_domain::candidate::candidate_ref_recyclable(record, facts, parent_closed, now)
                .is_ok();
        let operations = facts
            .git_operations
            .iter()
            .filter(|operation| {
                operation.kind == GitOperationKind::RecycleCandidateRef
                    && operation.candidate.as_ref() == Some(&record.candidate)
            })
            .collect::<Vec<_>>();

        // 中斷點一、二：意圖已提交、沒有結果（Git 可能已刪）。依觀測收斂，不新增操作；
        // 已不可回收時只觀測、不重放刪除。
        if let Some(pending) = operations
            .iter()
            .find(|operation| operation.result.is_none())
        {
            if !crate::gates::git_effects_open(connection)? {
                return Ok(());
            }
            let result = execute_recycle_candidate_ref(
                connection,
                git,
                pending,
                &record.ref_name,
                recyclable,
            )?;
            return finish_recycle_candidate_ref(
                connection, record, pending, &result, recyclable, now,
            );
        }
        if !recyclable {
            return Ok(());
        }
        // 中斷點三：Git 已刪、結果已記，但 `recycled_by` 尚未登記，沿用同一個成功操作。
        if let Some(done) = operations.iter().rev().find(|operation| {
            matches!(operation.result, Some(GitOperationResult::Succeeded { .. }))
        }) {
            return thala_store::write::recycle_candidate_ref(
                connection,
                &record.ref_name,
                &done.id,
                now,
            )
            .map_err(store_error);
        }
        // 永久失敗只留紀錄；可重試失敗才以新操作重試。
        if operations.last().is_some_and(|operation| {
            !matches!(
                &operation.result,
                Some(GitOperationResult::Failed {
                    failure: GitOperationFailure::ProviderRejected { code, .. },
                    ..
                }) if code == RECYCLE_CANDIDATE_REF_RETRYABLE_CODE
            )
        }) {
            return Ok(());
        }
        // 同一 candidate 仍有未完成的建立 ref／Resync 操作時延後，避免回收後又被重建。
        if facts.git_operations.iter().any(|operation| {
            operation.result.is_none()
                && (operation.candidate.as_ref() == Some(&record.candidate)
                    || operation.child_candidate.as_ref() == Some(&record.candidate))
        }) {
            return Ok(());
        }
        let Some(expected) = candidate_ref_commit(facts, record) else {
            return Err(io::Error::other(format!(
                "無法從建立操作 {} 取得 candidate ref 的 commit",
                record.created_by
            )));
        };
        if !crate::gates::git_effects_open(connection)? {
            return Ok(());
        }
        let requested_seq = next_facts_seq(connection)?;
        let digest = Digest::of(&(
            GitOperationKind::RecycleCandidateRef,
            &record.claim,
            &record.candidate,
            requested_seq,
        ))
        .to_string();
        let operation = GitOperation {
            id: OperationId::from(format!("go-{}", &digest[..16])),
            claim: record.claim.clone(),
            kind: GitOperationKind::RecycleCandidateRef,
            expected_source: Some(expected),
            expected_target: None,
            strategy: None,
            expected_result: None,
            ship_candidate: None,
            candidate: Some(record.candidate.clone()),
            child_candidate: None,
            requested_seq,
            result: None,
        };
        thala_store::write::insert_git_operation(connection, &operation).map_err(store_error)?;
        let result =
            execute_recycle_candidate_ref(connection, git, &operation, &record.ref_name, true)?;
        finish_recycle_candidate_ref(connection, record, &operation, &result, true, now)
    }

    /// 以 `candidate` 為產出、仍未持久標記刪除（Deleted）的 worktree 是否存在。產出關係與
    /// `thala_domain::worktree::worktree_condition` 的 outputs 相同：已採信的 candidate 看
    /// `accepted.by_job`，未採信的看 lineage 的 `JobOutput`。candidate 不在 facts 或沒有登記
    /// worktree（例如 host builder）時不延後：worktree 清理只檢查 facts 中的 candidate。
    fn output_worktree_pending(
        facts: &thala_domain::facts::ClaimFacts,
        candidate: &thala_domain::ids::CandidateId,
    ) -> bool {
        let Some(candidate) = facts
            .candidates
            .iter()
            .find(|record| &record.id == candidate)
        else {
            return false;
        };
        facts.worktrees.iter().any(|worktree| {
            let produced = match &candidate.accepted {
                Some(accepted) => accepted.by_job.as_ref() == Some(&worktree.intent.job),
                None => matches!(
                    &candidate.lineage.origin,
                    thala_domain::candidate::CandidateOrigin::JobOutput(origin)
                        if origin == &worktree.intent.job
                ),
            };
            produced && !worktree.is_deleted()
        })
    }

    fn finish_recycle_candidate_ref(
        connection: &Connection,
        record: &thala_domain::candidate::CandidateRefRecord,
        operation: &GitOperation,
        result: &GitOperationResult,
        recyclable: bool,
        now: i64,
    ) -> io::Result<()> {
        thala_store::write::record_git_operation_result(connection, &operation.id, result)
            .map_err(store_error)?;
        if recyclable && matches!(result, GitOperationResult::Succeeded { .. }) {
            thala_store::write::recycle_candidate_ref(
                connection,
                &record.ref_name,
                &operation.id,
                now,
            )
            .map_err(store_error)?;
        }
        Ok(())
    }

    /// candidate ref 建立時指向的 commit：CreateCandidateRef 為其 source，Resync 為其 receipt。
    fn candidate_ref_commit(
        facts: &thala_domain::facts::ClaimFacts,
        record: &thala_domain::candidate::CandidateRefRecord,
    ) -> Option<thala_domain::ids::CommitId> {
        let creator = facts
            .git_operations
            .iter()
            .find(|operation| operation.id == record.created_by)?;
        match (creator.kind, &creator.result) {
            (GitOperationKind::CreateCandidateRef, _) => creator.expected_source.clone(),
            (
                GitOperationKind::Resync,
                Some(GitOperationResult::Succeeded {
                    resync: Some(receipt),
                    ..
                }),
            ) => Some(receipt.commit.clone()),
            _ => None,
        }
    }

    /// 執行（`replay` 為 false 時只觀測）一個回收操作，並依執行後的 ref 狀態定終態：ref 不存在即成功
    /// （首次執行、中斷後重放與 Git 已刪而結果未記皆同），指向建立時以外的 commit 為永久失敗，仍指向
    /// 原 commit 為可重試失敗。
    fn execute_recycle_candidate_ref(
        connection: &Connection,
        git: &mut GitCli,
        operation: &GitOperation,
        reference: &str,
        replay: bool,
    ) -> io::Result<GitOperationResult> {
        let attempted = replay.then(|| git.execute(operation));
        let retryable = |message: String| -> io::Result<GitOperationResult> {
            Ok(GitOperationResult::Failed {
                failure: GitOperationFailure::ProviderRejected {
                    code: RECYCLE_CANDIDATE_REF_RETRYABLE_CODE.to_owned(),
                    message,
                },
                completed_seq: next_facts_seq(connection)?,
            })
        };
        let current = match git.for_each_ref(reference) {
            Ok(refs) => refs
                .into_iter()
                .find_map(|(name, commit)| (name == reference).then_some(commit)),
            Err(error) => return retryable(format!("回收後無法觀測 candidate ref：{error}")),
        };
        match current {
            None => Ok(GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: None,
                pr_number: None,
                resync: None,
                archive: None,
                completed_seq: next_facts_seq(connection)?,
            }),
            Some(actual) if Some(&actual) != operation.expected_source.as_ref() => {
                Ok(GitOperationResult::Failed {
                    failure: GitOperationFailure::ProviderRejected {
                        code: RECYCLE_CANDIDATE_REF_CONTENT_MISMATCH_CODE.to_owned(),
                        message: format!(
                            "{reference} 指向 {actual}，與建立時的 {:?} 不同；不刪除",
                            operation.expected_source
                        ),
                    },
                    completed_seq: next_facts_seq(connection)?,
                })
            }
            Some(_) => match attempted {
                None => retryable("candidate ref 已不符回收條件，未執行刪除".to_owned()),
                Some(Ok(GitOperationResult::Succeeded { .. })) => {
                    retryable("回收回報成功但 candidate ref 仍存在".to_owned())
                }
                Some(Ok(GitOperationResult::Failed {
                    failure: GitOperationFailure::ProviderRejected { code, message },
                    ..
                })) => retryable(format!("{code}: {message}")),
                Some(Ok(GitOperationResult::Failed { failure, .. })) => {
                    Ok(GitOperationResult::Failed {
                        failure,
                        completed_seq: next_facts_seq(connection)?,
                    })
                }
                Some(Err(error)) => retryable(format!("GitOperationPort 結果不明：{error:?}")),
            },
        }
    }

    fn next_facts_seq(connection: &Connection) -> io::Result<Seq> {
        super::next_facts_seq(connection)
    }

    fn store_error(error: impl std::fmt::Display) -> io::Error {
        io::Error::other(error.to_string())
    }

    #[cfg(test)]
    mod selection_tests {
        use super::*;

        // 只替換清單查詢的輸入。欄位取自正式 migration，完整回收流程另由 m5_exit_cleanup 與 worktree 驗證。
        fn history() -> Connection {
            let db = thala_store::connection::open_fixture_in_memory().unwrap();
            for table in [
                "claims",
                "candidate_refs",
                "evidence",
                "ship_candidates",
                "worktrees",
                "git_operations",
            ] {
                db.execute_batch(&format!(
                    "CREATE TEMP TABLE {table} AS SELECT * FROM main.{table} WHERE 0"
                ))
                .unwrap();
            }
            db
        }

        #[test]
        fn retained_refs_do_not_load_facts_but_pending_recycle_still_does() {
            let db = history();
            db.execute_batch(
                "INSERT INTO claims(claim_id, closure_kind) VALUES ('c','reject'), ('d','reject');
                 INSERT INTO candidate_refs(claim_id, candidate_id, retain_until_unix)
                 VALUES ('c','a',1), ('c','b',1), ('c','c',1), ('c','d',1), ('c','e',2),
                        ('d','f',1), ('d','g',1);
                 INSERT INTO evidence(claim_id, subject_kind, subject_id, subject_right_id)
                 VALUES ('c','candidate','a',NULL), ('c','candidate_pair','b','c'),
                        ('c','ship_candidate','ship',NULL), ('d','candidate','f',NULL),
                        ('c','candidate','g',NULL), ('d','spec','g',NULL);
                 INSERT INTO ship_candidates(claim_id, ship_candidate_id, source_candidate_id)
                 VALUES ('c','ship','d');",
            )
            .unwrap();
            let due = |now| expired_candidate_ref_claims(&db, now).unwrap();
            assert_eq!(due(1), [thala_domain::ids::ClaimId::from("d")]);
            assert_eq!(due(2).len(), 2, "同張 claim 另有一個 ref 剛到期");
            db.execute(
                "INSERT INTO git_operations(claim_id,kind,candidate_id)
                        VALUES ('c','recycle_candidate_ref','a')",
                [],
            )
            .unwrap();
            assert_eq!(due(1).len(), 2, "即使被引用也要對帳未完成的操作");
        }

        #[test]
        fn conflict_resolution_evidence_keeps_the_origin_only_for_the_same_ship() {
            let db = history();
            db.execute_batch(
                "INSERT INTO claims(claim_id, closure_kind) VALUES ('c','reject');
                 INSERT INTO candidate_refs(claim_id, candidate_id, retain_until_unix)
                 VALUES ('c','original',1);
                 INSERT INTO ship_candidates(claim_id, ship_candidate_id, source_candidate_id)
                 VALUES ('c','ship','resolved'), ('c','other','resolved');",
            )
            .unwrap();
            let origin = thala_domain::candidate::CandidateOrigin::ConflictResolution {
                from: "original".into(),
                ship_candidate: "ship".into(),
            };
            db.execute(
                "INSERT INTO evidence(claim_id, subject_kind, subject_id, provenance_json)
                 VALUES ('c','ship_candidate','ship',?1)",
                [serde_json::json!({"candidate_origin": origin}).to_string()],
            )
            .unwrap();
            assert!(expired_candidate_ref_claims(&db, 1).unwrap().is_empty());
            db.execute("UPDATE evidence SET subject_id = 'other'", [])
                .unwrap();
            assert_eq!(expired_candidate_ref_claims(&db, 1).unwrap().len(), 1);
        }

        #[test]
        fn deleted_branches_use_the_last_operation_per_claim_and_branch() {
            let db = history();
            db.execute_batch(
                "INSERT INTO claims(claim_id, repo) VALUES ('c','repo'), ('d','repo');
                 INSERT INTO worktrees(claim_id,branch,deleted_seq) VALUES
                 ('c','thala/c/a',1), ('c','thala/c/b',1), ('c','thala/c/live',NULL),
                 ('c','external/c',1), ('d','thala/d/a',1);
                 INSERT INTO git_operations(claim_id, kind, target_branch, requested_seq, operation_id, result_kind)
                 VALUES ('c','delete_branch','thala/c/a',1,'a','succeeded'),
                        ('c','delete_branch','thala/c/a',2,'b',NULL),
                        ('c','delete_branch','thala/c/b',1,'c','succeeded'),
                        ('c','delete_branch','thala/d/a',1,'d','succeeded');",
            ).unwrap();
            let mut repo = thala_git::fixture::RepoFixture::init(false);
            let tip = repo.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
            assert!(repo
                .cli
                .update_ref_cas("refs/heads/thala/d/a", &tip, None)
                .unwrap());
            let mut pending =
                || pending_branch_claims(&db, &mut TickGit::Single(&mut repo.cli, false)).unwrap();
            assert_eq!(pending(), ["c", "d"]);
            let fail = |code: &str| {
                let failure = GitOperationFailure::ProviderRejected {
                    code: code.to_owned(),
                    message: "測試".into(),
                };
                db.execute("UPDATE git_operations SET result_kind='failed', failure_json=?1 WHERE operation_id='b'",
                           [serde_json::to_string(&failure).unwrap()]).unwrap();
            };
            fail(DELETE_BRANCH_RETRYABLE_CODE);
            assert_eq!(pending(), ["c", "d"]);
            fail("permanent");
            assert_eq!(pending(), ["d"]);
            db.execute("UPDATE git_operations SET result_kind='succeeded', failure_json=NULL WHERE operation_id='b'", []).unwrap();
            assert_eq!(pending(), ["d"]);
        }
    }

    /// b0freezewire：keep_pending 的 job 以已提交的選模紀錄呈現；不需要 Git 子程序。
    #[cfg(test)]
    mod frozen_ready_tests {
        use super::*;
        use crate::core_loop::tests::core_api_fixture;
        use crate::core_loop::{
            dispatch_ready, load_claim_facts_for_tick, use_committed_selection_traces,
        };
        use std::collections::BTreeMap;
        use thala_domain::facts::ClaimFacts;
        use thala_domain::ids::{NonEmptyString, Seq};
        use thala_domain::job::{reconcile_pending_ready, JobRef, JobState};
        use thala_domain::next_step::NextAction;
        use thala_domain::scheduling::{
            ProfileNameKind, SchedulingActivationRecord, SchedulingPolicyRecord,
            SchedulingPolicyVersionRecord, SchedulingSelectionFacts,
        };

        fn activate(facts: &mut ClaimFacts) {
            let policy =
                SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json"))
                    .unwrap();
            facts.scheduling = Some(SchedulingSelectionFacts::new(
                SchedulingActivationRecord {
                    version: SchedulingPolicyVersionRecord {
                        revision: policy.revision.clone(),
                        policy_digest: policy.digest(),
                        schema_version: policy.schema_version,
                        policy,
                        recorded_unix: 1,
                        recorded_seq: Seq(1),
                    },
                    profile: ProfileNameKind::Balanced,
                    // 小於預留序號：預留之後沒有策略啟用或授權修訂。
                    activated_seq: Seq(1),
                    previous_activated_seq: None,
                    reason: NonEmptyString::new("測試").unwrap(),
                },
                vec![],
                vec![],
            ));
        }

        fn table_rows(connection: &Connection, sql: &str) -> Vec<String> {
            let mut statement = connection.prepare(sql).unwrap();
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))
                .unwrap()
                .map(|row| row.unwrap())
                .collect();
            rows
        }

        fn snapshot_rows(connection: &Connection) -> [Vec<String>; 3] {
            [
                table_rows(
                    connection,
                    "SELECT job_id || ':' || attempt || ':' || state FROM jobs ORDER BY job_id, attempt",
                ),
                table_rows(
                    connection,
                    "SELECT job_id || ':' || attempt || ':' || trace_json FROM job_selection_traces ORDER BY job_id, attempt",
                ),
                table_rows(
                    connection,
                    "SELECT quote(subscription) || '|' || count(*) FROM subscription_reservations GROUP BY subscription",
                ),
            ]
        }

        #[test]
        fn kept_pending_job_shows_committed_trace_and_stays_unchanged_across_rounds() {
            let (connection, persisted, config, ready) = core_api_fixture("frozen-ready", 50, 100);
            let facts = load_claim_facts_for_tick(
                &connection,
                &persisted.claim.id,
                "frozen-ready-runtime",
                10,
                &config,
            )
            .unwrap();
            dispatch_ready(&connection, &config, &facts, &ready, 10).unwrap();
            let after_dispatch = snapshot_rows(&connection);
            assert_eq!(after_dispatch[0].len(), 1);

            for _round in 0..2 {
                let mut facts = load_claim_facts_for_tick(
                    &connection,
                    &persisted.claim.id,
                    "frozen-ready-runtime",
                    11,
                    &config,
                )
                .unwrap();
                activate(&mut facts);
                let job = facts
                    .jobs
                    .iter()
                    .find(|job| job.current && matches!(job.state, JobState::Ready))
                    .expect("dispatch leaves a current Ready job")
                    .clone();
                let actions = vec![NextAction::ReadyJob(ready.clone())];
                let outcome = reconcile_pending_ready(&facts, &actions, &actions);
                assert_eq!(outcome.keep_pending, vec![job.r#ref.clone()]);
                assert!(outcome.supersede.is_empty() && outcome.dispatch.is_empty());

                // 本輪推導的紀錄（與已提交的不同）會被已提交的紀錄取代。
                let committed =
                    thala_store::facts::load_job_selection_trace(&connection, &job.r#ref)
                        .unwrap()
                        .expect("dispatch committed the selection trace");
                let mut derived = committed.clone();
                derived.entered_api = !committed.entered_api;
                let mut traces = BTreeMap::from([(job.stage.clone(), derived.clone())]);
                use_committed_selection_traces(
                    &connection,
                    &facts,
                    &outcome.keep_pending,
                    &mut traces,
                );
                assert_eq!(traces[&job.stage], committed);

                // 讀不到已提交的紀錄時沿用本輪推導的紀錄。
                let mut missing = BTreeMap::from([(job.stage.clone(), derived.clone())]);
                let unknown = JobRef {
                    job: thala_domain::ids::JobId::from("no-such-job"),
                    attempt: 1,
                };
                let mut other = facts.clone();
                other.jobs[0].r#ref = unknown.clone();
                use_committed_selection_traces(&connection, &other, &[unknown], &mut missing);
                assert_eq!(missing[&job.stage], derived);

                assert_eq!(snapshot_rows(&connection), after_dispatch);
            }
        }
    }

    #[cfg(test)]
    mod wp16_cc5_round27_tests {
        use super::*;
        use crate::core_loop::tests::{m4_approve_ship, m4_fixture_config};
        use crate::core_loop::{derive_core_step, run_git_operation, run_tick, TargetTipWatch};
        use std::collections::BTreeSet;
        use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
        use thala_domain::candidate::{CandidateIdentity, CandidateRefRecord};
        use thala_domain::child_claim::{
            child_spawn_evaluation, ChildAuthorizationSourceKind, ChildClaimAllowanceRecord,
            ChildClaimSpawnRecord,
        };
        use thala_domain::closure::Closure;
        use thala_domain::digest::Digest;
        use thala_domain::facts::ClaimFacts;
        use thala_domain::git_operation::{
            ExpectedResult, GitOperation, GitOperationKind, GitOperationResult,
        };
        use thala_domain::ids::{
            BranchName, BudgetId, ChildName, ClaimId, DecisionId, ReservationId, Seq,
        };
        use thala_domain::job::JobIsolation;
        use thala_domain::next_step::{
            Derivation, GitOperationIntent, NextAction, WaitingCondition,
        };
        use thala_domain::plan::StageInput;
        use thala_domain::ports::GitHistoryPort;
        use thala_domain::ship_candidate::TargetTip;
        use thala_domain::snapshot::SnapshotBody;
        use thala_domain::workflow::{ChildClaimDeclaration, Workflow};
        use thala_git::fixture::RepoFixture;
        use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

        fn parent_with_child() -> (RepoFixture, Connection, ClaimFacts, GitOperationIntent) {
            let fixture = RepoFixture::init(false);
            let target = fixture.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
            let source = fixture.commit_file("source.txt", b"verified source\n", "source");
            fixture.branch("source", &source);
            fixture.branch("main", &target);
            let identity = fixture
                .cli
                .candidate_identity_of(&ClaimId::from("wp16-parent"), &source, &target)
                .unwrap();
            let mut facts = ClaimFactsBuilder::new("wp16-parent")
                .accepted_candidate_identity(identity)
                .build();
            facts.claim.target_branch = BranchName::from("main");
            facts.merge_queue.current_tip = target.clone();
            facts
                .gate_sources
                .values_mut()
                .for_each(|value| *value = target.clone());
            for snapshot in facts.snapshots.values_mut() {
                if let SnapshotBody::GitTargetTip(tip) = &snapshot.body {
                    let mut tip = tip.clone();
                    tip.commit = target.clone();
                    *snapshot = thala_domain::snapshot::Snapshot::new(
                        snapshot.kind,
                        snapshot.observed_seq,
                        SnapshotBody::GitTargetTip(tip),
                    )
                    .unwrap();
                }
            }

            let child_workflow: Workflow = serde_json::from_str(include_str!(
                "../../thala-domain/tests/fixtures/workflow/multi_producer_integrate.json"
            ))
            .unwrap();
            let name = ChildName::from("research");
            let mut template = serde_json::to_value(&facts.spec).unwrap();
            template["id"] = "{parent_claim}+{child_name}".into();
            facts.workflow.children.push(ChildClaimDeclaration {
                name: name.clone(),
                workflow: child_workflow.identity(),
                spec_template: serde_json::to_string(&template).unwrap(),
            });
            let workflow = facts.workflow.identity();
            facts.claim.workflow = workflow.clone();
            let plan = facts.plan.as_mut().unwrap();
            plan.workflow = workflow;
            plan.stages[0]
                .inputs
                .push(StageInput::ChildOutput(name.clone()));
            facts.authorization.child_claim_allowance = Some(ChildClaimAllowanceRecord {
                allowed_children: [name].into_iter().collect(),
                budget_units_per_child: Units(30),
                total_budget_units: Units(90),
                max_children: 4,
            });
            facts.budgets.push(
                Budget::new(
                    BudgetId::from("wp16-parent-budget"),
                    BudgetScope::Claim,
                    BudgetOwner::Claim(facts.claim.id.clone()),
                    Units(100),
                )
                .unwrap(),
            );

            let connection = thala_store::connection::open_in_memory().unwrap();
            thala_store::write::insert_workflow(&connection, &child_workflow).unwrap();
            write_claim_facts_fixture(&connection, &facts).unwrap();
            let parent =
                thala_store::facts::load_claim_facts(&connection, &ClaimId::from("wp16-parent"))
                    .unwrap();
            let intent = child_spawn_evaluation(&parent, &ChildName::from("research")).unwrap();
            thala_store::write::spawn_child_claim(&connection, &intent, 5_000)
                .unwrap()
                .unwrap();

            let tip = TargetTip {
                repo: facts.claim.repo.clone(),
                branch: facts.claim.target_branch.clone(),
                commit: target,
            };
            let intent = GitOperationIntent::FormShipCandidate {
                source: facts.candidates[0].id.clone(),
                source_commit: source,
                target: tip,
                strategy: thala_domain::ship_candidate::MergeStrategy::MergeCommit,
            };
            (fixture, connection, facts, intent)
        }

        fn advance_parent_to_merged(
            fixture: &mut RepoFixture,
            connection: &Connection,
            facts: &ClaimFacts,
            form: &GitOperationIntent,
        ) {
            run_git_operation(connection, &mut fixture.cli, facts, form).unwrap();
            let formed = thala_store::facts::load_claim_facts(connection, &facts.claim.id).unwrap();
            let approved = m4_approve_ship(connection, &formed);
            let Derivation::Continue(step) = derive_core_step(&approved, &mut fixture.cli, &[])
            else {
                panic!("parent must derive its merge after final approval");
            };
            let merge = step
                .actions()
                .iter()
                .find_map(|action| match action {
                    NextAction::GitOperation(intent @ GitOperationIntent::Merge(_)) => {
                        Some(intent.clone())
                    }
                    _ => None,
                })
                .expect("parent merge intent");
            run_git_operation(connection, &mut fixture.cli, &approved, &merge).unwrap();
        }

        #[test]
        fn projection_errors_follow_cascade_failure_and_terminal_retry() {
            let (mut fixture, connection, facts, form) = parent_with_child();
            let config = m4_fixture_config(&fixture, &facts);
            std::fs::create_dir_all(&config.paths.skills_root).unwrap();
            std::fs::create_dir_all(&config.paths.skill_cache_root).unwrap();
            advance_parent_to_merged(&mut fixture, &connection, &facts, &form);
            connection.execute_batch("CREATE TEMP TRIGGER projection_fail_child BEFORE UPDATE OF closure_kind ON claims WHEN OLD.claim_id = 'wp16-parent+research' AND NEW.closure_kind IS NOT NULL BEGIN SELECT RAISE(ABORT, 'injected child cascade failure'); END;").unwrap();
            let mut tips = TargetTipWatch::default();
            run_tick(
                &connection,
                &config,
                "runtime",
                JobIsolation::UidSeparated,
                &mut fixture.cli,
                &mut tips,
            )
            .unwrap();
            let view = thala_store::facts::load_derived_view(&connection, &facts.claim.id)
                .unwrap()
                .unwrap();
            let errors = view.rendered.projection_errors.as_ref().unwrap();
            assert_eq!(errors.len(), 1);
            assert_eq!(errors[0].code, "parent_done_cascade_failed");
            assert_eq!(
                view.rendered.blocked_reasons,
                Some(vec![thala_domain::next_step::BlockedReason::NoLegalPath {
                    diagnostics: vec![thala_domain::next_step::Diagnostic::ResourcePolicy(
                        view.rendered.actions[0].clone()
                    )]
                }])
            );
            connection
                .execute_batch("DROP TRIGGER projection_fail_child;")
                .unwrap();
            run_tick(
                &connection,
                &config,
                "runtime",
                JobIsolation::UidSeparated,
                &mut fixture.cli,
                &mut tips,
            )
            .unwrap();
            let terminal = thala_store::facts::load_derived_view(&connection, &facts.claim.id)
                .unwrap()
                .unwrap();
            assert!(terminal.closed);
            assert!(serde_json::to_value(&terminal.rendered)
                .unwrap()
                .get("projection_errors")
                .is_none());
            use thala_domain::projection::{MonitorQuery, MonitorReply};
            let query = |request| {
                crate::monitor::server::query(
                    &connection,
                    &request,
                    std::path::Path::new(&config.paths.state_dir),
                    std::path::Path::new(&config.paths.runtime_root),
                )
            };
            let MonitorReply::NextStep(next) = query(MonitorQuery::NextStep {
                claim: facts.claim.id.clone(),
            }) else {
                panic!("expected next step")
            };
            assert!(serde_json::to_value(next.rendered)
                .unwrap()
                .get("projection_errors")
                .is_none());
            let MonitorReply::Status(status) = query(MonitorQuery::Status { claim: None }) else {
                panic!("expected status")
            };
            let item = status
                .claims
                .iter()
                .find(|item| item.claim == facts.claim.id)
                .unwrap();
            assert!(serde_json::to_value(&item.rendered)
                .unwrap()
                .get("projection_errors")
                .is_none());
        }

        #[test]
        fn done_persists_terminal_views_for_parent_and_child() {
            let (mut fixture, connection, facts, form) = parent_with_child();
            let child = ClaimId::from("wp16-parent+research");
            let config = m4_fixture_config(&fixture, &facts);
            std::fs::create_dir_all(&config.paths.skills_root).unwrap();
            std::fs::create_dir_all(&config.paths.skill_cache_root).unwrap();
            advance_parent_to_merged(&mut fixture, &connection, &facts, &form);
            let mut tips = TargetTipWatch::default();
            run_tick(
                &connection,
                &config,
                "runtime",
                JobIsolation::UidSeparated,
                &mut fixture.cli,
                &mut tips,
            )
            .unwrap();
            let views: Vec<_> = [&facts.claim.id, &child]
                .iter()
                .map(|id| {
                    let view = thala_store::facts::load_derived_view(&connection, id)
                        .unwrap()
                        .expect("終局 view");
                    assert!(view.closed);
                    assert!(view.rendered.actions.is_empty());
                    assert!(view.questions.is_empty());
                    view
                })
                .collect();
            run_tick(
                &connection,
                &config,
                "runtime",
                JobIsolation::UidSeparated,
                &mut fixture.cli,
                &mut tips,
            )
            .unwrap();
            for view in views {
                let after = thala_store::facts::load_derived_view(&connection, &view.claim)
                    .unwrap()
                    .unwrap();
                assert_eq!(after.facts_seq, view.facts_seq);
                assert_eq!(after.derived_unix, view.derived_unix);
            }
        }

        #[test]
        fn terminal_views_have_empty_rendered_state_across_ticks() {
            let (mut fixture, connection, facts, form) = parent_with_child();
            let child = ClaimId::from("wp16-parent+research");
            let config = m4_fixture_config(&fixture, &facts);
            std::fs::create_dir_all(&config.paths.skills_root).unwrap();
            std::fs::create_dir_all(&config.paths.skill_cache_root).unwrap();
            advance_parent_to_merged(&mut fixture, &connection, &facts, &form);
            let mut tips = TargetTipWatch::default();
            let mut previous = Vec::new();
            for tick in 0..2 {
                run_tick(
                    &connection,
                    &config,
                    "runtime",
                    JobIsolation::UidSeparated,
                    &mut fixture.cli,
                    &mut tips,
                )
                .unwrap();
                for (index, id) in [&facts.claim.id, &child].iter().enumerate() {
                    let view = thala_store::facts::load_derived_view(&connection, id)
                        .unwrap()
                        .unwrap();
                    let json = serde_json::to_value(&view).unwrap();
                    assert!(view.closed);
                    assert_eq!(json["rendered"]["actions"], serde_json::json!([]));
                    assert!(json["rendered"].get("blocked_reasons").is_none());
                    assert!(json["rendered"].get("waiting_conditions").is_none());
                    assert_eq!(
                        view.rendered,
                        thala_domain::projection::NextStepView {
                            actions: vec![],
                            action_attempts: vec![],
                            selection_traces: Default::default(),
                            blocked_reasons: None,
                            waiting_conditions: None,
                            projection_errors: None,
                        }
                    );
                    if tick == 0 {
                        previous.push((view.facts_seq, view.derived_unix));
                    } else {
                        assert_eq!((view.facts_seq, view.derived_unix), previous[index]);
                    }
                }
            }
        }

        #[test]
        fn terminal_views_keep_claim_identity_for_parent_and_cascaded_child() {
            let (mut fixture, connection, facts, form) = parent_with_child();
            let child = ClaimId::from("wp16-parent+research");
            let config = m4_fixture_config(&fixture, &facts);
            std::fs::create_dir_all(&config.paths.skills_root).unwrap();
            std::fs::create_dir_all(&config.paths.skill_cache_root).unwrap();
            advance_parent_to_merged(&mut fixture, &connection, &facts, &form);
            let mut tips = TargetTipWatch::default();
            run_tick(
                &connection,
                &config,
                "runtime",
                JobIsolation::UidSeparated,
                &mut fixture.cli,
                &mut tips,
            )
            .unwrap();
            for id in [&facts.claim.id, &child] {
                let view = thala_store::facts::load_derived_view(&connection, id)
                    .unwrap()
                    .expect("終局 view");
                assert!(view.closed);
                let stored = thala_store::facts::load_claim_facts(&connection, id).unwrap();
                assert_eq!(view.repo, Some(stored.claim.repo.clone()));
                assert_eq!(view.workflow_identity, Some(stored.claim.workflow.clone()));
                assert_eq!(view.workflow_kind, Some(stored.workflow.kind));
                assert_eq!(view.target_branch, Some(stored.claim.target_branch.clone()));
                assert_eq!(view.issue, stored.claim.issue.clone());
                assert_eq!(view.parent, stored.claim.parent.clone());
                assert_eq!(view.root, Some(stored.claim.root.clone()));
            }
            let child_view = thala_store::facts::load_derived_view(&connection, &child)
                .unwrap()
                .unwrap();
            assert_eq!(child_view.parent, Some(facts.claim.id.clone()));
        }

        #[test]
        fn terminal_view_failure_does_not_stop_other_claims() {
            let (mut fixture, connection, facts, form) = parent_with_child();
            let mut other = ClaimFactsBuilder::new("zz-other").build();
            for snapshot in other.snapshots.values_mut() {
                *snapshot = thala_domain::snapshot::Snapshot::new(
                    snapshot.kind,
                    Seq(snapshot.observed_seq.0 + 100),
                    snapshot.body.clone(),
                )
                .unwrap();
            }
            write_claim_facts_fixture(&connection, &other).unwrap();
            let config = m4_fixture_config(&fixture, &facts);
            std::fs::create_dir_all(&config.paths.skills_root).unwrap();
            std::fs::create_dir_all(&config.paths.skill_cache_root).unwrap();
            advance_parent_to_merged(&mut fixture, &connection, &facts, &form);
            connection.execute_batch("CREATE TEMP TRIGGER fail_terminal_view BEFORE INSERT ON derived_views WHEN NEW.claim_id = 'wp16-parent' BEGIN SELECT RAISE(ABORT, 'injected view failure'); END;").unwrap();
            let mut tips = TargetTipWatch::default();
            run_tick(
                &connection,
                &config,
                "runtime",
                JobIsolation::UidSeparated,
                &mut fixture.cli,
                &mut tips,
            )
            .unwrap();
            assert!(
                thala_store::facts::load_claim_facts(&connection, &facts.claim.id)
                    .unwrap()
                    .claim
                    .closure
                    .is_some()
            );
            assert!(
                thala_store::facts::load_derived_view(&connection, &other.claim.id)
                    .unwrap()
                    .is_some()
            );
        }

        #[test]
        fn m5_wp16_parent_merge_and_child_same_tick_closes_both() {
            let (mut fixture, connection, facts, form) = parent_with_child();
            let child = ClaimId::from("wp16-parent+research");
            let config = m4_fixture_config(&fixture, &facts);
            std::fs::create_dir_all(&config.paths.skills_root).unwrap();
            std::fs::create_dir_all(&config.paths.skill_cache_root).unwrap();
            advance_parent_to_merged(&mut fixture, &connection, &facts, &form);
            connection
                .execute_batch(
                    "CREATE TEMP TRIGGER fail_child_cascade_once
                     BEFORE UPDATE OF closure_kind ON claims
                     WHEN OLD.claim_id = 'wp16-parent+research' AND NEW.closure_kind IS NOT NULL
                     BEGIN SELECT RAISE(ABORT, 'injected child cascade failure'); END;",
                )
                .unwrap();

            let mut tips = TargetTipWatch::default();
            run_tick(
                &connection,
                &config,
                "runtime",
                JobIsolation::UidSeparated,
                &mut fixture.cli,
                &mut tips,
            )
            .unwrap();
            let parent_after_failure =
                thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
            let child_after_failure =
                thala_store::facts::load_claim_facts(&connection, &child).unwrap();
            assert!(parent_after_failure.claim.closure.is_none());
            assert!(child_after_failure.claim.closure.is_none());
            let blocked = thala_store::facts::load_derived_view(&connection, &facts.claim.id)
                .unwrap()
                .expect("failed cascade must persist a view");
            assert_eq!(blocked.rendered.actions.len(), 1);
            assert!(blocked.rendered.actions[0].starts_with("目前受阻：父 claim 結案級聯失敗："));
            assert!(blocked.rendered.actions[0].contains("injected child cascade failure"));
            assert!(
                thala_store::facts::load_derived_view(&connection, &child)
                    .unwrap()
                    .is_some(),
                "the same tick must continue processing the other open claim"
            );

            connection
                .execute_batch("DROP TRIGGER fail_child_cascade_once;")
                .unwrap();
            tips = TargetTipWatch::default();
            run_tick(
                &connection,
                &config,
                "runtime",
                JobIsolation::UidSeparated,
                &mut fixture.cli,
                &mut tips,
            )
            .unwrap();
            let parent_after_retry =
                thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
            let child_after_retry =
                thala_store::facts::load_claim_facts(&connection, &child).unwrap();
            assert!(matches!(
                parent_after_retry.claim.closure,
                Some(Closure::Done(_))
            ));
            assert!(child_after_retry.claim.closure.is_some());
            let recovered = thala_store::facts::load_derived_view(&connection, &facts.claim.id)
                .unwrap()
                .expect("successful retry must refresh the parent view");
            assert!(!recovered
                .rendered
                .actions
                .iter()
                .any(|action| action.contains("級聯失敗")));
            assert!(recovered.closed);
        }

        #[test]
        fn m5_wp16_child_waiting_parent_has_no_main_agent_question() {
            let mut child = ClaimFactsBuilder::new("wp16-parent+research")
                .accepted_candidate("tree-research", "T0")
                .build();
            child.claim.parent = Some(ClaimId::from("wp16-parent"));
            child.claim.root = ClaimId::from("wp16-parent");
            child.budgets.push(
                Budget::new(
                    BudgetId::from("wp16-child-budget"),
                    BudgetScope::Claim,
                    BudgetOwner::Claim(child.claim.id.clone()),
                    Units(30),
                )
                .unwrap(),
            );
            child.merge_queue.position = None;
            child.merge_queue.is_head = false;
            let integration = thala_domain::ids::AcceptanceCriterionId::from("AC-3");
            child
                .spec
                .acceptance_criteria
                .retain(|criterion| criterion.id != integration);
            for binding in &mut child.workflow.bindings {
                binding.satisfies.retain(|id| id != &integration);
            }
            let workflow = child.workflow.identity();
            child.claim.workflow = workflow.clone();
            let plan = child.plan.as_mut().unwrap();
            plan.workflow = workflow;
            plan.acceptance_mapping.remove(&integration);
            plan.required_closing_operations =
                BTreeSet::from([GitOperationKind::CreateCandidateRef]);
            child.authorization.allowed_git_operations =
                BTreeSet::from([GitOperationKind::CreateCandidateRef]);
            let candidate = child.candidates[0].id.clone();
            let spec_digest = child.spec.content_digest();
            for evidence in &mut child.evidence {
                if let Some(digest) = evidence
                    .required_surfaces
                    .get_mut(&thala_domain::candidate::Surface::Spec)
                {
                    *digest = spec_digest;
                }
            }
            let operation = thala_domain::ids::OperationId::from("wp16-child-ref");
            let CandidateIdentity::Git { tree, .. } = &child.candidates[0].identity else {
                panic!("child output fixture candidate is Git");
            };
            let source = thala_testkit::builders::facts_git_for_test(&child)
                .commit_of_candidate(&child.candidates[0].identity);
            child.git_operations.push(GitOperation {
                id: operation.clone(),
                claim: child.claim.id.clone(),
                kind: GitOperationKind::CreateCandidateRef,
                expected_source: source,
                expected_target: None,
                strategy: None,
                expected_result: Some(ExpectedResult::ResultTree(tree.clone())),
                ship_candidate: None,
                candidate: Some(candidate.clone()),
                child_candidate: None,
                requested_seq: Seq(10),
                result: Some(GitOperationResult::Succeeded {
                    receipt: None,
                    ship_candidate: None,
                    pr_number: None,
                    resync: None,
                    archive: None,
                    completed_seq: Seq(11),
                }),
            });
            child.candidate_refs.push(CandidateRefRecord {
                claim: child.claim.id.clone(),
                candidate: candidate.clone(),
                ref_name: format!("refs/thala/candidates/{}/{}", child.claim.id, candidate),
                created_by: operation,
                recycled_by: None,
                retain_until_unix: None,
            });
            child.spawn_record = Some(ChildClaimSpawnRecord {
                child: child.claim.id.clone(),
                parent: ClaimId::from("wp16-parent"),
                name: ChildName::from("research"),
                source: ChildAuthorizationSourceKind::ParentAllowance,
                decision: DecisionId::from("spawn-research"),
                child_authorization_digest: Digest::of("child-auth"),
                parent_authorization_version: 1,
                budget_units: Units(30),
                parent_reservation: ReservationId::from("hold:wp16-parent+research"),
                intent_digest: Digest::of("spawn-intent"),
                recorded_unix: 1,
                recorded_seq: Seq(1),
            });
            child.parent_declares_child_output = Some(true);
            assert_eq!(
                thala_domain::child_claim::child_output_ready(&child),
                Some(candidate)
            );
            let step = match thala_domain::next_step::derive_next_step(
                &child,
                &thala_testkit::builders::facts_git_for_test(&child),
                &thala_domain::ports::DeterministicFallback,
            ) {
                Derivation::Continue(step) => step,
                Derivation::Close(closure) => panic!("child should stay open: {closure:?}"),
            };
            assert_eq!(
                step.actions(),
                [NextAction::Waiting(WaitingCondition::ParentIntegration(
                    ClaimId::from("wp16-parent")
                ))]
            );
            assert!(!step
                .actions()
                .iter()
                .any(|action| matches!(action, NextAction::AskMainAgent(_))));
        }
    }
}

mod periodic_skill_scan {
    use std::sync::{Mutex, OnceLock};

    use thala_store::connection::Connection;

    use crate::config::DaemonConfig;

    static LAST_SCAN_UNIX: OnceLock<Mutex<Option<u64>>> = OnceLock::new();

    pub(super) fn tick(
        connection: &Connection,
        config: &DaemonConfig,
        now: u64,
    ) -> std::io::Result<()> {
        let state = LAST_SCAN_UNIX.get_or_init(|| Mutex::new(None));
        let mut last = state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if last.is_some_and(|previous| {
            now.saturating_sub(previous) < config.skill_scan_interval_secs.max(1)
        }) {
            return Ok(());
        }
        *last = Some(now);
        match super::scan_skills(connection, config, now) {
            Ok(snapshot) => super::insert_skill_snapshot(connection, snapshot, now),
            Err(error) => {
                // Doctor is file-backed by the daemon; this Core-side diagnostic carries no new
                // durable field and leaves the previous completed generation in force.
                eprintln!("SkillGenerationIncomplete: {error}");
                Ok(())
            }
        }
    }
}

#[cfg(feature = "test-support")]
pub use cleanup::run_for_test as cleanup_for_test;

/// WP13 檔尾子模組：Core 端的儲存故障閂接線（規格 §11.2；m4-g4-r1-rulings (d)）。Core 主迴圈（WP9 擁有）
/// 在 tick 錯誤處理處以一行呼叫 [`storage_fault_wiring::observe_tick`]：儲存類錯誤觸發 Core 的行程內閂、
/// 寫故障檔（容器模式），並在此等到退避到期才回到主迴圈，所以收取、派工與狀態寫入不會每個 tick 重試；
/// 成功的 tick 計入連續成功數，連續 2 次即解除閂（Core 不做寫入探測，探測屬 daemon）。通知 compaction
/// 依同一裁決改在 daemon 端（`retention::tick`），本檔不再有 compaction 子模組。
pub mod storage_fault_wiring {
    use std::io;

    use crate::config::DaemonConfig;

    /// 回報一次 Core tick 的結果（見模組說明）；等待退避期間仍觀察停止請求。
    pub fn observe_tick(result: &io::Result<()>, config: &DaemonConfig) {
        let path = crate::storage_fault::fault_path(config);
        crate::storage_fault::observe_tick("core", result, path.as_deref(), &|| {
            super::stop_requested(&config.paths.state_dir)
        });
    }
}
/// WP10's Core-side half of forge refresh. The main Core reconciliation owner invokes this module
/// after it has derived a trace; this package deliberately keeps the integration at the file tail
/// so it does not alter WP9's loop ownership.
mod forge_intent {
    use std::io;

    use thala_domain::facts::ClaimFacts;
    use thala_domain::forge::{ForgeRefreshIntent, ForgeRefreshReason};
    use thala_domain::ids::Seq;
    use thala_domain::next_step::DerivationTrace;

    pub(super) fn request_for_claim(
        connection: &thala_store::connection::Connection,
        facts: &ClaimFacts,
        trace: &DerivationTrace,
        repo_slug: &str,
    ) -> io::Result<usize> {
        request_for_repo(connection, facts, trace, repo_slug, None)
    }

    pub(super) fn request_for_repo(
        connection: &thala_store::connection::Connection,
        facts: &ClaimFacts,
        trace: &DerivationTrace,
        repo_slug: &str,
        repo_id: Option<&str>,
    ) -> io::Result<usize> {
        let keys = thala_domain::forge::forge_refresh_needed(facts, trace, repo_slug, 0);
        let mut requested = 0;
        for key in keys {
            let key = if let Some(id) = repo_id {
                key.for_repo(id)
            } else {
                key
            };
            if thala_store::write::request_forge_refresh(
                connection,
                &ForgeRefreshIntent {
                    key,
                    reason: ForgeRefreshReason::Dependency,
                    claim: Some(facts.claim.id.clone()),
                    requested_seq: Seq(0),
                },
            )
            .map_err(|error| io::Error::other(error.to_string()))?
            {
                requested += 1;
            }
        }
        Ok(requested)
    }
}

#[cfg(test)]
mod forge_intent_tests {
    use thala_domain::forge::ForgeObjectKey;
    use thala_domain::git_operation::{GitOperation, GitOperationKind, GitOperationResult};
    use thala_domain::ids::{AcceptanceCriterionId, OperationId, Seq};
    use thala_domain::next_step::{
        AcceptanceCriterionEvaluation, CriterionVerdict, DefinitionStatus, DerivationTrace,
        ReconcileSummary,
    };
    use thala_domain::snapshot::SnapshotKind;
    use thala_domain::spec::{AcceptanceCriterion, GherkinScenario, VerificationKind};
    use thala_testkit::builders::ClaimFactsBuilder;

    use super::forge_intent::request_for_claim;

    #[test]
    fn x8_core_creates_only_the_missing_pr_refresh_intent() {
        let connection = thala_store::connection::open_in_memory().unwrap();
        let mut facts = ClaimFactsBuilder::new("forge-dependent-claim").build();
        let criterion = AcceptanceCriterionId::from("pr-observation");
        facts.spec.acceptance_criteria.push(AcceptanceCriterion {
            id: criterion.clone(),
            statement: "a current PR observation exists".into(),
            verification: VerificationKind::GitSnapshot {
                kind: SnapshotKind::PullRequest,
            },
            gherkin: Vec::<GherkinScenario>::new(),
        });
        facts.git_operations.push(GitOperation {
            id: OperationId::from("create-pr"),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::CreatePullRequest,
            expected_source: None,
            expected_target: None,
            strategy: None,
            expected_result: None,
            ship_candidate: None,
            candidate: None,
            child_candidate: None,
            requested_seq: Seq(1),
            result: Some(GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: None,
                pr_number: Some(42),
                resync: None,
                archive: None,
                completed_seq: Seq(2),
            }),
        });
        let trace = DerivationTrace {
            reconciled: ReconcileSummary {
                applied_results: Vec::new(),
                history_only: Vec::new(),
                pending_git_ops: Vec::new(),
                target_moved_to: None,
                merge_reconciliation: None,
                current_tip: facts.merge_queue.current_tip.clone(),
                current_source: None,
                active_ship: None,
                children_terminal: Default::default(),
                running_current: Vec::new(),
                retry_counts: Default::default(),
                adversarial_rounds: 0,
            },
            definitions: DefinitionStatus {
                ok: true,
                problems: Vec::new(),
                low_confidence: Vec::new(),
            },
            criteria: vec![AcceptanceCriterionEvaluation {
                id: criterion,
                verdict: CriterionVerdict::Missing,
            }],
            producers: Vec::new(),
            authorized: Vec::new(),
            removed: Vec::new(),
            scheduled: Vec::new(),
            judgments: Vec::new(),
            queue_event: None,
            derived_approval: None,
        };

        assert_eq!(
            request_for_claim(&connection, &facts, &trace, "example/thala").unwrap(),
            1
        );
        assert_eq!(
            thala_store::facts::load_forge_refresh_requests(&connection, true)
                .unwrap()
                .into_iter()
                .map(|request| request.key)
                .collect::<Vec<_>>(),
            vec![ForgeObjectKey("pr:example/thala#42".into())]
        );
    }
}

mod fallback {
    use super::*;
    use thala_domain::authorization::AgentModel;
    use thala_domain::budget::{pi_dispatchable_remaining, Budget, BudgetScope};
    pub(super) fn apply_selection(
        step: &mut NextStep,
        mut traces: BTreeMap<thala_domain::ids::StageId, thala_domain::resource::FallbackTrace>,
        config: &DaemonConfig,
        connection: &Connection,
    ) -> io::Result<()> {
        let pi_available = pi_available(connection, config, None)?;
        for trace in traces.values_mut() {
            if !pi_available && trace.refusal.as_deref() == Some("API budget 不足") {
                trace.refusal = Some("pi 不可用".into());
            }
            let model = trace
                .selected
                .as_ref()
                .or_else(|| trace.candidates.iter().find(|model| model.harness == "pi"));
            trace.api_estimate = Some(model.map_or_else(
                || {
                    config
                        .api_profiles
                        .first()
                        .map_or(Units(1), |profile| profile.reserve_units_per_job)
                },
                |model| api_dispatch_estimate(config, model),
            ));
        }
        step.selection_traces = traces;
        Ok(())
    }

    // Discovery is read from the latest non-isolated observation of each harness, rather
    // than the latest AgentCapability snapshot, which may contain only another harness.
    fn pi_available(
        connection: &Connection,
        config: &DaemonConfig,
        model: Option<&AgentModel>,
    ) -> io::Result<bool> {
        let (discoveries, _) =
            thala_store::facts::load_runtime_agent_observations(connection).map_err(store_error)?;
        let Some(discovery) = discoveries
            .iter()
            .find(|record| record.harness == HarnessKind::Pi)
            .filter(|record| record.cli_present && record.login == LoginState::LoggedIn)
        else {
            return Ok(false);
        };
        Ok(config.api_profiles.iter().any(|profile| {
            thala_domain::agent::api_profile_login_state(profile, true) == LoginState::LoggedIn
                && profile.models.iter().any(|candidate| {
                    discovery.available_models.contains(candidate)
                        && model.map_or(true, |model| {
                            model.harness == "pi" && model.model == *candidate
                        })
                })
        }))
    }

    pub(super) fn pi_dispatch_available(
        connection: &Connection,
        config: &DaemonConfig,
        model: &AgentModel,
    ) -> io::Result<bool> {
        pi_available(connection, config, Some(model))
    }

    pub(super) fn apply_api_budget_config(
        connection: &Connection,
        facts: &mut ClaimFacts,
        config: &DaemonConfig,
    ) -> io::Result<()> {
        ensure_configured_api_budgets(connection, config)?;
        let budgets =
            thala_store::facts::load_api_budget_by_profile(connection).map_err(store_error)?;
        facts.api_reserved_jobs.clear();
        facts.api_budget_models = None;
        facts.resources.api_budget_remaining = Units(0);
        if !pi_available(connection, config, None)? {
            return Ok(());
        }
        let remaining = budgets
            .iter()
            .map(|(profile, budget)| (profile.clone(), budget.remaining_after_release(Units(0))))
            .collect();
        facts.resources.api_budget_remaining = Units(api_budget_remaining_for_profiles(
            &remaining,
            &config.api_profiles,
        ));
        facts.api_budget_models = Some(
            config
                .api_profiles
                .iter()
                .filter(|profile| dispatchable_for_profile(&remaining, profile).0 > 0)
                .flat_map(|profile| profile.models.iter().cloned())
                .collect(),
        );
        // 每個 profile 獨立計算。只讓原 job 在同一個 profile 內扣回自己的未結算預留。
        for job in facts.jobs.iter().filter(|job| {
            job.current && job.state == JobState::Ready && job.agent_model.harness == "pi"
        }) {
            let Some(profile) = thala_domain::agent::api_profile_for_model(
                &config.api_profiles,
                &job.agent_model.model,
            ) else {
                continue;
            };
            let reservation = thala_domain::budget::api_reservation_id(&job.r#ref);
            let Some(entry) = facts
                .ledger
                .iter()
                .filter(|entry| entry.reservation == reservation)
                .max_by_key(|entry| entry.seq)
            else {
                continue;
            };
            let provider = thala_domain::budget::api_budget_provider(&profile.profile);
            if entry.kind != LedgerKind::Reserve || !facts.budgets.iter().any(|budget| {
                budget.id == entry.budget
                    && matches!(&budget.owner, BudgetOwner::Api { provider: p } if p == &provider)
            }) || !pi_dispatch_available(connection, config, &job.agent_model)?
            {
                continue;
            }
            let Some(budget) = budgets.get(&profile.profile) else {
                continue;
            };
            if budget.remaining_after_release(entry.amount).0 >= profile.reserve_units_per_job.0 {
                facts.api_reserved_jobs.insert(job.r#ref.clone());
            }
        }
        Ok(())
    }

    pub(super) fn ensure_configured_api_budgets(
        connection: &Connection,
        config: &DaemonConfig,
    ) -> io::Result<()> {
        use rusqlite::OptionalExtension;
        for profile in &config.api_profiles {
            if profile.budget_version == 0 || profile.profile.is_empty() {
                continue;
            }
            let id = thala_domain::budget::api_budget_id(&profile.profile, profile.budget_version);
            let exists: Option<i64> = connection
                .query_row(
                    "SELECT 1 FROM budgets WHERE budget_id = ?1",
                    [id.as_ref()],
                    |row| row.get(0),
                )
                .optional()
                .map_err(store_error)?;
            if exists.is_some() {
                continue;
            }
            let limit = config
                .api_budget_limits
                .get(&profile.profile)
                .copied()
                .unwrap_or(Units(0));
            let budget = Budget::new(
                id,
                BudgetScope::Api,
                BudgetOwner::Api {
                    provider: thala_domain::budget::api_budget_provider(&profile.profile),
                },
                limit,
            )
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
            match thala_store::write::insert_budget(connection, &budget) {
                Ok(()) => {}
                Err(thala_store::connection::StoreError::ReleaseSwitchInProgress) => {
                    eprintln!("維護中，略過 API budget 建立：{}", profile.profile);
                }
                Err(error) => return Err(store_error(error)),
            }
        }
        Ok(())
    }

    fn dispatchable_for_profile(
        remaining: &BTreeMap<String, Units>,
        profile: &thala_domain::agent::ApiProfileRecord,
    ) -> Units {
        let raw = remaining.get(&profile.profile).copied().unwrap_or(Units(0));
        pi_dispatchable_remaining(raw, profile.reserve_units_per_job)
    }

    pub(super) fn api_budget_remaining_for_profiles(
        remaining: &BTreeMap<String, thala_domain::budget::Units>,
        profiles: &[thala_domain::agent::ApiProfileRecord],
    ) -> u64 {
        profiles.iter().fold(0_u64, |total, profile| {
            total.saturating_add(dispatchable_for_profile(remaining, profile).0)
        })
    }

    #[cfg(test)]
    pub(super) fn selection_trace(
        config: &DaemonConfig,
        facts: &ClaimFacts,
        ready: &thala_domain::next_step::ReadyJob,
    ) -> thala_domain::resource::FallbackTrace {
        let authorization = facts
            .latest_authorization
            .as_ref()
            .unwrap_or(&facts.authorization);
        thala_domain::resource::fallback_trace_with_demand(
            &authorization.allowed_agent_models,
            &facts.resources,
            authorization.api_fallback,
            api_dispatch_estimate(config, &ready.agent_model),
            &thala_domain::resource::QuotaDemandFacts::new(
                facts.resources.reservation_quota_pct_for(ready.persona),
            ),
        )
    }

    pub(super) fn api_dispatch_estimate(
        config: &DaemonConfig,
        model: &thala_domain::authorization::AgentModel,
    ) -> Units {
        if model.harness == "pi" {
            if let Some(profile) =
                thala_domain::agent::api_profile_for_model(&config.api_profiles, &model.model)
            {
                return profile.reserve_units_per_job;
            }
        }
        config
            .api_profiles
            .first()
            .map(|profile| profile.reserve_units_per_job)
            .unwrap_or(Units(1))
    }
}

#[cfg(test)]
use fallback::{api_budget_remaining_for_profiles, selection_trace};

/// M5 WP7（§8.2、§5.6 第 2 點）：實際並行上限的 facts 收斂、派工前 per_provider 把關與 approval wait。
mod m5_concurrency {
    use std::collections::BTreeMap;
    use std::io;

    use thala_domain::agent::ApiProfileRecord;
    use thala_domain::authorization::AgentModel;
    use thala_domain::facts::ClaimFacts;
    use thala_domain::ids::ClaimId;
    use thala_domain::next_step::{NextAction, NextStep, Question};
    use thala_domain::resource::ConcurrencyLimitRecord;
    use thala_domain::trial::ProviderKind;
    use thala_store::connection::Connection;

    use super::store_error;
    use crate::config::DaemonConfig;

    /// 設定的硬上限（§4.12 `DaemonConfig.concurrency_limits`）；缺欄時維持 M4 行為，僅取 claim 授權。
    pub(super) fn configured_limits(config: &DaemonConfig) -> Option<ConcurrencyLimitRecord> {
        config.concurrency_limits.clone()
    }

    /// 載入 facts 後把設定的硬上限併入 `ResourceFacts.concurrency_limits`（store 已先算好其他 active
    /// claim 授權的最小值，§8.2 第 3 點的「由 store 先算好」），並在設定了 per_provider 時補
    /// `running_jobs_per_provider`，並把同一份 model→provider 對應傳給 next_step 與 store 派工交易。
    pub(super) fn apply(
        connection: &Connection,
        facts: &mut ClaimFacts,
        config: &DaemonConfig,
    ) -> io::Result<()> {
        apply_with_limits(
            connection,
            facts,
            &config.api_profiles,
            configured_limits(config).as_ref(),
        )?;
        facts.resources.reservation_quota_pct = config.quota_reservation_pct.clone();
        // 與派工交易用同一個上限。授權限制的是同時執行的 job 數，不是保留中的 worktree 數。
        facts.resources.workspace_capacity = config.worktree_capacity.saturating_sub(
            thala_store::facts::count_live_worktrees(connection).map_err(store_error)?,
        );
        Ok(())
    }

    pub(super) fn apply_with_limits(
        connection: &Connection,
        facts: &mut ClaimFacts,
        profiles: &[ApiProfileRecord],
        limits: Option<&ConcurrencyLimitRecord>,
    ) -> io::Result<()> {
        facts.resources.provider_of_model = profiles
            .iter()
            .flat_map(|profile| &profile.models)
            .filter_map(|model| {
                let model = AgentModel {
                    harness: "pi".into(),
                    model: model.clone(),
                };
                thala_domain::measurement::provider_of(&model, profiles)
                    .map(|provider| (model, provider))
            })
            .collect();
        let Some(limits) = limits else {
            return Ok(());
        };
        facts.resources.concurrency_limits = Some(fold_limits(
            limits,
            facts.resources.concurrency_limits.as_ref(),
        ));
        if !limits.per_provider.is_empty() {
            facts.resources.running_jobs_per_provider = running_per_provider(
                connection,
                &facts.claim.id,
                &facts.resources.provider_of_model,
            )?;
        }
        Ok(())
    }

    /// 設定與 store 算好的 active 授權最小值逐維取最小值（min 冪等；各判定點再與自己的授權取一次）。
    pub(super) fn fold_limits(
        limits: &ConcurrencyLimitRecord,
        active: Option<&ConcurrencyLimitRecord>,
    ) -> ConcurrencyLimitRecord {
        let Some(active) = active else {
            return limits.clone();
        };
        ConcurrencyLimitRecord {
            global: limits.global.min(active.global),
            default_per_subscription: limits
                .default_per_subscription
                .min(active.default_per_subscription),
            per_subscription: limits
                .per_subscription
                .iter()
                .map(|(name, limit)| {
                    (
                        name.clone(),
                        (*limit).min(
                            active
                                .per_subscription
                                .get(name)
                                .copied()
                                .unwrap_or(active.default_per_subscription),
                        ),
                    )
                })
                .collect(),
            per_provider: limits.per_provider.clone(),
        }
    }

    /// 其他 claim 的 current Ready 與所有 launched 未收取 job，依 provider 計數（本 claim 的 Ready 會重新
    /// 推導，不計；與 `running_jobs_global` 同口徑）。
    fn running_per_provider(
        connection: &Connection,
        claim: &ClaimId,
        provider_of_model: &BTreeMap<AgentModel, thala_domain::measurement::ProviderClassKind>,
    ) -> io::Result<BTreeMap<ProviderKind, u32>> {
        let mut statement = connection
            .prepare(
                "SELECT agent_harness, agent_model FROM jobs
                 WHERE (state = 'ready' AND is_current = 1 AND claim_id <> ?1)
                    OR (state = 'launched' AND terminal_collected = 0)",
            )
            .map_err(store_error)?;
        let rows = statement
            .query_map([claim.as_ref()], |row| {
                Ok(AgentModel {
                    harness: row.get(0)?,
                    model: row.get(1)?,
                })
            })
            .map_err(store_error)?;
        let mut counts = BTreeMap::new();
        for row in rows {
            let model = row.map_err(store_error)?;
            let Some(class) =
                thala_domain::measurement::ProviderClassKind::for_model(&model, provider_of_model)
            else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("pi job 的 profile 缺失、重複或不合法：{}", model.model),
                ));
            };
            let provider = class.provider();
            if let Some(provider) = provider {
                *counts.entry(provider).or_insert(0_u32) += 1;
            }
        }
        Ok(counts)
    }

    /// 派工前 per_provider 把關（F-LIM6）：與 domain 及 store 共用 model 對應；pi 缺對應即不派工。
    pub(super) fn provider_capacity_full(facts: &ClaimFacts, model: &AgentModel) -> bool {
        let Some(class) = thala_domain::measurement::ProviderClassKind::for_model(
            model,
            &facts.resources.provider_of_model,
        ) else {
            return true;
        };
        let Some(provider) = class.provider() else {
            return false;
        };
        let (_, _, Some(limit)) = thala_domain::measurement::effective_concurrency_limit(
            &[&facts.authorization],
            facts.resources.concurrency_limits.as_ref(),
            Some(model.harness.as_str()),
            Some(provider),
        ) else {
            return false;
        };
        facts
            .resources
            .running_jobs_per_provider
            .get(&provider)
            .copied()
            .unwrap_or(0)
            >= limit
    }

    /// §5.6 第 2 點：推導出 `Question::FinalApproval(ship)` 且 (claim, ship) 尚無列 → 寫入。
    /// 先讀再寫：已有列時不開寫交易（不配置 seq、不推動 data_version）。
    pub(super) fn record_approval_waits(
        connection: &Connection,
        claim: &ClaimId,
        step: &NextStep,
        now: u64,
    ) -> io::Result<()> {
        let ships = step
            .actions()
            .iter()
            .filter_map(|action| match action {
                NextAction::AskMainAgent(Question::FinalApproval(ship)) => Some(ship),
                _ => None,
            })
            .collect::<Vec<_>>();
        if ships.is_empty() {
            return Ok(());
        }
        let existing =
            thala_store::facts::load_approval_waits(connection, claim).map_err(store_error)?;
        for ship in ships {
            if existing.iter().any(|wait| &wait.ship_candidate == ship) {
                continue;
            }
            thala_store::write::record_approval_wait(connection, claim, ship, now)
                .map_err(store_error)?;
        }
        Ok(())
    }
}

/// M5 WP7 daemon 級 fixture（§12.2：F-CLK5、F-LIM6／F-LIM7 的 daemon 半邊、F-PAR3、F-PAR4、
/// F-QUE1～F-QUE3、F-P4-1、F-P4-2、F-C7R1）。本體在 `tests/m5_wp7/core_loop_tests.rs`：其中模擬
/// daemon 啟動 job 的步驟會呼叫 runtime writer，而 Core 原始碼受 runtime writer 文字 lint 管轄。
#[cfg(test)]
#[path = "../tests/m5_wp7/core_loop_tests.rs"]
mod m5_wp7_tests;

#[cfg(all(test, unix, feature = "test-support"))]
#[path = "../tests/m5_v8/ship_conflict.rs"]
mod m5_v8_ship_conflict_tests;

pub mod m5_child_claims {
    use std::collections::BTreeSet;
    use std::io;

    use thala_domain::budget::HOLD_RESERVATION_PREFIX;
    use thala_domain::child_claim::{
        child_claim_id, child_spawn_evaluation, ChildClaimIntent, ChildClaimRefusalReason,
    };
    use thala_domain::closure::Closure;
    use thala_domain::decision::DecisionKind;
    use thala_domain::facts::ClaimFacts;
    use thala_domain::ids::{ChildName, ClaimId};
    use thala_domain::plan::AcceptanceProducer;
    use thala_domain::projection::{DoctorEntry, DoctorKind};
    use thala_store::connection::{Connection, StoreError};

    /// 建立與冪等重送皆交由 store 交易；授權競態留待下一 tick 重推。
    pub fn dispatch(
        connection: &Connection,
        intent: &ChildClaimIntent,
        now_unix: u64,
    ) -> io::Result<()> {
        match thala_store::write::spawn_child_claim(connection, intent, now_unix)
            .map_err(super::store_error)?
        {
            Ok(_) | Err(ChildClaimRefusalReason::ParentAuthorizationChanged { .. }) => Ok(()),
            Err(reason) => {
                eprintln!("Core child claim spawn refused: {reason:?}");
                Ok(())
            }
        }
    }

    /// §4.3b Core 檢查點：對每個未結算 hold 嘗試結算；拒絕原因都不是錯誤，下一 tick 重判。
    /// store 錯誤不中斷其餘 hold，最後回報第一個錯誤。
    pub fn settle_holds(connection: &Connection, now_unix: u64) -> io::Result<()> {
        let mut first_error = None;
        for view in thala_store::facts::load_reservation_audit(connection, now_unix)
            .map_err(super::store_error)?
        {
            for hold in view.open_holds {
                let Some(child) = hold.strip_prefix(HOLD_RESERVATION_PREFIX) else {
                    continue;
                };
                // Ok(Ok) 已結算、HoldAlreadySettled 視為完成；其餘拒絕不寫，由 doctor 的 stale_holds 呈現。
                if let Err(error) = thala_store::write::settle_child_hold(
                    connection,
                    &ClaimId::from(child),
                    now_unix,
                ) {
                    first_error.get_or_insert(super::store_error(error));
                }
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    /// 每輪由 store 事實重建告警；不寫入 Core 狀態或 doctor 檔案。
    pub fn doctor_entries(
        connection: &Connection,
        now_unix: u64,
    ) -> Result<Vec<DoctorEntry>, StoreError> {
        let mut entries = Vec::new();
        for view in thala_store::facts::load_reservation_audit(connection, now_unix)? {
            for (hold, reason) in view.stale_holds {
                let child = hold.strip_prefix(HOLD_RESERVATION_PREFIX).ok_or_else(|| {
                    StoreError::InvalidData(format!("子 claim hold id 無效：{hold}"))
                })?;
                entries.push(DoctorEntry {
                    kind: DoctorKind::ChildHoldPending,
                    claim: Some(ClaimId::from(child)),
                    job: None,
                    detail: format!("{hold}: {}", reason_json(&reason)?),
                });
            }
        }
        let mut seen = BTreeSet::new();
        for claim in thala_store::facts::load_open_claims(connection)? {
            let mut facts = match thala_store::facts::load_claim_facts(connection, &claim.id) {
                Ok(facts) => facts,
                Err(error @ (StoreError::InvalidData(_) | StoreError::Json(_))) => {
                    // Doctor runs on the daemon loop independently of Core. A newly submitted
                    // claim may not have its first target-tip snapshot yet. Keep the loader's
                    // fail-closed contract, but isolate unavailable claim data just as Core does:
                    // no child evaluation this round, then retry from store on the next round.
                    eprintln!("子 claim doctor 資料無法載入，claim {}：{error}", claim.id);
                    continue;
                }
                // Storage failures still reach the daemon's storage-fault handling.
                Err(error) => return Err(error),
            };
            // 與 derive_next_step 同一規則：以最新授權版本判定。
            facts.authorization =
                thala_domain::child_claim::effective_authorization(&facts).clone();
            let Some(plan) = &facts.plan else { continue };
            for producer in plan.acceptance_mapping.values() {
                let AcceptanceProducer::ChildClaim(name) = producer else {
                    continue;
                };
                let Some(reason) = child_refusal(&facts, name) else {
                    continue;
                };
                let detail = format!("{name}: {}", reason_json(&reason)?);
                if seen.insert((claim.id.clone(), detail.clone())) {
                    entries.push(DoctorEntry {
                        kind: DoctorKind::ChildClaimRefused,
                        claim: Some(claim.id.clone()),
                        job: None,
                        detail,
                    });
                }
            }
        }
        Ok(entries)
    }

    fn child_refusal(facts: &ClaimFacts, name: &ChildName) -> Option<ChildClaimRefusalReason> {
        if let Some(child) = facts.children.iter().find(|child| &child.name == name) {
            let spawned = facts
                .child_spawns
                .iter()
                .any(|spawn| spawn.child == child.id);
            if spawned && matches!(&child.closure, Some(Closure::Reject { .. })) {
                return Some(ChildClaimRefusalReason::ChildNotDone {
                    child: child.id.clone(),
                });
            }
            if !spawned
                && (facts.authorization.measurement_freeze.is_some()
                    || facts.authorization.child_claim_allowance.is_some())
            {
                return Some(ChildClaimRefusalReason::SpawnRecordMissing {
                    child: child.id.clone(),
                });
            }
            return None;
        }
        let declared_id = ClaimId::from(name.as_ref());
        let deterministic_id = child_claim_id(&facts.claim.id, name);
        let authorized = facts.decisions.iter().any(|decision| {
            decision.claim.as_ref() == Some(&facts.claim.id)
                && matches!(&decision.kind, DecisionKind::ChildClaimAuthorized { child, .. }
                    if child == &declared_id || Some(child) == deterministic_id.as_ref())
        });
        let allowed = facts
            .authorization
            .child_claim_allowance
            .as_ref()
            .is_some_and(|allowance| allowance.allowed_children.contains(name));
        if authorized || allowed {
            child_spawn_evaluation(facts, name).err()
        } else {
            None
        }
    }

    fn reason_json(reason: &impl serde::Serialize) -> Result<String, StoreError> {
        serde_json::to_string(reason).map_err(|error| StoreError::InvalidData(error.to_string()))
    }
}

#[cfg(test)]
#[path = "../tests/m5_wp16/core_loop_tests.rs"]
mod m5_wp16_tests;

#[cfg(test)]
#[path = "../tests/m5_wp16/workflow_samples_tests.rs"]
mod m5_wp16_workflow_tests;

#[cfg(test)]
#[path = "../tests/m8_workflow_runs/core_loop_tests.rs"]
mod m8_workflow_runs_tests;

#[cfg(test)]
#[path = "../tests/m5_wp14/core_loop_tests.rs"]
mod m5_wp14_tests;

/// M5 出關整合修正包 P2b（owner R62、C-01）：Core 到期回收 candidate ref 的 regression。本體在
/// `tests/m5_exit_cleanup/core_loop_tests.rs`，直接驅動私有的 `cleanup::run` 與 exit-gate 檢視。
#[cfg(test)]
#[path = "../tests/m5_exit_cleanup/core_loop_tests.rs"]
mod m5_exit_cleanup_tests;

/// M5 出關整合修正包 P9（R75 #08）：integration Fail 之後，builder 的 process tree 已結束、harvest
/// 尚未收取時，Core tick 不得先派下一個 builder attempt。本體在 `tests/m5_exit_p9/core_loop_tests.rs`，
/// 直接驅動私有的 `process_claim`。
#[cfg(test)]
#[path = "../tests/m5_exit_p9/core_loop_tests.rs"]
mod m5_exit_p9_tests;

/// M5 出關整合修正包 P10b（sol 審查 F）：等待 `RunningJob` 的出口（停滯且重試已達上限時照
/// `RetryExhausted` 阻塞）。本體在 `tests/m5_exit_p10b/core_loop_tests.rs`，沿用 `m5_exit_p9_tests`
/// 的 fixture。
#[cfg(test)]
#[path = "../tests/m5_exit_p10b/core_loop_tests.rs"]
mod m5_exit_p10b_tests;

/// M5 出關整合修正包 R102-F20：git 歷史查詢瞬斷不得渲染成 `NoLegalPath`／主 agent 問題。
/// 本體在 `tests/m5_r102_f20/core_loop_tests.rs`，沿用 `m5_exit_p9_tests` 的 fixture。
#[cfg(test)]
#[path = "../tests/m5_r102_f20/core_loop_tests.rs"]
mod m5_r102_f20_tests;

#[cfg(test)]
#[path = "../tests/m7_git_retry/core_loop_tests.rs"]
mod m7_git_retry_tests;

#[cfg(test)]
#[path = "../tests/m7_pi_reservation/core_loop_tests.rs"]
mod m7_pi_reservation_tests;

#[cfg(test)]
#[path = "../tests/m5_v8_merge_queue/core_loop_tests.rs"]
mod m5_v8_merge_queue_tests;

#[cfg(test)]
#[path = "../tests/m7_final_reject/core_loop_tests.rs"]
mod m7_final_reject_tests;

#[cfg(test)]
#[path = "../tests/m7_retry_pending/core_loop_tests.rs"]
mod m7_retry_pending_tests;

#[cfg(test)]
#[path = "../tests/m8_workspace_capacity/core_loop_tests.rs"]
mod m8_workspace_capacity_tests;

/// #111：任何 persona 的 stage 在 current job 結果尚未收集時都只等待，不建立新 attempt。
#[cfg(test)]
#[path = "../tests/m5_await_collect/core_loop_tests.rs"]
mod m5_await_collect_tests;

/// b0slotfull：Core 併入 `concurrency_limits` 的分級格數，與 store 派工交易共用 domain 函式。
#[cfg(test)]
mod slot_cap_tests {
    use super::apply_policy_slot_caps;
    use thala_domain::authorization::AgentModel;
    use thala_domain::ids::{NonEmptyString, Seq};
    use thala_domain::resource::{ConcurrencyLimitRecord, SubscriptionAvailability};
    use thala_domain::scheduling::{
        cap_subscription_limit, subscription_slot_cap, ConcurrencyRuleRecord, ProfileNameKind,
        SchedulingActivationRecord, SchedulingPolicyRecord, SchedulingPolicyVersionRecord,
        SchedulingSelectionFacts, SubscriptionPolicyRecord,
    };
    use thala_testkit::builders::{builder_model, ClaimFactsBuilder};

    const NOW: u64 = 1_700_000_000;

    fn facts_with(
        remaining: u8,
        configured: u32,
    ) -> (thala_domain::facts::ClaimFacts, SchedulingPolicyRecord) {
        let mut policy =
            SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
        policy.subscriptions.insert(
            "codex".into(),
            SubscriptionPolicyRecord {
                max_used_pct: None,
                concurrency_rules: vec![
                    ConcurrencyRuleRecord {
                        remaining_gte_pct: Some(50),
                        expires_within_secs: None,
                        slots: 3,
                    },
                    ConcurrencyRuleRecord {
                        remaining_gte_pct: Some(0),
                        expires_within_secs: None,
                        slots: 2,
                    },
                ],
            },
        );
        let mut facts = ClaimFactsBuilder::new("core-slots").build();
        facts.scheduling = Some(SchedulingSelectionFacts::new(
            SchedulingActivationRecord {
                version: SchedulingPolicyVersionRecord {
                    revision: policy.revision.clone(),
                    policy_digest: policy.digest(),
                    schema_version: policy.schema_version,
                    policy: policy.clone(),
                    recorded_unix: 1,
                    recorded_seq: Seq(1),
                },
                profile: ProfileNameKind::Fast,
                activated_seq: Seq(2),
                previous_activated_seq: None,
                reason: NonEmptyString::new("測試").unwrap(),
            },
            vec![],
            vec![],
        ));
        facts.resources.subscriptions = vec![SubscriptionAvailability {
            subscription: "codex".into(),
            agent_model: builder_model(),
            weekly_remaining_pct: Some(remaining),
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: None,
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: Some(NOW + 1_000_000),
            five_hour_reset_unix: None,
            observed_unix: Some(NOW),
            valid_until_unix: None,
            weekly_observed_unix: Some(NOW),
            five_hour_observed_unix: None,
        }];
        facts.resources.concurrency_limits = Some(ConcurrencyLimitRecord {
            global: 5,
            default_per_subscription: configured,
            per_subscription: Default::default(),
            per_provider: Default::default(),
        });
        (facts, policy)
    }

    /// 該模型的實際每訂閱上限：設定上限再取策略格數的最小值（與 `m5_actual_limit_hook` 相同）。
    fn limit(facts: &thala_domain::facts::ClaimFacts, model: &AgentModel) -> u32 {
        let limits = facts.resources.concurrency_limits.as_ref().unwrap();
        let configured = limits
            .per_subscription
            .get("codex")
            .copied()
            .unwrap_or(limits.default_per_subscription);
        let cap = facts
            .resources
            .policy_slot_caps
            .iter()
            .find(|(candidate, _)| candidate == model)
            .map(|(_, slots)| *slots);
        cap_subscription_limit(configured, cap)
    }

    #[test]
    fn core_limit_matches_store_calculation() {
        for (remaining, configured, expected) in [(30, 5, 2), (60, 5, 3), (60, 1, 1)] {
            let (mut facts, policy) = facts_with(remaining, configured);
            let store_side = cap_subscription_limit(
                configured,
                subscription_slot_cap(&policy, "codex", facts.resources.subscriptions.first(), NOW),
            );
            apply_policy_slot_caps(&mut facts, NOW);
            assert_eq!(limit(&facts, &builder_model()), store_side);
            assert_eq!(limit(&facts, &builder_model()), expected);
            let limits = facts.resources.concurrency_limits.as_ref().unwrap();
            assert_eq!(
                limits.per_subscription.get("codex").copied(),
                Some(store_side)
            );
        }
    }

    #[test]
    fn same_subscription_models_use_their_own_observation() {
        let (mut facts, policy) = facts_with(30, 5);
        let other = AgentModel {
            harness: "codex".into(),
            model: "other-model".into(),
        };
        let mut second = facts.resources.subscriptions[0].clone();
        second.agent_model = other.clone();
        second.weekly_remaining_pct = Some(60);
        facts.resources.subscriptions.push(second.clone());
        apply_policy_slot_caps(&mut facts, NOW);
        assert_eq!(limit(&facts, &builder_model()), 2);
        assert_eq!(limit(&facts, &other), 3);
        let store_other = cap_subscription_limit(
            5,
            subscription_slot_cap(&policy, "codex", Some(&second), NOW),
        );
        assert_eq!(limit(&facts, &other), store_other);
    }

    #[test]
    fn unobserved_authorized_model_keeps_fixed_limit() {
        let (mut facts, policy) = facts_with(30, 5);
        let other = AgentModel {
            harness: "codex".into(),
            model: "unobserved-model".into(),
        };
        facts.authorization.allowed_agent_models.push(other.clone());
        apply_policy_slot_caps(&mut facts, NOW);
        assert_eq!(limit(&facts, &builder_model()), 2);
        assert_eq!(limit(&facts, &other), 5);
        // store 端對沒有觀測的模型回 Fixed（None），維持既有上限。
        assert_eq!(subscription_slot_cap(&policy, "codex", None, NOW), None);
        let limits = facts.resources.concurrency_limits.as_ref().unwrap();
        assert_eq!(limits.per_subscription.get("codex").copied(), None);
    }

    #[test]
    fn subscription_limit_uses_models_of_latest_authorization() {
        let other = AgentModel {
            harness: "codex".into(),
            model: "unobserved-model".into(),
        };
        for (in_v2, expected_other, folded) in [(true, 5, None), (false, 2, Some(2))] {
            let (mut facts, _) = facts_with(30, 5);
            let mut v2 = facts.authorization.clone();
            v2.version += 1;
            if in_v2 {
                v2.allowed_agent_models.push(other.clone());
            } else {
                facts.authorization.allowed_agent_models.push(other.clone());
            }
            facts.authorization_latest_version = v2.version;
            facts.latest_authorization = Some(v2);
            apply_policy_slot_caps(&mut facts, NOW);
            assert_eq!(limit(&facts, &other), expected_other, "in_v2={in_v2}");
            assert_eq!(limit(&facts, &builder_model()), 2);
            let limits = facts.resources.concurrency_limits.as_ref().unwrap();
            assert_eq!(limits.per_subscription.get("codex").copied(), folded);
        }
    }

    #[test]
    fn without_policy_limits_are_unchanged() {
        let (mut facts, _) = facts_with(30, 5);
        facts.scheduling = None;
        let before = facts.resources.concurrency_limits.clone();
        apply_policy_slot_caps(&mut facts, NOW);
        assert_eq!(facts.resources.concurrency_limits, before);
        assert!(facts.resources.policy_slot_caps.is_empty());
    }
}

#[cfg(test)]
mod latest_authorization_tests {
    //! 授權修訂後，必要 skill 的過濾要同時套用到第一版與最新版授權。
    use super::*;
    use thala_domain::authorization::AgentModel;
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
    use thala_domain::ids::BudgetId;
    use thala_domain::persona::Persona;
    use thala_testkit::builders::{builder_model, reviewer_model, ClaimFactsBuilder};

    /// builder stage 有必要 skill；codex、claude 的探索紀錄都支援 skill。
    fn skill_facts(head: thala_domain::ids::CommitId) -> ClaimFacts {
        let mut facts = ClaimFactsBuilder::development_m2().build();
        facts.authorization.same_uid_opt_in = true;
        facts.merge_queue.current_tip = head.clone();
        facts
            .gate_sources
            .values_mut()
            .for_each(|source| *source = head.clone());
        let target_snapshot = facts.snapshots[&SnapshotKind::GitTargetTip].clone();
        let SnapshotBody::GitTargetTip(mut target) = target_snapshot.body.clone() else {
            panic!("target tip snapshot has the declared body");
        };
        target.commit = head;
        facts.snapshots.insert(
            SnapshotKind::GitTargetTip,
            thala_domain::snapshot::Snapshot::new(
                SnapshotKind::GitTargetTip,
                target_snapshot.observed_seq,
                SnapshotBody::GitTargetTip(target),
            )
            .expect("updated target-tip snapshot"),
        );
        let skill_list = match &facts.snapshots[&SnapshotKind::SkillList].body {
            SnapshotBody::SkillList(list) => list.clone(),
            _ => panic!("skill-list snapshot"),
        };
        let digest = skill_list.entries[0].digest;
        let plan = facts.plan.as_mut().expect("development plan");
        plan.skill_list_digest = skill_list.list_digest();
        let builder = plan
            .stages
            .iter_mut()
            .find(|stage| {
                stage.persona == Persona::Builder
                    && stage
                        .outputs
                        .contains(&thala_domain::plan::StageOutput::Candidate)
            })
            .expect("builder stage");
        builder
            .required_skill_names
            .insert("paulsha-conventions".into());
        builder.required_skill_digests = BTreeSet::from([digest]);
        facts.budgets.push(
            Budget::new(
                BudgetId::from("latest-auth-budget"),
                BudgetScope::Claim,
                BudgetOwner::Claim(facts.claim.id.clone()),
                Units(100),
            )
            .expect("valid test claim budget"),
        );
        // 兩個 harness 的探索紀錄都支援 skill。
        let discovered = [
            (thala_domain::agent::HarnessKind::Codex, builder_model()),
            (thala_domain::agent::HarnessKind::Claude, reviewer_model()),
        ]
        .into_iter()
        .map(|(harness, model)| thala_domain::agent::DiscoveryRecord {
            harness,
            cli_present: true,
            version: Some("fixture".into()),
            available_models: vec![model.model],
            login: thala_domain::agent::LoginState::LoggedIn,
            quota_readable: false,
            skill_support: thala_domain::agent::SkillSupport::MaterializedDirectory,
            signals: BTreeSet::new(),
            observed_unix: 1,
            login_failure_valid_until_unix: None,
            unavailable_reason: None,
        })
        .collect();
        facts.snapshots.insert(
            SnapshotKind::AgentCapability,
            thala_domain::snapshot::Snapshot::new(
                SnapshotKind::AgentCapability,
                Seq(1),
                SnapshotBody::AgentCapability {
                    available: vec![builder_model(), reviewer_model()],
                    discovered,
                },
            )
            .expect("capability snapshot"),
        );
        facts
    }

    fn tables() -> Vec<HarnessCommandTable> {
        let mut tables = crate::agents::load_harness_command_tables(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness"
        ))
        .expect("load harness command tables");
        for table in &mut tables {
            match table.harness {
                thala_domain::agent::HarnessKind::Codex => table.skill_usage_reporting = false,
                thala_domain::agent::HarnessKind::Claude => table.skill_usage_reporting = true,
                _ => {}
            }
        }
        tables
    }

    fn with_versions(facts: &mut ClaimFacts, v1: Vec<AgentModel>, v2: Option<Vec<AgentModel>>) {
        facts.authorization.allowed_agent_models = v1;
        if let Some(models) = v2 {
            let mut latest = facts.authorization.clone();
            latest.version += 1;
            latest.allowed_agent_models = models;
            facts.authorization_latest_version = latest.version;
            facts.latest_authorization = Some(latest);
        }
    }

    fn builder_ready(step: &NextStep) -> Option<AgentModel> {
        step.actions().iter().find_map(|action| match action {
            NextAction::ReadyJob(ready) if ready.stage.as_ref() == "build" => {
                Some(ready.agent_model.clone())
            }
            _ => None,
        })
    }

    #[test]
    fn required_skill_filter_applies_to_latest_authorization() {
        let fixture = thala_git::fixture::RepoFixture::init(false);
        let head = fixture
            .cli
            .resolve_ref("refs/heads/main")
            .unwrap()
            .expect("target commit");
        let mut git = GitCli::open(fixture.dir.path()).expect("open temporary Git repository");
        let (codex, claude) = (builder_model(), reviewer_model());
        let tables = tables();
        for (v1, v2, expect_claude) in [
            (vec![codex.clone()], None, false),
            (
                vec![codex.clone(), claude.clone()],
                Some(vec![codex.clone()]),
                false,
            ),
            (
                vec![codex.clone()],
                Some(vec![codex.clone(), claude.clone()]),
                true,
            ),
        ] {
            let mut facts = skill_facts(head.clone());
            with_versions(&mut facts, v1, v2);
            let Derivation::Continue(step) = derive_core_step(&facts, &mut git, &tables) else {
                panic!("open claim unexpectedly closed");
            };
            if expect_claude {
                assert_eq!(builder_ready(&step), Some(claude.clone()), "{step:#?}");
            } else {
                assert_eq!(builder_ready(&step), None, "{step:#?}");
                assert!(
                    step.actions().iter().any(|action| matches!(
                        action,
                        NextAction::Blocked {
                            reason: BlockedReason::NoEligibleAgentModel
                        }
                    )),
                    "{step:#?}"
                );
            }
        }
    }
}

/// b0prepseq：推導之後、派工交易之前切換策略，Core 以舊 facts 派工會被交易內核對擋下，
/// 不建立 job；重新載入 facts 後可派。全程不需要 Git 子程序。
#[cfg(test)]
mod prepared_dispatch_tests {
    use super::tests::core_api_fixture;
    use super::*;
    use thala_domain::ids::NonEmptyString;
    use thala_domain::scheduling::{ProfileNameKind, SchedulingPolicyRecord};

    fn job_count(connection: &Connection) -> i64 {
        connection
            .query_row("SELECT count(*) FROM jobs", [], |row| row.get(0))
            .unwrap()
    }

    #[test]
    fn stale_facts_after_policy_switch_create_no_job_then_reloaded_facts_dispatch() {
        let (connection, persisted, config, mut ready) = core_api_fixture("prepared", 100, 1000);
        ready.agent_model = thala_testkit::builders::builder_model();
        let now = 5_000;
        let load = || {
            load_claim_facts_for_tick(&connection, &persisted.claim.id, "runtime", now, &config)
                .unwrap()
        };
        let stale_facts = load();
        assert!(stale_facts.scheduling.is_none());

        let policy =
            SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
        thala_store::write::record_scheduling_policy_version(&connection, &policy, 1).unwrap();
        thala_store::write::activate_scheduling_policy(
            &connection,
            &policy.revision,
            ProfileNameKind::Fast,
            None,
            &NonEmptyString::new("測試").unwrap(),
            2,
        )
        .unwrap();

        dispatch_ready_with_trace(&connection, &config, &stale_facts, &ready, now, None, None)
            .unwrap();
        assert_eq!(job_count(&connection), 0);

        let fresh_facts = load();
        assert!(fresh_facts.scheduling.is_some());
        dispatch_ready_with_trace(&connection, &config, &fresh_facts, &ready, now, None, None)
            .unwrap();
        assert_eq!(job_count(&connection), 1);
    }
}

#[cfg(test)]
mod reselect_tests {
    //! 策略切換後的重選入口：不需要 Git 子程序，直接以 Core 的重選步驟驗證同交易取代與後繼。
    use super::tests::core_api_fixture;
    use super::*;
    use thala_domain::ids::{CommitId, NonEmptyString};
    use thala_domain::next_step::{DefinitionStatus, DerivationTrace, ReconcileSummary};
    use thala_domain::scheduling::{ProfileNameKind, SchedulingPolicyRecord};

    fn step_for(ready: &thala_domain::next_step::ReadyJob) -> NextStep {
        NextStep::new(
            NextAction::ReadyJob(ready.clone()),
            Vec::new(),
            Vec::new(),
            DerivationTrace {
                reconciled: ReconcileSummary {
                    applied_results: Vec::new(),
                    history_only: Vec::new(),
                    pending_git_ops: Vec::new(),
                    target_moved_to: None,
                    merge_reconciliation: None,
                    current_tip: CommitId::from("fixture"),
                    current_source: None,
                    active_ship: None,
                    children_terminal: std::collections::BTreeMap::new(),
                    running_current: Vec::new(),
                    retry_counts: std::collections::BTreeMap::new(),
                    adversarial_rounds: 0,
                },
                definitions: DefinitionStatus {
                    ok: true,
                    problems: Vec::new(),
                    low_confidence: Vec::new(),
                },
                criteria: Vec::new(),
                producers: Vec::new(),
                authorized: Vec::new(),
                removed: Vec::new(),
                scheduled: Vec::new(),
                judgments: Vec::new(),
                queue_event: None,
                derived_approval: None,
            },
        )
    }

    fn job_rows(connection: &Connection) -> Vec<(String, u32, i64)> {
        let mut statement = connection
            .prepare("SELECT job_id, attempt, is_current FROM jobs ORDER BY attempt")
            .unwrap();
        let rows = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        rows
    }

    #[test]
    fn policy_switch_reselects_in_one_round_with_single_successor() {
        let (connection, persisted, config, mut ready) = core_api_fixture("reselect", 100, 1000);
        ready.agent_model = thala_testkit::builders::builder_model();
        let now = 5_000;
        let load = || {
            load_claim_facts_for_tick(&connection, &persisted.claim.id, "runtime", now, &config)
                .unwrap()
        };
        dispatch_ready_with_trace(&connection, &config, &load(), &ready, now, None, None).unwrap();
        let old = job_rows(&connection);
        assert_eq!(old.len(), 1);
        assert_eq!(old[0].2, 1);

        let policy =
            SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
        thala_store::write::record_scheduling_policy_version(&connection, &policy, 1).unwrap();
        thala_store::write::activate_scheduling_policy(
            &connection,
            &policy.revision,
            ProfileNameKind::Fast,
            None,
            &NonEmptyString::new("測試").unwrap(),
            2,
        )
        .unwrap();

        let facts = load();
        let old_ref = facts.jobs[0].r#ref.clone();
        assert!(thala_domain::job::ready_reselect_reason(&facts, &facts.jobs[0]).is_some());
        ready.attempt = 2;
        let step = step_for(&ready);
        let view = thala_domain::projection::derived_view_for(&step, &facts, &facts.workflow, now);

        // 與 process_claim 相同的步驟：對帳 → 重選分流 → 重選 → 一般派工迴圈。
        let reconciled =
            thala_domain::job::reconcile_pending_ready(&facts, step.actions(), step.actions());
        assert_eq!(reconciled.supersede, vec![old_ref.clone()]);
        let reselect_old =
            supersede_or_collect_reselect(&connection, &facts, &reconciled.supersede, now)
                .unwrap()
                .unwrap();
        assert_eq!(reselect_old, vec![old_ref.clone()]);
        assert_eq!(job_rows(&connection).len(), 1, "分流本身不先單獨取代");
        let kept = kept_pending_stages(&facts.jobs, &reconciled.keep_pending);
        let reselected = run_reselects(
            &connection,
            &config,
            &facts,
            &step,
            &view,
            &reselect_old,
            now,
        )
        .unwrap()
        .unwrap();
        assert!(reselected.contains(&ready.stage));
        for action in step.actions() {
            if let NextAction::ReadyJob(job) = action {
                dispatch_ready_action(
                    &connection,
                    &config,
                    &facts,
                    &step,
                    &view,
                    action,
                    job,
                    &kept,
                    &reselected,
                    now,
                );
            }
        }
        let rows = job_rows(&connection);
        assert_eq!(rows.len(), 2, "一般派工不得再建第二個後繼");
        assert_eq!(rows[0].2, 0, "舊 job 已被取代");
        assert_eq!(rows[1].2, 1, "只有一個 current 後繼");
        assert_eq!(rows[1].1, 2);

        // 同一舊 job 重送：回同一後繼，不再新增 job。
        let again = run_reselects(
            &connection,
            &config,
            &facts,
            &step,
            &view,
            &reselect_old,
            now,
        )
        .unwrap()
        .unwrap();
        assert_eq!(again, reselected);
        assert_eq!(job_rows(&connection).len(), 2);
    }

    #[test]
    fn policy_switch_without_ready_job_releases_and_waits() {
        let (connection, persisted, config, mut ready) =
            core_api_fixture("reselect-wait", 100, 1000);
        ready.agent_model = thala_testkit::builders::builder_model();
        let now = 5_000;
        let load = || {
            load_claim_facts_for_tick(&connection, &persisted.claim.id, "runtime", now, &config)
                .unwrap()
        };
        dispatch_ready_with_trace(&connection, &config, &load(), &ready, now, None, None).unwrap();
        let policy =
            SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
        thala_store::write::record_scheduling_policy_version(&connection, &policy, 1).unwrap();
        thala_store::write::activate_scheduling_policy(
            &connection,
            &policy.revision,
            ProfileNameKind::Fast,
            None,
            &NonEmptyString::new("測試").unwrap(),
            2,
        )
        .unwrap();
        let facts = load();
        let old_ref = facts.jobs[0].r#ref.clone();
        let step = step_for(&ready);
        let view = thala_domain::projection::derived_view_for(&step, &facts, &facts.workflow, now);
        let outcome = reselect_stage(
            &connection,
            &config,
            &facts,
            &step,
            &view,
            &old_ref,
            None,
            now,
        )
        .unwrap();
        assert_eq!(outcome, thala_store::write::ReselectOutcome::Waiting(None));
        assert_eq!(job_rows(&connection), vec![(old_ref.job.to_string(), 1, 0)]);
    }
}

#[cfg(test)]
mod authorization_restore_tests {
    use super::tests::{m4_fixture_config, m4_ship_fixture};
    use super::*;
    use thala_domain::authorization::{AuthorizationExpiryRecord, AuthorizationRestoreKind};
    use thala_testkit::builders::write_expiring_authorization_fixture;

    #[test]
    fn tick_restores_before_deriving_and_retries_after_release_switch() {
        let (mut fixture, connection, facts, _) = m4_ship_fixture();
        let config = m4_fixture_config(&fixture, &facts);
        let mut authorization = facts.authorization.clone();
        authorization.version = 2;
        authorization.expiry = Some(AuthorizationExpiryRecord {
            expires_at_unix: 4_000_000_000,
            restore: AuthorizationRestoreKind::Version(1),
        });
        write_expiring_authorization_fixture(&connection, &facts.claim.id, &authorization).unwrap();
        let mut tick = || {
            run_tick(
                &connection,
                &config,
                "runtime",
                JobIsolation::UidSeparated,
                &mut fixture.cli,
                &mut TargetTipWatch::default(),
            )
            .unwrap()
        };
        tick();
        assert_eq!(
            thala_store::facts::load_claim_facts(&connection, &facts.claim.id)
                .unwrap()
                .authorization_latest_version,
            2
        );
        authorization.version = 3;
        authorization.expiry.as_mut().unwrap().expires_at_unix = 1;
        write_expiring_authorization_fixture(&connection, &facts.claim.id, &authorization).unwrap();
        crate::gates::set_gate(&connection, "ReleaseSwitch", true).unwrap();
        tick();
        assert_eq!(
            thala_store::facts::load_claim_facts(&connection, &facts.claim.id)
                .unwrap()
                .authorization_latest_version,
            3
        );
        crate::gates::set_gate(&connection, "ReleaseSwitch", false).unwrap();
        tick();
        assert_eq!(
            thala_store::facts::load_claim_facts(&connection, &facts.claim.id)
                .unwrap()
                .authorization_latest_version,
            4
        );
        let (event_seq, count): (u64, u64) = connection.query_row("SELECT max(recorded_seq), count(*) FROM scheduling_events WHERE kind='authorization_restored'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(count, 1);
        let derived_seq: u64 = connection
            .query_row(
                "SELECT facts_seq FROM derived_views WHERE claim_id=?1",
                [facts.claim.id.as_ref()],
                |r| r.get(0),
            )
            .unwrap();
        assert!(derived_seq >= event_seq);
        tick();
        let count: u64 = connection
            .query_row(
                "SELECT count(*) FROM scheduling_events WHERE kind='authorization_restored'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn restore_does_not_cancel_running_job_but_later_revision_does() {
        use super::tests::core_api_fixture;
        use thala_domain::job::{JobRef, RuntimeEnvelope};
        let (connection, persisted, config, ready) = core_api_fixture("restore-cancel", 10, 100);
        let claim = persisted.claim.id.clone();
        let mut base = persisted.authorization.clone();
        base.cancel_running_on_tighten = true;
        base.allowed_agent_models
            .retain(|m| *m != ready.agent_model);
        // 暫時授權加入 B（API 模型），到期後還原到 v1。
        let mut temporary = base.clone();
        temporary.version = 2;
        temporary
            .allowed_agent_models
            .push(ready.agent_model.clone());
        temporary.expiry = Some(AuthorizationExpiryRecord {
            expires_at_unix: 100,
            restore: AuthorizationRestoreKind::Version(1),
        });
        write_expiring_authorization_fixture(&connection, &claim, &temporary).unwrap();
        let facts =
            load_claim_facts_for_tick(&connection, &claim, "restore-runtime", 10, &config).unwrap();
        dispatch_ready_with_trace(&connection, &config, &facts, &ready, 10, None, None).unwrap();
        let (job, attempt): (String, u32) = connection
            .query_row(
                "SELECT job_id, attempt FROM jobs WHERE claim_id = ?1",
                [claim.as_ref()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        let job_ref = JobRef {
            job: job.as_str().into(),
            attempt,
        };
        let envelope = RuntimeEnvelope {
            runtime_instance_id: "restore-runtime".into(),
            pid: 201,
            process_start_time: 202,
            process_group_id: 203,
            nonce: "nonce".into(),
        };
        connection
            .execute(
                "UPDATE jobs SET state = 'launched', runtime_instance_id = ?1, pid = ?2,
                 process_start_time = ?3, process_group_id = ?4, nonce = ?5, launched_unix = 12
                 WHERE job_id = ?6 AND attempt = ?7",
                rusqlite::params![
                    envelope.runtime_instance_id,
                    envelope.pid as i64,
                    envelope.process_start_time as i64,
                    envelope.process_group_id as i64,
                    envelope.nonce,
                    job_ref.job.as_ref() as &str,
                    job_ref.attempt
                ],
            )
            .unwrap();
        let cancel_rows = || -> Vec<(String, String)> {
            let mut stmt = connection
                .prepare("SELECT reason_kind, origin FROM job_cancel_requests")
                .unwrap();
            let rows = stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            rows
        };
        let current = || -> bool {
            thala_store::facts::load_claim_facts(&connection, &claim)
                .unwrap()
                .jobs
                .iter()
                .any(|job| job.r#ref == job_ref && job.current)
        };
        for now in [200, 201] {
            restore_expired_authorizations(&connection, now).unwrap();
            request_job_cancellations(
                &connection,
                &config,
                "restore-runtime",
                JobIsolation::UidSeparated,
                now,
            );
            assert!(cancel_rows().is_empty(), "now={now}");
            assert!(current());
        }
        // owner 以相同內容寫入新版本：明確撤銷。
        let mut revoke = base.clone();
        revoke.version = 4;
        thala_store::write::insert_authorization_version(&connection, &claim, 4, &revoke).unwrap();
        request_job_cancellations(
            &connection,
            &config,
            "restore-runtime",
            JobIsolation::UidSeparated,
            202,
        );
        assert_eq!(
            cancel_rows(),
            vec![("authorization_tightened".to_string(), "core".to_string())]
        );
    }
}

#[cfg(test)]
#[path = "../tests/m7_repo_routing/core_loop_tests.rs"]
mod m7_repo_routing_tests;
