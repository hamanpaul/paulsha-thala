//! M5 shadow worker 單次呼叫執行器（規格 §10.5 第 4 點、I-JP10、F-JPV5）。
//!
//! WP14-11：專用執行緒、`catch_unwind`、看門狗逾時與放棄計數、回傳紀錄逐欄覆核、成本重算與連續非 Answer 降級告警。
//! 輪詢、延後判定、代理事件配對與 store 寫入在 WP14-12。

#![cfg_attr(not(test), allow(dead_code))]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use thala_domain::ids::Seq;
use thala_domain::judgment::JudgmentReply;
use thala_domain::judgment_provider::{
    JudgmentCallOutcomeKind, JudgmentOutboundRecord, JudgmentProviderCallRecord,
    JudgmentProviderRecord, JEV_ENDPOINT_HOST,
};
use thala_domain::measurement::PriceRecord;
use thala_domain::projection::DoctorEntry;

use super::JudgmentProviderPort;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ProviderCallGuardCounters {
    abandoned_calls: u32,
    consecutive_non_answers: u32,
    disabled: bool,
}

/// 呼叫守護狀態：追蹤放棄執行緒數、連續非 `Answer` 次數與停用旗標。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CallGuardState {
    pub(crate) abandoned_calls: u32,
    pub(crate) consecutive_non_answers: u32,
    pub(crate) disabled: bool,
    pub(crate) disabled_providers: BTreeSet<String>,
    pub(crate) doctors: Vec<DoctorEntry>,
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

    pub(crate) fn consecutive_non_answers_for(&self, provider_id: &str) -> u32 {
        self.by_provider
            .get(provider_id)
            .map_or(0, |entry| entry.consecutive_non_answers)
    }

    pub(crate) fn take_doctors(&mut self) -> Vec<DoctorEntry> {
        std::mem::take(&mut self.doctors)
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_call(
    _port: Arc<dyn JudgmentProviderPort>,
    record: &JudgmentProviderRecord,
    shadow: &str,
    _body: &JudgmentOutboundRecord,
    attempt: u32,
    _price: Option<&PriceRecord>,
    _state: &mut CallGuardState,
    now_ms: impl Fn() -> u64,
) -> (JudgmentProviderCallRecord, JudgmentReply, Vec<DoctorEntry>) {
    let now = now_ms();
    (
        JudgmentProviderCallRecord {
            call_id: format!("jpc-{attempt}"),
            provider_id: record.provider_id.clone(),
            kind: record.kind,
            shadow: shadow.to_owned(),
            attempt,
            outcome: JudgmentCallOutcomeKind::Unavailable,
            http_status: None,
            started_unix_ms: now,
            finished_unix_ms: now,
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
        },
        JudgmentReply::Unavailable,
        Vec::new(),
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Arc;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use thala_domain::authorization::AgentModel;
    use thala_domain::ids::Seq;
    use thala_domain::judgment::{JudgmentPoint, JudgmentReply, QualificationKey};
    use thala_domain::judgment_provider::{
        JudgmentCallOutcomeKind, JudgmentOutboundRecord, JudgmentProviderCallRecord,
        JudgmentProviderKind, JudgmentProviderRecord, JEV_ENDPOINT_HOST,
    };
    use thala_domain::measurement::PriceRecord;
    use thala_domain::projection::DoctorKind;

    use crate::judgment_provider::fake::{
        FakeJudgmentBehaviorKind, FakeJudgmentPort, FakeJudgmentRecordFieldKind,
    };
    use crate::judgment_provider::JudgmentProviderPort;

    use super::{execute_call, CallGuardState};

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
            cache_read_micros_per_mtok: None,
            cache_write_micros_per_mtok: None,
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
                FakeJudgmentBehaviorKind::SleepMs(5_000),
                FakeJudgmentBehaviorKind::SleepMs(5_000),
                FakeJudgmentBehaviorKind::SleepMs(5_000),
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
                        model: "jev-latest".to_owned(),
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
