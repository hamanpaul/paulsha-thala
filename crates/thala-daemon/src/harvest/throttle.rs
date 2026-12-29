//! M5 WP9：provider 429 事件、冷卻推導與試跑暫停（規格 §9.7、§13.1、§13.2 WP9）。

use std::collections::{BTreeMap, BTreeSet};
use std::io;
#[cfg(all(test, unix))]
use std::path::Path;

use thala_domain::agent::FailureMarker;
use thala_domain::authorization::AgentModel;
use thala_domain::job::{FailureClass, JobOutcome, JobResultBinding, LaunchKind, LaunchRecord};
use thala_domain::release::DispatchGateReason;
use thala_domain::trial::{
    throttle_condition, ProviderKind, ProviderThrottleRecord, SuspensionCauseKind,
    ThrottleCondition, TrialEnvelopeRecord,
};
use thala_store::connection::{Connection, StoreError};

use crate::config::DaemonConfig;

const THROTTLE_ORIGIN: &str = "core-provider-throttle";
/// retry-after 的 deadline 上限（24 小時）；超過者夾為此值。
const RETRY_AFTER_CAP_SECS: u64 = 86_400;
/// Accept recently future-dated 429 observations when wall-clock adjustment
/// places their timestamp slightly ahead of the dispatch clock.
const THROTTLE_CLOCK_SKEW_SECS: u64 = 5;

fn throttle_observed_by(observed_unix: u64, now: u64) -> bool {
    observed_unix <= now.saturating_add(THROTTLE_CLOCK_SKEW_SECS)
}

// 未排序的事件仍用既有案例核對時序。正式讀取由 store 依觀測時間交付。
#[cfg(test)]
pub(crate) fn derive_throttle_state<'a>(
    events_for_provider: impl IntoIterator<Item = &'a ProviderThrottleRecord>,
    successes_after: &[u64],
    now: u64,
    envelope: &TrialEnvelopeRecord,
) -> (u32, u64, u64) {
    // Each trigger opens [time, time + cooldown_secs). Count only the elapsed
    // union through now; sorted starts let cooling_until merge overlapping spans.
    // Success resets the streak, preserving cooling already triggered.
    // 時刻只有秒精度；同秒成功先於 429，避免把同秒觀察到的 429 清掉。
    let mut observations: Vec<_> = events_for_provider
        .into_iter()
        .map(|event| event.observed_unix)
        .filter(|&time| throttle_observed_by(time, now))
        .collect();
    if observations.is_empty() {
        return (0, 0, 0);
    }
    // store 依事件時刻讀取，成功紀錄則不保證順序。分別排序後依時間合併，
    // 不需要複製事件編號、job 與所有成功紀錄。
    observations.sort_unstable();
    derive_sorted_throttle_state(&observations, successes_after, now, envelope)
}

fn derive_sorted_throttle_state(
    observations: &[u64],
    successes_after: &[u64],
    now: u64,
    envelope: &TrialEnvelopeRecord,
) -> (u32, u64, u64) {
    let mut sorted;
    let successes = if successes_after.windows(2).all(|w| w[0] <= w[1]) {
        successes_after
    } else {
        sorted = successes_after.to_vec();
        sorted.sort_unstable();
        &sorted
    };
    let mut successes = successes
        .iter()
        .copied()
        .take_while(|&t| t <= now)
        .peekable();
    let mut consecutive = 0u32;
    let mut cooling = 0u64;
    let mut cooling_until = 0u64;
    for &time in observations {
        while successes.next_if(|&t| t <= time).is_some() {
            consecutive = 0;
        }
        consecutive = consecutive.saturating_add(1);
        // 與 domain `throttle_condition` 同為 `>=`：達門檻後每次 429 都續開冷卻；
        // max_consecutive_429＝0 視為永遠冷卻（不得 fail-open）。
        if consecutive >= envelope.max_consecutive_429 {
            let until = time.saturating_add(envelope.cooldown_secs);
            cooling =
                cooling.saturating_add(until.min(now).saturating_sub(time.max(cooling_until)));
            cooling_until = cooling_until.max(until);
        }
    }
    if successes.next().is_some() {
        consecutive = 0;
    }
    (consecutive, cooling, cooling_until)
}

/// One read snapshot for the resource filter. Deadlines belong to providers,
/// so a 429 observed through pi also excludes that provider's other harnesses.
///
/// 呼叫端若已在交易內，沿用該交易且不提交，讓 launch 授權能與 deadline 讀取同一把寫鎖。
pub(crate) fn provider_throttle_deadlines(
    connection: &Connection,
    config: &DaemonConfig,
    now: u64,
) -> Result<BTreeMap<ProviderKind, u64>, StoreError> {
    if connection.is_autocommit() {
        let transaction = connection.unchecked_transaction()?;
        let deadlines = provider_throttle_deadlines_in(&transaction, config, now)?;
        transaction.commit()?;
        Ok(deadlines)
    } else {
        provider_throttle_deadlines_in(connection, config, now)
    }
}

fn provider_throttle_deadlines_in(
    connection: &Connection,
    config: &DaemonConfig,
    now: u64,
) -> Result<BTreeMap<ProviderKind, u64>, StoreError> {
    let mut events = BTreeMap::<ProviderKind, Vec<u64>>::new();
    let mut deadlines: BTreeMap<ProviderKind, u64> = BTreeMap::new();
    let mut capped = None;
    thala_store::facts::visit_provider_throttle_events(connection, |event| {
        if !throttle_observed_by(event.observed_unix, now) {
            return;
        }
        events
            .entry(event.provider)
            .or_default()
            .push(event.observed_unix);
        if let Some(retry) = event.retry_after_secs {
            let retry = u64::from(retry);
            if retry > RETRY_AFTER_CAP_SECS {
                capped.get_or_insert((event.provider, retry));
            }
            let until = event
                .observed_unix
                .saturating_add(retry.min(RETRY_AFTER_CAP_SECS));
            if now < until {
                let deadline = deadlines.entry(event.provider).or_default();
                *deadline = (*deadline).max(until);
            }
        }
    })?;
    // 原本讀完全部事件才印出第一筆超過上限的診斷。損壞的後續列不得消耗這次警告。
    if let Some((provider, retry)) = capped {
        static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            eprintln!(
                "警告：provider {provider:?} 的 retry-after 超過上限（{retry} 秒），已夾為 {RETRY_AFTER_CAP_SECS} 秒"
            );
        }
    }
    // A freeze supplies the trial's thresholds. Outside a trial the spec defaults
    // still protect dispatch, while suspend_after_throttle remains trial-only.
    let freeze = thala_store::facts::load_active_measurement_freeze(connection)?;
    if let Some((freeze, _)) = &freeze {
        // R105-F11：舊格式生效凍結仍提供包絡門檻；它沒有量測名單可驗，略過驗證而不讓 Core tick 失敗。
        if !thala_domain::measurement::is_legacy_freeze_without_input(freeze) {
            thala_domain::measurement::measurement_input(freeze)
                .map_err(StoreError::InvalidData)?;
        }
    }
    let (envelope, installed) = freeze.map_or_else(
        || {
            (
                TrialEnvelopeRecord {
                    tokens_per_job_p90: None,
                    tokens_per_job_p90_by_route: None,
                    per_harness: Vec::new(),
                    per_claim_job_max: 24,
                    warn_basis_points: 8_000,
                    suspend_basis_points: 10_000,
                    max_consecutive_429: 6,
                    cooldown_secs: 300,
                    throttle_suspend_secs: 7_200,
                    claude_kilo_tokens_per_basis_point: Default::default(),
                },
                0,
            )
        },
        |(freeze, installed)| (freeze.envelope, installed),
    );
    // retry-after 不受凍結起點限制。只有連續次數和冷卻時間從安裝當下算起。
    events.retain(|_, times| times.last().is_some_and(|&time| time >= installed));
    if !events.is_empty() {
        let successes = provider_successes(connection, config, installed, now)?;
        for (provider, times) in events {
            let first = times.partition_point(|&time| time < installed);
            let (_, _, until) = derive_sorted_throttle_state(
                &times[first..],
                successes.get(&provider).map_or(&[], Vec::as_slice),
                now,
                &envelope,
            );
            if now < until {
                let deadline = deadlines.entry(provider).or_default();
                *deadline = (*deadline).max(until);
            }
        }
    }
    Ok(deadlines)
}

/// 暫停判斷與 CLI 共用同一份推導。逐筆核對所有欄位，只保留本次凍結
/// 範圍內的觀測秒數。沒有事件時仍須讀取成功紀錄，讓損壞的資料照常回報。
pub(crate) fn provider_throttle_states(
    connection: &Connection,
    config: &DaemonConfig,
    installed: u64,
    now: u64,
    envelope: &TrialEnvelopeRecord,
) -> Result<BTreeMap<ProviderKind, (u32, u64, u64)>, StoreError> {
    let mut events = BTreeMap::<ProviderKind, Vec<u64>>::new();
    thala_store::facts::visit_provider_throttle_events(connection, |event| {
        if event.observed_unix >= installed && throttle_observed_by(event.observed_unix, now) {
            events
                .entry(event.provider)
                .or_default()
                .push(event.observed_unix);
        }
    })?;
    let successes = provider_successes(connection, config, installed, now)?;
    Ok(events
        .into_iter()
        .map(|(provider, times)| {
            let state = derive_sorted_throttle_state(
                &times,
                successes.get(&provider).map_or(&[], Vec::as_slice),
                now,
                envelope,
            );
            (provider, state)
        })
        .collect())
}

