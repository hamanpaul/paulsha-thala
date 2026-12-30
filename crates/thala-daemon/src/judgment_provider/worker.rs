//! M5 shadow worker（規格 §10.5、I-JP2／I-JP10、F-JPV5）。
//!
//! 專用執行緒持有獨立 store 連線，輪詢 facts 並冪等寫入輸入，呼叫期間不持有交易。
//! 呼叫以 `catch_unwind` 與看門狗隔離，覆核回傳紀錄、重算成本並回報 doctor。
//! daemon 啟停接線留給 WP14-29；Core 不參與 shadow 寫入。

use std::collections::{BTreeMap, BTreeSet};
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;

use thala_domain::capability::ShadowInputRecord;
use thala_domain::ids::Seq;
use thala_domain::judgment::{JudgmentPoint, JudgmentReply};
use thala_domain::judgment_provider::{
    outbound_payload_for, provider_call_allowed, recomputed_cost_micros, shadow_result_final,
    JudgmentCallDeferralReason, JudgmentCallOutcomeKind, JudgmentOutboundRecord,
    JudgmentPayloadRefusalReason, JudgmentProviderCallRecord, JudgmentProviderRecord,
    JudgmentProxyRefusalReason, JEV_ENDPOINT_HOST,
};
use thala_domain::measurement::PriceRecord;
use thala_domain::projection::DoctorEntry;
use thala_store::facts;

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
    pending_call_write: Option<PendingCallWrite>,
}

/// A provider reply already received whose durable write must be retried without asking again.
#[derive(Debug, Clone)]
struct PendingCallWrite {
    call: JudgmentProviderCallRecord,
    result: Option<thala_domain::capability::ShadowResultRecord>,
}

/// Runtime inputs are injected so polling and cap behavior can be tested without host state.
pub(crate) struct WorkerEnv {
    pub(crate) now_unix_ms: u64,
    /// provider 呼叫時窗用的真實時鐘（正式路徑 `current_unix_ms`）；測試可注入。
    pub(crate) call_clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    pub(crate) result_deadline_secs: u64,
    pub(crate) prices: Vec<PriceRecord>,
    pub(crate) priced_models: BTreeSet<String>,
    pub(crate) scan_ctx: Arc<Mutex<SecretScanContext>>,
    pub(crate) credential_ok: Arc<dyn Fn() -> bool + Send + Sync>,
    pub(crate) proxy_ok: Arc<dyn Fn() -> bool + Send + Sync>,
}

/// daemon 專用執行緒；doctor 的儲存位置由呼叫端決定。佇列已依編排者裁決取消。
#[allow(dead_code)] // WP14-29 才接 daemon 啟停。
pub(crate) fn spawn_shadow_worker(
    config: &crate::config::DaemonConfig,
    table: ProviderTable,
    mut env: WorkerEnv,
    stop: Arc<AtomicBool>,
    mut doctor_sink: impl FnMut(Vec<DoctorEntry>) + Send + 'static,
) -> std::io::Result<thread::JoinHandle<()>> {
    let path = std::path::PathBuf::from(&config.paths.state_db);
    let poll = Duration::from_secs(config.shadow_poll_secs.max(1));
    // 無已註冊 provider 時仍跑 worker_tick：輸入到期收尾不依賴可呼叫的 provider（§10.3(4)、§10.5(3)）。
    let call_enabled = config.shadow_recording;
    env.result_deadline_secs = config.shadow_result_deadline_secs;
    thread::Builder::new()
        .name("shadow-worker".into())
        .spawn(move || {
            let mut state = WorkerState::default();
            while !stop.load(Ordering::Acquire) {
                let started = std::time::Instant::now();
                // 連線由 worker 每輪自開、輪末釋放：長駐連線會持有 store 的共享維護鎖，擋住備份還原。
                // open 失敗也留待下一輪重試，不讓 worker 結束。
                let mut connection = None;
                let mut doctors = Vec::new();
                if connection.is_none() {
                    match thala_store::connection::open_checked(
                        &path,
                        &crate::cli::current_schema_range(),
                        true,
                    ) {
                        Ok(opened) => connection = Some(opened),
                        Err(_) => doctors.push(worker_doctor(
                            thala_domain::projection::DoctorKind::ShadowWriteFailed,
                            "無法開啟判斷輸入的 store 連線",
                        )),
                    }
                }
                if let Some(connection) = connection.as_ref() {
                    env.now_unix_ms = current_unix_ms();
                    let (inputs, errors) = derive_store_inputs(connection, &env);
                    doctors.extend(errors);
                    if call_enabled {
                        doctors.extend(worker_tick(connection, &table, &inputs, &mut state, &env));
                    } else {
                        // 停用呼叫仍寫輸入，保留 missing 分母，且不檢查憑證／代理。
                        for input in inputs {
                            if thala_store::write::record_shadow_input(connection, &input).is_err()
                            {
                                doctors.push(worker_doctor(
                                    thala_domain::projection::DoctorKind::ShadowWriteFailed,
                                    "無法寫入推導的判斷輸入",
                                ));
                            }
                        }
                    }
                }
                drop(connection);
                doctor_sink(doctors);
                while !stop.load(Ordering::Acquire) && started.elapsed() < poll {
                    thread::sleep(
                        poll.saturating_sub(started.elapsed())
                            .min(Duration::from_millis(50)),
                    );
                }
            }
        })
}

