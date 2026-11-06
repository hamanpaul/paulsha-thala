//! M5 shadow worker 單次呼叫執行器（規格 §10.5 第 4 點、I-JP10、F-JPV5）。
//!
//! WP14-11：專用執行緒、`catch_unwind`、看門狗逾時與放棄計數、回傳紀錄逐欄覆核、成本重算與連續非 Answer 降級告警。
//! 輪詢、延後判定、代理事件配對與 store 寫入在 WP14-12。

use std::collections::{BTreeMap, BTreeSet};
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;

use thala_domain::capability::ShadowInputRecord;
use thala_domain::ids::Seq;
use thala_domain::judgment::JudgmentReply;
use thala_domain::judgment_provider::{
    outbound_payload_for, provider_call_allowed, recomputed_cost_micros, shadow_result_final,
    JudgmentCallDeferralReason, JudgmentCallOutcomeKind, JudgmentOutboundRecord,
    JudgmentPayloadRefusalReason, JudgmentProviderCallRecord, JudgmentProviderRecord,
    JEV_ENDPOINT_HOST,
};
use thala_domain::measurement::PriceRecord;
use thala_domain::projection::DoctorEntry;

use super::{
    scan::{outbound_secret_scan, SecretScanContext},
    JudgmentProviderPort, ProviderTable,
};

/// Pure decision for one durable shadow input; callers persist only the returned step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WorkerStep {
    Skip(JudgmentCallDeferralReason),
    WriteExpired {
        deferral: JudgmentCallDeferralReason,
    },
    WritePayloadRefused {
        reason: JudgmentPayloadRefusalReason,
    },
    Call {
        attempt: u32,
        body: JudgmentOutboundRecord,
    },
}

/// Stateful data retained between shadow worker polling rounds.
#[derive(Debug, Default)]
pub(crate) struct WorkerState {
    pub(crate) backoff: BackoffState,
    pub(crate) calls: CallGuardState,
}

/// Runtime inputs are injected so polling and cap behavior can be tested without host state.
pub(crate) struct WorkerEnv<'a> {
    pub(crate) now_unix_ms: u64,
    pub(crate) result_deadline_secs: u64,
    pub(crate) prices: &'a [PriceRecord],
    pub(crate) priced_models: &'a BTreeSet<String>,
    pub(crate) scan_ctx: &'a SecretScanContext,
    pub(crate) credential_ok: &'a dyn Fn() -> bool,
    pub(crate) proxy_ok: &'a dyn Fn() -> bool,
}

/// Persist this round's fact-derived drafts and process at most one routed input. The Core never
/// opens a shadow transaction; a store failure is reported without affecting dispatch.
pub(crate) fn worker_tick(
    connection: &rusqlite::Connection,
    table: &ProviderTable,
    derived_inputs: &[ShadowInputRecord],
    state: &mut WorkerState,
    env: &WorkerEnv<'_>,
) -> Vec<DoctorEntry> {
    let mut doctors = Vec::new();
    for input in derived_inputs {
        if thala_store::write::record_shadow_input(connection, input).is_err() {
            doctors.push(worker_doctor(
                thala_domain::projection::DoctorKind::ShadowWriteFailed,
                "無法寫入推導的判斷輸入",
            ));
        }
    }
    let mut candidates = Vec::new();

    // Read one oldest input for each configured route, then choose the globally oldest candidate.
    // This bounds the round to one provider call even when several points are routed.
    for (&point, provider_id) in &table.routes {
        let inputs =
            match thala_store::facts::load_unconverged_shadow_inputs(connection, provider_id, 1) {
                Ok(inputs) => inputs,
                Err(_) => {
                    doctors.push(worker_doctor(
                        thala_domain::projection::DoctorKind::JudgmentProviderDegraded,
                        "無法讀取未收斂的判斷輸入",
                    ));
                    continue;
                }
            };
        if let Some(input) = inputs
            .into_iter()
            .next()
            .filter(|input| input.request.point == point)
        {
            candidates.push((input, (point, provider_id.clone())));
        }
    }
    candidates
        .sort_by_key(|(input, (point, provider))| (input.recorded_seq, *point, provider.clone()));
    let Some((input, (point, provider_id))) = candidates.into_iter().next() else {
        return doctors;
    };

    let calls = match thala_store::facts::load_judgment_provider_calls(connection) {
        Ok(calls) => calls,
        Err(_) => {
            doctors.push(worker_doctor(
                thala_domain::projection::DoctorKind::JudgmentProviderDegraded,
                "無法讀取判斷提供者呼叫紀錄",
            ));
            return doctors;
        }
    };
    let matching_calls: Vec<_> = calls
        .iter()
        .filter(|call| call.shadow == input.id && call.provider_id == provider_id)
        .cloned()
        .collect();
    let route = table.route(point);
    let route = match route {
        Ok(_) if state.calls.is_disabled(&provider_id) => {
            Err(JudgmentCallDeferralReason::ProviderNotRegistered)
        }
        other => other,
    };
    let (usage_calls, usage_cost) = match thala_store::facts::judgment_provider_usage(
        connection,
        &provider_id,
        env.now_unix_ms,
    ) {
        Ok(usage) => usage,
        Err(_) => {
            doctors.push(worker_doctor(
                thala_domain::projection::DoctorKind::JudgmentProviderDegraded,
                "無法讀取判斷提供者用量",
            ));
            return doctors;
        }
    };
    let decision = next_step_for_input(
        &input,
        route,
        &matching_calls,
        (usage_calls, usage_cost),
        env.now_unix_ms / 1_000,
        env.result_deadline_secs,
        &state.backoff,
        (env.credential_ok)(),
        (env.proxy_ok)(),
        env.priced_models,
        env.scan_ctx,
    );

    match decision {
        WorkerStep::Skip(reason) => {
            state.backoff.record_deferral(&input.id, reason);
        }
        WorkerStep::WriteExpired { deferral } => {
            let Some((_, record)) = table.route(point).ok() else {
                return doctors;
            };
            let now = env.now_unix_ms;
            let mut call =
                terminal_call(record, &input.id, JudgmentCallOutcomeKind::Expired, 0, now);
            call.deferral = Some(deferral);
            let result = unavailable_result(&input, record, now / 1_000);
            if thala_store::write::record_judgment_shadow_result(connection, &call, &result)
                .is_err()
            {
                doctors.push(worker_doctor(
                    thala_domain::projection::DoctorKind::ShadowWriteFailed,
                    "無法記錄已逾期的判斷輸入",
                ));
            } else {
                state.backoff.clear_deferral(&input.id);
            }
        }
        WorkerStep::WritePayloadRefused { .. } => {
            let Some((_, record)) = table.route(point).ok() else {
                return doctors;
            };
            let now = env.now_unix_ms;
            let call = terminal_call(
                record,
                &input.id,
                JudgmentCallOutcomeKind::PayloadRefused,
                0,
                now,
            );
            let result = unavailable_result(&input, record, now / 1_000);
            if thala_store::write::record_judgment_shadow_result(connection, &call, &result)
                .is_err()
            {
                doctors.push(worker_doctor(
                    thala_domain::projection::DoctorKind::ShadowWriteFailed,
                    "無法記錄拒絕外送的判斷輸入",
                ));
            } else {
                doctors.push(worker_doctor(
                    thala_domain::projection::DoctorKind::ShadowPayloadRefused,
                    "判斷輸入未通過外送檢查",
                ));
                state.backoff.clear_deferral(&input.id);
            }
        }
        WorkerStep::Call { attempt, body } => {
            let Some(port) = table.ports.get(&provider_id).cloned() else {
                state
                    .backoff
                    .record_deferral(&input.id, JudgmentCallDeferralReason::ProviderNotRegistered);
                return doctors;
            };
            let Some(record) = table.records.get(&provider_id) else {
                state
                    .backoff
                    .record_deferral(&input.id, JudgmentCallDeferralReason::ProviderNotRegistered);
                return doctors;
            };
            let price = env.prices.iter().find(|price| {
                price.agent_model.harness == "jev" && price.agent_model.model == record.model
            });
            let (mut call, reply, call_doctors) = execute_call(
                port,
                record,
                &input.id,
                &body,
                attempt,
                price,
                &mut state.calls,
                || env.now_unix_ms,
            );
            doctors.extend(call_doctors);
            if call.outcome == JudgmentCallOutcomeKind::Answer {
                match matching_proxy_event(connection, &call) {
                    Ok(Some(event)) => call.proxy_event = Some(event),
                    _ => {
                        call.outcome = JudgmentCallOutcomeKind::MalformedReply;
                        call.http_status = None;
                        call.proxy_event = None;
                    }
                }
            }
            state.backoff.clear_deferral(&input.id);
            state.backoff.record_failure(
                &input.id,
                &provider_id,
                env.now_unix_ms / 1_000,
                call.outcome,
                call.http_status,
            );
            let mut updated_calls = matching_calls;
            updated_calls.push(call.clone());
            if thala_domain::judgment_provider::shadow_result_final(&updated_calls, record) {
                let result = thala_domain::capability::ShadowResultRecord {
                    shadow: input.id.clone(),
                    provider_id: provider_id.to_owned(),
                    final_call: call.call_id.clone(),
                    requested: record.qualification.clone(),
                    reply: if call.outcome == JudgmentCallOutcomeKind::Answer
                        || call.outcome == JudgmentCallOutcomeKind::NotQualified
                    {
                        reply
                    } else {
                        JudgmentReply::Unavailable
                    },
                    agrees: None,
                    evaluated_unix: env.now_unix_ms / 1_000,
                    recorded_seq: Seq(0),
                };
                if thala_store::write::record_judgment_shadow_result(connection, &call, &result)
                    .is_err()
                {
                    doctors.push(worker_doctor(
                        thala_domain::projection::DoctorKind::ShadowWriteFailed,
                        "無法記錄判斷呼叫與收斂結果",
                    ));
                }
            } else if thala_store::write::record_judgment_provider_call(connection, &call).is_err()
            {
                doctors.push(worker_doctor(
                    thala_domain::projection::DoctorKind::ShadowWriteFailed,
                    "無法記錄判斷提供者呼叫",
                ));
            }
        }
    }
    doctors
}