pub(crate) fn provider_successes(
    connection: &Connection,
    config: &DaemonConfig,
    installed: u64,
    now: u64,
) -> Result<BTreeMap<ProviderKind, Vec<u64>>, StoreError> {
    // Only applied Completed results reset a streak, once per job/attempt.
    let mut statement = connection.prepare(
        "SELECT DISTINCT c.terminal_unix, r.binding_json FROM job_result_clock c
         JOIN job_results r ON r.job_id = c.job_id AND r.attempt = c.attempt
         WHERE r.outcome = 'completed' AND r.acceptance = 'applied'
           AND c.terminal_unix >= ?1 AND c.terminal_unix <= ?2",
    )?;
    let rows = statement.query_map(rusqlite::params![installed, now], |row| {
        Ok((row.get::<_, u64>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut successes: BTreeMap<ProviderKind, Vec<u64>> = BTreeMap::new();
    for row in rows {
        let (time, binding) = row?;
        let binding: JobResultBinding = serde_json::from_str(&binding)?;
        if let Some(provider) = classified_provider(&binding.resolved_agent_model, config) {
            successes.entry(provider).or_default().push(time);
        }
    }
    Ok(successes)
}

/// WP7 後 `provider_of` 回 `ProviderClassKind`；限流只對已分類 provider 計算，
/// `Unclassified`（如 LiteLLM）與缺失／不合法 profile 不產生 provider 退避。
pub(crate) fn classified_provider(
    model: &AgentModel,
    config: &DaemonConfig,
) -> Option<ProviderKind> {
    match thala_domain::measurement::provider_of(model, &config.api_profiles) {
        Some(thala_domain::measurement::ProviderClassKind::Classified(kind)) => Some(kind),
        _ => None,
    }
}

/// builder provider 只由已驗凍結角色及實際 API profile 決定。
fn builder_providers(
    config: &DaemonConfig,
    freeze: &thala_domain::measurement::MeasurementFreezeRecord,
) -> Result<BTreeSet<ProviderKind>, StoreError> {
    let input =
        thala_domain::measurement::measurement_input(freeze).map_err(StoreError::InvalidData)?;
    Ok(input
        .builders
        .iter()
        .filter_map(|m| classified_provider(m, config))
        .collect())
}

/// 凍結包絡推不出任何可分類的 builder provider 時，暫停規則無從判定（不得靜默放行）。
fn builder_roster_gap(
    config: &DaemonConfig,
    freeze: &thala_domain::measurement::MeasurementFreezeRecord,
) -> Option<String> {
    builder_providers(config, freeze).is_ok_and(|p| p.is_empty()).then(|| {
        format!(
            "凍結 {} 的包絡找不到可分類 provider 的 builder 候選；provider 限流暫停規則無法判定，請檢查 per_harness 與 api profile",
            freeze.freeze_digest
        )
    })
}

pub(crate) fn suspend_after_throttle(
    connection: &Connection,
    config: &DaemonConfig,
    now: u64,
) -> Result<(), StoreError> {
    let Some((freeze, installed)) = thala_store::facts::load_active_measurement_freeze(connection)?
    else {
        // 非試跑期仍記 429 事件，但不判定試跑暫停，也不記錯誤。
        return Ok(());
    };
    // R105-F11：舊格式生效凍結沒有 builder 名單，試跑暫停無從判定；launch gate 已關閉，不另開暫停。
    if thala_domain::measurement::is_legacy_freeze_without_input(&freeze) {
        return Ok(());
    }
    thala_domain::measurement::measurement_input(&freeze).map_err(StoreError::InvalidData)?;
    // rv6 #1 裁決 (a)：同一時間至多一筆未結束暫停。任何 cause 已開都視為已暫停，不另開；
    // 原暫停結束後若仍在限流，下一 tick 再開 provider_throttle。
    if has_open_suspension(connection, &freeze)? {
        return Ok(());
    }
    let states = provider_throttle_states(connection, config, installed, now, &freeze.envelope)?;
    let providers = builder_providers(config, &freeze)?;
    if providers.is_empty() {
        // 診斷只印一次，避免每個 tick 洗版；規則仍無法判定，不暫停。
        static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if let Some(gap) = builder_roster_gap(config, &freeze) {
            if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                eprintln!("警告：{gap}");
            }
        }
        return Ok(());
    }
    let mut threshold = None;
    for provider in providers {
        let (consecutive, cooling, cooling_until) =
            states.get(&provider).copied().unwrap_or_default();
        // Cumulative cooling alone does not show that a provider is cooling now.
        // r7: any healthy/expired builder provider prevents a global suspension.
        if now >= cooling_until {
            return Ok(());
        }
        if throttle_condition(consecutive, cooling, &freeze.envelope)
            == ThrottleCondition::SuspendThresholdReached
        {
            threshold = Some((provider, cooling));
        }
    }
    let Some((provider, cooling)) = threshold else {
        return Ok(());
    };
    let reason = format!(
        "所有 builder 候選 provider 同時冷卻；provider {} 限流冷卻累計 {cooling}s ≥ {}s",
        serde_json::to_string(&provider)?.trim_matches('"'),
        freeze.envelope.throttle_suspend_secs,
    );
    // 「沒有未結束暫停」由 store 在同一交易內判定，避免與手動或包絡暫停同時通過檢查。
    match thala_store::write::start_suspension_if_none(
        connection,
        SuspensionCauseKind::ProviderThrottle,
        &reason,
        now,
    ) {
        Ok(_) => Ok(()),
        Err(error) => match thala_store::facts::load_active_measurement_freeze(connection)? {
            // 凍結可能在讀取與寫入之間被作廢；同樣視為非試跑期。
            None => Ok(()),
            // 其他程序在讀取與寫入之間已開暫停（任何 cause）：已暫停，不另開。
            Some((freeze, _)) if has_open_suspension(connection, &freeze)? => Ok(()),
            Some(_) => Err(error),
        },
    }
}

fn has_open_suspension(
    connection: &Connection,
    freeze: &thala_domain::measurement::MeasurementFreezeRecord,
) -> Result<bool, StoreError> {
    Ok(
        thala_store::facts::load_suspension_spans(connection, &freeze.freeze_digest)?
            .iter()
            .any(|(_, _, _, ended)| ended.is_none()),
    )
}

/// 在 harvest 交易提交前記錄 provider 限流事件（F-THR1）。
///
/// 僅當 launch.kind 為 Harness、outcome 為 Failed(RateLimited) 且有 RateLimited marker 時，
/// 以 provider_of 求 ProviderKind（None 則不寫、不報錯），寫一列 ProviderThrottleRecord。
/// 事件寫入後推導冷卻；達門檻且所有 builder provider 同時冷卻才暫停（F-THR3／F-THR4）。
/// 未收取的 launched job 是持久化的待處理紀錄：事件依 job／attempt 去重，暫停可重試。
/// 寫入未完成時保留 Drain，讓下輪先派工、後 harvest 的 Core 也不能繼續派工。
pub(super) fn retry_pending_throttle_fence(
    connection: &Connection,
    config: &DaemonConfig,
    now: u64,
) -> io::Result<()> {
    let fenced: bool = connection.query_row("SELECT EXISTS(SELECT 1 FROM dispatch_gates WHERE reason='drain' AND origin=?1 AND closed_seq IS NULL)", [THROTTLE_ORIGIN], |r| r.get(0)).map_err(super::store_error)?;
    let pending: bool = connection.query_row("SELECT EXISTS(SELECT 1 FROM jobs WHERE launched_unix IS NOT NULL AND terminal_collected=0)", [], |r| r.get(0)).map_err(super::store_error)?;
    if fenced && !pending {
        suspend_after_throttle(connection, config, now).map_err(super::store_error)?;
        thala_store::write::retry_provider_throttle_fence(connection)
            .map_err(super::store_error)?;
    }
    Ok(())
}

#[cfg(test)]
fn record_throttle_before_harvest(
    connection: &Connection,
    config: &DaemonConfig,
    launch: &LaunchRecord,
    outcome: &JobOutcome,
    terminal_markers: &BTreeSet<FailureMarker>,
    retry_after_secs: Option<u64>,
    now: u64,
) -> io::Result<()> {
    record_throttle_with_fence(
        connection,
        config,
        launch,
        outcome,
        terminal_markers,
        retry_after_secs,
        now,
        &mut false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn record_throttle_with_fence(
    connection: &Connection,
    config: &DaemonConfig,
    launch: &LaunchRecord,
    outcome: &JobOutcome,
    terminal_markers: &BTreeSet<FailureMarker>,
    retry_after_secs: Option<u64>,
    now: u64,
    pending_throttle: &mut bool,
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
    let Some(provider) = classified_provider(&launch.agent_model, config) else {
        return Ok(());
    };

    let record = ProviderThrottleRecord {
        id: String::new(),
        provider,
        observed_unix: now,
        retry_after_secs: retry_after_secs.map(|s| s.min(u32::MAX as u64) as u32),
        job: Some(launch.job.clone()),
    };

    let earlier_write_pending = *pending_throttle;
    // Any error below leaves the batch fenced. A later successful 429 must
    // not clear the durable Drain belonging to an earlier failed write.
    *pending_throttle = true;
    thala_store::write::set_dispatch_gate(
        connection,
        DispatchGateReason::Drain,
        THROTTLE_ORIGIN,
        "provider 限流事件或暫停待寫入",
        true,
    )
    .map_err(super::store_error)?;
    // Core is the single collector. Do not allocate a second event (or shift its
    // observation time) when a crash interrupted the following suspension/harvest.
    let recorded: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM provider_throttle_events
             WHERE job_id = ?1 AND attempt = ?2 AND provider = ?3)",
            rusqlite::params![
                launch.job.job.as_ref(),
                launch.job.attempt,
                serde_json::to_value(provider)
                    .map_err(super::store_error)?
                    .as_str(),
            ],
            |row| row.get(0),
        )
        .map_err(super::store_error)?;
    if !recorded {
        thala_store::write::record_provider_throttle(connection, &record)
            .map_err(super::store_error)?;
    }
    suspend_after_throttle(connection, config, now).map_err(super::store_error)?;
    if !earlier_write_pending {
        // A pre-existing operator/restart Drain is not ours to clear.
        // Persisted envelope review keeps the Drain while harvest itself can finish.
        thala_store::write::close_provider_throttle_fence(connection)
            .map_err(super::store_error)?;
        *pending_throttle = false;
    }

    Ok(())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    #[cfg(unix)]
    use thala_domain::agent::HarnessKind;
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
    pub(crate) fn run_and_harvest_job(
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
    ) -> io::Result<()> {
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
                child_inputs: BTreeMap::new(),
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
                &thala_domain::measurement::provider_of(&job.agent_model, &config.api_profiles)
                    .map(|provider| BTreeMap::from([(job.agent_model.clone(), provider)]))
                    .unwrap_or_default(),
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
            seq: Seq(connection
                .query_row(
                    "SELECT next FROM sequence WHERE name = 'facts'",
                    [],
                    |row| row.get(0),
                )
                .unwrap()),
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
    }

    #[cfg(unix)]
    pub(crate) fn harvest_fixture(
        root: &Path,
    ) -> (
        thala_store::connection::StoreConnectionReceipt,
        DaemonConfig,
        Budget,
        thala_domain::facts::ClaimFacts,
    ) {
        let git_config = root.join("gitconfig");
        fs::write(&git_config, b"").unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "thala@example.invalid"][..],
            &["config", "user.name", "thala"][..],
        ] {
            assert!(std::process::Command::new("git")
                .env_clear()
                .env("HOME", root)
                .env("GIT_CONFIG_GLOBAL", &git_config)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .current_dir(root)
                .args(args)
                .status()
                .unwrap()
                .success());
        }
        fs::write(root.join("README"), b"seed\n").unwrap();
        for args in [&["add", "README"][..], &["commit", "-q", "-m", "seed"][..]] {
            assert!(std::process::Command::new("git")
                .env_clear()
                .env("HOME", root)
                .env("GIT_CONFIG_GLOBAL", &git_config)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .current_dir(root)
                .args(args)
                .status()
                .unwrap()
                .success());
        }

        let db_path = root.join("state.db");
        let connection = crate::migrated_store::open(&db_path);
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
                "state_dir": root,
                "state_db": db_path,
                "runtime_root": root,
                "worktree_root": root,
                "isolation_root": root,
                "job_home_root": root,
                "skill_mount_root": root,
                "skills_root": root,
                "skill_cache_root": root,
                "credential_source_home": root,
                "monitor_endpoint": root.join("monitor.sock"),
            },
            "repo_dir": root,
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

        (connection, config, budget, facts)
    }

    #[test]
    #[cfg(unix)]
    fn m5_thr1_429_classified_rate_limited_not_failed_not_intervention() {
        let root = tempfile::tempdir().unwrap();
        let (connection, config, budget, facts) = harvest_fixture(root.path());
        let model = AgentModel {
            harness: "pi".into(),
            model: "gemini-4-argon".into(),
        };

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
        )
        .unwrap();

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
        )
        .unwrap();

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

        // 3. 連續 3 次 429（達 F-THR1 的觀察門檻）：不計重試、不進入 RetryExhausted、
        // 推導動作不得 Blocked／AskMainAgent。重試計數以串流前的基準比較（步驟 2 的
        // 非 429 失敗本身會計 1 次重試）。
        let derive_429_state = |connection: &Connection| {
            let facts_now = thala_store::facts::load_claim_facts(connection, &facts.claim.id)
                .expect("load claim facts for 429 derivation");
            let git = thala_git::cli::GitCli::open(root.path()).unwrap();
            let step = match thala_domain::next_step::derive_next_step(
                &facts_now,
                &git,
                &thala_domain::ports::DeterministicFallback,
            ) {
                thala_domain::next_step::Derivation::Continue(step) => step,
                thala_domain::next_step::Derivation::Close(closure) => {
                    panic!("claim unexpectedly closed during 429 check: {closure:?}")
                }
            };
            let retries = step
                .trace
                .reconciled
                .retry_counts
                .get(&stage.id)
                .copied()
                .unwrap_or(0);
            (retries, step.actions().to_vec())
        };
        let (retries_before, _) = derive_429_state(&connection);
        for (index, job_id) in ["job-thr-429-2", "job-thr-429-3", "job-thr-429-4"]
            .into_iter()
            .enumerate()
        {
            run_and_harvest_job(
                root.path(),
                &connection,
                &config,
                &budget,
                &facts.claim.id,
                stage,
                skill_list_digest,
                &model,
                job_id,
                BTreeSet::from([FailureMarker::RateLimited]),
                Some(120),
                now + 20 + 10 * index as u64,
            )
            .unwrap();
        }
        let events_streak = thala_store::facts::load_provider_throttle_events(&connection).unwrap();
        assert_eq!(events_streak.len(), 4, "every 429 must record one event");
        let (retries_after, actions_after) = derive_429_state(&connection);
        assert_eq!(
            retries_after, retries_before,
            "429 must not count toward the stage retry limit"
        );
        assert!(
            retries_after < facts.authorization.retry_limit,
            "stage must not reach RetryExhausted after the 429 streak"
        );
        for action in &actions_after {
            assert!(
                !matches!(
                    action,
                    thala_domain::next_step::NextAction::Blocked { .. }
                        | thala_domain::next_step::NextAction::AskMainAgent(_)
                ),
                "429 streak must not derive Blocked, AskMainAgent or RetryExhausted: {action:?}"
            );
        }
    }

    #[cfg(unix)]
    fn harvest_429(
        connection: &Connection,
        config: &DaemonConfig,
        budget: &Budget,
        facts: &thala_domain::facts::ClaimFacts,
    ) -> io::Result<()> {
        let plan = facts.plan.as_ref().unwrap();
        let stage = plan
            .stages
            .iter()
            .find(|stage| stage.persona == Persona::Reviewer)
            .unwrap();
        run_and_harvest_job(
            Path::new(&config.paths.runtime_root),
            connection,
            config,
            budget,
            &facts.claim.id,
            stage,
            plan.skill_list_digest,
            &AgentModel {
                harness: "pi".into(),
                model: "gemini-4-argon".into(),
            },
            "job-pending-429",
            BTreeSet::from([FailureMarker::RateLimited]),
            Some(120),
            10_000,
        )
    }

    #[cfg(unix)]
    fn retry_harvest(connection: &Connection, config: &DaemonConfig) -> io::Result<()> {
        let git = thala_git::cli::GitCli::open(&config.repo_dir).unwrap();
        let process = crate::platform::unix::process_tree_port(BTreeMap::new());
        super::super::harvest_ready_jobs(
            connection,
            config,
            "restarted-runtime",
            &git,
            &process,
            10_100,
        )
    }

    #[test]
    #[cfg(unix)]
    fn m5_thr1_replay_preserves_operator_drain_and_distinct_attempts() {
        let root = tempfile::tempdir().unwrap();
        let (connection, config, mut launch) = throttle_fixture(root.path());
        thala_store::write::set_dispatch_gate(
            &connection,
            DispatchGateReason::Drain,
            "operator",
            "operator drain",
            true,
        )
        .unwrap();
        for now in [1_000, 2_000] {
            record_throttle_before_harvest(
                &connection,
                &config,
                &launch,
                &JobOutcome::Failed(FailureClass::RateLimited),
                &BTreeSet::from([FailureMarker::RateLimited]),
                Some(120),
                now,
            )
            .unwrap();
        }
        let events = thala_store::facts::load_provider_throttle_events(&connection).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].observed_unix, 1_000);
        assert_eq!(events[0].retry_after_secs, Some(120));
        assert!(!crate::gates::dispatch_open(&connection).unwrap());
        launch.job.attempt = 2;
        record_throttle_before_harvest(
            &connection,
            &config,
            &launch,
            &JobOutcome::Failed(FailureClass::RateLimited),
            &BTreeSet::from([FailureMarker::RateLimited]),
            Some(60),
            3_000,
        )
        .unwrap();
        let events = thala_store::facts::load_provider_throttle_events(&connection).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[1].job.as_ref().unwrap().attempt, 2);
        assert!(!crate::gates::dispatch_open(&connection).unwrap());
    }

    #[cfg(unix)]
    fn assert_pending_harvest(connection: &Connection) {
        assert_eq!(
            thala_store::facts::load_uncollected_launched_jobs(connection)
                .unwrap()
                .len(),
            1
        );
        let results: u64 = connection
            .query_row("SELECT count(*) FROM job_results", [], |row| row.get(0))
            .unwrap();
        assert_eq!(
            results, 0,
            "failed throttle persistence must keep harvest retryable"
        );
    }

    #[test]
    #[cfg(unix)]
    fn m5_thr1_event_write_failure_blocks_harvest_and_retries_after_restart() {
        let root = tempfile::tempdir().unwrap();
        let (connection, config, budget, facts) = harvest_fixture(root.path());
        // Also make diagnostic logging fail: an unwritable log must not hide the store error.
        fs::create_dir(root.path().join("core.log")).unwrap();
        connection
            .execute_batch(
                "CREATE TEMP TRIGGER fail_throttle BEFORE INSERT ON provider_throttle_events
             BEGIN SELECT RAISE(ABORT, 'injected throttle write failure'); END;",
            )
            .unwrap();
        assert!(harvest_429(&connection, &config, &budget, &facts).is_err());
        assert_pending_harvest(&connection);
        assert!(
            !crate::gates::dispatch_open(&connection).unwrap(),
            "pending throttle write must fence dispatch before the next harvest pass"
        );
        retry_harvest(&connection, &config).unwrap();
        assert!(
            !crate::gates::dispatch_open(&connection).unwrap(),
            "a job-local retry error must keep the durable dispatch fence"
        );
        assert!(
            thala_store::facts::load_provider_throttle_events(&connection)
                .unwrap()
                .is_empty()
        );
        drop(connection);

        let connection =
            thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
        retry_harvest(&connection, &config).unwrap();
        assert_eq!(
            thala_store::facts::load_provider_throttle_events(&connection)
                .unwrap()
                .len(),
            1
        );
        assert!(
            crate::gates::dispatch_open(&connection).unwrap(),
            "successful replay clears only its persistence fence"
        );
        assert!(
            thala_store::facts::load_uncollected_launched_jobs(&connection)
                .unwrap()
                .is_empty()
        );
    }

    #[cfg(unix)]
    fn seed_throttle_threshold(
        connection: &Connection,
    ) -> thala_domain::measurement::MeasurementFreezeRecord {
        let mut freeze = throttle_freeze();
        let extra = thala_testkit::m5_input::claim_builder();
        let mut input = freeze.measurement_input.clone().unwrap();
        for model in &extra.required_routes {
            if !input.required_routes.contains(model) {
                input.planners.push(model.clone());
                input.required_routes.push(model.clone());
                input.tier_set.entries.push(
                    extra
                        .tier_set
                        .entries
                        .iter()
                        .find(|e| e.agent_model == *model)
                        .unwrap()
                        .clone(),
                );
            }
        }
        thala_testkit::m5_input::attach(&mut freeze, input);
        let claim = thala_domain::ids::ClaimId::from("claim-thr1");
        let facts = thala_store::facts::load_claim_facts(connection, &claim).unwrap();
        let mut authorization = facts.authorization.clone();
        authorization.version += 1;
        authorization.measurement_freeze = Some(freeze.freeze_digest);
        thala_store::write::insert_authorization_version(
            connection,
            &claim,
            authorization.version,
            &authorization,
        )
        .unwrap();
        thala_store::write::install_measurement_freeze(connection, &freeze, 1_000).unwrap();
        // 24 disjoint/adjacent intervals have fully elapsed before harvest at
        // 10000; that harvest's 150th event starts a new, active cooldown.
        for n in 1..=149 {
            thala_store::write::record_provider_throttle(
                connection,
                &ProviderThrottleRecord {
                    id: String::new(),
                    provider: ProviderKind::GoogleVertex,
                    observed_unix: 1_001 + (n - 1) / 6 * 300 + (n - 1) % 6,
                    retry_after_secs: None,
                    job: None,
                },
            )
            .unwrap();
        }
        freeze
    }

    #[test]
    #[cfg(unix)]
    fn m5_thr4_suspension_write_failure_keeps_event_and_blocks_harvest_until_retry() {
        let root = tempfile::tempdir().unwrap();
        let (connection, config, budget, facts) = harvest_fixture(root.path());
        let freeze = seed_throttle_threshold(&connection);
        connection
            .execute_batch(
                "CREATE TEMP TRIGGER fail_suspend BEFORE INSERT ON suspension_spans
             BEGIN SELECT RAISE(ABORT, 'injected suspension write failure'); END;",
            )
            .unwrap();
        assert!(harvest_429(&connection, &config, &budget, &facts).is_err());
        assert_pending_harvest(&connection);
        assert!(
            !crate::gates::dispatch_open(&connection).unwrap(),
            "pending suspension must fence dispatch across Core ticks"
        );
        assert_eq!(
            thala_store::facts::load_provider_throttle_events(&connection)
                .unwrap()
                .len(),
            150
        );
        retry_harvest(&connection, &config).unwrap();
        assert!(
            !crate::gates::dispatch_open(&connection).unwrap(),
            "unfinished suspension must block dispatch"
        );
        assert_eq!(
            thala_store::facts::load_provider_throttle_events(&connection)
                .unwrap()
                .len(),
            150,
            "retry must not count the same job twice"
        );
        drop(connection);

        let connection =
            thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
        retry_harvest(&connection, &config).unwrap();
        let spans =
            thala_store::facts::load_suspension_spans(&connection, &freeze.freeze_digest).unwrap();
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].1, SuspensionCauseKind::ProviderThrottle);
        let events = thala_store::facts::load_provider_throttle_events(&connection).unwrap();
        assert_eq!(events.len(), 150);
        assert_eq!(
            events.last().unwrap().observed_unix,
            10_000,
            "replay preserves the observation time"
        );
        assert!(
            thala_store::facts::load_uncollected_launched_jobs(&connection)
                .unwrap()
                .is_empty()
        );
    }

    #[cfg(all(unix, feature = "test-support"))]
    include!("../../tests/fixtures/m5_throttle_crash.rs");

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
        record_throttle_before_harvest(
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
        record_throttle_before_harvest(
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
        record_throttle_before_harvest(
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
        record_throttle_before_harvest(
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
        record_throttle_before_harvest(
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

    #[cfg(unix)]
    #[test]
    fn throttle_states_keep_freeze_and_skew_boundaries_and_validate_all_rows() {
        let root = tempfile::tempdir().unwrap();
        let (db, config, _) = throttle_fixture(root.path());
        let mut envelope = throttle_envelope();
        envelope.max_consecutive_429 = 2;
        envelope.cooldown_secs = 30;
        let read = || provider_throttle_states(&db, &config, 10, 30, &envelope);
        db.execute_batch(
            "CREATE TEMP VIEW provider_throttle_events AS
             SELECT 'a' throttle_id, 'github' provider, 36 observed_unix,
                    NULL retry_after_secs, NULL job_id, NULL attempt
             UNION ALL SELECT 'b', 'github', 9, NULL, NULL, NULL
             UNION ALL SELECT 'c', 'github', 35, NULL, NULL, NULL
             UNION ALL SELECT 'd', 'github', 10, NULL, NULL, NULL
             UNION ALL SELECT 'e', 'open_ai', 20, NULL, NULL, NULL
             UNION ALL SELECT 'f', 'open_ai', 20, NULL, NULL, NULL",
        )
        .unwrap();
        assert_eq!(
            read().unwrap(),
            BTreeMap::from([
                (ProviderKind::Github, (2, 0, 65)),
                (ProviderKind::OpenAi, (2, 10, 50)),
            ])
        );
        db.execute_batch(
            "DROP VIEW temp.provider_throttle_events;
             CREATE TEMP VIEW job_result_clock AS SELECT 'job' job_id, 1 attempt, 30 terminal_unix;
             CREATE TEMP VIEW job_results AS SELECT 'job' job_id, 1 attempt, '{' binding_json,
                 'completed' outcome, 'applied' acceptance",
        )
        .unwrap();
        // 沒有事件仍須核對成功紀錄。同時損壞時，範圍外的事件錯誤仍在前。
        assert!(matches!(read(), Err(StoreError::Json(_))));
        db.execute_batch(
            "CREATE TEMP VIEW provider_throttle_events AS SELECT 'end' throttle_id,
                 'github' provider, 36 observed_unix, NULL retry_after_secs, 'job' job_id, -1 attempt",
        ).unwrap();
        assert!(matches!(
            read(),
            Err(StoreError::Sqlite(
                rusqlite::Error::IntegralValueOutOfRange(5, -1)
            ))
        ));
        assert!(db.is_autocommit());
    }

    #[cfg(unix)]
    #[test]
    fn throttle_deadlines_still_validate_future_job_attempts() {
        let root = tempfile::tempdir().unwrap();
        let (connection, config, _) = throttle_fixture(root.path());
        connection
            .execute_batch(
                "CREATE TEMP VIEW provider_throttle_events AS
                 SELECT 'a' throttle_id, 'github' provider, 10 observed_unix,
                        120 retry_after_secs, NULL job_id, NULL attempt
                 UNION ALL SELECT 'b', 'github', 200, NULL, 'job', -1",
            )
            .unwrap();
        assert!(matches!(
            provider_throttle_deadlines(&connection, &config, 10),
            Err(StoreError::Sqlite(
                rusqlite::Error::IntegralValueOutOfRange(5, -1)
            ))
        ));
        assert!(connection.is_autocommit());
    }

    #[cfg(unix)]
    #[test]
    fn retry_after_deadline_is_capped_at_one_day() {
        let temp = tempfile::tempdir().unwrap();
        let (connection, config, _launch) = throttle_fixture(temp.path());
        for (provider, retry, observed) in [
            (ProviderKind::GoogleVertex, u32::MAX, 1_000),
            (ProviderKind::Anthropic, 120, 2_000),
        ] {
            thala_store::write::record_provider_throttle(
                &connection,
                &ProviderThrottleRecord {
                    id: String::new(),
                    provider,
                    observed_unix: observed,
                    retry_after_secs: Some(retry),
                    job: None,
                },
            )
            .unwrap();
        }
        // 超過上限者夾為 observed+86400；未超過者維持原 retry-after。
        let deadlines = provider_throttle_deadlines(&connection, &config, 1_001).unwrap();
        assert_eq!(
            deadlines.get(&ProviderKind::GoogleVertex),
            Some(&(1_000 + 86_400))
        );
        let deadlines = provider_throttle_deadlines(&connection, &config, 2_001).unwrap();
        assert_eq!(
            deadlines.get(&ProviderKind::GoogleVertex),
            Some(&(1_000 + 86_400))
        );
        assert_eq!(
            deadlines.get(&ProviderKind::Anthropic),
            Some(&(2_000 + 120))
        );
        // 夾限後的 deadline 過期即解除，不會因 u32::MAX 永久封鎖。
        let deadlines = provider_throttle_deadlines(&connection, &config, 1_000 + 86_400).unwrap();
        assert!(!deadlines.contains_key(&ProviderKind::GoogleVertex));
    }

    #[cfg(unix)]
    fn throttle_fixture(
        root: &Path,
    ) -> (
        thala_store::connection::StoreConnectionReceipt,
        DaemonConfig,
        LaunchRecord,
    ) {
        let db_path = root.join("state.db");
        // F-THR1 在子程序中斷後重開同一份資料庫及 WAL，只有空目錄才建立新檔。
        let connection = if db_path.try_exists().unwrap() {
            thala_store::connection::open_path(&db_path).unwrap()
        } else {
            crate::migrated_store::open(&db_path)
        };
        let mut config: DaemonConfig = serde_json::from_value(serde_json::json!({
            "paths": {
                "state_dir": root,
                "state_db": db_path,
                "runtime_root": root,
                "worktree_root": root,
                "isolation_root": root,
                "job_home_root": root,
                "skill_mount_root": root,
                "skills_root": root,
                "skill_cache_root": root,
                "credential_source_home": root,
                "monitor_endpoint": root.join("monitor.sock"),
            },
            "repo_dir": root,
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

        let launch = LaunchRecord {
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

        (connection, config, launch)
    }

    fn throttle_envelope() -> thala_domain::trial::TrialEnvelopeRecord {
        thala_domain::trial::TrialEnvelopeRecord {
            tokens_per_job_p90: None,
            tokens_per_job_p90_by_route: None,
            per_harness: vec![],
            per_claim_job_max: 24,
            warn_basis_points: 8_000,
            suspend_basis_points: 10_000,
            max_consecutive_429: 6,
            cooldown_secs: 300,
            throttle_suspend_secs: 7_200,
            claude_kilo_tokens_per_basis_point: Default::default(),
        }
    }

    #[cfg(unix)]
    pub(crate) fn throttle_freeze() -> thala_domain::measurement::MeasurementFreezeRecord {
        use thala_domain::digest::Digest;
        use thala_domain::ids::BuildId;
        use thala_domain::intervention::counted_intervention_kinds;
        use thala_domain::measurement::*;
        use thala_domain::trial::{EnvelopeLimitKind, HarnessEnvelopeRecord, TrialEnvelopeRecord};

        let mut freeze = MeasurementFreezeRecord {
            measurement_input: None,
            freeze_digest: Digest([0; 32]),
            schema_version: 1,
            source_repo: "owner/repo".into(),
            rc_build_id: BuildId(Digest([9; 32])),
            target_repo: "owner/repo".into(),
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
            parallel_window_secs: 1_800,
            parallel_min_active_claims: 3,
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
                per_harness: vec![HarnessEnvelopeRecord {
                    harness: thala_domain::agent::HarnessKind::Pi,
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
                claude_kilo_tokens_per_basis_point: Default::default(),
            },
            lane_caps: BTreeMap::from([(LaneKind::Coverage, 6), (LaneKind::FaultInjection, 14)]),
            skip_cap: 1,
            break_glass_readiness_threshold: 2,
            rc_subset_fixtures: vec!["F-RC1".into()],
            follow_up_issue_authors: BTreeSet::from(["owner".to_owned()]),
            follow_up_check_max_age_secs: 86_400,
            break_glass_event_gap_secs: 1_800,
            child_allowance_cap: None,
            judgment_outbound_revision: "m5-outbound-1".into(),
        };
        let mut input = thala_testkit::m5_input::legacy_trial();
        input.planners = vec![thala_testkit::m5_input::model("pi", "gemini-4-argon")];
        input.builders = input.planners.clone();
        input.reviewers = vec![thala_testkit::m5_input::model(
            "claude",
            "claude-sonnet-5-5",
        )];
        input.required_routes = input
            .builders
            .iter()
            .chain(&input.reviewers)
            .cloned()
            .collect();
        input
            .tier_set
            .entries
            .retain(|e| input.required_routes.contains(&e.agent_model));
        freeze.envelope.per_harness.push(HarnessEnvelopeRecord {
            harness: HarnessKind::Claude,
            model: Some("claude-sonnet-5-5".into()),
            profile: None,
            limit: EnvelopeLimitKind::KiloTokens(10_000),
            share_basis_points: None,
        });
        freeze.envelope.claude_kilo_tokens_per_basis_point.insert(
            thala_testkit::m5_input::model("claude", "claude-sonnet-5-5"),
            1000,
        );
        thala_testkit::m5_input::attach(&mut freeze, input);
        freeze.freeze_digest = freeze_digest(&freeze);
        freeze
    }

    #[test]
    fn throttle_successes_reset_before_same_second_and_after_last_event() {
        let mut envelope = throttle_envelope();
        envelope.max_consecutive_429 = 2;
        envelope.cooldown_secs = 8;
        let observations = [10, 10, 12, 17, 18, 25];
        let state = |now| {
            derive_sorted_throttle_state(&observations, &[27, 17, 11, 10, 17], now, &envelope)
        };
        assert_eq!(state(20), (3, 10, 33));
        assert_eq!(state(27), (0, 17, 33));
    }

    #[test]
    fn m5_thr3_daemon_consecutive_429_enters_cooling() {
        let envelope = throttle_envelope();
        let events: Vec<_> = (1..=6)
            .map(|n| ProviderThrottleRecord {
                id: format!("thr-{n}"),
                provider: ProviderKind::GoogleVertex,
                observed_unix: n * 10,
                retry_after_secs: None,
                job: None,
            })
            .collect();
        assert_eq!(
            derive_throttle_state(&events[..5], &[], 60, &envelope),
            (5, 0, 0)
        );
        let (consecutive, cooling, cooling_until) =
            derive_throttle_state(&events, &[], 60, &envelope);
        assert_eq!(cooling_until, 360);
        assert_eq!((consecutive, cooling), (6, 0));
        assert_eq!(
            thala_domain::trial::throttle_condition(consecutive, cooling, &envelope),
            thala_domain::trial::ThrottleCondition::Cooling
        );
        assert_eq!(
            thala_domain::trial::throttle_condition(5, 0, &envelope),
            thala_domain::trial::ThrottleCondition::Open
        );
        // Same-provider success between the third and fourth event breaks the streak.
        assert_eq!(
            derive_throttle_state(&events, &[35], 60, &envelope),
            (3, 0, 0)
        );
        assert_eq!(
            derive_throttle_state(&events, &[70], 70, &envelope),
            (0, 10, 360)
        );
        // Future observations and successes cannot affect the state at now.
        assert_eq!(
            derive_throttle_state(&events, &[70], 50, &envelope),
            (5, 0, 0)
        );
        let mut unordered = events.clone();
        unordered.reverse();
        assert_eq!(
            derive_throttle_state(&unordered, &[35], 60, &envelope),
            (3, 0, 0)
        );
        let mut two_streaks = events.clone();
        two_streaks.extend(events.iter().cloned().map(|mut event| {
            event.observed_unix += 70;
            event
        }));
        assert_eq!(
            derive_throttle_state(&two_streaks, &[65], 1_000, &envelope),
            (6, 370, 430)
        );
    }

    #[test]
    fn m5_thr3_daemon_cooling_persists_past_multiples_of_threshold() {
        let envelope = throttle_envelope();
        let events = |count: u64, start: u64| -> Vec<ProviderThrottleRecord> {
            (0..count)
                .map(|n| ProviderThrottleRecord {
                    id: format!("thr-{start}-{n}"),
                    provider: ProviderKind::GoogleVertex,
                    observed_unix: start + n,
                    retry_after_secs: None,
                    job: None,
                })
                .collect()
        };
        // 第 6 次冷卻結束後 429 持續：第 7 次起仍須冷卻，不得等到 12 才再進冷卻。
        let mut persisted = events(6, 10);
        persisted.extend(events(1, 400));
        let (consecutive, _, until) = derive_throttle_state(&persisted, &[], 400, &envelope);
        assert_eq!(consecutive, 7);
        assert_eq!(until, 700, "第 7 次 429 必須重新開啟冷卻");
        assert_eq!(
            throttle_condition(consecutive, 0, &envelope),
            ThrottleCondition::Cooling
        );
        // max_consecutive_429＝0：與 domain 一致，任何 429 都是冷卻（不得 fail-open）。
        let mut zero = envelope.clone();
        zero.max_consecutive_429 = 0;
        let (_, _, until) = derive_throttle_state(&events(1, 10), &[], 10, &zero);
        assert_eq!(until, 310);
    }

    #[test]
    fn m5_thr4_elapsed_cooldown_union_excludes_overlap_future_and_gaps() {
        let envelope = throttle_envelope();
        let mut events: Vec<_> = (1..=12)
            .map(|n| ProviderThrottleRecord {
                id: format!("thr-{n}"),
                provider: ProviderKind::GoogleVertex,
                observed_unix: n,
                retry_after_secs: None,
                job: None,
            })
            .collect();
        // Future observations through now+5 are included; farther future events
        // are excluded. Cooldown union time still counts only the portion through
        // now, even without another 429 observation.
        for (now, expected) in [
            (6, (11, 0, 311)),
            (12, (12, 6, 312)),
            (305, (12, 299, 312)),
            (312, (12, 306, 312)),
            (1_000, (12, 306, 312)),
        ] {
            assert_eq!(
                derive_throttle_state(&events, &[], now, &envelope),
                expected
            );
        }
        for event in &mut events[6..] {
            event.observed_unix += 1_000;
        }
        // [6, 306) and [1007, 1312) (the 7th 429 onward keeps cooling): the idle gap
        // must never be counted.
        assert_eq!(
            derive_throttle_state(&events, &[], 1_312, &envelope),
            (12, 605, 1_312)
        );
    }

    #[test]
    fn m5_thr4_recent_future_429_allows_five_second_clock_skew() {
        let mut envelope = throttle_envelope();
        envelope.max_consecutive_429 = 1;
        let event = |observed_unix| ProviderThrottleRecord {
            id: "thr-clock-skew".into(),
            provider: ProviderKind::GoogleVertex,
            observed_unix,
            retry_after_secs: None,
            job: None,
        };

        assert_eq!(
            derive_throttle_state(&[event(303)], &[], 300, &envelope),
            (1, 0, 603),
            "a 429 observed three seconds ahead must already cool the provider"
        );
        assert_eq!(
            derive_throttle_state(&[event(310)], &[], 300, &envelope),
            (0, 0, 0),
            "a 429 observed ten seconds ahead must remain a future event"
        );
    }

    #[test]
    #[cfg(unix)]
    fn m5_thr4_dense_parallel_events_do_not_suspend_early() {
        for simultaneous in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let (connection, config, launch) = throttle_fixture(temp.path());
            let freeze = throttle_freeze();
            thala_store::write::install_measurement_freeze(&connection, &freeze, 1_000).unwrap();
            for n in 1..=150 {
                let mut launch = launch.clone();
                launch.job.job = JobId::from(format!("job-dense-{n}"));
                record_throttle_before_harvest(
                    &connection,
                    &config,
                    &launch,
                    &JobOutcome::Failed(FailureClass::RateLimited),
                    &BTreeSet::from([FailureMarker::RateLimited]),
                    None,
                    if simultaneous { 1_001 } else { 1_000 + n },
                )
                .unwrap();
            }
            let events = thala_store::facts::load_provider_throttle_events(&connection).unwrap();
            let now = if simultaneous { 1_001 } else { 1_150 };
            assert!(
                thala_store::facts::load_suspension_spans(&connection, &freeze.freeze_digest)
                    .unwrap()
                    .is_empty(),
                "150 overlapping cooldowns cannot consume two hours; simultaneous={simultaneous}"
            );
            assert_eq!(
                derive_throttle_state(&events, &[], now, &freeze.envelope).1,
                if simultaneous { 0 } else { 144 }
            );
            assert!(crate::gates::dispatch_open(&connection).unwrap());
        }
    }

    #[test]
    #[cfg(unix)]
    fn m5_thr4_cooldown_accumulation_triggers_suspend() {
        // rv6 #1 裁決 (a)：同一時間至多一筆未結束暫停。其他 cause 已開時視為已暫停，
        // 不另開 provider_throttle；沒有其他暫停時才在門檻處開恰好一筆。
        for other in [
            None,
            Some(SuspensionCauseKind::ExternalExhaustion),
            Some(SuspensionCauseKind::Manual),
            Some(SuspensionCauseKind::IsolationIncident),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let (connection, config, launch) = throttle_fixture(temp.path());
            let freeze = throttle_freeze();
            thala_store::write::install_measurement_freeze(&connection, &freeze, 1_000).unwrap();
            let markers = BTreeSet::from([FailureMarker::RateLimited]);
            if let Some(cause) = other {
                thala_store::write::start_suspension_if_none(
                    &connection,
                    cause,
                    "other cause",
                    1_000,
                )
                .unwrap();
            }
            // Triggers are 300 seconds apart: the first starts at 1006, and the
            // 25th starts at 8206, after exactly 7200 seconds of cooling have elapsed.
            for n in 1..=156 {
                let mut launch = launch.clone();
                launch.job.job = JobId::from(format!("job-429-{n}"));
                record_throttle_before_harvest(
                    &connection,
                    &config,
                    &launch,
                    &JobOutcome::Failed(FailureClass::RateLimited),
                    &markers,
                    None,
                    1_001 + (n - 1) / 6 * 300 + (n - 1) % 6,
                )
                .unwrap();
                let spans =
                    thala_store::facts::load_suspension_spans(&connection, &freeze.freeze_digest)
                        .unwrap();
                let throttle_spans: Vec<_> = spans
                    .iter()
                    .filter(|(_, cause, _, _)| *cause == SuspensionCauseKind::ProviderThrottle)
                    .collect();
                if let Some(cause) = other {
                    assert!(
                        throttle_spans.is_empty(),
                        "{cause:?} already suspends the trial: {spans:?}"
                    );
                    assert_eq!(spans.len(), 1, "{cause:?}: {spans:?}");
                    assert_eq!(spans[0].1, cause);
                    assert_eq!(spans[0].3, None);
                } else if n < 150 {
                    assert!(throttle_spans.is_empty());
                } else {
                    assert_eq!(
                        throttle_spans.len(),
                        1,
                        "threshold must suspend exactly once"
                    );
                    assert_eq!(throttle_spans[0].2, 8_206);
                    assert_eq!(throttle_spans[0].3, None);
                }
            }
            if other.is_none() {
                let reason: String = connection
                    .query_row(
                        "SELECT start_reason FROM suspension_spans WHERE cause = 'provider_throttle'",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert!(reason.contains("google_vertex"));
                assert!(reason.contains("7200s"));
            }
            assert!(!temp.path().join("core.log").exists());
        }
    }

    #[cfg(unix)]
    fn add_fixture_builder(
        freeze: &mut thala_domain::measurement::MeasurementFreezeRecord,
        model: AgentModel,
    ) {
        use thala_domain::capability::{
            CapabilityEvidenceKind, CapabilityTierKind, ModelCapabilityRecord,
        };
        let mut input = freeze.measurement_input.clone().unwrap();
        input.builders.push(model.clone());
        input.required_routes.push(model.clone());
        input.tier_set.entries.push(ModelCapabilityRecord {
            agent_model: model,
            tier: CapabilityTierKind::Tier1,
            evidence_source: CapabilityEvidenceKind::OwnerAssignment,
            evidence_revision: "fixture".into(),
        });
        thala_testkit::m5_input::attach(freeze, input);
    }

    #[test]
    #[cfg(unix)]
    fn m5_thr4_single_cooling_provider_does_not_suspend() {
        // r7 builder alternatives prevent suspension; reviewer-only Sonnet and
        // the M5-disabled codex harness must not mask exhaustion of all builders.
        for (harness, model, expected) in [
            (HarnessKind::Claude, "claude-haiku-5-5", 0),
            (HarnessKind::Copilot, "mai-code-1.1-flash", 0),
            (HarnessKind::Claude, "claude-sonnet-5-5", 1),
            (HarnessKind::Codex, "gpt-6-luna", 1),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let (connection, config, launch) = throttle_fixture(temp.path());
            let mut freeze = throttle_freeze();
            freeze
                .envelope
                .per_harness
                .push(thala_domain::trial::HarnessEnvelopeRecord {
                    harness,
                    model: Some(model.into()),
                    profile: None,
                    limit: thala_domain::trial::EnvelopeLimitKind::KiloTokens(10_000),
                    share_basis_points: None,
                });
            if expected == 0 {
                add_fixture_builder(
                    &mut freeze,
                    AgentModel {
                        harness: if harness == HarnessKind::Claude {
                            "claude"
                        } else {
                            "copilot"
                        }
                        .into(),
                        model: model.into(),
                    },
                );
            }
            freeze.freeze_digest = thala_domain::measurement::freeze_digest(&freeze);
            thala_store::write::install_measurement_freeze(&connection, &freeze, 1_000).unwrap();
            for n in 1..=149 {
                thala_store::write::record_provider_throttle(
                    &connection,
                    &ProviderThrottleRecord {
                        id: String::new(),
                        provider: ProviderKind::GoogleVertex,
                        observed_unix: 1_001 + (n - 1) / 6 * 300 + (n - 1) % 6,
                        retry_after_secs: None,
                        job: None,
                    },
                )
                .unwrap();
            }
            record_throttle_before_harvest(
                &connection,
                &config,
                &launch,
                &JobOutcome::Failed(FailureClass::RateLimited),
                &BTreeSet::from([FailureMarker::RateLimited]),
                None,
                10_000,
            )
            .unwrap();
            assert_eq!(
                thala_store::facts::load_suspension_spans(&connection, &freeze.freeze_digest)
                    .unwrap()
                    .len(),
                expected,
                "only a healthy builder alternative should keep the trial running: {model}"
            );
            if expected == 0 {
                assert!(crate::gates::dispatch_open(&connection).unwrap());
            }
        }
    }

    #[test]
    #[cfg(unix)]
    fn m5_thr4_no_copilot_route_excludes_reviewer_provider() {
        let temp = tempfile::tempdir().unwrap();
        let (connection, config, mut launch) = throttle_fixture(temp.path());
        let mut freeze = throttle_freeze();
        freeze.route_version = thala_domain::measurement::RouteVersionKind::NoCopilot;
        freeze.envelope.per_harness.extend([
            thala_domain::trial::HarnessEnvelopeRecord {
                harness: HarnessKind::Claude,
                model: Some("claude-haiku-5-5".into()),
                profile: None,
                limit: thala_domain::trial::EnvelopeLimitKind::KiloTokens(10_000),
                share_basis_points: None,
            },
            thala_domain::trial::HarnessEnvelopeRecord {
                harness: HarnessKind::Copilot,
                model: Some("mai-code-1.1-flash".into()),
                profile: None,
                limit: thala_domain::trial::EnvelopeLimitKind::Requests(10_000),
                share_basis_points: None,
            },
        ]);
        let mut input = thala_testkit::m5_input::legacy_trial();
        input.builders.retain(|m| m.harness == "claude");
        input.required_routes.retain(|m| m.harness != "copilot");
        input
            .tier_set
            .entries
            .retain(|e| e.agent_model.harness != "copilot");
        thala_testkit::m5_input::attach(&mut freeze, input);
        freeze.freeze_digest = thala_domain::measurement::freeze_digest(&freeze);
        thala_store::write::install_measurement_freeze(&connection, &freeze, 1_000).unwrap();
        for n in 1..=149 {
            thala_store::write::record_provider_throttle(
                &connection,
                &ProviderThrottleRecord {
                    id: String::new(),
                    provider: ProviderKind::Anthropic,
                    observed_unix: 1_001 + (n - 1) / 6 * 300 + (n - 1) % 6,
                    retry_after_secs: None,
                    job: None,
                },
            )
            .unwrap();
        }
        launch.agent_model = AgentModel {
            harness: "claude".into(),
            model: "claude-haiku-5-5".into(),
        };
        record_throttle_before_harvest(
            &connection,
            &config,
            &launch,
            &JobOutcome::Failed(FailureClass::RateLimited),
            &BTreeSet::from([FailureMarker::RateLimited]),
            None,
            10_000,
        )
        .unwrap();
        let spans =
            thala_store::facts::load_suspension_spans(&connection, &freeze.freeze_digest).unwrap();
        // §10.2: in NoCopilot, Vertex is reviewer-only and copilot is outside the route.
        assert_eq!(
            spans.len(),
            1,
            "healthy non-builder providers cannot prevent suspension"
        );
        assert_eq!(spans[0].1, SuspensionCauseKind::ProviderThrottle);
    }

    #[test]
    #[cfg(unix)]
    fn m5_thr4_builder_roster_derives_from_frozen_input() {
        let temp = tempfile::tempdir().unwrap();
        let (_connection, config, _launch) = throttle_fixture(temp.path());
        let mut freeze = throttle_freeze();
        add_fixture_builder(
            &mut freeze,
            thala_testkit::m5_input::model("claude", "claude-fixture-next"),
        );
        assert_eq!(
            builder_providers(&config, &freeze).unwrap(),
            BTreeSet::from([ProviderKind::Anthropic, ProviderKind::GoogleVertex])
        );
        freeze.envelope.per_harness.clear();
        freeze.freeze_digest = thala_domain::measurement::freeze_digest(&freeze);
        assert_eq!(
            builder_providers(&config, &freeze).unwrap(),
            BTreeSet::from([ProviderKind::Anthropic, ProviderKind::GoogleVertex])
        );
        freeze.measurement_input = None;
        freeze.freeze_digest = thala_domain::measurement::freeze_digest(&freeze);
        assert!(builder_providers(&config, &freeze).is_err());
    }

    /// R105-F11：F10 之前的舊格式生效凍結（v7 生效中 upgrade-image 的 rc-subset 期間）不得讓
    /// Core tick 或 daemon 迴圈失敗；量測路徑逐項關閉（launch gate 關、不開試跑暫停）。
    #[test]
    #[cfg(unix)]
    fn r105_f11_legacy_freeze_without_input_keeps_core_and_daemon_paths_running() {
        let temp = tempfile::tempdir().unwrap();
        let (connection, config, _launch) = throttle_fixture(temp.path());
        let mut freeze = throttle_freeze();
        freeze.measurement_input = None;
        freeze.freeze_digest = thala_domain::measurement::freeze_digest(&freeze);
        assert!(thala_domain::measurement::is_legacy_freeze_without_input(
            &freeze
        ));
        thala_store::write::install_measurement_freeze(&connection, &freeze, 1_000).unwrap();
        for n in 0..10 {
            thala_store::write::record_provider_throttle(
                &connection,
                &ProviderThrottleRecord {
                    id: String::new(),
                    provider: ProviderKind::GoogleVertex,
                    observed_unix: 2_000 + n,
                    retry_after_secs: None,
                    job: None,
                },
            )
            .unwrap();
        }
        // Core tick 開頭的試跑暫停判定：不回錯，也不開暫停。
        suspend_after_throttle(&connection, &config, 2_100).unwrap();
        assert!(
            thala_store::facts::load_suspension_spans(&connection, &freeze.freeze_digest)
                .unwrap()
                .is_empty()
        );
        // 派工與 launch 用的限流期限仍以舊凍結的包絡門檻計算，不回錯。
        provider_throttle_deadlines(&connection, &config, 2_100).unwrap();
        // launch gate 關閉（fail-closed），但不回錯。
        assert!(!thala_store::facts::launch_permitted(&connection, 2_100).unwrap());
        // 內嵌量測輸入的凍結不受影響：仍要通過完整的輸入驗證。
        let current = throttle_freeze();
        assert!(!thala_domain::measurement::is_legacy_freeze_without_input(
            &current
        ));
    }

    #[test]
    #[cfg(unix)]
    fn m5_thr4_all_builder_providers_must_be_cooling() {
        // Anthropic reaches its first cooldown after Vertex has crossed the cumulative
        // threshold. The threshold need not belong to the last provider reporting 429.
        for (vertex_events, vertex_last, now, expected) in [
            (150, 8_206, 8_212, 1),
            (150, 8_206, 8_506, 0),
            (6, 8_206, 8_212, 0),
            (150, 9_000, 8_212, 0),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let (connection, config, mut launch) = throttle_fixture(temp.path());
            let mut freeze = throttle_freeze();
            freeze
                .envelope
                .per_harness
                .extend([thala_domain::trial::HarnessEnvelopeRecord {
                    harness: thala_domain::agent::HarnessKind::Claude,
                    model: Some("claude-haiku-5-5".into()),
                    profile: None,
                    limit: thala_domain::trial::EnvelopeLimitKind::KiloTokens(10_000),
                    share_basis_points: None,
                }]);
            add_fixture_builder(
                &mut freeze,
                thala_testkit::m5_input::model("claude", "claude-haiku-5-5"),
            );
            freeze.freeze_digest = thala_domain::measurement::freeze_digest(&freeze);
            thala_store::write::install_measurement_freeze(&connection, &freeze, 1_000).unwrap();
            for n in 1..=vertex_events {
                thala_store::write::record_provider_throttle(
                    &connection,
                    &ProviderThrottleRecord {
                        id: String::new(),
                        provider: ProviderKind::GoogleVertex,
                        observed_unix: vertex_last
                            - (vertex_events - n) / 6 * 300
                            - (vertex_events - n) % 6,
                        retry_after_secs: None,
                        job: None,
                    },
                )
                .unwrap();
            }
            for n in 1..=5 {
                thala_store::write::record_provider_throttle(
                    &connection,
                    &ProviderThrottleRecord {
                        id: String::new(),
                        provider: ProviderKind::Anthropic,
                        observed_unix: now - 6 + n,
                        retry_after_secs: None,
                        job: None,
                    },
                )
                .unwrap();
            }
            launch.agent_model = AgentModel {
                harness: "claude".into(),
                model: "claude-haiku-5-5".into(),
            };
            record_throttle_before_harvest(
                &connection,
                &config,
                &launch,
                &JobOutcome::Failed(FailureClass::RateLimited),
                &BTreeSet::from([FailureMarker::RateLimited]),
                None,
                now,
            )
            .unwrap();
            let spans =
                thala_store::facts::load_suspension_spans(&connection, &freeze.freeze_digest)
                    .unwrap();
            assert_eq!(
                spans.len(),
                expected,
                "Vertex cooldown ends at {}; now={now}",
                vertex_last + 300
            );
            if expected == 1 {
                assert_eq!(spans[0].1, SuspensionCauseKind::ProviderThrottle);
                assert_eq!(spans[0].2, now);
                // Replaying the same harvest must not open another suspension.
                record_throttle_before_harvest(
                    &connection,
                    &config,
                    &launch,
                    &JobOutcome::Failed(FailureClass::RateLimited),
                    &BTreeSet::from([FailureMarker::RateLimited]),
                    None,
                    now,
                )
                .unwrap();
                assert_eq!(
                    thala_store::facts::load_suspension_spans(&connection, &freeze.freeze_digest)
                        .unwrap()
                        .len(),
                    1
                );
            }
        }
    }

    #[test]
    #[cfg(unix)]
    fn m5_thr4_no_freeze_or_other_provider_does_not_suspend() {
        let temp = tempfile::tempdir().unwrap();
        let (connection, config, launch) = throttle_fixture(temp.path());
        let markers = BTreeSet::from([FailureMarker::RateLimited]);
        for n in 1..=150 {
            let mut launch = launch.clone();
            launch.job.job = JobId::from(format!("job-429-{n}"));
            record_throttle_before_harvest(
                &connection,
                &config,
                &launch,
                &JobOutcome::Failed(FailureClass::RateLimited),
                &markers,
                None,
                n,
            )
            .unwrap();
        }
        let count: i64 = connection
            .query_row("SELECT count(*) FROM suspension_spans", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 0);
        assert!(
            !temp.path().join("core.log").exists(),
            "no freeze is not an error"
        );
        let freeze = throttle_freeze();
        thala_store::write::install_measurement_freeze(&connection, &freeze, 1_000).unwrap();
        // Neither pre-freeze events nor another provider's 429s count toward Vertex.
        for n in 1..=150 {
            thala_store::write::record_provider_throttle(
                &connection,
                &ProviderThrottleRecord {
                    id: String::new(),
                    provider: ProviderKind::Anthropic,
                    observed_unix: 1_000 + n,
                    retry_after_secs: None,
                    job: None,
                },
            )
            .unwrap();
        }
        for n in 1..=6 {
            let mut launch = launch.clone();
            launch.job.job = JobId::from(format!("job-new-429-{n}"));
            record_throttle_before_harvest(
                &connection,
                &config,
                &launch,
                &JobOutcome::Failed(FailureClass::RateLimited),
                &markers,
                None,
                1_200 + n,
            )
            .unwrap();
        }
        assert!(
            thala_store::facts::load_suspension_spans(&connection, &freeze.freeze_digest)
                .unwrap()
                .is_empty()
        );
    }

    #[cfg(unix)]
    fn completed_job_fixture(connection: &Connection, model: AgentModel, id: &str, now: u64) {
        use thala_domain::ids::ReservationId;
        use thala_domain::job::{InputManifest, Job, JobResultBinding, JobState};
        let mut facts = thala_testkit::builders::ClaimFactsBuilder::new("success-fixture").build();
        if let Some((freeze, _)) =
            thala_store::facts::load_active_measurement_freeze(connection).unwrap()
        {
            facts.authorization.measurement_freeze = Some(freeze.freeze_digest);
            facts.authorization.allowed_agent_models =
                freeze.measurement_input.unwrap().required_routes;
        }
        let seeded: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM claims WHERE claim_id = ?1)",
                [facts.claim.id.as_ref()],
                |row| row.get(0),
            )
            .unwrap();
        if !seeded {
            thala_testkit::builders::write_claim_facts_fixture(connection, &facts).unwrap();
        }
        let stage = &facts.plan.as_ref().unwrap().stages[0];
        let job = Job {
            r#ref: JobRef {
                job: JobId::from(id),
                attempt: 1,
            },
            claim: facts.claim.id.clone(),
            stage: stage.id.clone(),
            persona: stage.persona,
            agent_model: model.clone(),
            shell: Shell::Bash,
            stage_contract_digest: stage.contract_digest(),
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
            reservation: ReservationId::from(format!("res-{id}")),
            generation: 0,
            state: JobState::Terminal { collected: true },
            last_runtime_envelope: None,
            current: true,
        };
        thala_store::write::insert_job(connection, &job).unwrap();
        let binding = JobResultBinding {
            job: job.r#ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            runtime_instance_id: format!("ri-{id}"),
            resolved_agent_model: model,
            actual_build: None,
        };
        connection.execute(
            "INSERT INTO job_results(job_id, attempt, result_seq, binding_json, outcome, payload_json, acceptance)
             VALUES (?1, 1, 1, ?2, 'completed', '{}', 'applied')",
            rusqlite::params![id, serde_json::to_string(&binding).unwrap()],
        ).unwrap();
        connection
            .execute(
                "INSERT INTO job_result_clock(job_id, attempt, terminal_unix) VALUES (?1, 1, ?2)",
                rusqlite::params![id, now],
            )
            .unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn m5_thr3_daemon_success_resets_only_matching_provider() {
        let temp = tempfile::tempdir().unwrap();
        let (connection, config, launch) = throttle_fixture(temp.path());
        let mut freeze = throttle_freeze();
        freeze.envelope.throttle_suspend_secs = 300;
        freeze.freeze_digest = thala_domain::measurement::freeze_digest(&freeze);
        thala_store::write::install_measurement_freeze(&connection, &freeze, 1_000).unwrap();
        let markers = BTreeSet::from([FailureMarker::RateLimited]);
        for now in (1_001..=1_005).chain(1_007..=1_011) {
            let mut launch = launch.clone();
            launch.job.job = JobId::from(format!("job-429-{now}"));
            if now == 1_007 {
                completed_job_fixture(
                    &connection,
                    launch.agent_model.clone(),
                    "success-vertex",
                    1_006,
                );
            }
            record_throttle_before_harvest(
                &connection,
                &config,
                &launch,
                &JobOutcome::Failed(FailureClass::RateLimited),
                &markers,
                None,
                now,
            )
            .unwrap();
        }
        assert!(
            thala_store::facts::load_suspension_spans(&connection, &freeze.freeze_digest)
                .unwrap()
                .is_empty()
        );
        completed_job_fixture(
            &connection,
            AgentModel {
                harness: "claude".into(),
                model: "haiku".into(),
            },
            "success-other",
            1_012,
        );
        completed_job_fixture(
            &connection,
            launch.agent_model.clone(),
            "success-future",
            2_000,
        );
        record_throttle_before_harvest(
            &connection,
            &config,
            &launch,
            &JobOutcome::Failed(FailureClass::RateLimited),
            &markers,
            None,
            1_013,
        )
        .unwrap();
        assert!(
            thala_store::facts::load_suspension_spans(&connection, &freeze.freeze_digest)
                .unwrap()
                .is_empty(),
            "the new cooldown has not elapsed yet"
        );
        for now in 1_308..=1_313 {
            let mut launch = launch.clone();
            launch.job.job = JobId::from(format!("job-429-{now}"));
            record_throttle_before_harvest(
                &connection,
                &config,
                &launch,
                &JobOutcome::Failed(FailureClass::RateLimited),
                &markers,
                None,
                now,
            )
            .unwrap();
        }
        let spans =
            thala_store::facts::load_suspension_spans(&connection, &freeze.freeze_digest).unwrap();
        assert_eq!(
            spans.len(),
            1,
            "other-provider and future successes cannot reset Vertex"
        );
        assert_eq!(
            spans[0].1,
            thala_domain::trial::SuspensionCauseKind::ProviderThrottle
        );
        assert!(!temp.path().join("core.log").exists());
    }
}