pub(crate) fn current_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// 所有讀取交易在推導／provider 呼叫之前結束。缺 facts 時不猜 actual，下輪重試。
fn derive_store_inputs(
    connection: &rusqlite::Connection,
    env: &WorkerEnv,
) -> (Vec<ShadowInputRecord>, Vec<DoctorEntry>) {
    let mut inputs = Vec::new();
    let mut doctors = Vec::new();
    let mut failed = || {
        doctors.push(worker_doctor(
            thala_domain::projection::DoctorKind::ShadowWriteFailed,
            "無法讀取推導判斷輸入所需的 facts",
        ))
    };
    let qualities = match facts::load_review_quality(connection) {
        Ok(qualities) => qualities,
        Err(_) => {
            failed();
            Vec::new()
        }
    };
    let mut claims = BTreeSet::new();
    match facts::load_open_claims(connection) {
        Ok(open) => claims.extend(open.into_iter().map(|claim| claim.id)),
        Err(_) => failed(),
    }
    match facts::load_terminal_claim_ids(connection) {
        Ok(terminal) => claims.extend(terminal),
        Err(_) => failed(),
    }
    // 價格只取呼叫端提供的同一份已驗證 entries；推導不使用表的描述欄。
    let prices = thala_domain::measurement::PriceTableRecord {
        revision: String::new(),
        effective_date: String::new(),
        currency: "USD".into(),
        entries: env.prices.clone(),
    };
    for id in claims {
        let claim = match facts::load_claim_facts(connection, &id) {
            Ok(claim) => claim,
            Err(_) => {
                failed();
                continue;
            }
        };
        let stamp = (env.now_unix_ms / 1_000, claim.observed_seq);
        for job in &claim.jobs {
            let trace = match facts::load_job_selection_trace(connection, &job.r#ref) {
                Ok(Some(trace)) => trace,
                Ok(None) => continue,
                Err(_) => {
                    failed();
                    continue;
                }
            };
            let usage = match facts::load_job_usage(connection, &job.r#ref) {
                Ok(usage) => usage,
                Err(_) => {
                    failed();
                    continue;
                }
            };
            let actual = usage.as_ref().and_then(|usage| {
                thala_domain::budget::usage_units(
                    thala_domain::budget::BudgetUnitKind::KiloTokens,
                    usage,
                )
            });
            let reserved = job_reserved_tokens(&claim, &job.r#ref);
            inputs.extend(crate::shadow::derive_selection_input(
                job,
                &trace,
                actual.zip(reserved),
                stamp,
            ));
            inputs.extend(crate::shadow::derive_cost_control_input(
                job, &trace, &prices, stamp,
            ));
        }
        let qualities: Vec<_> = qualities
            .iter()
            .filter(|quality| quality.claim == id)
            .cloned()
            .collect();
        inputs.extend(crate::shadow::derive_capability_inputs(
            &qualities,
            &claim.evidence,
            &claim.evidence_seq,
            stamp,
        ));
        // 現有 ClaimFacts 沒有實際修改行數；不得把 touched_paths 或估值當實際 diff。
        inputs.extend(crate::shadow::derive_sizing_input(
            &claim.claim,
            &claim.spec,
            "m5-size-1",
            None,
            None,
            stamp,
        ));
    }
    (inputs, doctors)
}

fn job_reserved_tokens(
    facts: &thala_domain::facts::ClaimFacts,
    job: &thala_domain::job::JobRef,
) -> Option<thala_domain::budget::Units> {
    use thala_domain::budget::{BudgetScope, LedgerKind};
    let bind = facts.ledger.iter().find(|entry| {
        entry.kind == LedgerKind::Bind
            && entry.job.as_ref() == Some(job)
            && facts
                .budgets
                .iter()
                .any(|budget| budget.id == entry.budget && budget.scope == BudgetScope::Api)
    })?;
    facts
        .ledger
        .iter()
        .find(|entry| {
            entry.kind == LedgerKind::Reserve
                && entry.reservation == bind.reservation
                && entry.budget == bind.budget
        })
        .map(|entry| entry.amount)
}

/// Persist this round's fact-derived drafts and process at most one routed input. The Core never
/// opens a shadow transaction; a store failure is reported without affecting dispatch.
pub(crate) fn worker_tick(
    connection: &rusqlite::Connection,
    table: &ProviderTable,
    derived_inputs: &[ShadowInputRecord],
    state: &mut WorkerState,
    env: &WorkerEnv,
) -> Vec<DoctorEntry> {
    let mut doctors = Vec::new();
    // A call that returned but could not be persisted is still an issued attempt. Retry only its
    // write on this round; once it is durable, a later round may process the input again.
    if let Some(pending) = state.pending_call_write.take() {
        if persist_call_write(connection, &pending).is_err() {
            state.pending_call_write = Some(pending);
            doctors.push(worker_doctor(
                thala_domain::projection::DoctorKind::ShadowWriteFailed,
                "無法重試記錄先前的判斷提供者呼叫",
            ));
        }
        return doctors;
    }
    for input in derived_inputs {
        if thala_store::write::record_shadow_input(connection, input).is_err() {
            doctors.push(worker_doctor(
                thala_domain::projection::DoctorKind::ShadowWriteFailed,
                "無法寫入推導的判斷輸入",
            ));
        }
    }
    let mut pending = BTreeMap::new();
    doctors.extend(expire_unrouted_inputs(
        connection,
        table,
        state,
        env,
        &mut pending,
    ));
    // 只有整批呼叫紀錄通過驗證、且不會回寫逾期輸入時才有可重用的版本。
    let checked_version = pending.values().next().map(|(version, _)| *version);
    // 每條路由只回傳最早一筆。選出最小鍵仍會走完全部路由，保留驗證和診斷順序。
    let candidates = table.routes.iter().filter_map(|(&point, provider_id)| {
        // 上次核對之後只有讀取。若另一連線提交過，仍照常重新驗證整批。
        if let Some((version, input)) = pending.remove(&point) {
            if input_version(connection) == Some(version) {
                return Some((input, point, provider_id));
            }
        }
        let mut first = None;
        if facts::visit_unconverged_shadow_inputs_unordered(
            connection,
            provider_id,
            u32::MAX,
            &mut |input| {
                if input.request.point == point && earlier_input(&input, first.as_ref()) {
                    first = Some(input);
                }
            },
        )
        .is_err()
        {
            doctors.push(worker_doctor(
                thala_domain::projection::DoctorKind::JudgmentProviderDegraded,
                "無法讀取未收斂的判斷輸入",
            ));
            return None;
        }
        first.map(|input| (input, point, provider_id))
    });
    let Some((input, point, provider_id)) =
        candidates.min_by_key(|(input, point, provider)| (input.recorded_seq, *point, *provider))
    else {
        return doctors;
    };

    let Ok(matching_calls) = calls_for_input(connection, &input.id, provider_id, checked_version)
    else {
        doctors.push(worker_doctor(
            thala_domain::projection::DoctorKind::JudgmentProviderDegraded,
            "無法讀取判斷提供者呼叫紀錄",
        ));
        return doctors;
    };
    let route = table.route(point);
    let route = match route {
        Ok(_) if state.calls.is_disabled(provider_id) => {
            Err(JudgmentCallDeferralReason::ProviderNotRegistered)
        }
        other => other,
    };
    let route_callable = route.is_ok();
    let (usage_calls, usage_cost) =
        match thala_store::facts::judgment_provider_usage(connection, provider_id, env.now_unix_ms)
        {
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
        // 無可呼叫 provider 時不檢查憑證與代理（兩者只在要連網時才有意義）。
        route_callable && (env.credential_ok)(),
        route_callable && (env.proxy_ok)(),
        &env.priced_models,
        &env.scan_ctx.lock().unwrap_or_else(|e| e.into_inner()),
    );

    match decision {
        WorkerStep::Skip(reason) => {
            state.backoff.record_deferral(&input.id, reason);
        }
        WorkerStep::WriteExpired { deferral } => {
            // 無已註冊 provider 時用佔位身分收尾，輸入不會永久 pending。
            let record = &expiry_record(table, provider_id);
            let now = env.now_unix_ms;
            let mut call =
                terminal_call(record, &input.id, JudgmentCallOutcomeKind::Expired, 0, now);
            call.deferral = Some(deferral);
            let result = unavailable_result(&input.id, record, now / 1_000);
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
            let result = unavailable_result(&input.id, record, now / 1_000);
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
            let Some(port) = table.ports.get(provider_id).cloned() else {
                state
                    .backoff
                    .record_deferral(&input.id, JudgmentCallDeferralReason::ProviderNotRegistered);
                return doctors;
            };
            let Some(record) = table.records.get(provider_id) else {
                state
                    .backoff
                    .record_deferral(&input.id, JudgmentCallDeferralReason::ProviderNotRegistered);
                return doctors;
            };
            // `load_price_state` only supplies entries after verifying the active freeze digest.
            // Require the provider's own row here even when the outbound sizing payload has no
            // model references; otherwise an invalid/empty price state could still reach JEV.
            let Some(price) = env.prices.iter().find(|price| {
                price.agent_model.harness == "jev" && price.agent_model.model == record.model
            }) else {
                let now = env.now_unix_ms;
                let call = terminal_call(
                    record,
                    &input.id,
                    JudgmentCallOutcomeKind::PayloadRefused,
                    0,
                    now,
                );
                let result = unavailable_result(&input.id, record, now / 1_000);
                if thala_store::write::record_judgment_shadow_result(connection, &call, &result)
                    .is_err()
                {
                    doctors.push(worker_doctor(
                        thala_domain::projection::DoctorKind::ShadowWriteFailed,
                        "無法記錄缺少凍結價格的判斷輸入",
                    ));
                } else {
                    doctors.push(worker_doctor(
                        thala_domain::projection::DoctorKind::ShadowPayloadRefused,
                        "判斷提供者缺少有效凍結價格列",
                    ));
                    state.backoff.clear_deferral(&input.id);
                }
                return doctors;
            };
            let (mut call, reply, call_doctors) = execute_call(
                port,
                record,
                &input.id,
                &body,
                attempt,
                Some(price),
                &mut state.calls,
                || (env.call_clock)(),
            );
            doctors.extend(call_doctors);
            match matching_proxy_event(connection, &call) {
                Ok(Some((_, Some(refusal)))) => {
                    call.outcome = JudgmentCallOutcomeKind::ProxyRefused;
                    // The store trigger intentionally allows call.proxy_event only for a passed
                    // endpoint event. Keep refusal evidence in judgment_proxy_events itself.
                    call.proxy_event = None;
                    let peer_unresolved = refusal == JudgmentProxyRefusalReason::PeerUnresolved;
                    let (doctor, _) = state.backoff.record_proxy_refused(
                        &input.id,
                        provider_id,
                        env.now_unix_ms / 1_000,
                        peer_unresolved,
                    );
                    if let Some(doctor) = doctor {
                        doctors.push(doctor);
                    }
                }
                Ok(Some((event_id, None))) if call.outcome == JudgmentCallOutcomeKind::Answer => {
                    call.proxy_event = Some(event_id);
                }
                _ if call.outcome == JudgmentCallOutcomeKind::Answer => {
                    call.outcome = JudgmentCallOutcomeKind::MalformedReply;
                    call.http_status = None;
                    call.proxy_event = None;
                    if call.local_addr.is_some() {
                        doctors.push(doctor(
                            provider_id,
                            "判斷回覆已解析為 Answer，但找不到唯一可用的 proxy 事件（事件缺失、符合事件不唯一或讀取失敗）；已記為 malformed_reply",
                        ));
                    }
                }
                _ => {}
            }
            state.backoff.clear_deferral(&input.id);
            state.backoff.record_failure(
                &input.id,
                provider_id,
                env.now_unix_ms / 1_000,
                call.outcome,
                call.http_status,
            );
            let pending = if current_call_completes_shadow(&call, record) {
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
                PendingCallWrite {
                    call,
                    result: Some(result),
                }
            } else {
                PendingCallWrite { call, result: None }
            };
            if persist_call_write(connection, &pending).is_err() {
                state.pending_call_write = Some(pending);
                doctors.push(worker_doctor(
                    thala_domain::projection::DoctorKind::ShadowWriteFailed,
                    "無法記錄已完成的判斷提供者呼叫",
                ));
            }
        }
    }
    doctors
}

fn persist_call_write(
    connection: &rusqlite::Connection,
    pending: &PendingCallWrite,
) -> Result<(), ()> {
    if let Some(result) = &pending.result {
        thala_store::write::record_judgment_shadow_result(connection, &pending.call, result)
            .map(|_| ())
            .map_err(|_| ())
    } else {
        thala_store::write::record_judgment_provider_call(connection, &pending.call)
            .map(|_| ())
            .map_err(|_| ())
    }
}

/// 到期終態列需要的識別資料：provider 已註冊（含停用）用設定列；未註冊或無路由時用固定佔位。
/// 佔位只填 CHECK 要求的非空欄位（kind 只有 `jev`），不代表任何可呼叫的 provider。
fn expiry_record(table: &ProviderTable, provider_id: &str) -> JudgmentProviderRecord {
    if let Some(record) = table.records.get(provider_id) {
        return record.clone();
    }
    let placeholder = "unregistered".to_owned();
    JudgmentProviderRecord {
        provider_id: provider_id.to_owned(),
        kind: thala_domain::judgment_provider::JudgmentProviderKind::Jev,
        endpoint_url: None,
        model: placeholder.clone(),
        qualification: thala_domain::judgment::QualificationKey {
            model_rev: placeholder.clone(),
            criteria_rev: placeholder.clone(),
            schema_rev: placeholder.clone(),
            domain: placeholder.clone(),
            dataset_rev: placeholder.clone(),
        },
        question_revision: placeholder.clone(),
        credential_file: placeholder,
        points: BTreeSet::new(),
        timeout_ms: 0,
        connect_timeout_ms: 0,
        max_attempts: 1,
        max_calls_per_hour: 0,
        monthly_cost_cap_micros: None,
        per_call_upper_bound_micros: 0,
    }
}

// 與 store 的 ORDER BY recorded_seq, shadow_id 相同。不同路由各自只保留第一筆。
fn earlier_input(input: &ShadowInputRecord, first: Option<&ShadowInputRecord>) -> bool {
    first.map_or(true, |previous| {
        (input.recorded_seq, &input.id) < (previous.recorded_seq, &previous.id)
    })
}

// 到期處理已逐筆驗證所有呼叫。只有查完該組紀錄後版本仍一致，才可重用驗證結果。
// 其他連線提交過、無法判斷版本或索引查詢失敗時，仍逐筆核對全部紀錄。
fn calls_for_input(
    connection: &rusqlite::Connection,
    shadow: &str,
    provider: &str,
    checked_version: Option<i64>,
) -> Result<Vec<JudgmentProviderCallRecord>, thala_store::connection::StoreError> {
    if let Some(version) = checked_version {
        if let Ok(calls) = facts::load_judgment_calls_for_shadow(connection, shadow, provider) {
            if input_version(connection) == Some(version) {
                return Ok(calls);
            }
        }
    }
    let mut matching = Vec::new();
    facts::visit_judgment_provider_calls(connection, &mut |call| {
        if call.shadow == shadow && call.provider_id == provider {
            matching.push(call);
        }
    })?;
    Ok(matching)
}

// 同一輪核對無路由輸入、等待代理事件時，兩次查詢之間都只讀取資料。
// data_version 僅能在同一連線、沒有自身寫入時偵測其他連線的提交。
fn input_version(connection: &rusqlite::Connection) -> Option<i64> {
    connection
        .pragma_query_value(Some(rusqlite::MAIN_DB), "data_version", |r| r.get(0))
        .ok()
}

// 從第一輪的查詢擷取版本。若沒有讀取交易、可讀未提交資料、
// 暫存物件可能遮蔽主表或另有附加資料庫，保留第二次核對。
fn initial_version(connection: &rusqlite::Connection) -> Option<i64> {
    if connection.transaction_state(Some(rusqlite::MAIN_DB)).ok()?
        != rusqlite::TransactionState::Read
        || !thala_store::connection::main_reads_are_isolated(connection).ok()?
    {
        return None;
    }
    input_version(connection)
}

/// `shadow_routes` 沒有路由的決策點：輸入永遠不會被呼叫，只在逾 deadline 時以 Expired 收尾
/// （deferral＝`Disabled`），讓 T4 的 `pending_results` 歸零。未逾期者不動。
fn expire_unrouted_inputs(
    connection: &rusqlite::Connection,
    table: &ProviderTable,
    state: &mut WorkerState,
    env: &WorkerEnv,
    routes: &mut BTreeMap<JudgmentPoint, (i64, ShadowInputRecord)>,
) -> Vec<DoctorEntry> {
    let mut doctors = Vec::new();
    let now = env.now_unix_ms;
    let read_error = || {
        worker_doctor(
            thala_domain::projection::DoctorKind::JudgmentProviderDegraded,
            "無法讀取未收斂的判斷輸入",
        )
    };
    let mut initial = None;
    let mut checked = 0_u64;
    let mut inputs = Vec::new();
    if facts::visit_unconverged_shadow_inputs_unordered(
        connection,
        UNROUTED_PROVIDER_ID,
        u32::MAX,
        &mut |input| {
            // 小批次直接核對兩次，省去查詢連線狀態的成本。
            checked += 1;
            if checked == 32 {
                initial = initial_version(connection);
            }
            if !table.routes.contains_key(&input.request.point)
                && (now / 1_000).saturating_sub(input.recorded_unix) >= env.result_deadline_secs
            {
                inputs.push((input.recorded_seq, input.id, false));
            }
        },
    )
    .is_err()
    {
        return vec![read_error()];
    }

    // 路由移除後，已由其他 provider 收斂的輸入仍不能再標記為逾期。
    // 每輪只保留交集，沒有候選輸入時仍讀完所有 provider 以檢查損壞。
    let Ok(mut provider_ids) = facts::load_judgment_provider_ids(connection) else {
        return vec![worker_doctor(
            thala_domain::projection::DoctorKind::JudgmentProviderDegraded,
            "無法讀取判斷提供者呼叫紀錄",
        )];
    };
    provider_ids.insert(UNROUTED_PROVIDER_ID.to_owned());
    provider_ids.extend(table.records.keys().cloned());
    // 沒有須寫回的逾期輸入才可重用。此處與派送各自按 provider 核對同一份清單。
    let reuse = initial.filter(|_| inputs.is_empty() && !table.routes.is_empty());
    // 只標記可能到期的項目，不必為每個 provider 建立所有未收斂識別碼的集合。
    inputs.sort_unstable_by(|a, b| a.1.cmp(&b.1));
    for provider_id in provider_ids {
        if provider_id == UNROUTED_PROVIDER_ID
            && initial.is_some_and(|v| input_version(connection) == Some(v))
        {
            continue;
        }
        if facts::visit_unconverged_shadow_inputs_unordered(
            connection,
            &provider_id,
            u32::MAX,
            &mut |input| {
                if !inputs.is_empty() {
                    if let Ok(i) = inputs.binary_search_by(|(_, id, _)| id.cmp(&input.id)) {
                        inputs[i].2 = true;
                    }
                } else if let Some(version) = reuse {
                    let point = input.request.point;
                    if table.routes.get(&point) == Some(&provider_id)
                        && earlier_input(&input, routes.get(&point).map(|(_, seen)| seen))
                    {
                        routes.insert(point, (version, input));
                    }
                }
            },
        )
        .is_err()
        {
            routes.clear();
            return vec![read_error()];
        }
        inputs.retain_mut(|(_, _, pending)| std::mem::take(pending));
    }
    let record = expiry_record(table, UNROUTED_PROVIDER_ID);
    inputs.sort_unstable();
    for (_, id, _) in inputs {
        let mut call = terminal_call(&record, &id, JudgmentCallOutcomeKind::Expired, 0, now);
        call.deferral = Some(JudgmentCallDeferralReason::Disabled);
        let result = unavailable_result(&id, &record, now / 1_000);
        if thala_store::write::record_judgment_shadow_result(connection, &call, &result).is_err() {
            doctors.push(worker_doctor(
                thala_domain::projection::DoctorKind::ShadowWriteFailed,
                "無法記錄已逾期的判斷輸入",
            ));
        } else {
            state.backoff.clear_deferral(&id);
        }
    }
    doctors
}

/// 無路由輸入的終態列所用的 provider_id（佔位，不是設定列）。
const UNROUTED_PROVIDER_ID: &str = "unrouted";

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

/// A not-yet-persisted call has no durable sequence ordering; decide convergence from that call.
fn current_call_completes_shadow(
    call: &JudgmentProviderCallRecord,
    record: &JudgmentProviderRecord,
) -> bool {
    matches!(
        call.outcome,
        JudgmentCallOutcomeKind::Answer
            | JudgmentCallOutcomeKind::NotQualified
            | JudgmentCallOutcomeKind::Unavailable
            | JudgmentCallOutcomeKind::PayloadRefused
            | JudgmentCallOutcomeKind::Expired
    ) || call.attempt >= record.max_attempts
}

fn unavailable_result(
    shadow: &str,
    record: &JudgmentProviderRecord,
    evaluated_unix: u64,
) -> thala_domain::capability::ShadowResultRecord {
    thala_domain::capability::ShadowResultRecord {
        shadow: shadow.to_owned(),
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
) -> Result<Option<(String, Option<JudgmentProxyRefusalReason>)>, ()> {
    let Some(local_addr) = call.local_addr.as_deref() else {
        return Ok(None);
    };
    let low = call.started_unix_ms.min(call.finished_unix_ms);
    let high = call.started_unix_ms.max(call.finished_unix_ms);
    // curl can return an Answer before the pipe reader commits the closed connection's event.
    // PeerUnresolved spends at least 30 ms rereading /proc before curl sees the close; preserve
    // its existing 1 s allowance. Calls without local_addr return above without waiting.
    // Use Instant so synthetic/fake calls with an injected, frozen clock still stop waiting.
    let peer_lookup_window = call.outcome == JudgmentCallOutcomeKind::TransportError
        && call.finished_unix_ms.saturating_sub(call.started_unix_ms) >= 20;
    let deadline = std::time::Instant::now()
        + if call.outcome == JudgmentCallOutcomeKind::Answer {
            Duration::from_secs(2)
        } else if peer_lookup_window {
            Duration::from_secs(1)
        } else {
            Duration::ZERO
        };
    // 等待期間只有其他連線能提交事件。版本未變時，沿用上一輪的「無符合」。
    // 有多筆符合時仍核對其餘所有列，讓損壞的紀錄優先回報錯誤。
    let mut checked = None;
    loop {
        if !checked.is_some_and(|v| input_version(connection) == Some(v)) {
            let mut found = None;
            let mut ambiguous = false;
            let mut count = 0_u64;
            checked = None;
            facts::visit_judgment_proxy_events_unordered(connection, &mut |event| {
                count += 1;
                if count == 32
                    && (call.outcome == JudgmentCallOutcomeKind::Answer || peer_lookup_window)
                {
                    checked = initial_version(connection);
                }
                if event.peer_addr == local_addr
                    && event.opened_unix_ms <= high.saturating_add(1_000)
                    && event.closed_unix_ms >= low.saturating_sub(1_000)
                {
                    if found.is_some() {
                        ambiguous = true;
                    } else {
                        found = Some((event.event_id, event.refusal));
                    }
                }
            })
            .map_err(|_| ())?;
            if ambiguous {
                return Ok(None);
            }
            if found.is_some() {
                return Ok(found);
            }
        }
        if std::time::Instant::now() >= deadline {
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(10));
    }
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
    let earliest = started_ms.min(finished_ms).saturating_sub(1_000);
    let latest = started_ms.max(finished_ms).saturating_add(1_000);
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
    #[test]
    fn m5_wp14_worker_thread_stops_and_survives_errors() {
        use std::collections::BTreeMap;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::Instant;
        for shadow_recording in [false, true] {
            let dir = tempfile::tempdir_in(".").unwrap();
            let path = dir.path().join("state.db");
            let connection = thala_store::connection::open_path(&path).unwrap();
            let facts = thala_testkit::builders::ClaimFactsBuilder::development_m3()
                .accepted_candidate("tree-shadow-thread", "base")
                .build();
            thala_testkit::builders::write_claim_facts_fixture(&connection, &facts).unwrap();
            let job = &facts.jobs[0];
            let other = thala_domain::authorization::AgentModel {
                harness: "pi".into(),
                model: "other".into(),
            };
            let trace = thala_domain::resource::FallbackTrace {
                candidates: vec![job.agent_model.clone(), other.clone()],
                excluded: vec![],
                reason: None,
                skipped: vec![],
                selected: Some(job.agent_model.clone()),
                entered_api: true,
                api_budget_remaining: Some(thala_domain::budget::Units(100)),
                api_estimate: Some(thala_domain::budget::Units(2)),
                refusal: None,
                tier: None,
                quota_gate_notes: Vec::new(),
                scheduling: None,
            };
            connection
                .execute(
                    "INSERT INTO job_selection_traces(job_id,attempt,trace_json) VALUES (?1,?2,?3)",
                    rusqlite::params![
                        job.r#ref.job.as_ref(),
                        job.r#ref.attempt,
                        serde_json::to_string(&trace).unwrap()
                    ],
                )
                .unwrap();
            let prices = [job.agent_model.clone(), other]
                .into_iter()
                .map(|agent_model| PriceRecord {
                    agent_model,
                    input_micros_per_mtok: 1,
                    output_micros_per_mtok: 1,
                    cache_read_micros_per_mtok: 0,
                    cache_write_micros_per_mtok: 0,
                    per_request_micros: Some(1),
                })
                .collect();
            // 第一輪後破壞讀取 facts；錯誤回報後修復，確認下一輪繼續。
            let mut config: crate::config::DaemonConfig = serde_json::from_value(serde_json::json!({
            "paths": crate::config::runtime_paths_from(dir.path(), dir.path()),
            "repo_dir": "repo", "harness_tables": [], "persona_uids": {},
            "core_uid": [23004,23004], "same_uid_execution_enabled": false,
            "discovery_concurrency": 1, "launch_quota_max_age_secs": 3600,
            "job_timeout_secs": {}, "gate_timeout_secs": 1, "straggler_grace_secs": 1,
            "kill_grace_secs": 1, "retention_secs": 1, "tick_interval_ms": 10,
            "worktree_capacity": 1, "job_git_identity": ["Test","test@example.invalid"],
            "powershell_bin": "pwsh", "inherited_env": {}, "toolchain_executables": {},
            "deployment": "local", "shadow_poll_secs": 1, "shadow_recording": shadow_recording
        }))
        .unwrap();
            config.paths.state_db = path.to_string_lossy().into_owned();
            let stop = Arc::new(AtomicBool::new(false));
            let (sender, receiver) = std::sync::mpsc::channel();
            // 第三輪的 doctor_sink（一輪的最後一步）等測試設好停止旗標才返回。
            let (release, released) = std::sync::mpsc::channel::<()>();
            let env = WorkerEnv {
                now_unix_ms: 0,
                call_clock: Arc::new(super::current_unix_ms),
                result_deadline_secs: 3600,
                prices,
                priced_models: BTreeSet::new(),
                scan_ctx: std::sync::Arc::new(std::sync::Mutex::new(scan_context())),
                credential_ok: Arc::new(|| panic!("停用記錄仍呼叫 provider")),
                proxy_ok: Arc::new(|| panic!("停用記錄仍檢查代理")),
            };
            let mut rounds = 0;
            let mut record = provider_record(1_000);
            record.points = BTreeSet::from([JudgmentPoint::CostControlOptionEvaluation]);
            let fake = Arc::new(crate::judgment_provider::fake::FakeJudgmentPort::new(
                "jev",
                record.points.clone(),
                record.qualification.clone(),
                [],
            ));
            // false + 已註冊、true + 未註冊，兩條停用路徑都必須繼續記錄分母。
            let table = crate::judgment_provider::ProviderTable::for_test(
                if shadow_recording {
                    vec![]
                } else {
                    vec![(Arc::clone(&fake) as Arc<dyn JudgmentProviderPort>, record)]
                },
                BTreeMap::from([(JudgmentPoint::CostControlOptionEvaluation, "jev".into())]),
            );
            // 測試自己的連線由本執行緒持有最後一個參照：它是這個 DB 的最後一條連線，關閉時 SQLite 會做
            // WAL checkpoint 與 fsync（負載下可達數秒）；若整條連線移進 doctor_sink，這份拆除成本就落在
            // worker 執行緒結束時，被算進下方的停止時間。
            let connection = Arc::new(std::sync::Mutex::new(connection));
            let sink_connection = Arc::clone(&connection);
            let handle = super::spawn_shadow_worker(
                &config,
                table,
                env,
                Arc::clone(&stop),
                move |doctors| {
                    {
                        let connection = sink_connection.lock().unwrap();
                        if rounds == 0 {
                            connection
                                .execute_batch("ALTER TABLE review_quality RENAME TO saved_quality")
                                .unwrap();
                        } else if rounds == 1 {
                            connection
                                .execute_batch("ALTER TABLE saved_quality RENAME TO review_quality")
                                .unwrap();
                        }
                        // 即使停用呼叫也寫輸入；多輪重播不重複寫入。
                        assert_eq!(
                            thala_store::facts::load_shadow_inputs(&connection)
                                .unwrap()
                                .len(),
                            1
                        );
                        assert!(
                            thala_store::facts::load_judgment_provider_calls(&connection)
                                .unwrap()
                                .is_empty()
                        );
                    }
                    rounds += 1;
                    sender.send(doctors).unwrap();
                    if rounds == 3 {
                        let _ = released.recv_timeout(Duration::from_secs(30));
                    }
                },
            )
            .unwrap();
            // workspace 並行測試時開庫與 facts fixture 載入可能超過兩秒；
            // 這不是停止延遲，停止本身仍在下方嚴格驗兩秒。
            let first = receiver.recv_timeout(Duration::from_secs(30)).unwrap();
            assert!(first.is_empty(), "{first:?}");
            let second = receiver.recv_timeout(Duration::from_secs(30)).unwrap();
            assert!(second
                .iter()
                .any(|entry| entry.kind == DoctorKind::ShadowWriteFailed));
            let third = receiver.recv_timeout(Duration::from_secs(30)).unwrap();
            assert!(third.is_empty(), "{third:?}");
            // §10.5 第 3 點對停止只要求未收斂者留在 DB、重啟續做，沒有停止延遲；worker 的停止是協作式
            // 的：旗標在輪間等待時與下一輪開始前檢查，進行中的一輪（開庫、推導、寫入，本測試沒有
            // provider 呼叫）不會被打斷。負載下一輪可能比 `shadow_poll_secs` 還久，旗標若在下一輪剛開始
            // 時才設，兩秒量到的是那一輪的 store 工作而不是停止本身；所以旗標在第三輪的 doctor_sink
            // （一輪的最後一步）返回前設好，兩秒只量「這輪結束後不再開新輪並結束」。
            let started = Instant::now();
            stop.store(true, Ordering::Release);
            release.send(()).unwrap();
            while !handle.is_finished() && started.elapsed() < Duration::from_secs(2) {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(handle.is_finished(), "停止旗標後兩秒內應結束");
            handle.join().unwrap();
            assert_eq!(fake.call_count(), 0);
        }
    }

    use std::collections::{BTreeMap, BTreeSet};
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
        JudgmentProviderRecord, JudgmentProxyEventRecord, JEV_ENDPOINT_HOST,
    };
    use thala_domain::measurement::PriceRecord;
    use thala_domain::projection::{DoctorEntry, DoctorKind};
    use thala_domain::spec::{JevTypedFields, SizingInputs};

    use crate::judgment_provider::fake::{
        FakeJudgmentBehaviorKind, FakeJudgmentPort, FakeJudgmentRecordFieldKind,
    };
    use crate::judgment_provider::{outbound_secret_scan, JudgmentProviderPort, ProviderTable};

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
        record.max_attempts = 3;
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
            call_clock: Arc::new(move || now),
            result_deadline_secs: 10_000,
            prices: vec![jev_price()],
            priced_models: priced,
            scan_ctx: std::sync::Arc::new(std::sync::Mutex::new(scan)),
            credential_ok: Arc::new(|| true),
            proxy_ok: Arc::new(|| true),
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
    fn m5_jpv16_retry_answer_converges_before_attempt_limit() {
        use std::collections::BTreeMap;

        use crate::judgment_provider::fake::{FakeJudgmentBehaviorKind, FakeJudgmentPort};
        use crate::judgment_provider::ProviderTable;
        use thala_domain::judgment_provider::JudgmentProxyEventRecord;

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
        record.max_attempts = 3;
        let mut prior_call = super::terminal_call(
            &record,
            &input.id,
            JudgmentCallOutcomeKind::RateLimited,
            1,
            now,
        );
        prior_call.http_status = Some(429);
        thala_store::write::record_judgment_provider_call(&connection, &prior_call)
            .expect("seed rate-limited attempt");

        let reply = JudgmentReply::Answer {
            value: serde_json::json!({"size": 1}),
            qualification: record.qualification.clone(),
        };
        let fake = Arc::new(
            FakeJudgmentPort::new(
                "jev",
                record.points.clone(),
                record.qualification.clone(),
                [FakeJudgmentBehaviorKind::Reply {
                    reply,
                    outcome: JudgmentCallOutcomeKind::Answer,
                    http_status: Some(200),
                    input_tokens: None,
                    output_tokens: None,
                }],
            )
            .with_local_addr(Some("127.0.0.1:43210".to_owned())),
        );
        let table = ProviderTable::for_test(
            vec![(fake.clone() as Arc<dyn JudgmentProviderPort>, record)],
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
        let env = WorkerEnv {
            now_unix_ms: now,
            call_clock: Arc::new(move || now),
            result_deadline_secs: 10_000,
            prices: vec![jev_price()],
            priced_models: priced_models(),
            scan_ctx: std::sync::Arc::new(std::sync::Mutex::new(scan_context())),
            credential_ok: Arc::new(|| true),
            proxy_ok: Arc::new(|| true),
        };

        assert!(
            worker_tick(&connection, &table, &[], &mut WorkerState::default(), &env).is_empty()
        );

        let calls = thala_store::facts::load_judgment_provider_calls(&connection).unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!((calls[0].attempt, calls[1].attempt), (1, 2));
        assert_eq!(calls[0].outcome, JudgmentCallOutcomeKind::RateLimited);
        assert_eq!(calls[1].outcome, JudgmentCallOutcomeKind::Answer);
        let sizing = thala_store::facts::load_shadow_audit(&connection)
            .unwrap()
            .into_iter()
            .find(|view| view.point == JudgmentPoint::SizingAndUsageForecast)
            .unwrap();
        assert_eq!(sizing.pending_results, 0);
        assert_eq!(sizing.results_recorded, 1);
        assert_eq!(fake.call_count(), 1);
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
            call_clock: Arc::new(move || now),
            result_deadline_secs: 10_000,
            prices: vec![price],
            priced_models: priced,
            scan_ctx: std::sync::Arc::new(std::sync::Mutex::new(scan)),
            credential_ok: Arc::new(|| true),
            proxy_ok: Arc::new(|| true),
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
            call_clock: Arc::new(move || now),
            result_deadline_secs: 10_000,
            prices: vec![jev_price()],
            priced_models: priced,
            scan_ctx: std::sync::Arc::new(std::sync::Mutex::new(scan)),
            credential_ok: Arc::new(|| true),
            proxy_ok: Arc::new(|| true),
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

    /// 到期收尾測試共用：記一筆已逾期的 sizing 輸入，回傳其 id。
    fn record_expired_sizing_input(
        connection: &rusqlite::Connection,
        facts: &thala_domain::facts::ClaimFacts,
        now_ms: u64,
    ) -> String {
        let mut input = sizing_input(now_ms / 1_000 - 20_000);
        input.claim = facts.claim.id.clone();
        input.request.claim = Some(facts.claim.id.clone());
        input.request_digest = Digest::of(&input.request);
        thala_store::write::record_shadow_input(connection, &input)
            .expect("write input")
            .expect("new input")
            .id
    }

    fn assert_expired_and_converged(connection: &rusqlite::Connection, shadow: &str) {
        let calls = thala_store::facts::load_judgment_provider_calls(connection).unwrap();
        let call = calls
            .iter()
            .find(|call| call.shadow == shadow)
            .expect("到期列");
        assert_eq!(call.outcome, JudgmentCallOutcomeKind::Expired);
        assert_eq!(call.attempt, 0);
        assert!(call.deferral.is_some());
        let sizing = thala_store::facts::load_shadow_audit(connection)
            .unwrap()
            .into_iter()
            .find(|view| view.point == JudgmentPoint::SizingAndUsageForecast)
            .unwrap();
        assert_eq!(sizing.pending_results, 0);
        assert_eq!(
            sizing
                .missing_results
                .get(&JudgmentCallOutcomeKind::Expired),
            Some(&1)
        );
    }

    /// astra#2：無路由、路由指向未註冊列、單列停用三種情況，逾 deadline 的輸入都以 Expired 收斂。
    #[test]
    fn m5_wp14_worker_expires_without_callable_provider() {
        let record = provider_record(1_000);
        let routed = BTreeMap::from([(JudgmentPoint::SizingAndUsageForecast, "jev".to_owned())]);
        let cases: Vec<(&str, ProviderTable, JudgmentCallDeferralReason)> = vec![
            (
                "空路由",
                empty_table(),
                JudgmentCallDeferralReason::Disabled,
            ),
            (
                "全表未註冊",
                ProviderTable::for_test(vec![], routed.clone()),
                JudgmentCallDeferralReason::ProviderNotRegistered,
            ),
            (
                "單列停用",
                {
                    let fake = Arc::new(FakeJudgmentPort::new(
                        "jev",
                        record.points.clone(),
                        record.qualification.clone(),
                        [],
                    ));
                    let mut table = ProviderTable::for_test(
                        vec![(fake as Arc<dyn JudgmentProviderPort>, record.clone())],
                        routed.clone(),
                    );
                    table.disable("jev");
                    table
                },
                JudgmentCallDeferralReason::ProviderNotRegistered,
            ),
        ];
        for (name, table, _expected) in cases {
            let (_dir, connection, facts) = worker_store();
            let now = now_unix_ms();
            let shadow = record_expired_sizing_input(&connection, &facts, now);
            let env = worker_env(now, BTreeSet::new(), scan_context());
            let mut state = WorkerState::default();
            let doctors = worker_tick(&connection, &table, &[], &mut state, &env);
            assert!(doctors.is_empty(), "{name}: {doctors:?}");
            assert_expired_and_converged(&connection, &shadow);
            // 再跑一輪不得重複寫列。
            assert!(worker_tick(&connection, &table, &[], &mut state, &env).is_empty());
            assert_eq!(
                store_count(&connection, "judgment_provider_calls"),
                1,
                "{name}"
            );
        }
    }

    /// A result recorded by a provider remains converged after its route is removed.
    /// Unrouted expiry must not count it again as missing, even across repeated polls.
    #[test]
    fn m5_wp14_worker_unrouted_expiry_skips_input_converged_by_any_provider() {
        let (_dir, connection, facts) = worker_store();
        let now = now_unix_ms();
        let mut input = sizing_input(now / 1_000);
        input.claim = facts.claim.id.clone();
        input.request.claim = Some(facts.claim.id.clone());
        input.request_digest = Digest::of(&input.request);
        let shadow = thala_store::write::record_shadow_input(&connection, &input)
            .unwrap()
            .unwrap()
            .id;

        let record = provider_record(1_000);
        let fake = Arc::new(FakeJudgmentPort::new(
            "jev",
            record.points.clone(),
            record.qualification.clone(),
            [FakeJudgmentBehaviorKind::Outcome(
                JudgmentCallOutcomeKind::Unavailable,
            )],
        ));
        let routed_table = provider_table(fake, record);
        let env = worker_env(now, BTreeSet::new(), scan_context());
        let mut state = WorkerState::default();
        assert!(worker_tick(&connection, &routed_table, &[], &mut state, &env).is_empty());

        let audit_before = thala_store::facts::load_shadow_audit(&connection).unwrap();
        let sizing_before = audit_before
            .iter()
            .find(|view| view.point == JudgmentPoint::SizingAndUsageForecast)
            .unwrap();
        assert_eq!(sizing_before.inputs_recorded, 1);
        assert_eq!(sizing_before.results_recorded, 1);
        assert_eq!(sizing_before.unavailable, 1);
        let calls_before = store_count(&connection, "judgment_provider_calls");
        let results_before = store_count(&connection, "judgment_shadow_results");

        let mut expired_env = worker_env(now + 20_000, BTreeSet::new(), scan_context());
        expired_env.result_deadline_secs = 10;
        let unrouted_table = empty_table();
        for _ in 0..2 {
            assert!(
                worker_tick(&connection, &unrouted_table, &[], &mut state, &expired_env).is_empty()
            );
        }

        assert_eq!(
            store_count(&connection, "judgment_provider_calls"),
            calls_before
        );
        assert_eq!(
            store_count(&connection, "judgment_shadow_results"),
            results_before
        );
        let audit_after = thala_store::facts::load_shadow_audit(&connection).unwrap();
        let sizing_after = audit_after
            .iter()
            .find(|view| view.point == JudgmentPoint::SizingAndUsageForecast)
            .unwrap();
        assert_eq!(sizing_after.inputs_recorded, 1);
        assert_eq!(sizing_after.results_recorded, 1);
        assert_eq!(sizing_after.unavailable, 1);
        assert_eq!(
            sizing_after.missing_results,
            BTreeMap::from([(JudgmentCallOutcomeKind::Unavailable, 1)])
        );
        assert_eq!(sizing_after.pending_results, 0);
        assert!(
            thala_store::facts::load_judgment_provider_calls(&connection)
                .unwrap()
                .iter()
                .all(|call| call.shadow == shadow)
        );
    }

    #[test]
    fn later_invalid_input_or_unrelated_call_prevents_provider_dispatch() {
        for invalid_input in [true, false] {
            let (_dir, connection, facts) = worker_store();
            let id =
                record_sizing_input(&connection, &facts, 0, serde_json::json!({"size":1}), None);
            if invalid_input {
                connection.execute(
                    "INSERT INTO judgment_shadow_inputs(shadow_id, claim_id, point, request_json,
                         request_digest, actual_json, feature_schema_revision, recorded_unix, recorded_seq)
                     SELECT 'broken', claim_id, point, '{}', lower(hex(zeroblob(32))), actual_json,
                         feature_schema_revision, recorded_unix, recorded_seq + 1
                     FROM judgment_shadow_inputs WHERE shadow_id = ?1",
                    [&id],
                ).unwrap();
                let first =
                    thala_store::facts::load_unconverged_shadow_inputs(&connection, "jev", 1)
                        .unwrap();
                assert_eq!(first[0].id, id);
                assert!(
                    thala_store::facts::load_unconverged_shadow_inputs(&connection, "jev", 2)
                        .is_err()
                );
            } else {
                // 即使與本輪路由無關，負序號仍必須使整批呼叫紀錄讀取失敗。
                connection.execute(
                    "INSERT INTO judgment_provider_calls(call_id, provider_id, provider_kind, shadow_id,
                         attempt, outcome, started_unix_ms, finished_unix_ms, endpoint_host, model,
                         cost_micros, cost_estimated, recorded_seq)
                     VALUES('broken','other','jev',?1,1,'unavailable',1,1,?2,'model',0,0,-1)",
                    rusqlite::params![id, JEV_ENDPOINT_HOST],
                ).unwrap();
            }
            let record = provider_record(1_000);
            let fake = Arc::new(FakeJudgmentPort::new(
                "jev",
                record.points.clone(),
                record.qualification.clone(),
                [],
            ));
            let table = provider_table(Arc::clone(&fake), record);
            let env = worker_env(now_unix_ms(), BTreeSet::new(), scan_context());
            let doctors = worker_tick(&connection, &table, &[], &mut WorkerState::default(), &env);
            // 逾期檢查與派工各自回報，不能使用已讀到的前綴。
            assert_eq!(doctors.len(), 2, "{doctors:?}");
            assert!(doctors
                .iter()
                .all(|entry| entry.kind == DoctorKind::JudgmentProviderDegraded));
            assert_eq!(fake.call_count(), 0);
            assert_eq!(store_count(&connection, "judgment_shadow_results"), 0);
        }
    }

    /// 未逾期且無路由的輸入維持 pending，不得提早收尾；也不得擋住同時存在的已路由輸入。
    #[test]
    fn m5_wp14_worker_unrouted_input_not_expired_early_and_does_not_block_routed() {
        let (_dir, connection, facts) = worker_store();
        let now = now_unix_ms();
        // 較舊但尚未逾期的無路由輸入（點為 CostControlOptionEvaluation）。
        let mut unrouted = sizing_input(now / 1_000 - 100);
        unrouted.claim = facts.claim.id.clone();
        unrouted.request.point = JudgmentPoint::CostControlOptionEvaluation;
        unrouted.request.claim = Some(facts.claim.id.clone());
        unrouted.request_digest = Digest::of(&unrouted.request);
        thala_store::write::record_shadow_input(&connection, &unrouted)
            .unwrap()
            .unwrap();
        let routed_id =
            record_sizing_input(&connection, &facts, 0, serde_json::json!({"size": 1}), None);
        let fake = Arc::new(FakeJudgmentPort::new(
            "jev",
            provider_record(1_000).points,
            provider_record(1_000).qualification,
            [FakeJudgmentBehaviorKind::Outcome(
                JudgmentCallOutcomeKind::Unavailable,
            )],
        ));
        let table = provider_table(Arc::clone(&fake), provider_record(1_000));
        let env = worker_env(now, BTreeSet::new(), scan_context());
        let mut state = WorkerState::default();
        assert!(worker_tick(&connection, &table, &[], &mut state, &env).is_empty());
        assert_eq!(fake.call_count(), 1, "已路由輸入不得被較舊的無路由輸入擋住");
        let calls = thala_store::facts::load_judgment_provider_calls(&connection).unwrap();
        assert!(calls.iter().all(|call| call.shadow == routed_id));
        assert_eq!(store_count(&connection, "judgment_shadow_results"), 1);
    }

    /// A stale, partially removed route must not consume the per-provider LIMIT before the
    /// worker filters by the point currently routed to that provider.
    #[test]
    fn m5_wp14_worker_interleaved_points_skip_cancelled_route_before_provider_selection() {
        use std::collections::{BTreeMap, BTreeSet};
        use std::sync::Arc;

        use thala_domain::digest::Digest;
        use thala_domain::ids::Seq;
        use thala_domain::judgment::{JudgmentInput, JudgmentPoint, JudgmentRequest};
        use thala_domain::judgment_provider::JudgmentCallOutcomeKind;
        use thala_domain::persona::Persona;

        let (_dir, connection, facts) = worker_store();
        let now = now_unix_ms();
        let insert = |id: &str, point: JudgmentPoint| {
            let request = JudgmentRequest {
                point,
                claim: Some(facts.claim.id.clone()),
                input: match point {
                    JudgmentPoint::AgentModelSelection => JudgmentInput::AgentSelection {
                        persona: Persona::Builder,
                        eligible: Vec::new(),
                    },
                    _ => JudgmentInput::Opaque(serde_json::json!({})),
                },
            };
            let input = thala_domain::capability::ShadowInputRecord {
                id: id.to_owned(),
                claim: facts.claim.id.clone(),
                job: None,
                request_digest: Digest::of(&request),
                request,
                actual: serde_json::json!({"value": id}),
                feature_schema_revision: "f1".into(),
                recorded_unix: now / 1_000,
                recorded_seq: Seq(0),
            };
            thala_store::write::record_shadow_input(&connection, &input)
                .unwrap()
                .unwrap()
        };

        // The oldest point is routed to provider-a and a cancelled point remains between it and
        // provider-b's input. Once provider-a converges, neither older row may consume provider-b's
        // LIMIT before the worker filters the point.
        let first_target =
            record_sizing_input(&connection, &facts, 0, serde_json::json!({"size": 1}), None);
        let cancelled = insert("cancelled-route", JudgmentPoint::ModelCapabilityEvidence);
        let target = insert("selection-target", JudgmentPoint::AgentModelSelection);

        let mut first_record = provider_record(1_000);
        first_record.provider_id = "provider-a".into();
        first_record.points = BTreeSet::from([JudgmentPoint::SizingAndUsageForecast]);
        let first = Arc::new(FakeJudgmentPort::new(
            "provider-a",
            first_record.points.clone(),
            first_record.qualification.clone(),
            [FakeJudgmentBehaviorKind::Outcome(
                JudgmentCallOutcomeKind::Unavailable,
            )],
        ));
        let mut second_record = provider_record(1_000);
        second_record.provider_id = "provider-b".into();
        second_record.points = BTreeSet::from([JudgmentPoint::AgentModelSelection]);
        let second = Arc::new(FakeJudgmentPort::new(
            "provider-b",
            second_record.points.clone(),
            second_record.qualification.clone(),
            [FakeJudgmentBehaviorKind::Outcome(
                JudgmentCallOutcomeKind::Unavailable,
            )],
        ));
        let table = ProviderTable::for_test(
            vec![
                (first.clone() as Arc<dyn JudgmentProviderPort>, first_record),
                (
                    second.clone() as Arc<dyn JudgmentProviderPort>,
                    second_record,
                ),
            ],
            BTreeMap::from([
                (JudgmentPoint::SizingAndUsageForecast, "provider-a".into()),
                (JudgmentPoint::AgentModelSelection, "provider-b".into()),
                // ModelCapabilityEvidence is intentionally absent after a partial route cancel.
            ]),
        );
        let env = worker_env(now, BTreeSet::new(), scan_context());
        let mut state = WorkerState::default();

        let doctors = worker_tick(&connection, &table, &[], &mut state, &env);
        assert!(doctors.is_empty(), "{doctors:?}");
        assert_eq!(
            first.call_count(),
            1,
            "provider-a's oldest input runs first"
        );
        assert_eq!(second.call_count(), 0);

        let doctors = worker_tick(&connection, &table, &[], &mut state, &env);
        assert!(doctors.is_empty(), "{doctors:?}");

        assert_eq!(
            second.call_count(),
            1,
            "provider-b must skip the older cancelled point"
        );
        let calls = thala_store::facts::load_judgment_provider_calls(&connection).unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].provider_id, "provider-a");
        assert_eq!(calls[0].shadow, first_target);
        assert_eq!(calls[1].provider_id, "provider-b");
        assert_eq!(calls[1].shadow, target.id);
        assert_ne!(calls[1].shadow, cancelled.id);
        let results: Vec<String> = connection
            .prepare("SELECT shadow_id FROM judgment_shadow_results ORDER BY shadow_id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(results.len(), 2);
        assert!(results.contains(&first_target));
        assert!(results.contains(&target.id));
    }

    /// 正式 worker 執行緒：沒有任何已註冊 provider 時也要跑到期掃描。
    #[test]
    fn m5_wp14_worker_thread_expires_with_empty_provider_table() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = tempfile::tempdir_in(".").unwrap();
        let path = dir.path().join("state.db");
        let connection = thala_store::connection::open_path(&path).unwrap();
        let facts = thala_testkit::builders::ClaimFactsBuilder::development_m3().build();
        thala_testkit::builders::write_claim_facts_fixture(&connection, &facts).unwrap();
        let now = now_unix_ms();
        let shadow = record_expired_sizing_input(&connection, &facts, now);
        let mut config: crate::config::DaemonConfig = serde_json::from_value(serde_json::json!({
            "paths": crate::config::runtime_paths_from(dir.path(), dir.path()),
            "repo_dir": "repo", "harness_tables": [], "persona_uids": {},
            "core_uid": [23004,23004], "same_uid_execution_enabled": false,
            "discovery_concurrency": 1, "launch_quota_max_age_secs": 3600,
            "job_timeout_secs": {}, "gate_timeout_secs": 1, "straggler_grace_secs": 1,
            "kill_grace_secs": 1, "retention_secs": 1, "tick_interval_ms": 10,
            "worktree_capacity": 1, "job_git_identity": ["Test","test@example.invalid"],
            "powershell_bin": "pwsh", "inherited_env": {}, "toolchain_executables": {},
            "deployment": "local", "shadow_poll_secs": 1, "shadow_recording": true,
            "shadow_result_deadline_secs": 3600
        }))
        .unwrap();
        config.paths.state_db = path.to_string_lossy().into_owned();
        let env = worker_env(now, BTreeSet::new(), scan_context());
        let stop = Arc::new(AtomicBool::new(false));
        let handle =
            super::spawn_shadow_worker(&config, empty_table(), env, Arc::clone(&stop), |_| {})
                .unwrap();
        let started = Instant::now();
        let mut done = false;
        while started.elapsed() < Duration::from_secs(30) {
            if store_count(&connection, "judgment_shadow_results") == 1 {
                done = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        stop.store(true, Ordering::Release);
        handle.join().unwrap();
        assert!(done, "空 provider 表的 worker 仍須使到期輸入收斂");
        assert_expired_and_converged(&connection, &shadow);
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

    fn worker_store() -> (
        tempfile::TempDir,
        thala_store::connection::StoreConnectionReceipt,
        thala_domain::facts::ClaimFacts,
    ) {
        let dir = tempfile::tempdir_in(".").expect("temp store directory");
        let connection = crate::migrated_store::open(&dir.path().join("state.db"));
        let facts = thala_testkit::builders::ClaimFactsBuilder::development_m3().build();
        thala_testkit::builders::write_claim_facts_fixture(&connection, &facts)
            .expect("write claim facts");
        (dir, connection, facts)
    }

    fn record_sizing_input(
        connection: &rusqlite::Connection,
        facts: &thala_domain::facts::ClaimFacts,
        index: usize,
        actual: serde_json::Value,
        model: Option<&str>,
    ) -> String {
        let now = now_unix_ms() / 1_000;
        let mut input = sizing_input(now);
        input.claim = facts.claim.id.clone();
        input.request.claim = Some(facts.claim.id.clone());
        if let JudgmentInput::Sizing(fields) = &mut input.request.input {
            let sizing = fields.sizing_inputs.as_mut().expect("sizing inputs");
            sizing.criteria_count = u32::try_from(index + 1).unwrap();
            sizing.touched_areas = vec!["/claim/private/source".into(), "src/private.rs".into()];
            fields.uncertainty = Some("free-form uncertainty sentinel".into());
            fields.candidate_context = Some("free-form candidate context".into());
            if let Some(model) = model {
                fields.agent_model_context.push(AgentModel {
                    harness: "pi".into(),
                    model: model.into(),
                });
            }
        }
        input.actual = actual;
        input.request_digest = Digest::of(&input.request);
        thala_store::write::record_shadow_input(connection, &input)
            .expect("record shadow input")
            .expect("unique shadow input")
            .id
    }

    fn worker_env(
        now_ms: u64,
        priced_models: BTreeSet<String>,
        scan_ctx: super::super::scan::SecretScanContext,
    ) -> WorkerEnv {
        WorkerEnv {
            now_unix_ms: now_ms,
            call_clock: Arc::new(move || now_ms),
            result_deadline_secs: 10_000,
            prices: vec![jev_price()],
            priced_models,
            scan_ctx: std::sync::Arc::new(std::sync::Mutex::new(scan_ctx)),
            credential_ok: Arc::new(|| true),
            proxy_ok: Arc::new(|| true),
        }
    }

    fn provider_table(
        fake: Arc<FakeJudgmentPort>,
        mut record: JudgmentProviderRecord,
    ) -> ProviderTable {
        record.max_attempts = 1;
        ProviderTable::for_test(
            vec![(fake as Arc<dyn JudgmentProviderPort>, record)],
            BTreeMap::from([(JudgmentPoint::SizingAndUsageForecast, "jev".into())]),
        )
    }

    fn store_count(connection: &rusqlite::Connection, table: &str) -> i64 {
        connection
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .expect("count authority rows")
    }

    /// 推導模式 fixture：一個 Terminal job 加上選擇軌跡與價格，worker 能自 store facts 推導輸入。
    fn derive_fixture() -> (
        tempfile::TempDir,
        thala_store::connection::StoreConnectionReceipt,
        WorkerEnv,
    ) {
        let dir = tempfile::tempdir_in(".").expect("temp store directory");
        let connection = crate::migrated_store::open(&dir.path().join("state.db"));
        let facts = thala_testkit::builders::ClaimFactsBuilder::development_m3()
            .accepted_candidate("tree-shadow-derive", "base")
            .build();
        thala_testkit::builders::write_claim_facts_fixture(&connection, &facts).unwrap();
        let job = &facts.jobs[0];
        let other = AgentModel {
            harness: "pi".into(),
            model: "other".into(),
        };
        let trace = thala_domain::resource::FallbackTrace {
            candidates: vec![job.agent_model.clone(), other.clone()],
            excluded: vec![],
            reason: None,
            skipped: vec![],
            selected: Some(job.agent_model.clone()),
            entered_api: true,
            api_budget_remaining: Some(thala_domain::budget::Units(100)),
            api_estimate: Some(thala_domain::budget::Units(2)),
            refusal: None,
            tier: None,
            quota_gate_notes: Vec::new(),
            scheduling: None,
        };
        connection
            .execute(
                "INSERT INTO job_selection_traces(job_id,attempt,trace_json) VALUES (?1,?2,?3)",
                rusqlite::params![
                    job.r#ref.job.as_ref(),
                    job.r#ref.attempt,
                    serde_json::to_string(&trace).unwrap()
                ],
            )
            .unwrap();
        let prices = [job.agent_model.clone(), other]
            .into_iter()
            .map(|agent_model| PriceRecord {
                agent_model,
                input_micros_per_mtok: 1,
                output_micros_per_mtok: 1,
                cache_read_micros_per_mtok: 0,
                cache_write_micros_per_mtok: 0,
                per_request_micros: Some(1),
            })
            .collect();
        let mut env = worker_env(now_unix_ms(), BTreeSet::new(), scan_context());
        env.prices = prices;
        (dir, connection, env)
    }

    fn empty_table() -> ProviderTable {
        ProviderTable::for_test(vec![], BTreeMap::new())
    }

    /// Core 原始碼（測試區塊之外）不得有任何 shadow 寫入或 worker 佇列：F-SHD2、F-JPV15 的
    /// 「Core 不開 shadow 交易、不入隊」。Core 只保留 WP7 預留的空掛點。
    fn assert_core_never_writes_shadow() {
        let core = include_str!("../core_loop.rs");
        let production = core.split("#[cfg(test)]").next().unwrap();
        for forbidden in [
            "record_shadow_input",
            "judgment_shadow_inputs",
            "record_judgment_shadow_result",
            "record_judgment_provider_call",
            "spawn_shadow_worker",
        ] {
            assert!(
                !production.contains(forbidden),
                "Core 不得含 {forbidden}（shadow 寫入只在 worker）"
            );
        }
    }

    /// F-JPV15：worker 從 store facts 推導輸入並冪等寫入；重複推導、重啟後重推都不新增列。
    #[test]
    fn m5_jpv15_shadow_input_queued_off_core_thread() {
        let (_dir, connection, env) = derive_fixture();
        let table = empty_table();
        assert_core_never_writes_shadow();

        let (derived, errors) = super::derive_store_inputs(&connection, &env);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(!derived.is_empty(), "facts 應推導出至少一筆輸入");
        let mut state = WorkerState::default();
        assert!(worker_tick(&connection, &table, &derived, &mut state, &env).is_empty());
        let first = thala_store::facts::load_shadow_inputs(&connection).unwrap();
        assert_eq!(first.len(), derived.len(), "每筆推導輸入恰好落一列");
        assert!(first
            .iter()
            .any(|row| row.request.point == JudgmentPoint::CostControlOptionEvaluation));

        // 同一 request 重複推導（時間與序號戳記不同）→ 唯一索引合併，不新增列。
        let mut later = worker_env(env.now_unix_ms + 60_000, BTreeSet::new(), scan_context());
        later.prices = env.prices.clone();
        let (again, errors) = super::derive_store_inputs(&connection, &later);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            again
                .iter()
                .map(|row| row.request_digest)
                .collect::<Vec<_>>(),
            derived
                .iter()
                .map(|row| row.request_digest)
                .collect::<Vec<_>>()
        );
        worker_tick(&connection, &table, &again, &mut state, &later);
        assert_eq!(
            thala_store::facts::load_shadow_inputs(&connection)
                .unwrap()
                .len(),
            first.len()
        );

        // 重建 worker 實例（模擬 daemon 重啟）：記憶體狀態全丟，依持久 facts 重推，列數不變。
        let mut restarted = WorkerState::default();
        let (rederived, errors) = super::derive_store_inputs(&connection, &later);
        assert!(errors.is_empty(), "{errors:?}");
        worker_tick(&connection, &table, &rederived, &mut restarted, &later);
        let after = thala_store::facts::load_shadow_inputs(&connection).unwrap();
        assert_eq!(after.len(), first.len());
        assert_eq!(
            after.iter().map(|row| &row.id).collect::<Vec<_>>(),
            first.iter().map(|row| &row.id).collect::<Vec<_>>(),
            "重推不改寫既有列"
        );
        let audit = thala_store::facts::load_shadow_audit(&connection).unwrap();
        assert!(audit.iter().all(|view| view.inputs_dropped == 0));
    }

    /// F-SHD2：worker 寫入失敗只回報 doctor 與 `missing_inputs`，不丟失計數；Core 不碰 shadow 表。
    #[test]
    fn x8_shadow_write_failure_never_blocks_dispatch() {
        let (_dir, connection, env) = derive_fixture();
        let table = empty_table();
        assert_core_never_writes_shadow();
        let (derived, errors) = super::derive_store_inputs(&connection, &env);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(!derived.is_empty());
        let audit_before = thala_store::facts::load_shadow_audit(&connection).unwrap();
        let missing = |audit: &[thala_domain::capability::ShadowAuditView]| -> Vec<u32> {
            audit.iter().map(|view| view.missing_inputs).collect()
        };

        // 注入 worker 寫入錯誤：shadow 輸入表拒絕任何 INSERT。
        connection
            .execute_batch(
                "CREATE TRIGGER zz_inject_shadow_failure BEFORE INSERT ON judgment_shadow_inputs
                 BEGIN SELECT RAISE(ABORT, 'injected shadow write failure'); END;",
            )
            .unwrap();
        let mut state = WorkerState::default();
        let doctors = worker_tick(&connection, &table, &derived, &mut state, &env);
        assert!(
            doctors
                .iter()
                .any(|entry| entry.kind == DoctorKind::ShadowWriteFailed),
            "{doctors:?}"
        );
        assert_eq!(store_count(&connection, "judgment_shadow_inputs"), 0);
        let audit_failed = thala_store::facts::load_shadow_audit(&connection).unwrap();
        assert_eq!(
            missing(&audit_failed),
            missing(&audit_before),
            "寫入失敗不改變事實數，缺少的輸入仍由 missing_inputs 揭露"
        );
        assert!(
            audit_failed.iter().any(|view| view.missing_inputs > 0),
            "失敗後 missing_inputs 必須反映缺少的輸入"
        );
        assert!(audit_failed.iter().all(|view| view.inputs_dropped == 0));

        // 故障排除後下一輪補寫，missing_inputs 隨之收斂；全程沒有任何 provider 呼叫或 Core 介入。
        connection
            .execute_batch("DROP TRIGGER zz_inject_shadow_failure")
            .unwrap();
        let doctors = worker_tick(&connection, &table, &derived, &mut state, &env);
        assert!(doctors.is_empty(), "{doctors:?}");
        let audit_after = thala_store::facts::load_shadow_audit(&connection).unwrap();
        assert_eq!(
            store_count(&connection, "judgment_shadow_inputs"),
            i64::try_from(derived.len()).unwrap(),
            "故障排除後下一輪補寫全部推導輸入"
        );
        assert!(audit_after
            .iter()
            .zip(&audit_failed)
            .all(
                |(after, failed)| after.missing_inputs <= failed.missing_inputs
                    && after.inputs_recorded >= failed.inputs_recorded
            ),);
        assert!(audit_after.iter().all(|view| view.inputs_dropped == 0));
    }

    #[test]
    fn x8_shadow_results_never_touch_judgements_or_decisions() {
        let (_dir, connection, facts) = worker_store();
        let call_time = now_unix_ms();
        let answer = JudgmentReply::Answer {
            value: serde_json::json!({"value": "provider-disagrees", "agrees": true}),
            qualification: qualification(),
        };
        let outcomes = [
            FakeJudgmentBehaviorKind::Reply {
                reply: answer,
                outcome: JudgmentCallOutcomeKind::Answer,
                http_status: Some(200),
                input_tokens: None,
                output_tokens: None,
            },
            FakeJudgmentBehaviorKind::Outcome(JudgmentCallOutcomeKind::NotQualified),
            FakeJudgmentBehaviorKind::Outcome(JudgmentCallOutcomeKind::Unavailable),
            FakeJudgmentBehaviorKind::Outcome(JudgmentCallOutcomeKind::Timeout),
            FakeJudgmentBehaviorKind::Outcome(JudgmentCallOutcomeKind::TransportError),
            FakeJudgmentBehaviorKind::Outcome(JudgmentCallOutcomeKind::HttpError),
            FakeJudgmentBehaviorKind::Outcome(JudgmentCallOutcomeKind::RateLimited),
            FakeJudgmentBehaviorKind::Outcome(JudgmentCallOutcomeKind::MalformedReply),
            FakeJudgmentBehaviorKind::Outcome(JudgmentCallOutcomeKind::ProxyRefused),
        ];
        let mut ids = Vec::new();
        for index in 0..100 {
            ids.push(record_sizing_input(
                &connection,
                &facts,
                index,
                serde_json::json!({"actual": index}),
                None,
            ));
        }
        let before = [
            store_count(&connection, "judgements"),
            store_count(&connection, "decisions"),
            store_count(&connection, "authorization"),
        ];
        let behaviors = (0..100).map(|index| {
            if index == 0 {
                outcomes[0].clone()
            } else {
                outcomes[1 + (index - 1) % (outcomes.len() - 1)].clone()
            }
        });
        let fake = Arc::new(
            FakeJudgmentPort::new(
                "jev",
                BTreeSet::from([JudgmentPoint::SizingAndUsageForecast]),
                qualification(),
                behaviors,
            )
            .with_local_addr(Some("127.0.0.1:43210".into())),
        );
        thala_store::write::record_judgment_proxy_event(
            &connection,
            &JudgmentProxyEventRecord {
                event_id: String::new(),
                peer_addr: "127.0.0.1:43210".into(),
                peer_uid: Some(23_013),
                target: Some("api.typesafe.ai:443".into()),
                refusal: None,
                upstream_local_addr: Some("127.0.0.1:39443".into()),
                upstream_remote_addr: Some("93.184.216.34:443".into()),
                // 代理事件時窗涵蓋整個測試（主機高負載時，建立 100 筆輸入可能就超過 1 秒）。
                opened_unix_ms: call_time.saturating_sub(60_000),
                closed_unix_ms: call_time.saturating_add(600_000),
                bytes_up: 1,
                bytes_down: 1,
                recorded_seq: Seq(0),
            },
        )
        .expect("record fake proxy event");
        let table = provider_table(fake.clone(), provider_record(1_000));
        let mut env = worker_env(call_time, BTreeSet::new(), scan_context());
        // fake provider 的呼叫時刻取牆鐘，worker 的呼叫時鐘也必須是牆鐘：凍結時鐘時，只要測試準備超過
        // 1 秒（call_timestamps_are_valid 的容許度），第一筆 Answer 就會被判 MalformedReply。牆鐘回跳由上面
        // 加寬的代理事件時窗吸收。
        env.call_clock = Arc::new(now_unix_ms);
        let mut state = WorkerState::default();
        for _ in 0..100 {
            worker_tick(&connection, &table, &[], &mut state, &env);
        }
        assert_eq!(fake.call_count(), 100);
        assert_eq!(
            thala_store::facts::load_shadow_inputs(&connection)
                .unwrap()
                .len(),
            100
        );
        assert_eq!(
            thala_store::facts::load_judgment_provider_calls(&connection)
                .unwrap()
                .len(),
            100
        );
        assert_eq!(store_count(&connection, "judgment_shadow_results"), 100);
        assert_eq!(
            before,
            [
                store_count(&connection, "judgements"),
                store_count(&connection, "decisions"),
                store_count(&connection, "authorization"),
            ],
            "shadow worker must not mutate judgment or authorization authority"
        );
        let worker_source = include_str!("worker.rs");
        let production = worker_source
            .split("#[cfg(test)]\nmod tests")
            .next()
            .unwrap();
        let writes: BTreeSet<&str> = production
            .lines()
            .filter_map(|line| {
                line.split_once("thala_store::write::")
                    .map(|(_, tail)| tail)
            })
            .map(|tail| {
                tail.split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
                    .next()
                    .unwrap()
            })
            .collect();
        assert!(writes.is_subset(&BTreeSet::from([
            "record_shadow_input",
            "record_judgment_proxy_event",
            "record_judgment_provider_call",
            "record_judgment_shadow_result",
        ])));

        let (agrees,): (Option<bool>,) = connection
            .query_row(
                "SELECT agrees FROM judgment_shadow_results WHERE shadow_id = ?1",
                [&ids[0]],
                |row| Ok((row.get(0)?,)),
            )
            .expect("load Thala agreement");
        assert_eq!(agrees, Some(false));
    }

    #[test]
    fn x8_shadow_agreement_computed_by_thala_ignores_provider_claims() {
        let (_dir, connection, facts) = worker_store();
        let input_id = record_sizing_input(
            &connection,
            &facts,
            0,
            serde_json::json!({"actual": "the-actual-answer"}),
            None,
        );
        let now = now_unix_ms();
        let fake = Arc::new(
            FakeJudgmentPort::new(
                "jev",
                BTreeSet::from([JudgmentPoint::SizingAndUsageForecast]),
                qualification(),
                [FakeJudgmentBehaviorKind::Reply {
                    reply: JudgmentReply::Answer {
                        value: serde_json::json!({"answer": "different", "agrees": true}),
                        qualification: qualification(),
                    },
                    outcome: JudgmentCallOutcomeKind::Answer,
                    http_status: Some(200),
                    input_tokens: None,
                    output_tokens: None,
                }],
            )
            .with_local_addr(Some("127.0.0.1:43210".into())),
        );
        thala_store::write::record_judgment_proxy_event(
            &connection,
            &JudgmentProxyEventRecord {
                event_id: String::new(),
                peer_addr: "127.0.0.1:43210".into(),
                peer_uid: Some(23_013),
                target: Some("api.typesafe.ai:443".into()),
                refusal: None,
                upstream_local_addr: Some("127.0.0.1:39443".into()),
                upstream_remote_addr: Some("93.184.216.34:443".into()),
                opened_unix_ms: now.saturating_sub(1_000),
                closed_unix_ms: now.saturating_add(60_000),
                bytes_up: 1,
                bytes_down: 1,
                recorded_seq: Seq(0),
            },
        )
        .expect("record fake proxy event");
        let table = provider_table(fake, provider_record(1_000));
        let env = worker_env(now, BTreeSet::new(), scan_context());
        assert!(
            worker_tick(&connection, &table, &[], &mut WorkerState::default(), &env).is_empty()
        );
        let (agrees,): (Option<bool>,) = connection
            .query_row(
                "SELECT agrees FROM judgment_shadow_results WHERE shadow_id = ?1",
                [&input_id],
                |row| Ok((row.get(0)?,)),
            )
            .expect("load result");
        assert_eq!(agrees, Some(false));
        assert_eq!(store_count(&connection, "judgements"), 0);
        assert_eq!(store_count(&connection, "decisions"), 0);
    }

    fn r103_answer_port(local_addr: Option<String>) -> Arc<FakeJudgmentPort> {
        Arc::new(
            FakeJudgmentPort::new(
                "jev",
                BTreeSet::from([JudgmentPoint::SizingAndUsageForecast]),
                qualification(),
                [FakeJudgmentBehaviorKind::Reply {
                    reply: JudgmentReply::Answer {
                        value: serde_json::json!({"size": 1}),
                        qualification: qualification(),
                    },
                    outcome: JudgmentCallOutcomeKind::Answer,
                    http_status: Some(200),
                    input_tokens: Some(449),
                    output_tokens: Some(36),
                }],
            )
            .with_local_addr(local_addr),
        )
    }

    fn r103_proxy_event(now: u64) -> JudgmentProxyEventRecord {
        JudgmentProxyEventRecord {
            event_id: String::new(),
            peer_addr: "127.0.0.1:43210".into(),
            peer_uid: Some(23_013),
            target: Some("api.typesafe.ai:443".into()),
            refusal: None,
            upstream_local_addr: Some("127.0.0.1:39443".into()),
            upstream_remote_addr: Some("203.0.113.5:443".into()),
            opened_unix_ms: now,
            closed_unix_ms: now,
            bytes_up: 1,
            bytes_down: 1,
            recorded_seq: Seq(0),
        }
    }

    #[test]
    fn proxy_lookup_rechecks_events_committed_between_polls() {
        use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
        let (dir, connection, _) = worker_store();
        connection.execute_batch(
            "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i + 1 FROM n WHERE i < 40)
             INSERT INTO judgment_proxy_events(event_id,peer_addr,refusal,opened_unix_ms,closed_unix_ms,recorded_seq)
             SELECT 'other-' || i,'127.0.0.1:9999','peer_unresolved',1,2,i FROM n",
        ).unwrap();
        let mut call = super::empty_call_record(&provider_record(1_000), "pending", 1, 5000);
        call.local_addr = Some("127.0.0.1:43210".into());
        call.outcome = JudgmentCallOutcomeKind::Answer;
        let writer = thala_store::connection::open_path(&dir.path().join("state.db")).unwrap();
        let (ready, wait) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            thala_store::write::record_judgment_proxy_event(&writer, &r103_proxy_event(5000))
                .unwrap()
        });
        // 等到第一輪掃描已取得讀取交易才寫入，避免時間差左右測試結果。
        let mut once = Some(ready);
        connection.authorizer(Some(move |ctx: AuthContext<'_>| {
            if matches!(
                ctx.action,
                AuthAction::Pragma {
                    pragma_name: "data_version",
                    ..
                }
            ) {
                if let Some(tx) = once.take() {
                    tx.send(()).unwrap();
                }
            }
            Authorization::Allow
        }));
        let result = super::matching_proxy_event(&connection, &call);
        let written = handle.join().unwrap();
        assert_eq!(result, Ok(Some((written.event_id, None))));
    }

    #[test]
    fn proxy_lookup_preserves_window_ambiguity_and_late_errors() {
        let (_dir, connection, _) = worker_store();
        let mut call = super::empty_call_record(&provider_record(1_000), "pending", 1, 5_000);
        call.local_addr = Some("127.0.0.1:43210".into());
        call.finished_unix_ms = 4_000;
        let record = |now| {
            thala_store::write::record_judgment_proxy_event(&connection, &r103_proxy_event(now))
                .unwrap()
        };
        record(2_999);
        record(6_001);
        assert_eq!(super::matching_proxy_event(&connection, &call), Ok(None));
        let first = record(3_000);
        assert_eq!(
            super::matching_proxy_event(&connection, &call),
            Ok(Some((first.event_id, None)))
        );
        record(6_000);
        assert_eq!(super::matching_proxy_event(&connection, &call), Ok(None));
        connection.execute(
            "INSERT INTO judgment_proxy_events(event_id,peer_addr,peer_uid,refusal,opened_unix_ms,closed_unix_ms,recorded_seq)
             VALUES('broken','127.0.0.1:9999',4294967296,'peer_unresolved',1,2,?1)",
            [i64::MAX],
        ).unwrap();
        assert!(thala_store::facts::load_judgment_proxy_events(&connection).is_err());
        assert_eq!(super::matching_proxy_event(&connection, &call), Err(()));
    }

    #[test]
    fn r103_answer_waits_for_proxy_event_written_after_call_returns() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::mpsc;

        let (dir, connection, facts) = worker_store();
        record_sizing_input(&connection, &facts, 0, serde_json::json!({"size": 1}), None);
        let path = dir.path().join("state.db");
        let (ready_tx, ready_rx) = mpsc::channel();
        let (returned_tx, returned_rx) = mpsc::channel();
        let writer = std::thread::spawn(move || {
            let connection = thala_store::connection::open_path(&path).unwrap();
            ready_tx.send(()).unwrap();
            let now = returned_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            std::thread::sleep(Duration::from_millis(100));
            thala_store::write::record_judgment_proxy_event(&connection, &r103_proxy_event(now))
                .unwrap()
        });
        ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let now = now_unix_ms();
        let fake = r103_answer_port(Some("127.0.0.1:43210".into()));
        let table = provider_table(fake.clone(), provider_record(1_000));
        let mut env = worker_env(now, BTreeSet::new(), scan_context());
        let clock_reads = AtomicUsize::new(0);
        // execute_call 第二次讀時鐘是在收到 provider 回覆後；事件必定更晚才提交。
        // 時鐘固定不前進，等待仍必須以 Instant 有界結束。
        env.call_clock = Arc::new(move || {
            if clock_reads.fetch_add(1, Ordering::SeqCst) == 1 {
                returned_tx.send(now).unwrap();
            }
            now
        });
        let doctors = worker_tick(&connection, &table, &[], &mut WorkerState::default(), &env);
        let event = writer.join().unwrap();
        let calls = thala_store::facts::load_judgment_provider_calls(&connection).unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].outcome, JudgmentCallOutcomeKind::Answer);
        assert_eq!(
            calls[0].proxy_event.as_deref(),
            Some(event.event_id.as_str())
        );
        assert_eq!(calls[0].http_status, Some(200));
        assert!(event.recorded_seq < calls[0].recorded_seq);
        assert_eq!(fake.call_count(), 1);
        assert!(doctors.is_empty(), "{doctors:?}");
    }

    #[test]
    fn r103_answer_proxy_evidence_remains_fail_closed() {
        use thala_domain::judgment_provider::JudgmentProxyRefusalReason;

        for case in ["missing", "no_local_addr", "refused", "ambiguous"] {
            let (_dir, connection, facts) = worker_store();
            record_sizing_input(&connection, &facts, 0, serde_json::json!({"size": 1}), None);
            let now = now_unix_ms();
            let mut event = r103_proxy_event(now);
            if case == "refused" {
                event.refusal = Some(JudgmentProxyRefusalReason::PeerUnresolved);
                event.target = None;
                event.upstream_local_addr = None;
                event.upstream_remote_addr = None;
                event.bytes_up = 0;
                event.bytes_down = 0;
            }
            if matches!(case, "refused" | "ambiguous") {
                thala_store::write::record_judgment_proxy_event(&connection, &event).unwrap();
            }
            if case == "ambiguous" {
                thala_store::write::record_judgment_proxy_event(&connection, &event).unwrap();
            }
            let local_addr = (case != "no_local_addr").then(|| "127.0.0.1:43210".into());
            let fake = r103_answer_port(local_addr);
            let table = provider_table(fake.clone(), provider_record(1_000));
            // 固定的注入時鐘不能讓缺失事件的輪詢永久等待。
            let env = worker_env(now, BTreeSet::new(), scan_context());
            let started = Instant::now();
            let doctors = worker_tick(&connection, &table, &[], &mut WorkerState::default(), &env);
            let elapsed = started.elapsed();
            let calls = thala_store::facts::load_judgment_provider_calls(&connection).unwrap();
            assert_eq!(calls.len(), 1, "{case}");
            let expected = if case == "refused" {
                JudgmentCallOutcomeKind::ProxyRefused
            } else {
                JudgmentCallOutcomeKind::MalformedReply
            };
            assert_eq!(calls[0].outcome, expected, "{case}");
            assert!(calls[0].proxy_event.is_none(), "{case}");
            assert_eq!(fake.call_count(), 1);
            if case != "refused" {
                if case != "no_local_addr" {
                    assert!(calls[0].http_status.is_none(), "{case}");
                    assert!(
                        doctors.iter().any(|entry| {
                            entry.kind == DoctorKind::JudgmentProviderDegraded
                                && entry.detail.contains("找不到唯一可用的 proxy 事件")
                        }),
                        "{case}: {doctors:?}"
                    );
                } else {
                    assert!(doctors.is_empty(), "{doctors:?}");
                }
            }
            if case == "missing" {
                assert!(elapsed >= Duration::from_secs(2), "{elapsed:?}");
                assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
            } else {
                assert!(elapsed < Duration::from_secs(1), "{case}: {elapsed:?}");
            }
        }
    }

    /// 回傳 Answer 的 fake 與其代理事件；供呼叫時窗測試共用。
    fn answer_fixture(
        connection: &rusqlite::Connection,
        now: u64,
    ) -> (Arc<FakeJudgmentPort>, ProviderTable) {
        let fake = Arc::new(
            FakeJudgmentPort::new(
                "jev",
                BTreeSet::from([JudgmentPoint::SizingAndUsageForecast]),
                qualification(),
                [FakeJudgmentBehaviorKind::Reply {
                    reply: JudgmentReply::Answer {
                        value: serde_json::json!({"answer": "different"}),
                        qualification: qualification(),
                    },
                    outcome: JudgmentCallOutcomeKind::Answer,
                    http_status: Some(200),
                    input_tokens: None,
                    output_tokens: None,
                }],
            )
            .with_local_addr(Some("127.0.0.1:43210".into())),
        );
        thala_store::write::record_judgment_proxy_event(
            connection,
            &JudgmentProxyEventRecord {
                event_id: String::new(),
                peer_addr: "127.0.0.1:43210".into(),
                peer_uid: Some(23_013),
                target: Some("api.typesafe.ai:443".into()),
                refusal: None,
                upstream_local_addr: Some("127.0.0.1:39443".into()),
                upstream_remote_addr: Some("93.184.216.34:443".into()),
                opened_unix_ms: now.saturating_sub(5_000),
                closed_unix_ms: now.saturating_add(60_000),
                bytes_up: 1,
                bytes_down: 1,
                recorded_seq: Seq(0),
            },
        )
        .expect("record fake proxy event");
        let table = provider_table(fake.clone(), provider_record(1_000));
        (fake, table)
    }

    fn shadow_outcome_and_agrees(
        connection: &rusqlite::Connection,
        input_id: &str,
    ) -> (String, Option<bool>) {
        let outcome: String = connection
            .query_row(
                "SELECT outcome FROM judgment_provider_calls WHERE shadow_id = ?1",
                [input_id],
                |row| row.get(0),
            )
            .expect("load call");
        let (agrees,): (Option<bool>,) = connection
            .query_row(
                "SELECT agrees FROM judgment_shadow_results WHERE shadow_id = ?1",
                [input_id],
                |row| Ok((row.get(0)?,)),
            )
            .expect("load result");
        (outcome, agrees)
    }

    /// 呼叫已回覆但寫庫失敗時，下一輪只重試寫入，不得再次呼叫 provider。
    #[test]
    fn m5_wp14_worker_retries_failed_call_write_without_resending() {
        use std::collections::BTreeSet;

        let (_dir, connection, facts) = worker_store();
        let input_id = record_sizing_input(
            &connection,
            &facts,
            0,
            serde_json::json!({"actual": "the-actual-answer"}),
            None,
        );
        let now = now_unix_ms();
        let (fake, table) = answer_fixture(&connection, now);
        let env = worker_env(now, BTreeSet::new(), scan_context());
        let mut state = WorkerState::default();
        connection
            .execute_batch(
                "CREATE TRIGGER zz_inject_judgment_call_write_failure
                 BEFORE INSERT ON judgment_provider_calls
                 BEGIN SELECT RAISE(ABORT, 'injected call write failure'); END;",
            )
            .unwrap();

        let doctors = worker_tick(&connection, &table, &[], &mut state, &env);
        assert!(doctors
            .iter()
            .any(|entry| entry.kind == DoctorKind::ShadowWriteFailed));
        assert_eq!(fake.call_count(), 1, "provider 已回覆一次");
        assert_eq!(store_count(&connection, "judgment_provider_calls"), 0);
        assert_eq!(store_count(&connection, "judgment_shadow_results"), 0);

        connection
            .execute_batch("DROP TRIGGER zz_inject_judgment_call_write_failure")
            .unwrap();
        let doctors = worker_tick(&connection, &table, &[], &mut state, &env);
        assert!(
            doctors.is_empty(),
            "pending write should now persist: {doctors:?}"
        );
        assert_eq!(fake.call_count(), 1, "重試只寫庫，不能重送 provider 呼叫");
        assert_eq!(store_count(&connection, "judgment_provider_calls"), 1);
        assert_eq!(store_count(&connection, "judgment_shadow_results"), 1);
        assert_eq!(
            shadow_outcome_and_agrees(&connection, &input_id).0,
            "answer"
        );

        // 後續輪次看到已收斂結果，也不再發送同一輸入。
        assert!(worker_tick(&connection, &table, &[], &mut state, &env).is_empty());
        assert_eq!(fake.call_count(), 1);
        assert_eq!(store_count(&connection, "judgment_provider_calls"), 1);
    }

    #[test]
    fn m5_wp14_call_window_uses_real_clock_under_slow_prepare() {
        let (_dir, connection, facts) = worker_store();
        let input_id = record_sizing_input(
            &connection,
            &facts,
            0,
            serde_json::json!({"actual": "the-actual-answer"}),
            None,
        );
        let real_now = now_unix_ms();
        let (_fake, table) = answer_fixture(&connection, real_now);
        // 輪首 now 已落後 1100 ms（準備階段慢）；呼叫時窗必須取真實時鐘。
        let mut env = worker_env(real_now - 1_100, BTreeSet::new(), scan_context());
        env.call_clock = Arc::new(now_unix_ms);
        assert!(
            worker_tick(&connection, &table, &[], &mut WorkerState::default(), &env).is_empty()
        );
        assert_eq!(
            shadow_outcome_and_agrees(&connection, &input_id),
            ("answer".to_owned(), Some(false))
        );
    }

    #[test]
    fn m5_wp14_call_window_tolerates_clock_step_back() {
        let (_dir, connection, facts) = worker_store();
        let input_id = record_sizing_input(
            &connection,
            &facts,
            0,
            serde_json::json!({"actual": "the-actual-answer"}),
            None,
        );
        let real_now = now_unix_ms();
        let (_fake, table) = answer_fixture(&connection, real_now);
        let mut env = worker_env(real_now, BTreeSet::new(), scan_context());
        // 第一次（started）取真實時間，之後（finished）時鐘回調 2 秒。
        let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
        env.call_clock = Arc::new(move || {
            if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                now_unix_ms()
            } else {
                now_unix_ms().saturating_sub(2_000)
            }
        });
        assert!(
            worker_tick(&connection, &table, &[], &mut WorkerState::default(), &env).is_empty()
        );
        assert_eq!(
            shadow_outcome_and_agrees(&connection, &input_id),
            ("answer".to_owned(), Some(false))
        );
    }

    #[test]
    fn m5_jpv14_outbound_payload_whitelist_and_secret_scan() {
        let (_dir, connection, facts) = worker_store();
        let safe_id = record_sizing_input(
            &connection,
            &facts,
            0,
            serde_json::json!({"finding": "private finding text"}),
            Some("jev-latest"),
        );
        let now = now_unix_ms();
        let fake = Arc::new(FakeJudgmentPort::new(
            "jev",
            BTreeSet::from([JudgmentPoint::SizingAndUsageForecast]),
            qualification(),
            [FakeJudgmentBehaviorKind::Outcome(
                JudgmentCallOutcomeKind::Unavailable,
            )],
        ));
        let table = provider_table(fake.clone(), provider_record(1_000));
        let env = worker_env(now, BTreeSet::from(["jev-latest".into()]), scan_context());
        assert!(
            worker_tick(&connection, &table, &[], &mut WorkerState::default(), &env).is_empty()
        );
        assert_eq!(fake.call_count(), 1);
        let received = fake.received_bodies();
        let encoded = serde_json::to_vec(&received).unwrap();
        for private in [
            "/claim/private/source",
            "src/private.rs",
            "free-form uncertainty sentinel",
            "free-form candidate context",
            "private finding text",
        ] {
            assert!(!String::from_utf8_lossy(&encoded).contains(private));
        }
        assert_eq!(
            outbound_secret_scan(&encoded, &scan_context()),
            Ok(()),
            "all fake endpoint bodies pass the same scanner"
        );
        assert_eq!(store_count(&connection, "judgment_shadow_results"), 1);
        let safe_outcome: String = connection
            .query_row(
                "SELECT outcome FROM judgment_provider_calls WHERE shadow_id = ?1",
                [&safe_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(safe_outcome, "unavailable");

        for (index, model, secret) in [
            (1, "model-not-in-price-table", None),
            (
                2,
                "credential-sentinel-jev-123456",
                Some("credential-sentinel-jev-123456"),
            ),
            (3, "/claim/secret/path", None),
        ] {
            let id = record_sizing_input(
                &connection,
                &facts,
                index,
                serde_json::json!({"finding": "must not be sent"}),
                Some(model),
            );
            let secret_dir = tempfile::tempdir_in(".").expect("credential tempdir");
            if let Some(secret) = secret {
                std::fs::write(secret_dir.path().join("key"), secret).unwrap();
            }
            let scan = super::super::scan::SecretScanContext::from_dirs(
                &[secret_dir.path()],
                &[] as &[&str],
            );
            let env = worker_env(
                now,
                BTreeSet::from(["jev-latest".into(), "credential-sentinel-jev-123456".into()]),
                scan,
            );
            if secret.is_some() {
                let input = thala_store::facts::load_shadow_inputs(&connection)
                    .unwrap()
                    .into_iter()
                    .find(|input| input.id == id)
                    .unwrap();
                let body = thala_domain::judgment_provider::outbound_payload_for(
                    &input,
                    &env.priced_models,
                )
                .expect("credential sentinel uses an otherwise serializable whitelisted field");
                let encoded = serde_json::to_vec(&body).unwrap();
                assert_eq!(
                    outbound_secret_scan(&encoded, &env.scan_ctx.lock().unwrap()),
                    Err(JudgmentPayloadRefusalReason::SecretScanHit)
                );
            }
            let calls_before = fake.call_count();
            let doctors = worker_tick(&connection, &table, &[], &mut WorkerState::default(), &env);
            assert!(doctors
                .iter()
                .any(|entry| entry.kind == DoctorKind::ShadowPayloadRefused));
            assert_eq!(
                fake.call_count(),
                calls_before,
                "refused payload must not reach fake provider"
            );
            let (outcome, attempt): (String, u32) = connection
                .query_row(
                    "SELECT outcome, attempt FROM judgment_provider_calls WHERE shadow_id = ?1",
                    [&id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .expect("payload refusal call");
            assert_eq!(outcome, "payload_refused");
            assert_eq!(attempt, 0);
            let (reply, agrees): (String, Option<bool>) = connection
                .query_row(
                    "SELECT reply_kind, agrees FROM judgment_shadow_results WHERE shadow_id = ?1",
                    [&id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .expect("payload refusal result");
            assert_eq!(reply, "unavailable");
            assert_eq!(agrees, None);
        }
        assert_eq!(fake.received_bodies().len(), 1);
        let all_received = serde_json::to_vec(&fake.received_bodies()).unwrap();
        assert_eq!(outbound_secret_scan(&all_received, &scan_context()), Ok(()));
    }

    fn assert_frozen_jev_price_required(prices: Vec<PriceRecord>, priced_models: BTreeSet<String>) {
        let (_dir, connection, facts) = worker_store();
        let id = record_sizing_input(
            &connection,
            &facts,
            0,
            serde_json::json!({"estimate": 1}),
            None,
        );
        let fake = Arc::new(FakeJudgmentPort::new(
            "jev",
            BTreeSet::from([JudgmentPoint::SizingAndUsageForecast]),
            qualification(),
            [],
        ));
        let table = provider_table(fake.clone(), provider_record(1_000));
        let mut env = worker_env(now_unix_ms(), priced_models, scan_context());
        env.prices = prices;

        let doctors = worker_tick(&connection, &table, &[], &mut WorkerState::default(), &env);

        assert!(doctors
            .iter()
            .any(|entry| entry.kind == DoctorKind::ShadowPayloadRefused));
        assert_eq!(fake.call_count(), 0, "unpriced provider must not be called");
        let (outcome, attempt): (String, u32) = connection
            .query_row(
                "SELECT outcome, attempt FROM judgment_provider_calls WHERE shadow_id = ?1",
                [&id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("record rejected provider call");
        assert_eq!(outcome, "payload_refused");
        assert_eq!(attempt, 0);
        let reply: String = connection
            .query_row(
                "SELECT reply_kind FROM judgment_shadow_results WHERE shadow_id = ?1",
                [&id],
                |row| row.get(0),
            )
            .expect("record unavailable result");
        assert_eq!(reply, "unavailable");
    }

    #[test]
    fn m5_jpv14_empty_sizing_models_still_require_frozen_jev_price() {
        assert_frozen_jev_price_required(vec![], BTreeSet::new());
    }

    #[test]
    fn m5_jpv14_missing_jev_price_row_refuses_before_call() {
        let mut non_jev_price = jev_price();
        non_jev_price.agent_model.harness = "pi".to_owned();
        assert_frozen_jev_price_required(
            vec![non_jev_price],
            BTreeSet::from(["jev-latest".to_owned()]),
        );
    }

    #[test]
    fn m5_jpv14_price_digest_mismatch_refuses_before_call() {
        // `load_price_state` represents a missing/mismatched frozen digest as an empty price set.
        assert_frozen_jev_price_required(vec![], BTreeSet::from(["jev-latest".to_owned()]));
    }

    #[cfg(all(unix, target_os = "linux", feature = "test-support"))]
    #[test]
    fn m5_jpx2_peer_unresolved_curl_failure_is_recorded_by_worker() {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        use std::path::{Path, PathBuf};
        use std::process::Command;
        use std::sync::Mutex;

        use crate::judgment_provider::proxy::serve_for_test;
        use crate::judgment_provider::{JevJudgmentPort, JudgmentProviderPort};
        use thala_domain::judgment_provider::JudgmentProxyRefusalReason;

        struct StoreEventSink {
            database: PathBuf,
            pending: Vec<u8>,
            errors: Arc<Mutex<Vec<String>>>,
            // 診斷用：每筆事件實際寫進 DB 的時間，失敗訊息用它對照呼叫結束時間。
            commits_unix_ms: Arc<Mutex<Vec<u64>>>,
        }

        impl StoreEventSink {
            fn persist_lines(&mut self) {
                while let Some(newline) = self.pending.iter().position(|byte| *byte == b'\n') {
                    let line: Vec<_> = self.pending.drain(..=newline).collect();
                    let result = (|| -> Result<(), String> {
                        let mut value: serde_json::Value =
                            serde_json::from_slice(&line).map_err(|error| error.to_string())?;
                        let object = value.as_object_mut().ok_or("not object")?;
                        object.insert("event_id".into(), "".into());
                        object.insert("recorded_seq".into(), 0_u64.into());
                        let event: JudgmentProxyEventRecord =
                            serde_json::from_value(value).map_err(|error| error.to_string())?;
                        let connection = thala_store::connection::open_path(&self.database)
                            .map_err(|error| error.to_string())?;
                        thala_store::write::record_judgment_proxy_event(&connection, &event)
                            .map_err(|error| error.to_string())?;
                        Ok(())
                    })();
                    match result {
                        Ok(()) => self.commits_unix_ms.lock().unwrap().push(now_unix_ms()),
                        Err(error) => self.errors.lock().unwrap().push(error),
                    }
                }
            }
        }

        impl Write for StoreEventSink {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.pending.extend_from_slice(bytes);
                self.persist_lines();
                Ok(bytes.len())
            }

            fn flush(&mut self) -> std::io::Result<()> {
                self.persist_lines();
                Ok(())
            }
        }

        // M1 lint `daemon_reads_env_only_in_bin_main` 掃整個 src（含測試），所以不讀 PATH，改查固定位置。
        fn find_executable(name: &str) -> Option<PathBuf> {
            ["/usr/bin", "/bin", "/usr/local/bin"]
                .iter()
                .map(|directory| Path::new(directory).join(name))
                .find(|path| path.is_file())
        }

        fn curl_wrapper(dir: &Path, curl: &Path, proxy_port: u16) -> PathBuf {
            let wrapper = dir.join("curl-through-test-proxy");
            let script = format!(
                "#!/bin/bash\nargs=()\nfor arg in \"$@\"; do\n  args+=(\"${{arg//http:\\/\\/127.0.0.1:39443/http:\\/\\/127.0.0.1:{proxy_port}}}\")\ndone\nexec '{}' \"${{args[@]}}\"\n",
                curl.display()
            );
            std::fs::write(&wrapper, script).unwrap();
            std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
            wrapper
        }

        let Some(curl) = find_executable("curl") else {
            panic!("F-JPX2 requires the installed curl binary");
        };
        assert!(Command::new(&curl)
            .arg("--version")
            .output()
            .unwrap()
            .status
            .success());

        let (dir, connection, facts) = worker_store();
        let database = dir.path().join("state.db");
        let port_dir = tempfile::tempdir_in(".").unwrap();
        let key_path = port_dir.path().join("jev-key");
        std::fs::write(&key_path, b"test-api-key-123456789\n").unwrap();
        let body_dir = port_dir.path().join("body");
        crate::judgment_provider::jev::ensure_body_dir(&body_dir).unwrap();

        // The fake /proc view deterministically produces a real PeerUnresolved refusal;
        // curl still opens a real TCP connection to this CONNECT listener.
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let proxy_port = listener.local_addr().unwrap().port();
        let proxy_errors = Arc::new(Mutex::new(Vec::new()));
        let event_commits = Arc::new(Mutex::new(Vec::new()));
        let sink: Arc<Mutex<dyn Write + Send>> = Arc::new(Mutex::new(StoreEventSink {
            database: database.clone(),
            pending: Vec::new(),
            errors: Arc::clone(&proxy_errors),
            commits_unix_ms: Arc::clone(&event_commits),
        }));
        let proxy_thread = std::thread::spawn(move || {
            serve_for_test(
                listener,
                0,
                20,
                Arc::new(|| Some(String::new())),
                Arc::new(|_, _| Ok(Vec::new())),
                false,
                sink,
            )
        });
        let wrapper = curl_wrapper(port_dir.path(), &curl, proxy_port);
        let mut record = provider_record(2_000);
        record.max_attempts = 4;
        let port = Arc::new(JevJudgmentPort::for_test(
            record.clone(),
            wrapper,
            &body_dir,
            &key_path,
            Vec::new(),
            None,
        ));
        let table = ProviderTable::for_test(
            vec![(port as Arc<dyn JudgmentProviderPort>, record)],
            BTreeMap::from([(JudgmentPoint::SizingAndUsageForecast, "jev".to_owned())]),
        );
        let _shadow =
            record_sizing_input(&connection, &facts, 0, serde_json::json!({"size": 1}), None);
        let now = now_unix_ms();
        let mut env = worker_env(now, priced_models(), scan_context());
        env.call_clock = Arc::new(now_unix_ms);
        let mut state = WorkerState::default();
        let mut tick_done_unix_ms = Vec::new();

        for attempt in 1_u32..=3 {
            env.now_unix_ms = now.saturating_add(u64::from(attempt - 1) * 60_000);
            let doctors = worker_tick(&connection, &table, &[], &mut state, &env);
            tick_done_unix_ms.push(now_unix_ms());
            let event_deadline = std::time::Instant::now() + Duration::from_secs(2);
            while thala_store::facts::load_judgment_proxy_events(&connection)
                .unwrap()
                .len()
                < usize::try_from(attempt).unwrap()
                && std::time::Instant::now() < event_deadline
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(
                thala_store::facts::load_judgment_proxy_events(&connection)
                    .unwrap()
                    .len(),
                usize::try_from(attempt).unwrap(),
                "每個 curl 拒絕事件須先寫入 DB；provider calls={:?}; doctors={doctors:?}; errors={:?}",
                thala_store::facts::load_judgment_provider_calls(&connection).unwrap(),
                *proxy_errors.lock().unwrap()
            );
            if attempt < 3 {
                assert!(doctors.is_empty(), "{doctors:?}");
            } else {
                assert!(
                    doctors.iter().any(|entry| {
                        entry.kind == DoctorKind::JudgmentProxyRefused
                            && entry.detail.contains("PeerUnresolved")
                            && entry.detail.contains("3 refusals")
                    }),
                    "第三次 PeerUnresolved 應產生一小時診斷：{doctors:?}; tick_done_unix_ms={tick_done_unix_ms:?}; event_commits_unix_ms={:?}; provider calls={:?}; proxy events={:?}; errors={:?}",
                    *event_commits.lock().unwrap(),
                    thala_store::facts::load_judgment_provider_calls(&connection).unwrap(),
                    thala_store::facts::load_judgment_proxy_events(&connection).unwrap(),
                    *proxy_errors.lock().unwrap()
                );
            }
        }

        let events = thala_store::facts::load_judgment_proxy_events(&connection).unwrap();
        assert!(events.iter().all(|event| {
            event.refusal == Some(JudgmentProxyRefusalReason::PeerUnresolved)
                && event.peer_uid.is_none()
                && event.target.is_none()
        }));
        let calls = thala_store::facts::load_judgment_provider_calls(&connection).unwrap();
        assert_eq!(calls.len(), 3);
        for (index, (event, call)) in events.iter().zip(calls.iter()).enumerate() {
            assert_eq!(call.attempt, u32::try_from(index + 1).unwrap());
            assert_eq!(call.outcome, JudgmentCallOutcomeKind::ProxyRefused);
            assert!(
                call.local_addr.is_some(),
                "curl 必須回報 loopback local_addr"
            );
            assert_eq!(event.peer_addr, call.local_addr.as_deref().unwrap());
            assert!(
                call.proxy_event.is_none(),
                "拒絕事件不得綁入只接受放行事件的欄位"
            );
        }
        assert!(proxy_errors.lock().unwrap().is_empty());
        assert!(state.backoff.is_backing_off(
            &calls[2].shadow,
            &calls[2].provider_id,
            env.now_unix_ms / 1_000
        ));

        // The listener has no shutdown hook; detach its test-only serving thread.
        drop(proxy_thread);
    }

    #[test]
    fn routed_input_rechecked_after_another_connection_converges() {
        use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
        let (dir, connection, facts) = worker_store();
        let ids: Vec<_> = (0..36)
            .map(|i| record_sizing_input(&connection, &facts, i, serde_json::json!({}), None))
            .collect();
        let now = now_unix_ms();
        let record = provider_record(1_000);
        let fake = Arc::new(FakeJudgmentPort::new(
            "jev",
            record.points.clone(),
            record.qualification.clone(),
            [],
        ));
        let table = provider_table(fake, record.clone());
        let mut state = WorkerState::default();
        let mut env = worker_env(now, BTreeSet::new(), scan_context());
        env.credential_ok = Arc::new(|| false);
        assert!(worker_tick(&connection, &table, &[], &mut state, &env).is_empty());
        assert_eq!(
            state.backoff.last_deferral.get(&ids[0]),
            Some(&JudgmentCallDeferralReason::CredentialMissing)
        );
        state.backoff.clear_deferral(&ids[0]);

        // 在 jev 查完輸入、核對版本之前從另一條連線收斂第一筆，避免靠 sleep 排序。
        let writer = std::sync::Mutex::new(
            thala_store::connection::open_path(&dir.path().join("state.db")).unwrap(),
        );
        let call = super::terminal_call(
            &record,
            &ids[0],
            JudgmentCallOutcomeKind::Unavailable,
            1,
            now,
        );
        let result = super::unavailable_result(&ids[0], &record, now / 1_000);
        let mut reads = 0;
        connection.authorizer(Some(move |ctx: AuthContext<'_>| {
            if let AuthAction::Pragma {
                pragma_name: "data_version",
                ..
            } = ctx.action
            {
                reads += 1;
                if reads == 2 {
                    thala_store::write::record_judgment_shadow_result(
                        &writer.lock().unwrap(),
                        &call,
                        &result,
                    )
                    .unwrap();
                }
            }
            Authorization::Allow
        }));
        assert!(worker_tick(&connection, &table, &[], &mut state, &env).is_empty());
        connection.authorizer(None::<fn(AuthContext<'_>) -> Authorization>);
        assert_eq!(store_count(&connection, "judgment_shadow_results"), 1);
        assert_eq!(
            state.backoff.last_deferral,
            BTreeMap::from([(
                ids[1].clone(),
                JudgmentCallDeferralReason::CredentialMissing
            )])
        );
    }

    #[test]
    fn first_attempt_rechecks_calls_after_another_connection_writes() {
        use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
        let (dir, connection, facts) = worker_store();
        let id = record_sizing_input(&connection, &facts, 0, serde_json::json!({}), None);
        let record = provider_record(1_000);
        let lookup = |version| super::calls_for_input(&connection, &id, "jev", version).unwrap();
        let version = super::input_version(&connection).unwrap();
        assert!(lookup(Some(version)).is_empty());

        // 查詢沒有紀錄之後、重新核對版本之前，另一條連線寫入第一次呼叫。
        let writer = std::sync::Mutex::new(
            thala_store::connection::open_path(&dir.path().join("state.db")).unwrap(),
        );
        let mut call = Some(super::terminal_call(
            &record,
            &id,
            JudgmentCallOutcomeKind::Unavailable,
            1,
            now_unix_ms(),
        ));
        connection.authorizer(Some(move |ctx: AuthContext<'_>| {
            if let AuthAction::Pragma {
                pragma_name: "data_version",
                ..
            } = ctx.action
            {
                thala_store::write::record_judgment_provider_call(
                    &writer.lock().unwrap(),
                    &call.take().unwrap(),
                )
                .unwrap();
            }
            Authorization::Allow
        }));
        let calls = lookup(Some(version));
        connection.authorizer(None::<fn(AuthContext<'_>) -> Authorization>);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].attempt, 1);
        assert_eq!(lookup(super::input_version(&connection)), calls);
        assert_eq!(lookup(None), calls);
    }

    #[test]
    fn unrouted_version_tracks_the_open_snapshot_and_other_commits() {
        let (dir, connection, facts) = worker_store();
        let writer = thala_store::connection::open_path(&dir.path().join("state.db")).unwrap();
        record_sizing_input(&connection, &facts, 0, serde_json::json!({}), None);
        assert_eq!(super::initial_version(&connection), None);
        let mut version = None;
        thala_store::facts::visit_unconverged_shadow_inputs(
            &connection,
            super::UNROUTED_PROVIDER_ID,
            u32::MAX,
            &mut |_| {
                assert_eq!(version, None);
                let first = super::initial_version(&connection).expect("第一輪持有唯讀交易");
                record_sizing_input(&writer, &facts, 1, serde_json::json!({}), None);
                version = Some(first);
                assert_eq!(super::input_version(&connection), version);
            },
        )
        .unwrap();
        assert!(version.is_some());
        assert_ne!(super::input_version(&connection), version);
        assert_eq!(store_count(&connection, "judgment_shadow_inputs"), 2);
    }

    #[test]
    fn unrouted_version_rejects_ambiguous_reads() {
        let (_dir, connection, facts) = worker_store();
        record_sizing_input(&connection, &facts, 0, serde_json::json!({}), None);
        let check = || {
            let mut result = None;
            thala_store::facts::visit_unconverged_shadow_inputs(
                &connection,
                super::UNROUTED_PROVIDER_ID,
                u32::MAX,
                &mut |_| result = Some(super::initial_version(&connection)),
            )
            .unwrap();
            result.expect("已檢查第一筆輸入")
        };
        assert!(check().is_some());
        connection
            .execute_batch("PRAGMA read_uncommitted=ON")
            .unwrap();
        assert!(check().is_none());
        connection
            .execute_batch("PRAGMA read_uncommitted=OFF; ATTACH ':memory:' AS other")
            .unwrap();
        assert!(check().is_none());
        connection
            .execute_batch("DETACH other; CREATE TEMP TABLE local_copy(value)")
            .unwrap();
        assert!(check().is_none());
    }

    #[test]
    fn unordered_expiry_and_dispatch_keep_sequence_and_id_order() {
        for count in [4, 36] {
            let (_dir, connection, facts) = worker_store();
            let first = record_sizing_input(&connection, &facts, 0, serde_json::json!({}), None);
            for index in 1..count {
                record_sizing_input(&connection, &facts, index, serde_json::json!({}), None);
            }
            // 最後插入的兩筆有相同序號，排序時應先取較小的識別碼。
            for (id, byte) in [("a", "0"), ("b", "1")] {
                connection.execute(
                    "INSERT INTO judgment_shadow_inputs(shadow_id, claim_id, point, request_json,
                         request_digest, actual_json, feature_schema_revision, recorded_unix, recorded_seq)
                     SELECT ?1, claim_id, point, request_json, ?2, actual_json,
                         feature_schema_revision, recorded_unix, recorded_seq
                     FROM judgment_shadow_inputs WHERE shadow_id = ?3",
                    rusqlite::params![id, byte.repeat(64), &first],
                ).unwrap();
            }
            connection
                .pragma_update(None, "reverse_unordered_selects", true)
                .unwrap();
            let expected = thala_store::facts::load_shadow_inputs(&connection).unwrap();
            assert_eq!(expected[0].id, "a");
            let record = provider_record(1_000);
            let fake = Arc::new(FakeJudgmentPort::new(
                "jev",
                record.points.clone(),
                record.qualification.clone(),
                [FakeJudgmentBehaviorKind::Outcome(
                    JudgmentCallOutcomeKind::Unavailable,
                )],
            ));
            let table = provider_table(fake, record);
            let now = now_unix_ms();
            let mut state = WorkerState::default();
            let env = worker_env(now, BTreeSet::new(), scan_context());
            assert!(worker_tick(&connection, &table, &[], &mut state, &env).is_empty());
            let calls = thala_store::facts::load_judgment_provider_calls(&connection).unwrap();
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].shadow, "a");
            let env = worker_env(now + 20_000_000, BTreeSet::new(), scan_context());
            assert!(worker_tick(&connection, &empty_table(), &[], &mut state, &env).is_empty());
            let calls = thala_store::facts::load_judgment_provider_calls(&connection).unwrap();
            assert_eq!(calls.len(), expected.len());
            for (call, input) in calls.iter().zip(expected) {
                assert_eq!(call.shadow, input.id);
            }
        }
    }

    #[test]
    fn unrouted_expiry_preserves_other_results_in_large_batches() {
        let (_dir, connection, facts) = worker_store();
        let record = provider_record(1_000);
        let now = now_unix_ms();
        let mut expected = Vec::new();
        for index in 0..36 {
            let id = record_sizing_input(&connection, &facts, index, serde_json::json!({}), None);
            if index % 9 == 0 {
                expected.push(id);
            } else {
                let call = super::terminal_call(
                    &record,
                    &id,
                    JudgmentCallOutcomeKind::Unavailable,
                    1,
                    now,
                );
                let result = super::unavailable_result(&id, &record, now / 1_000);
                thala_store::write::record_judgment_shadow_result(&connection, &call, &result)
                    .unwrap();
            }
        }
        let mut state = WorkerState::default();
        let env = worker_env(now + 20_000_000, BTreeSet::new(), scan_context());
        for _ in 0..2 {
            assert!(worker_tick(&connection, &empty_table(), &[], &mut state, &env).is_empty());
        }
        let calls = thala_store::facts::load_judgment_provider_calls(&connection).unwrap();
        assert_eq!(calls.len(), 36);
        let expired = calls
            .iter()
            .filter(|c| c.provider_id == super::UNROUTED_PROVIDER_ID)
            .map(|c| {
                assert_eq!(c.outcome, JudgmentCallOutcomeKind::Expired);
                assert_eq!(c.deferral, Some(JudgmentCallDeferralReason::Disabled));
                c.shadow.clone()
            })
            .collect::<Vec<_>>();
        assert_eq!(expired, expected);
    }
}