fn terminal_call(
    record: &JudgmentProviderRecord,
    shadow: &str,
    outcome: JudgmentCallOutcomeKind,
    attempt: u32,
    now_unix_ms: u64,
) -> JudgmentProviderCallRecord {
    JudgmentProviderCallRecord {
        call_id: format!("jpc-{attempt}"),
        provider_id: record.provider_id.clone(),
        kind: record.kind,
        shadow: shadow.to_owned(),
        attempt,
        outcome,
        http_status: None,
        started_unix_ms: now_unix_ms,
        finished_unix_ms: now_unix_ms,
        local_addr: None,
        proxy_event: None,
        endpoint_host: JEV_ENDPOINT_HOST.to_owned(),
        model: record.model.clone(),
        input_tokens: None,
        output_tokens: None,
        cost_micros: 0,
        cost_estimated: false,
        deferral: None,
        recorded_seq: Seq(0),
    }
}

fn unavailable_result(
    input: &ShadowInputRecord,
    record: &JudgmentProviderRecord,
    evaluated_unix: u64,
) -> thala_domain::capability::ShadowResultRecord {
    thala_domain::capability::ShadowResultRecord {
        shadow: input.id.clone(),
        provider_id: record.provider_id.clone(),
        final_call: String::new(),
        requested: record.qualification.clone(),
        reply: JudgmentReply::Unavailable,
        agrees: None,
        evaluated_unix,
        recorded_seq: Seq(0),
    }
}

fn worker_doctor(kind: thala_domain::projection::DoctorKind, detail: &str) -> DoctorEntry {
    DoctorEntry {
        kind,
        claim: None,
        job: None,
        detail: detail.to_owned(),
    }
}

fn matching_proxy_event(
    connection: &rusqlite::Connection,
    call: &JudgmentProviderCallRecord,
) -> Result<Option<String>, ()> {
    let Some(local_addr) = call.local_addr.as_deref() else {
        return Ok(None);
    };
    let events = thala_store::facts::load_judgment_proxy_events(connection).map_err(|_| ())?;
    let mut matches = events.into_iter().filter(|event| {
        event.peer_addr == local_addr
            && event.opened_unix_ms <= call.finished_unix_ms
            && event.closed_unix_ms >= call.started_unix_ms
            && event.refusal.is_none()
    });
    let Some(event) = matches.next() else {
        return Ok(None);
    };
    if matches.next().is_some() {
        return Ok(None);
    }
    Ok(Some(event.event_id))
}

/// In-memory scheduling facts. Deferrals are keyed by input; failure backoff is per input/provider.
#[derive(Debug, Default)]
pub(crate) struct BackoffState {
    last_failure_unix: BTreeMap<(String, String), u64>,
    last_deferral: BTreeMap<String, JudgmentCallDeferralReason>,
    peer_unresolved_unix: BTreeMap<String, Vec<u64>>,
}

impl BackoffState {
    pub(crate) fn record_deferral(&mut self, shadow: &str, reason: JudgmentCallDeferralReason) {
        self.last_deferral.insert(shadow.to_owned(), reason);
    }

    pub(crate) fn clear_deferral(&mut self, shadow: &str) {
        self.last_deferral.remove(shadow);
    }

    pub(crate) fn record_failure(
        &mut self,
        shadow: &str,
        provider_id: &str,
        now_unix: u64,
        outcome: JudgmentCallOutcomeKind,
        http_status: Option<u16>,
    ) {
        let retryable = matches!(
            outcome,
            JudgmentCallOutcomeKind::RateLimited
                | JudgmentCallOutcomeKind::TransportError
                | JudgmentCallOutcomeKind::ProxyRefused
        ) || (outcome == JudgmentCallOutcomeKind::HttpError
            && http_status.is_some_and(|status| (500..=599).contains(&status)));
        if retryable {
            self.last_failure_unix
                .insert((shadow.to_owned(), provider_id.to_owned()), now_unix);
        }
    }

    fn last_deferral_for(&self, shadow: &str) -> JudgmentCallDeferralReason {
        self.last_deferral
            .get(shadow)
            .copied()
            .unwrap_or(JudgmentCallDeferralReason::Disabled)
    }

    pub(crate) fn pending_by_deferral(&self) -> BTreeMap<JudgmentCallDeferralReason, u32> {
        let mut pending = BTreeMap::new();
        for reason in self.last_deferral.values() {
            let count = pending.entry(*reason).or_insert(0_u32);
            *count = count.saturating_add(1);
        }
        pending
    }

    fn is_backing_off(&self, shadow: &str, provider_id: &str, now_unix: u64) -> bool {
        self.last_failure_unix
            .get(&(shadow.to_owned(), provider_id.to_owned()))
            .is_some_and(|failed| now_unix.saturating_sub(*failed) < 60)
    }

    /// Record a proxy refusal; PeerUnresolved refusals are counted over a rolling UTC-independent hour.
    pub(crate) fn record_proxy_refused(
        &mut self,
        shadow: &str,
        provider_id: &str,
        now_unix: u64,
        peer_unresolved: bool,
    ) -> (Option<DoctorEntry>, u32) {
        self.record_failure(
            shadow,
            provider_id,
            now_unix,
            JudgmentCallOutcomeKind::ProxyRefused,
            None,
        );
        let recent = self
            .peer_unresolved_unix
            .entry(provider_id.to_owned())
            .or_default();
        recent.retain(|failed| now_unix.saturating_sub(*failed) < 3_600);
        if peer_unresolved {
            recent.push(now_unix);
        }
        let count = u32::try_from(recent.len()).unwrap_or(u32::MAX);
        let doctor = (peer_unresolved && count == 3).then(|| DoctorEntry {
            kind: thala_domain::projection::DoctorKind::JudgmentProxyRefused,
            claim: None,
            job: None,
            detail: format!(
                "judgment proxy PeerUnresolved for {provider_id}: {count} refusals in one hour"
            ),
        });
        (doctor, count)
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn next_step_for_input(
    input: &ShadowInputRecord,
    route: Result<(&dyn JudgmentProviderPort, &JudgmentProviderRecord), JudgmentCallDeferralReason>,
    calls: &[JudgmentProviderCallRecord],
    usage: (u32, u64),
    now_unix: u64,
    deadline_secs: u64,
    backoff: &BackoffState,
    credential_ok: bool,
    proxy_ok: bool,
    priced_models: &BTreeSet<String>,
    scan_ctx: &SecretScanContext,
) -> WorkerStep {
    if let Ok((_, record)) = route {
        let matching: Vec<_> = calls
            .iter()
            .filter(|call| call.shadow == input.id && call.provider_id == record.provider_id)
            .cloned()
            .collect();
        debug_assert!(
            !shadow_result_final(&matching, record),
            "next_step_for_input called for a converged shadow/provider input"
        );
    }

    if now_unix.saturating_sub(input.recorded_unix) >= deadline_secs {
        let deferral = backoff.last_deferral_for(&input.id);
        return WorkerStep::WriteExpired { deferral };
    }

    let (_port, record) = match route {
        Ok(route) => route,
        Err(reason) => return WorkerStep::Skip(reason),
    };

    let body = match outbound_payload_for(input, priced_models) {
        Ok(body) => body,
        Err(reason) => return WorkerStep::WritePayloadRefused { reason },
    };
    let encoded = match serde_json::to_vec(&body) {
        Ok(encoded) => encoded,
        Err(_) => {
            return WorkerStep::WritePayloadRefused {
                reason: JudgmentPayloadRefusalReason::TooLarge,
            }
        }
    };
    if let Err(reason) = outbound_secret_scan(&encoded, scan_ctx) {
        return WorkerStep::WritePayloadRefused { reason };
    }

    if let Err(reason) = provider_call_allowed(record, usage.0, usage.1) {
        return WorkerStep::Skip(reason);
    }
    if !credential_ok {
        return WorkerStep::Skip(JudgmentCallDeferralReason::CredentialMissing);
    }
    if backoff.is_backing_off(&input.id, &record.provider_id, now_unix) {
        return WorkerStep::Skip(JudgmentCallDeferralReason::RetryBackoff);
    }
    if !proxy_ok {
        return WorkerStep::Skip(JudgmentCallDeferralReason::ProxyUnavailable);
    }
    let attempts = calls
        .iter()
        .filter(|call| {
            call.shadow == input.id && call.provider_id == record.provider_id && call.attempt >= 1
        })
        .count();
    let attempt = u32::try_from(attempts)
        .unwrap_or(u32::MAX)
        .saturating_add(1);
    debug_assert!(
        attempt <= record.max_attempts,
        "attempt limit checked by convergence"
    );
    WorkerStep::Call { attempt, body }
}

#[derive(Debug, Default)]
struct ProviderCallGuardCounters {
    abandoned_calls: u32,
    consecutive_non_answers: u32,
    disabled: bool,
    active_abandoned_calls: Arc<AtomicU32>,
}

/// 呼叫守護狀態：追蹤放棄執行緒數、連續非 `Answer` 次數與停用旗標。
#[derive(Debug, Default)]
pub(crate) struct CallGuardState {
    pub(crate) abandoned_calls: u32,
    pub(crate) consecutive_non_answers: u32,
    pub(crate) disabled: bool,
    pub(crate) disabled_providers: BTreeSet<String>,
    by_provider: BTreeMap<String, ProviderCallGuardCounters>,
}

impl CallGuardState {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn is_disabled(&self, provider_id: &str) -> bool {
        self.disabled_providers.contains(provider_id)
    }

    pub(crate) fn abandoned_calls_for(&self, provider_id: &str) -> u32 {
        self.by_provider
            .get(provider_id)
            .map_or(0, |entry| entry.abandoned_calls)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CallThreadLifecycle {
    Running,
    Abandoned,
    Finished,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_call(
    port: Arc<dyn JudgmentProviderPort>,
    record: &JudgmentProviderRecord,
    shadow: &str,
    body: &JudgmentOutboundRecord,
    attempt: u32,
    price: Option<&PriceRecord>,
    state: &mut CallGuardState,
    now_ms: impl Fn() -> u64,
) -> (JudgmentProviderCallRecord, JudgmentReply, Vec<DoctorEntry>) {
    let started_ms = now_ms();
    let initial_call = empty_call_record(record, shadow, attempt, started_ms);
    let mut doctors = Vec::new();
    let provider_id = record.provider_id.clone();
    let deadline_ms = record.timeout_ms;
    let body = body.clone();
    let shadow = shadow.to_owned();
    let worker_shadow = shadow.clone();
    let lifecycle = Arc::new(Mutex::new(CallThreadLifecycle::Running));
    let active_abandoned = Arc::clone(
        &state
            .by_provider
            .entry(provider_id.clone())
            .or_default()
            .active_abandoned_calls,
    );
    let worker_active_abandoned = Arc::clone(&active_abandoned);
    let worker_lifecycle = Arc::clone(&lifecycle);
    let (sender, receiver) = mpsc::channel();

    let spawned = thread::Builder::new()
        .name("judgment-provider-call".to_owned())
        .spawn(move || {
            let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
                port.ask(&worker_shadow, &body, attempt, deadline_ms)
            }))
            .map_err(|_| ());
            if let Ok(mut lifecycle) = worker_lifecycle.lock() {
                if *lifecycle == CallThreadLifecycle::Abandoned {
                    worker_active_abandoned.fetch_sub(1, Ordering::AcqRel);
                }
                *lifecycle = CallThreadLifecycle::Finished;
            }
            let _ = sender.send(result);
        });

    let (mut call, mut reply, panicked) = match spawned {
        Err(_) => {
            let finished_ms = now_ms();
            let mut call = initial_call;
            call.outcome = JudgmentCallOutcomeKind::MalformedReply;
            call.finished_unix_ms = finished_ms;
            doctors.push(doctor(&provider_id, "無法啟動判斷提供者呼叫執行緒"));
            (call, JudgmentReply::Unavailable, true)
        }
        Ok(_handle) => match receiver.recv_timeout(Duration::from_millis(
            u64::from(deadline_ms).saturating_add(3_000),
        )) {
            Ok(Ok((reply, call))) => (call, reply, false),
            Ok(Err(())) => {
                let finished_ms = now_ms();
                let mut call = initial_call;
                call.outcome = JudgmentCallOutcomeKind::MalformedReply;
                call.finished_unix_ms = finished_ms;
                doctors.push(doctor(&provider_id, "判斷提供者呼叫發生 panic"));
                (call, JudgmentReply::Unavailable, true)
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let finished_ms = now_ms();
                let active_count = match lifecycle.lock() {
                    Ok(mut lifecycle) => {
                        if *lifecycle == CallThreadLifecycle::Running {
                            *lifecycle = CallThreadLifecycle::Abandoned;
                            active_abandoned.fetch_add(1, Ordering::AcqRel) + 1
                        } else {
                            active_abandoned.load(Ordering::Acquire)
                        }
                    }
                    Err(_) => active_abandoned.load(Ordering::Acquire),
                };
                let counters = state.by_provider.entry(provider_id.clone()).or_default();
                counters.abandoned_calls = counters.abandoned_calls.saturating_add(1);
                state.abandoned_calls = state.abandoned_calls.saturating_add(1);
                let mut call = empty_call_record(record, &shadow, attempt, started_ms);
                call.outcome = JudgmentCallOutcomeKind::Timeout;
                call.finished_unix_ms = finished_ms;
                if active_count >= 3 && !counters.disabled {
                    counters.disabled = true;
                    state.disabled = true;
                    state.disabled_providers.insert(provider_id.clone());
                    doctors.push(doctor(
                        &provider_id,
                        "同時放棄中的判斷提供者呼叫達 3 個，已停用至 daemon 重啟",
                    ));
                }
                (call, JudgmentReply::Unavailable, false)
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let finished_ms = now_ms();
                let mut call = initial_call;
                call.outcome = JudgmentCallOutcomeKind::MalformedReply;
                call.finished_unix_ms = finished_ms;
                doctors.push(doctor(&provider_id, "判斷提供者呼叫執行緒意外結束"));
                (call, JudgmentReply::Unavailable, true)
            }
        },
    };

    let finished_ms = now_ms();
    let malformed = panicked
        || !call_record_is_valid(
            &call,
            &reply,
            record,
            &shadow,
            attempt,
            started_ms,
            finished_ms,
        );
    if malformed {
        call = normalize_call_identity(call, record, &shadow, attempt, started_ms, finished_ms);
        call.outcome = JudgmentCallOutcomeKind::MalformedReply;
        reply = JudgmentReply::Unavailable;
    }

    if attempt == 0 {
        call.cost_micros = 0;
        call.cost_estimated = false;
    } else if let Some(price) = price {
        (call.cost_micros, call.cost_estimated) = recomputed_cost_micros(
            call.input_tokens,
            call.output_tokens,
            price,
            record.per_call_upper_bound_micros,
        );
    } else {
        call.cost_micros = record.per_call_upper_bound_micros;
        call.cost_estimated = true;
    }

    let counters = state.by_provider.entry(provider_id.clone()).or_default();
    if call.outcome == JudgmentCallOutcomeKind::Answer {
        counters.consecutive_non_answers = 0;
        state.consecutive_non_answers = 0;
    } else {
        counters.consecutive_non_answers = counters.consecutive_non_answers.saturating_add(1);
        state.consecutive_non_answers = state.consecutive_non_answers.saturating_add(1);
        if counters.consecutive_non_answers == 5 {
            doctors.push(doctor(&provider_id, "連續 5 次判斷提供者呼叫未取得 Answer"));
        }
    }

    (call, reply, doctors)
}

fn empty_call_record(
    record: &JudgmentProviderRecord,
    shadow: &str,
    attempt: u32,
    now_ms: u64,
) -> JudgmentProviderCallRecord {
    JudgmentProviderCallRecord {
        call_id: format!("jpc-{attempt}"),
        provider_id: record.provider_id.clone(),
        kind: record.kind,
        shadow: shadow.to_owned(),
        attempt,
        outcome: JudgmentCallOutcomeKind::Unavailable,
        http_status: None,
        started_unix_ms: now_ms,
        finished_unix_ms: now_ms,
        local_addr: None,
        proxy_event: None,
        endpoint_host: JEV_ENDPOINT_HOST.to_owned(),
        model: record.model.clone(),
        input_tokens: None,
        output_tokens: None,
        cost_micros: record.per_call_upper_bound_micros,
        cost_estimated: true,
        deferral: None,
        recorded_seq: Seq(0),
    }
}

fn normalize_call_identity(
    mut call: JudgmentProviderCallRecord,
    record: &JudgmentProviderRecord,
    shadow: &str,
    attempt: u32,
    started_ms: u64,
    finished_ms: u64,
) -> JudgmentProviderCallRecord {
    call.provider_id.clone_from(&record.provider_id);
    call.kind = record.kind;
    call.shadow = shadow.to_owned();
    call.attempt = attempt;
    call.endpoint_host = JEV_ENDPOINT_HOST.to_owned();
    if !call_timestamps_are_valid(&call, started_ms, finished_ms) {
        call.started_unix_ms = started_ms;
        call.finished_unix_ms = finished_ms.max(started_ms);
    }
    call
}

fn call_record_is_valid(
    call: &JudgmentProviderCallRecord,
    reply: &JudgmentReply,
    record: &JudgmentProviderRecord,
    shadow: &str,
    attempt: u32,
    started_ms: u64,
    finished_ms: u64,
) -> bool {
    if call.shadow != shadow
        || call.provider_id != record.provider_id
        || call.kind != record.kind
        || call.attempt != attempt
        || call.endpoint_host != JEV_ENDPOINT_HOST
        || !call_timestamps_are_valid(call, started_ms, finished_ms)
        || !outcome_http_status_is_valid(call.outcome, call.http_status)
        || (call.outcome == JudgmentCallOutcomeKind::Answer && call.local_addr.is_none())
        || serde_json::to_vec(reply).map_or(true, |body| body.len() > 64 * 1024)
    {
        return false;
    }
    matches!(
        (call.outcome, reply),
        (
            JudgmentCallOutcomeKind::Answer,
            JudgmentReply::Answer { .. }
        ) | (
            JudgmentCallOutcomeKind::NotQualified,
            JudgmentReply::NotQualified
        ) | (
            JudgmentCallOutcomeKind::Unavailable,
            JudgmentReply::Unavailable
        ) | (
            JudgmentCallOutcomeKind::Timeout
                | JudgmentCallOutcomeKind::TransportError
                | JudgmentCallOutcomeKind::HttpError
                | JudgmentCallOutcomeKind::RateLimited
                | JudgmentCallOutcomeKind::MalformedReply
                | JudgmentCallOutcomeKind::ProxyRefused
                | JudgmentCallOutcomeKind::PayloadRefused
                | JudgmentCallOutcomeKind::Expired,
            JudgmentReply::Unavailable
        )
    )
}

fn call_timestamps_are_valid(
    call: &JudgmentProviderCallRecord,
    started_ms: u64,
    finished_ms: u64,
) -> bool {
    let earliest = started_ms.saturating_sub(1_000);
    let latest = finished_ms.saturating_add(1_000);
    call.started_unix_ms >= earliest
        && call.started_unix_ms <= latest
        && call.finished_unix_ms >= earliest
        && call.finished_unix_ms <= latest
        && call.finished_unix_ms >= call.started_unix_ms
}

fn outcome_http_status_is_valid(
    outcome: JudgmentCallOutcomeKind,
    http_status: Option<u16>,
) -> bool {
    match outcome {
        JudgmentCallOutcomeKind::Answer => {
            http_status.is_some_and(|status| (200..300).contains(&status))
        }
        JudgmentCallOutcomeKind::RateLimited => matches!(http_status, Some(429 | 529)),
        JudgmentCallOutcomeKind::HttpError => http_status
            .is_some_and(|status| !(200..300).contains(&status) && !matches!(status, 429 | 529)),
        _ => true,
    }
}

fn doctor(provider_id: &str, reason: &str) -> DoctorEntry {
    DoctorEntry {
        kind: thala_domain::projection::DoctorKind::JudgmentProviderDegraded,
        claim: None,
        job: None,
        detail: format!("judgment provider {provider_id}: {reason}"),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Arc;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use thala_domain::authorization::AgentModel;
    use thala_domain::capability::ShadowInputRecord;
    use thala_domain::digest::Digest;
    use thala_domain::ids::{ClaimId, Seq};
    use thala_domain::judgment::{
        JudgmentInput, JudgmentPoint, JudgmentReply, JudgmentRequest, QualificationKey,
    };
    use thala_domain::judgment_provider::{
        JudgmentCallDeferralReason, JudgmentCallOutcomeKind, JudgmentOutboundRecord,
        JudgmentPayloadRefusalReason, JudgmentProviderCallRecord, JudgmentProviderKind,
        JudgmentProviderRecord, JEV_ENDPOINT_HOST,
    };
    use thala_domain::measurement::PriceRecord;
    use thala_domain::projection::{DoctorEntry, DoctorKind};
    use thala_domain::spec::{JevTypedFields, SizingInputs};

    use crate::judgment_provider::fake::{
        FakeJudgmentBehaviorKind, FakeJudgmentPort, FakeJudgmentRecordFieldKind,
    };
    use crate::judgment_provider::JudgmentProviderPort;

    use super::{
        execute_call, next_step_for_input, worker_tick, BackoffState, CallGuardState, WorkerEnv,
        WorkerState, WorkerStep,
    };

    fn now_unix_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
            .unwrap_or_default()
    }

    fn qualification() -> QualificationKey {
        QualificationKey {
            model_rev: "jev-latest".to_owned(),
            criteria_rev: "c1".to_owned(),
            schema_rev: "s1".to_owned(),
            domain: "thala".to_owned(),
            dataset_rev: "d1".to_owned(),
        }
    }

    fn provider_record(timeout_ms: u32) -> JudgmentProviderRecord {
        JudgmentProviderRecord {
            provider_id: "jev".to_owned(),
            kind: JudgmentProviderKind::Jev,
            endpoint_url: None,
            model: "jev-latest".to_owned(),
            qualification: qualification(),
            question_revision: "m5-q-1".to_owned(),
            credential_file: "test-key".to_owned(),
            points: BTreeSet::from([JudgmentPoint::SizingAndUsageForecast]),
            timeout_ms,
            connect_timeout_ms: 5_000,
            max_attempts: 2,
            max_calls_per_hour: 120,
            monthly_cost_cap_micros: Some(5_000_000),
            per_call_upper_bound_micros: 20_000,
        }
    }

    fn outbound_body() -> JudgmentOutboundRecord {
        JudgmentOutboundRecord::SizingAndUsageForecast {
            task_class: None,
            criteria_count: 2,
            touched_area_count: 1,
            missing_field_count: 0,
            agent_models: Vec::new(),
        }
    }

    fn jev_price() -> PriceRecord {
        PriceRecord {
            agent_model: AgentModel {
                harness: "jev".to_owned(),
                model: "jev-latest".to_owned(),
            },
            input_micros_per_mtok: 42_000,
            output_micros_per_mtok: 0,
            cache_read_micros_per_mtok: 0,
            cache_write_micros_per_mtok: 0,
            per_request_micros: None,
        }
    }

    #[test]
    fn m5_wp14_worker_panic_becomes_malformed() {
        let record = provider_record(1_000);
        let fake = Arc::new(
            FakeJudgmentPort::new(
                "jev",
                record.points.clone(),
                record.qualification.clone(),
                [FakeJudgmentBehaviorKind::Panic],
            )
            .with_local_addr(Some("127.0.0.1:43210".to_owned())),
        );
        let mut state = CallGuardState::new();
        let price = jev_price();

        let (call, reply, doctors) = execute_call(
            fake,
            &record,
            "shadow-panic",
            &outbound_body(),
            1,
            Some(&price),
            &mut state,
            now_unix_ms,
        );

        assert_eq!(call.outcome, JudgmentCallOutcomeKind::MalformedReply);
        assert_eq!(reply, JudgmentReply::Unavailable);
        assert_eq!(call.shadow, "shadow-panic");
        assert_eq!(call.provider_id, "jev");
        assert_eq!(call.attempt, 1);
        assert_eq!(call.endpoint_host, JEV_ENDPOINT_HOST);
        assert_eq!(call.cost_micros, record.per_call_upper_bound_micros);
        assert!(call.cost_estimated);
        assert_eq!(state.abandoned_calls, 0);
        assert_eq!(state.consecutive_non_answers, 1);
        assert!(!state.disabled);
        assert_eq!(doctors.len(), 1);
        assert_eq!(doctors[0].kind, DoctorKind::JudgmentProviderDegraded);
    }

    #[test]
    fn m5_wp14_worker_watchdog_timeout_and_disable() {
        let record = provider_record(50);
        let fake = Arc::new(FakeJudgmentPort::new(
            "jev",
            record.points.clone(),
            record.qualification.clone(),
            [
                FakeJudgmentBehaviorKind::SleepMs(10_000),
                FakeJudgmentBehaviorKind::SleepMs(10_000),
                FakeJudgmentBehaviorKind::SleepMs(10_000),
            ],
        ));
        let mut state = CallGuardState::new();
        let price = jev_price();

        for expected_abandoned in 1..=3 {
            let started = Instant::now();
            let (call, reply, doctors) = execute_call(
                Arc::clone(&fake) as Arc<dyn JudgmentProviderPort>,
                &record,
                "shadow-watchdog",
                &outbound_body(),
                expected_abandoned,
                Some(&price),
                &mut state,
                now_unix_ms,
            );
            let elapsed = started.elapsed();

            assert!(
                elapsed >= Duration::from_millis(2_900) && elapsed < Duration::from_millis(4_500),
                "watchdog must return after timeout_ms + 3s without waiting for 5s sleep, got {elapsed:?}"
            );
            assert_eq!(call.outcome, JudgmentCallOutcomeKind::Timeout);
            assert_eq!(reply, JudgmentReply::Unavailable);
            assert_eq!(state.abandoned_calls, expected_abandoned);
            assert_eq!(state.abandoned_calls_for("jev"), expected_abandoned);
            if expected_abandoned < 3 {
                assert!(!state.disabled);
                assert!(!state.is_disabled("jev"));
                assert!(doctors.is_empty());
            } else {
                assert!(state.disabled);
                assert!(state.is_disabled("jev"));
                assert_eq!(doctors.len(), 1);
                assert_eq!(doctors[0].kind, DoctorKind::JudgmentProviderDegraded);
            }
        }
    }

    #[test]
    fn m5_wp14_worker_rejects_forged_record() {
        let record = provider_record(1_000);
        let fake = Arc::new(
            FakeJudgmentPort::new(
                "jev",
                record.points.clone(),
                record.qualification.clone(),
                [
                    FakeJudgmentBehaviorKind::WrongRecord(FakeJudgmentRecordFieldKind::Shadow),
                    FakeJudgmentBehaviorKind::WrongRecord(FakeJudgmentRecordFieldKind::Attempt),
                    FakeJudgmentBehaviorKind::WrongRecord(
                        FakeJudgmentRecordFieldKind::StartedBeforeCall,
                    ),
                    FakeJudgmentBehaviorKind::WrongRecord(
                        FakeJudgmentRecordFieldKind::EndpointHost,
                    ),
                    FakeJudgmentBehaviorKind::Reply {
                        reply: JudgmentReply::Answer {
                            value: serde_json::json!({"ok": true}),
                            qualification: record.qualification.clone(),
                        },
                        outcome: JudgmentCallOutcomeKind::Answer,
                        http_status: Some(500),
                        input_tokens: Some(10),
                        output_tokens: Some(5),
                    },
                ],
            )
            .with_local_addr(Some("127.0.0.1:43210".to_owned())),
        );
        let mut state = CallGuardState::new();
        let price = jev_price();

        for step in 1..=5 {
            let (call, reply, doctors) = execute_call(
                Arc::clone(&fake) as Arc<dyn JudgmentProviderPort>,
                &record,
                "shadow-forged",
                &outbound_body(),
                step,
                Some(&price),
                &mut state,
                now_unix_ms,
            );

            assert_eq!(
                call.outcome,
                JudgmentCallOutcomeKind::MalformedReply,
                "step {step} must be rejected as MalformedReply"
            );
            assert_eq!(reply, JudgmentReply::Unavailable);
            assert_eq!(call.shadow, "shadow-forged");
            assert_eq!(call.provider_id, "jev");
            assert_eq!(call.attempt, step);
            assert_eq!(call.endpoint_host, JEV_ENDPOINT_HOST);
            if step < 5 {
                assert!(doctors.is_empty());
            } else {
                assert_eq!(state.consecutive_non_answers, 5);
                assert_eq!(doctors.len(), 1);
                assert_eq!(doctors[0].kind, DoctorKind::JudgmentProviderDegraded);
            }
        }

        // Also check Answer without local_addr, RateLimited with non-429/529, HttpError with 200
        let missing_local_addr_fake = Arc::new(FakeJudgmentPort::new(
            "jev",
            record.points.clone(),
            record.qualification.clone(),
            [
                FakeJudgmentBehaviorKind::Reply {
                    reply: JudgmentReply::Answer {
                        value: serde_json::json!({"ok": true}),
                        qualification: record.qualification.clone(),
                    },
                    outcome: JudgmentCallOutcomeKind::Answer,
                    http_status: Some(200),
                    input_tokens: Some(10),
                    output_tokens: Some(5),
                },
                FakeJudgmentBehaviorKind::Reply {
                    reply: JudgmentReply::Unavailable,
                    outcome: JudgmentCallOutcomeKind::RateLimited,
                    http_status: Some(500),
                    input_tokens: None,
                    output_tokens: None,
                },
                FakeJudgmentBehaviorKind::Reply {
                    reply: JudgmentReply::Unavailable,
                    outcome: JudgmentCallOutcomeKind::HttpError,
                    http_status: Some(200),
                    input_tokens: None,
                    output_tokens: None,
                },
            ],
        ));
        for attempt in 1..=3 {
            let (call, reply, _) = execute_call(
                Arc::clone(&missing_local_addr_fake) as Arc<dyn JudgmentProviderPort>,
                &record,
                "shadow-forged-extra",
                &outbound_body(),
                attempt,
                Some(&price),
                &mut state,
                now_unix_ms,
            );
            assert_eq!(call.outcome, JudgmentCallOutcomeKind::MalformedReply);
            assert_eq!(reply, JudgmentReply::Unavailable);
        }

        // Also check forged provider_id and forged finished_unix_ms
        struct ForgedProviderPort {
            provider_id: String,
            finished_offset_ms: u64,
            qualification: QualificationKey,
            reported_model: &'static str,
        }
        impl JudgmentProviderPort for ForgedProviderPort {
            fn provider_id(&self) -> &str {
                &self.provider_id
            }
            fn kind(&self) -> JudgmentProviderKind {
                JudgmentProviderKind::Jev
            }
            fn supports(&self, _point: JudgmentPoint) -> bool {
                true
            }
            fn declared_qualification(&self, _point: JudgmentPoint) -> Option<QualificationKey> {
                Some(self.qualification.clone())
            }
            fn ask(
                &self,
                shadow: &str,
                _body: &JudgmentOutboundRecord,
                attempt: u32,
                _deadline_ms: u32,
            ) -> (JudgmentReply, JudgmentProviderCallRecord) {
                let now = now_unix_ms();
                (
                    JudgmentReply::Answer {
                        value: serde_json::json!({"ok": true}),
                        qualification: self.qualification.clone(),
                    },
                    JudgmentProviderCallRecord {
                        call_id: "jpc-1".to_owned(),
                        provider_id: self.provider_id.clone(),
                        kind: JudgmentProviderKind::Jev,
                        shadow: shadow.to_owned(),
                        attempt,
                        outcome: JudgmentCallOutcomeKind::Answer,
                        http_status: Some(200),
                        started_unix_ms: now,
                        finished_unix_ms: now.saturating_add(self.finished_offset_ms),
                        local_addr: Some("127.0.0.1:43210".to_owned()),
                        proxy_event: None,
                        endpoint_host: JEV_ENDPOINT_HOST.to_owned(),
                        model: self.reported_model.to_owned(),
                        input_tokens: Some(10),
                        output_tokens: Some(5),
                        cost_micros: 0,
                        cost_estimated: false,
                        deferral: None,
                        recorded_seq: Seq(0),
                    },
                )
            }
        }

        for (forged_id, finished_offset_ms) in [("other-provider", 0), ("jev", 5_000)] {
            let port: Arc<dyn JudgmentProviderPort> = Arc::new(ForgedProviderPort {
                provider_id: forged_id.to_owned(),
                finished_offset_ms,
                qualification: record.qualification.clone(),
                reported_model: "jev-latest",
            });
            let (call, reply, _) = execute_call(
                port,
                &record,
                "shadow-forged-custom",
                &outbound_body(),
                1,
                Some(&price),
                &mut state,
                now_unix_ms,
            );
            assert_eq!(call.outcome, JudgmentCallOutcomeKind::MalformedReply);
            assert_eq!(reply, JudgmentReply::Unavailable);
            assert_eq!(call.provider_id, "jev");
        }

        // The configured alias stays jev-latest, but the reply model is retained for reporting.
        let reported_model = "jev-resolved-model-2026-11";
        let port: Arc<dyn JudgmentProviderPort> = Arc::new(ForgedProviderPort {
            provider_id: "jev".to_owned(),
            finished_offset_ms: 0,
            qualification: record.qualification.clone(),
            reported_model,
        });
        let (call, reply, _) = execute_call(
            port,
            &record,
            "shadow-reported-model",
            &outbound_body(),
            1,
            Some(&price),
            &mut state,
            now_unix_ms,
        );
        assert_eq!(call.outcome, JudgmentCallOutcomeKind::Answer);
        assert_eq!(call.model, reported_model);
        assert!(matches!(reply, JudgmentReply::Answer { .. }));
    }

    #[test]
    fn m5_wp14_worker_recomputes_cost() {
        let record = provider_record(1_000);
        let expected_reply = JudgmentReply::Answer {
            value: serde_json::json!({"size": 2}),
            qualification: record.qualification.clone(),
        };
        let fake = Arc::new(
            FakeJudgmentPort::new(
                "jev",
                record.points.clone(),
                record.qualification.clone(),
                [
                    FakeJudgmentBehaviorKind::Reply {
                        reply: expected_reply.clone(),
                        outcome: JudgmentCallOutcomeKind::Answer,
                        http_status: Some(200),
                        input_tokens: Some(433),
                        output_tokens: Some(75),
                    },
                    FakeJudgmentBehaviorKind::Reply {
                        reply: expected_reply.clone(),
                        outcome: JudgmentCallOutcomeKind::Answer,
                        http_status: Some(200),
                        input_tokens: None,
                        output_tokens: None,
                    },
                    FakeJudgmentBehaviorKind::SelfReportedCostZeroWithTokens,
                    FakeJudgmentBehaviorKind::Reply {
                        reply: expected_reply.clone(),
                        outcome: JudgmentCallOutcomeKind::Answer,
                        http_status: Some(200),
                        input_tokens: Some(433),
                        output_tokens: Some(75),
                    },
                ],
            )
            .with_local_addr(Some("127.0.0.1:43210".to_owned())),
        );
        let mut state = CallGuardState::new();
        let price = jev_price();

        // 1. tokens (433, 75), input 42000/mtok -> cost_micros = 19, cost_estimated = false
        let (call1, reply1, doctors1) = execute_call(
            Arc::clone(&fake) as Arc<dyn JudgmentProviderPort>,
            &record,
            "shadow-cost-1",
            &outbound_body(),
            1,
            Some(&price),
            &mut state,
            now_unix_ms,
        );
        assert_eq!(call1.outcome, JudgmentCallOutcomeKind::Answer);
        assert_eq!(reply1, expected_reply);
        assert_eq!(call1.local_addr.as_deref(), Some("127.0.0.1:43210"));
        assert_eq!(call1.cost_micros, 19);
        assert!(!call1.cost_estimated);
        assert!(doctors1.is_empty());

        // 2. tokens None -> per_call_upper_bound_micros, cost_estimated = true
        let (call2, reply2, doctors2) = execute_call(
            Arc::clone(&fake) as Arc<dyn JudgmentProviderPort>,
            &record,
            "shadow-cost-2",
            &outbound_body(),
            1,
            Some(&price),
            &mut state,
            now_unix_ms,
        );
        assert_eq!(call2.outcome, JudgmentCallOutcomeKind::Answer);
        assert_eq!(reply2, expected_reply);
        assert_eq!(call2.cost_micros, record.per_call_upper_bound_micros);
        assert!(call2.cost_estimated);
        assert!(doctors2.is_empty());

        // 3. SelfReportedCostZeroWithTokens -> recomputed (> 0), cost_estimated = false
        let (call3, _, _) = execute_call(
            Arc::clone(&fake) as Arc<dyn JudgmentProviderPort>,
            &record,
            "shadow-cost-3",
            &outbound_body(),
            1,
            Some(&price),
            &mut state,
            now_unix_ms,
        );
        assert_eq!(call3.outcome, JudgmentCallOutcomeKind::Answer);
        assert_eq!(call3.cost_micros, 1);
        assert!(!call3.cost_estimated);

        // 4. price None -> per_call_upper_bound_micros, cost_estimated = true
        let (call4, _, _) = execute_call(
            fake,
            &record,
            "shadow-cost-4",
            &outbound_body(),
            1,
            None,
            &mut state,
            now_unix_ms,
        );
        assert_eq!(call4.outcome, JudgmentCallOutcomeKind::Answer);
        assert_eq!(call4.cost_micros, record.per_call_upper_bound_micros);
        assert!(call4.cost_estimated);
    }

    fn sizing_input(recorded_unix: u64) -> ShadowInputRecord {
        let request = JudgmentRequest {
            point: JudgmentPoint::SizingAndUsageForecast,
            claim: Some(ClaimId::from("claim-test")),
            input: JudgmentInput::Sizing(JevTypedFields {
                task_class: None,
                sizing_inputs: Some(SizingInputs {
                    criteria_count: 2,
                    touched_areas: vec!["src".to_owned()],
                }),
                uncertainty: None,
                candidate_context: None,
                agent_model_context: Vec::new(),
            }),
        };
        ShadowInputRecord {
            id: "shadow-test".to_owned(),
            claim: ClaimId::from("claim-test"),
            job: None,
            request_digest: Digest::of(&request),
            request,
            actual: serde_json::json!({"size": 1}),
            feature_schema_revision: "f1".to_owned(),
            recorded_unix,
            recorded_seq: Seq(1),
        }
    }

    fn scan_context() -> super::super::scan::SecretScanContext {
        super::super::scan::SecretScanContext::from_dirs::<&str, &str>(&[], &[])
    }

    fn priced_models() -> BTreeSet<String> {
        BTreeSet::new()
    }

    fn routed(
        record: &JudgmentProviderRecord,
    ) -> Result<
        (&'static dyn JudgmentProviderPort, &JudgmentProviderRecord),
        JudgmentCallDeferralReason,
    > {
        struct Port;
        impl JudgmentProviderPort for Port {
            fn provider_id(&self) -> &str {
                "jev"
            }
            fn kind(&self) -> JudgmentProviderKind {
                JudgmentProviderKind::Jev
            }
            fn supports(&self, _point: JudgmentPoint) -> bool {
                true
            }
            fn declared_qualification(&self, _point: JudgmentPoint) -> Option<QualificationKey> {
                None
            }
            fn ask(
                &self,
                _shadow: &str,
                _body: &JudgmentOutboundRecord,
                _attempt: u32,
                _deadline_ms: u32,
            ) -> (JudgmentReply, JudgmentProviderCallRecord) {
                unreachable!("pure next-step test must not call the provider")
            }
        }
        static PORT: Port = Port;
        Ok((&PORT, record))
    }

    fn empty_calls() -> Vec<JudgmentProviderCallRecord> {
        Vec::new()
    }

    #[test]
    fn m5_wp14_worker_step_order_table() {
        let record = provider_record(1_000);
        let input = sizing_input(100);
        let mut backoff = BackoffState::default();
        backoff.record_deferral("shadow-test", JudgmentCallDeferralReason::Disabled);
        assert_eq!(
            backoff
                .pending_by_deferral()
                .get(&JudgmentCallDeferralReason::Disabled),
            Some(&1)
        );
        backoff.clear_deferral("shadow-test");
        assert!(backoff.pending_by_deferral().is_empty());
        backoff.record_deferral("shadow-test", JudgmentCallDeferralReason::Disabled);
        let disabled = Err(JudgmentCallDeferralReason::Disabled);
        let expected_expired = next_step_for_input(
            &input,
            disabled,
            &empty_calls(),
            (0, 0),
            110,
            10,
            &backoff,
            false,
            false,
            &priced_models(),
            &scan_context(),
        );
        assert_eq!(
            expected_expired,
            WorkerStep::WriteExpired {
                deferral: JudgmentCallDeferralReason::Disabled
            }
        );

        let routed = routed(&record).unwrap();
        let deadline_before_payload = next_step_for_input(
            &input,
            Ok(routed),
            &empty_calls(),
            (0, 0),
            110,
            10,
            &backoff,
            false,
            false,
            &priced_models(),
            &scan_context(),
        );
        assert_eq!(
            deadline_before_payload,
            WorkerStep::WriteExpired {
                deferral: JudgmentCallDeferralReason::Disabled
            }
        );

        let mut unpriced_input = input.clone();
        if let JudgmentInput::Sizing(fields) = &mut unpriced_input.request.input {
            fields
                .agent_model_context
                .push(thala_domain::authorization::AgentModel {
                    harness: "pi".to_owned(),
                    model: "secret-model-xyz".to_owned(),
                });
        }
        let payload_without_key = next_step_for_input(
            &unpriced_input,
            Ok(routed),
            &empty_calls(),
            (0, 0),
            100,
            10_000,
            &BackoffState::default(),
            false,
            false,
            &priced_models(),
            &scan_context(),
        );
        assert_eq!(
            payload_without_key,
            WorkerStep::WritePayloadRefused {
                reason: JudgmentPayloadRefusalReason::ModelNotPriced
            }
        );

        let priced = BTreeSet::from(["jev-latest".to_owned()]);
        let mut secret_input = input.clone();
        if let JudgmentInput::Sizing(fields) = &mut secret_input.request.input {
            fields
                .agent_model_context
                .push(thala_domain::authorization::AgentModel {
                    harness: "pi".to_owned(),
                    model: "secret-model-xyz".to_owned(),
                });
        }
        let secret_dir = tempfile::tempdir().expect("temp secret directory");
        std::fs::write(secret_dir.path().join("key"), b"secret-model-xyz")
            .expect("write test secret");
        let secret_context =
            super::super::scan::SecretScanContext::from_dirs(&[secret_dir.path()], &[] as &[&str]);
        let scan_before_credential = next_step_for_input(
            &secret_input,
            Ok(routed),
            &empty_calls(),
            (0, 0),
            100,
            10_000,
            &BackoffState::default(),
            false,
            true,
            &BTreeSet::from(["jev-latest".to_owned(), "secret-model-xyz".to_owned()]),
            &secret_context,
        );
        assert_eq!(
            scan_before_credential,
            WorkerStep::WritePayloadRefused {
                reason: JudgmentPayloadRefusalReason::SecretScanHit
            }
        );
        let no_route = next_step_for_input(
            &input,
            disabled,
            &empty_calls(),
            (0, 0),
            100,
            10_000,
            &BackoffState::default(),
            true,
            true,
            &priced,
            &scan_context(),
        );
        assert_eq!(
            no_route,
            WorkerStep::Skip(JudgmentCallDeferralReason::Disabled)
        );

        let hourly_cap = next_step_for_input(
            &input,
            Ok(routed),
            &empty_calls(),
            (120, 0),
            100,
            10_000,
            &BackoffState::default(),
            false,
            true,
            &priced,
            &scan_context(),
        );
        assert_eq!(
            hourly_cap,
            WorkerStep::Skip(JudgmentCallDeferralReason::HourlyCapReached)
        );

        let no_credential = next_step_for_input(
            &input,
            Ok(routed),
            &empty_calls(),
            (0, 0),
            100,
            10_000,
            &BackoffState::default(),
            false,
            true,
            &priced,
            &scan_context(),
        );
        assert_eq!(
            no_credential,
            WorkerStep::Skip(JudgmentCallDeferralReason::CredentialMissing)
        );

        let no_proxy = next_step_for_input(
            &input,
            Ok(routed),
            &empty_calls(),
            (0, 0),
            100,
            10_000,
            &BackoffState::default(),
            true,
            false,
            &priced,
            &scan_context(),
        );
        assert_eq!(
            no_proxy,
            WorkerStep::Skip(JudgmentCallDeferralReason::ProxyUnavailable)
        );

        let mut backoff = BackoffState::default();
        backoff.record_proxy_refused("shadow-test", "jev", 100, true);
        let retry_backoff = next_step_for_input(
            &input,
            Ok(routed),
            &empty_calls(),
            (0, 0),
            100,
            10_000,
            &backoff,
            true,
            true,
            &priced,
            &scan_context(),
        );
        assert_eq!(
            retry_backoff,
            WorkerStep::Skip(JudgmentCallDeferralReason::RetryBackoff)
        );

        let call = next_step_for_input(
            &input,
            Ok(routed),
            &empty_calls(),
            (0, 0),
            100,
            10_000,
            &BackoffState::default(),
            true,
            true,
            &priced,
            &scan_context(),
        );
        assert!(matches!(call, WorkerStep::Call { attempt: 1, .. }));
        let prior_call = JudgmentProviderCallRecord {
            call_id: "jpc-prior".to_owned(),
            provider_id: "jev".to_owned(),
            kind: JudgmentProviderKind::Jev,
            shadow: input.id.clone(),
            attempt: 1,
            outcome: JudgmentCallOutcomeKind::RateLimited,
            http_status: Some(429),
            started_unix_ms: 0,
            finished_unix_ms: 0,
            local_addr: None,
            proxy_event: None,
            endpoint_host: JEV_ENDPOINT_HOST.to_owned(),
            model: "jev-latest".to_owned(),
            input_tokens: None,
            output_tokens: None,
            cost_micros: 0,
            cost_estimated: false,
            deferral: None,
            recorded_seq: Seq(2),
        };
        let second_attempt = next_step_for_input(
            &input,
            Ok(routed),
            &[prior_call],
            (1, 0),
            200,
            10_000,
            &BackoffState::default(),
            true,
            true,
            &priced,
            &scan_context(),
        );
        assert!(matches!(
            second_attempt,
            WorkerStep::Call { attempt: 2, .. }
        ));
    }

    #[test]
    fn m5_wp14_worker_month_boundary() {
        let mut record = provider_record(1_000);
        record.monthly_cost_cap_micros = Some(100);
        let input = sizing_input(0);
        let priced = BTreeSet::from(["jev-latest".to_owned()]);
        let route = routed(&record).unwrap();
        let ctx = scan_context();
        assert!(matches!(
            next_step_for_input(
                &input,
                Ok(route),
                &empty_calls(),
                (0, 99),
                0,
                10,
                &BackoffState::default(),
                true,
                true,
                &priced,
                &ctx
            ),
            WorkerStep::Call { .. }
        ));
        assert_eq!(
            next_step_for_input(
                &input,
                Ok(route),
                &empty_calls(),
                (0, 100),
                0,
                10,
                &BackoffState::default(),
                true,
                true,
                &priced,
                &ctx
            ),
            WorkerStep::Skip(JudgmentCallDeferralReason::MonthlyCapReached)
        );
    }

    #[test]
    fn m5_wp14_worker_peer_unresolved_backoff_and_doctor() {
        let record = provider_record(1_000);
        let input = sizing_input(0);
        let route = routed(&record).unwrap();
        let priced = BTreeSet::from(["jev-latest".to_owned()]);
        let mut backoff = BackoffState::default();
        let mut doctors: Vec<DoctorEntry> = Vec::new();
        for (index, now) in [10_000, 10_061, 10_122].into_iter().enumerate() {
            let (doctor, count) = backoff.record_proxy_refused("shadow-test", "jev", now, true);
            if let Some(doctor) = doctor {
                doctors.push(doctor);
            }
            assert_eq!(count, index as u32 + 1);
            let step = next_step_for_input(
                &input,
                Ok(route),
                &empty_calls(),
                (0, 0),
                now,
                1_000_000,
                &backoff,
                true,
                true,
                &priced,
                &scan_context(),
            );
            if index < 2 {
                assert_eq!(
                    step,
                    WorkerStep::Skip(JudgmentCallDeferralReason::RetryBackoff)
                );
            }
        }
        assert_eq!(doctors.len(), 1);
        assert_eq!(doctors[0].kind, DoctorKind::JudgmentProxyRefused);
        assert!(doctors[0].detail.contains("3"));
    }

    #[test]
    fn m5_jpv8_provider_unavailable_records_missing_never_blocks_dispatch() {
        use std::collections::BTreeMap;

        use crate::judgment_provider::fake::{FakeJudgmentBehaviorKind, FakeJudgmentPort};
        use crate::judgment_provider::ProviderTable;

        let connection = thala_store::connection::open_in_memory().expect("store");
        let facts = thala_testkit::builders::ClaimFactsBuilder::development_m3().build();
        thala_testkit::builders::write_claim_facts_fixture(&connection, &facts)
            .expect("write claim fixture");
        let now = now_unix_ms();
        let mut input = sizing_input(now / 1_000 - 1);
        input.claim = facts.claim.id.clone();
        input.request.claim = Some(facts.claim.id);
        input.request_digest = Digest::of(&input.request);
        let recorded = thala_store::write::record_shadow_input(&connection, &input)
            .expect("write input")
            .expect("new input");
        let mut record = provider_record(1_000);
        record.max_attempts = 1;
        let fake = Arc::new(
            FakeJudgmentPort::new(
                "jev",
                record.points.clone(),
                record.qualification.clone(),
                [FakeJudgmentBehaviorKind::Outcome(
                    JudgmentCallOutcomeKind::Unavailable,
                )],
            )
            .with_local_addr(Some("127.0.0.1:43210".to_owned())),
        );
        let table = ProviderTable::for_test(
            vec![(Arc::clone(&fake) as Arc<dyn JudgmentProviderPort>, record)],
            BTreeMap::from([(JudgmentPoint::SizingAndUsageForecast, "jev".to_owned())]),
        );
        assert_eq!(table.routes.len(), 1);
        assert_eq!(
            thala_store::facts::load_shadow_inputs(&connection).unwrap()[0]
                .request
                .point,
            JudgmentPoint::SizingAndUsageForecast
        );
        assert_eq!(
            thala_store::facts::load_unconverged_shadow_inputs(&connection, "jev", 1)
                .unwrap()
                .len(),
            1
        );
        let scan = scan_context();
        let priced = priced_models();
        let env = WorkerEnv {
            now_unix_ms: now,
            result_deadline_secs: 10_000,
            prices: &[],
            priced_models: &priced,
            scan_ctx: &scan,
            credential_ok: &|| true,
            proxy_ok: &|| true,
        };

        let doctors = worker_tick(&connection, &table, &[], &mut WorkerState::default(), &env);

        assert!(doctors.is_empty());
        assert_eq!(fake.call_count(), 1);
        let calls = thala_store::facts::load_judgment_provider_calls(&connection).unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].shadow, recorded.id);
        assert_eq!(calls[0].attempt, 1);
        assert_eq!(calls[0].outcome, JudgmentCallOutcomeKind::Unavailable);
        let audit = thala_store::facts::load_shadow_audit(&connection).unwrap();
        let sizing = audit
            .iter()
            .find(|view| view.point == JudgmentPoint::SizingAndUsageForecast)
            .unwrap();
        assert_eq!(sizing.unavailable, 1);
        assert_eq!(sizing.agreements + sizing.disagreements, 0);
        assert_eq!(sizing.pending_results, 0);
    }

    #[test]
    fn m5_jpv10_worker_restart_no_duplicate_attempts() {
        use std::collections::BTreeMap;

        use crate::judgment_provider::fake::{FakeJudgmentBehaviorKind, FakeJudgmentPort};
        use crate::judgment_provider::ProviderTable;

        let connection = thala_store::connection::open_in_memory().expect("store");
        let facts = thala_testkit::builders::ClaimFactsBuilder::development_m3().build();
        thala_testkit::builders::write_claim_facts_fixture(&connection, &facts)
            .expect("write claim fixture");
        let now = now_unix_ms();
        let mut input = sizing_input(now / 1_000 - 1);
        input.claim = facts.claim.id.clone();
        input.request.claim = Some(facts.claim.id);
        input.request_digest = Digest::of(&input.request);
        let input = thala_store::write::record_shadow_input(&connection, &input)
            .expect("write input")
            .expect("new input");
        let mut record = provider_record(1_000);
        record.max_attempts = 2;
        let fake = Arc::new(FakeJudgmentPort::new(
            "jev",
            record.points.clone(),
            record.qualification.clone(),
            [
                FakeJudgmentBehaviorKind::Outcome(JudgmentCallOutcomeKind::RateLimited),
                FakeJudgmentBehaviorKind::Outcome(JudgmentCallOutcomeKind::Unavailable),
            ],
        ));
        let table = ProviderTable::for_test(
            vec![(Arc::clone(&fake) as Arc<dyn JudgmentProviderPort>, record)],
            BTreeMap::from([(JudgmentPoint::SizingAndUsageForecast, "jev".to_owned())]),
        );
        let scan = scan_context();
        let priced = priced_models();
        let env = WorkerEnv {
            now_unix_ms: now,
            result_deadline_secs: 10_000,
            prices: &[],
            priced_models: &priced,
            scan_ctx: &scan,
            credential_ok: &|| true,
            proxy_ok: &|| true,
        };

        let mut first_process = WorkerState::default();
        assert!(worker_tick(&connection, &table, &[], &mut first_process, &env).is_empty());
        drop(first_process);
        let mut restarted = WorkerState::default();
        assert!(worker_tick(&connection, &table, &[], &mut restarted, &env).is_empty());

        assert_eq!(fake.call_count(), 2);
        let calls = thala_store::facts::load_judgment_provider_calls(&connection).unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].shadow, input.id);
        assert_eq!((calls[0].attempt, calls[1].attempt), (1, 2));
        assert!(calls
            .iter()
            .all(|call| call.outcome == JudgmentCallOutcomeKind::RateLimited
                || call.outcome == JudgmentCallOutcomeKind::Unavailable));
        let audit = thala_store::facts::load_shadow_audit(&connection).unwrap();
        let sizing = audit
            .iter()
            .find(|view| view.point == JudgmentPoint::SizingAndUsageForecast)
            .unwrap();
        assert_eq!(sizing.pending_results, 0);
        assert_eq!(sizing.unavailable, 1);
    }

    #[test]
    fn m5_jpv11_provider_cost_recorded_and_caps_enforced() {
        use std::collections::BTreeMap;

        use crate::judgment_provider::fake::{FakeJudgmentBehaviorKind, FakeJudgmentPort};
        use crate::judgment_provider::ProviderTable;
        use thala_domain::capability::ShadowInputRecord;
        use thala_domain::judgment_provider::JudgmentProxyEventRecord;

        let connection = thala_store::connection::open_in_memory().expect("store");
        let facts = thala_testkit::builders::ClaimFactsBuilder::development_m3().build();
        thala_testkit::builders::write_claim_facts_fixture(&connection, &facts)
            .expect("write claim fixture");
        let now = now_unix_ms();
        let mut first_input = sizing_input(now / 1_000 - 1);
        first_input.claim = facts.claim.id.clone();
        first_input.request.claim = Some(facts.claim.id.clone());
        first_input.request_digest = Digest::of(&first_input.request);
        let first_input = thala_store::write::record_shadow_input(&connection, &first_input)
            .expect("write input")
            .expect("new input");
        let mut second_input: ShadowInputRecord = sizing_input(now / 1_000 - 1);
        second_input.claim = facts.claim.id.clone();
        second_input.request.claim = Some(facts.claim.id);
        if let JudgmentInput::Sizing(fields) = &mut second_input.request.input {
            fields.sizing_inputs.as_mut().unwrap().criteria_count += 1;
        }
        second_input.request_digest = Digest::of(&second_input.request);
        thala_store::write::record_shadow_input(&connection, &second_input)
            .expect("write second input")
            .expect("distinct input");

        let mut record = provider_record(1_000);
        record.max_attempts = 1;
        record.monthly_cost_cap_micros = Some(19);
        let answer = JudgmentReply::Answer {
            value: serde_json::json!({"size": 1}),
            qualification: record.qualification.clone(),
        };
        let fake = Arc::new(
            FakeJudgmentPort::new(
                "jev",
                record.points.clone(),
                record.qualification.clone(),
                [FakeJudgmentBehaviorKind::Reply {
                    reply: answer,
                    outcome: JudgmentCallOutcomeKind::Answer,
                    http_status: Some(200),
                    input_tokens: Some(433),
                    output_tokens: Some(75),
                }],
            )
            .with_local_addr(Some("127.0.0.1:43210".to_owned())),
        );
        let table = ProviderTable::for_test(
            vec![(Arc::clone(&fake) as Arc<dyn JudgmentProviderPort>, record)],
            BTreeMap::from([(JudgmentPoint::SizingAndUsageForecast, "jev".to_owned())]),
        );
        thala_store::write::record_judgment_proxy_event(
            &connection,
            &JudgmentProxyEventRecord {
                event_id: String::new(),
                peer_addr: "127.0.0.1:43210".to_owned(),
                peer_uid: Some(23_013),
                target: Some("api.typesafe.ai:443".to_owned()),
                refusal: None,
                upstream_local_addr: Some("172.18.0.2:39443".to_owned()),
                upstream_remote_addr: Some("93.184.216.34:443".to_owned()),
                opened_unix_ms: now.saturating_sub(1_000),
                closed_unix_ms: now.saturating_add(1_000),
                bytes_up: 1,
                bytes_down: 1,
                recorded_seq: Seq(0),
            },
        )
        .expect("record fake proxy event");
        let scan = scan_context();
        let priced = priced_models();
        let price = jev_price();
        let env = WorkerEnv {
            now_unix_ms: now,
            result_deadline_secs: 10_000,
            prices: std::slice::from_ref(&price),
            priced_models: &priced,
            scan_ctx: &scan,
            credential_ok: &|| true,
            proxy_ok: &|| true,
        };
        let mut state = WorkerState::default();

        assert!(worker_tick(&connection, &table, &[], &mut state, &env).is_empty());
        let calls = thala_store::facts::load_judgment_provider_calls(&connection).unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].shadow, first_input.id);
        assert_eq!(calls[0].cost_micros, 19);
        assert!(!calls[0].cost_estimated);
        assert!(calls[0].proxy_event.is_some());
        assert_eq!(
            thala_store::facts::judgment_provider_cost_total(&connection).unwrap(),
            19
        );

        assert!(worker_tick(&connection, &table, &[], &mut state, &env).is_empty());
        assert_eq!(fake.call_count(), 1);
        assert_eq!(
            thala_store::facts::load_judgment_provider_calls(&connection)
                .unwrap()
                .len(),
            1,
            "月上限達到後不新增連網列"
        );
        assert_eq!(
            state
                .backoff
                .pending_by_deferral()
                .get(&JudgmentCallDeferralReason::MonthlyCapReached),
            Some(&1)
        );
    }

    #[test]
    fn m5_jpv12_deferral_writes_no_rows_and_resumes() {
        use std::collections::BTreeMap;

        use crate::judgment_provider::fake::{FakeJudgmentBehaviorKind, FakeJudgmentPort};
        use crate::judgment_provider::ProviderTable;

        let connection = thala_store::connection::open_in_memory().expect("store");
        let facts = thala_testkit::builders::ClaimFactsBuilder::development_m3().build();
        thala_testkit::builders::write_claim_facts_fixture(&connection, &facts)
            .expect("write claim fixture");
        let now = now_unix_ms();
        let mut input = sizing_input(now / 1_000 - 1);
        input.claim = facts.claim.id.clone();
        input.request.claim = Some(facts.claim.id);
        input.request_digest = Digest::of(&input.request);
        let input = thala_store::write::record_shadow_input(&connection, &input)
            .expect("write input")
            .expect("new input");

        let mut first_record = provider_record(1_000);
        first_record.max_attempts = 2;
        first_record.max_calls_per_hour = 1;
        let mut prior_call = super::terminal_call(
            &first_record,
            &input.id,
            JudgmentCallOutcomeKind::RateLimited,
            1,
            now,
        );
        prior_call.http_status = Some(429);
        thala_store::write::record_judgment_provider_call(&connection, &prior_call)
            .expect("seed prior attempt");
        let fake = Arc::new(FakeJudgmentPort::new(
            "jev",
            first_record.points.clone(),
            first_record.qualification.clone(),
            [FakeJudgmentBehaviorKind::Outcome(
                JudgmentCallOutcomeKind::Unavailable,
            )],
        ));
        let routes = BTreeMap::from([(JudgmentPoint::SizingAndUsageForecast, "jev".to_owned())]);
        let first_table = ProviderTable::for_test(
            vec![(
                Arc::clone(&fake) as Arc<dyn JudgmentProviderPort>,
                first_record,
            )],
            routes.clone(),
        );
        let scan = scan_context();
        let priced = priced_models();
        let env = WorkerEnv {
            now_unix_ms: now,
            result_deadline_secs: 10_000,
            prices: &[],
            priced_models: &priced,
            scan_ctx: &scan,
            credential_ok: &|| true,
            proxy_ok: &|| true,
        };
        let mut state = WorkerState::default();

        assert!(worker_tick(&connection, &first_table, &[], &mut state, &env).is_empty());
        assert_eq!(fake.call_count(), 0);
        assert_eq!(
            thala_store::facts::load_judgment_provider_calls(&connection)
                .unwrap()
                .len(),
            1,
            "延後不得新增呼叫列或消耗 attempt"
        );
        assert_eq!(
            state
                .backoff
                .pending_by_deferral()
                .get(&JudgmentCallDeferralReason::HourlyCapReached),
            Some(&1)
        );

        let mut resumed_record = provider_record(1_000);
        resumed_record.max_attempts = 2;
        resumed_record.max_calls_per_hour = 2;
        let resumed_table = ProviderTable::for_test(
            vec![(
                fake.clone() as Arc<dyn JudgmentProviderPort>,
                resumed_record,
            )],
            routes,
        );
        assert!(worker_tick(&connection, &resumed_table, &[], &mut state, &env).is_empty());
        assert_eq!(fake.call_count(), 1);
        let calls = thala_store::facts::load_judgment_provider_calls(&connection).unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1].attempt, 2);
        assert_eq!(calls[1].outcome, JudgmentCallOutcomeKind::Unavailable);
        assert_eq!(
            thala_store::facts::load_shadow_audit(&connection)
                .unwrap()
                .iter()
                .find(|view| view.point == JudgmentPoint::SizingAndUsageForecast)
                .unwrap()
                .pending_results,
            0
        );
    }

    #[test]
    fn m5_wp14_worker_huge_reply_malformed() {
        let record = provider_record(1_000);
        let fake = Arc::new(
            FakeJudgmentPort::new(
                "jev",
                record.points.clone(),
                record.qualification.clone(),
                [FakeJudgmentBehaviorKind::HugeReply],
            )
            .with_local_addr(Some("127.0.0.1:43210".to_owned())),
        );
        let mut state = CallGuardState::new();
        let price = jev_price();

        let (call, reply, doctors) = execute_call(
            fake,
            &record,
            "shadow-huge",
            &outbound_body(),
            1,
            Some(&price),
            &mut state,
            now_unix_ms,
        );

        assert_eq!(call.outcome, JudgmentCallOutcomeKind::MalformedReply);
        assert_eq!(reply, JudgmentReply::Unavailable);
        assert_eq!(call.shadow, "shadow-huge");
        assert_eq!(call.provider_id, "jev");
        assert_eq!(call.attempt, 1);
        assert!(doctors.is_empty());
    }
}
