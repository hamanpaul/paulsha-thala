#![cfg(any(test, feature = "test-support"))]

//! Test-only judgment provider with a FIFO of deterministic and hostile behaviors.

use std::collections::{BTreeSet, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use thala_domain::ids::Seq;
use thala_domain::judgment::{JudgmentPoint, JudgmentReply, QualificationKey};
use thala_domain::judgment_provider::{
    JudgmentCallOutcomeKind, JudgmentOutboundRecord, JudgmentProviderCallRecord,
    JudgmentProviderKind, JEV_ENDPOINT_HOST,
};

use super::JudgmentProviderPort;

/// One queued response or hostile action for a [`FakeJudgmentPort`] call.
#[derive(Debug, Clone)]
pub enum FakeJudgmentBehaviorKind {
    Reply {
        reply: JudgmentReply,
        outcome: JudgmentCallOutcomeKind,
        http_status: Option<u16>,
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
    },
    Outcome(JudgmentCallOutcomeKind),
    Panic,
    SleepMs(u64),
    HugeReply,
    WrongRecord(FakeJudgmentRecordFieldKind),
    SelfReportedCostZeroWithTokens,
}

/// A provider-call field to deliberately falsify for worker validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FakeJudgmentRecordFieldKind {
    Shadow,
    Attempt,
    StartedBeforeCall,
    EndpointHost,
}

/// The request the fake received, retained for assertions and outbound rescans.
#[derive(Debug, Clone, PartialEq)]
pub struct FakeJudgmentAskRecord {
    pub shadow: String,
    pub body: JudgmentOutboundRecord,
    pub attempt: u32,
    pub deadline_ms: u32,
}

#[derive(Default)]
struct FakeJudgmentState {
    behaviors: VecDeque<FakeJudgmentBehaviorKind>,
    calls: Vec<FakeJudgmentAskRecord>,
}

/// A test-support implementation of [`JudgmentProviderPort`].
pub struct FakeJudgmentPort {
    provider_id: String,
    supported_points: BTreeSet<JudgmentPoint>,
    qualification: QualificationKey,
    local_addr: Option<String>,
    proxy_event: Option<String>,
    state: Mutex<FakeJudgmentState>,
}

impl FakeJudgmentPort {
    pub fn new(
        provider_id: impl Into<String>,
        supported_points: BTreeSet<JudgmentPoint>,
        qualification: QualificationKey,
        behaviors: impl IntoIterator<Item = FakeJudgmentBehaviorKind>,
    ) -> Self {
        Self {
            provider_id: provider_id.into(),
            supported_points,
            qualification,
            local_addr: None,
            proxy_event: None,
            state: Mutex::new(FakeJudgmentState {
                behaviors: behaviors.into_iter().collect(),
                calls: Vec::new(),
            }),
        }
    }

    /// Attach the loopback address supplied by a test's fake proxy.
    pub fn with_local_addr(mut self, local_addr: Option<String>) -> Self {
        self.local_addr = local_addr;
        self
    }

    /// Attach the proxy-event identifier supplied by a test's fake proxy.
    pub fn with_proxy_event(mut self, proxy_event: Option<String>) -> Self {
        self.proxy_event = proxy_event;
        self
    }

    pub fn enqueue(&self, behavior: FakeJudgmentBehaviorKind) {
        self.state
            .lock()
            .expect("fake judgment provider mutex poisoned")
            .behaviors
            .push_back(behavior);
    }

    pub fn call_count(&self) -> usize {
        self.state
            .lock()
            .expect("fake judgment provider mutex poisoned")
            .calls
            .len()
    }

    pub fn calls(&self) -> Vec<FakeJudgmentAskRecord> {
        self.state
            .lock()
            .expect("fake judgment provider mutex poisoned")
            .calls
            .clone()
    }

    pub fn received_bodies(&self) -> Vec<JudgmentOutboundRecord> {
        self.calls().into_iter().map(|call| call.body).collect()
    }
}

impl JudgmentProviderPort for FakeJudgmentPort {
    fn provider_id(&self) -> &str {
        &self.provider_id
    }

    fn kind(&self) -> JudgmentProviderKind {
        JudgmentProviderKind::Jev
    }

    fn supports(&self, point: JudgmentPoint) -> bool {
        self.supported_points.contains(&point)
    }

    fn declared_qualification(&self, point: JudgmentPoint) -> Option<QualificationKey> {
        self.supports(point).then(|| self.qualification.clone())
    }

    fn ask(
        &self,
        shadow: &str,
        body: &JudgmentOutboundRecord,
        attempt: u32,
        deadline_ms: u32,
    ) -> (JudgmentReply, JudgmentProviderCallRecord) {
        let started_unix_ms = now_unix_ms();
        let behavior = {
            let mut state = self
                .state
                .lock()
                .expect("fake judgment provider mutex poisoned");
            state.calls.push(FakeJudgmentAskRecord {
                shadow: shadow.to_owned(),
                body: body.clone(),
                attempt,
                deadline_ms,
            });
            state
                .behaviors
                .pop_front()
                .unwrap_or(FakeJudgmentBehaviorKind::Outcome(
                    JudgmentCallOutcomeKind::Unavailable,
                ))
        };

        if matches!(behavior, FakeJudgmentBehaviorKind::Panic) {
            panic!("fake judgment provider panic");
        }
        if let FakeJudgmentBehaviorKind::SleepMs(milliseconds) = behavior {
            std::thread::sleep(Duration::from_millis(milliseconds));
            return self.call_record(
                shadow,
                attempt,
                JudgmentReply::Unavailable,
                JudgmentCallOutcomeKind::Unavailable,
                None,
                None,
                None,
                started_unix_ms,
                None,
            );
        }

        match behavior {
            FakeJudgmentBehaviorKind::Reply {
                reply,
                outcome,
                http_status,
                input_tokens,
                output_tokens,
            } => self.call_record(
                shadow,
                attempt,
                reply,
                outcome,
                http_status,
                input_tokens,
                output_tokens,
                started_unix_ms,
                None,
            ),
            FakeJudgmentBehaviorKind::Outcome(outcome) => {
                let http_status = match outcome {
                    JudgmentCallOutcomeKind::HttpError => Some(500),
                    JudgmentCallOutcomeKind::RateLimited => Some(429),
                    JudgmentCallOutcomeKind::ProxyRefused => Some(403),
                    _ => None,
                };
                let reply = match outcome {
                    JudgmentCallOutcomeKind::NotQualified => JudgmentReply::NotQualified,
                    _ => JudgmentReply::Unavailable,
                };
                self.call_record(
                    shadow,
                    attempt,
                    reply,
                    outcome,
                    http_status,
                    None,
                    None,
                    started_unix_ms,
                    None,
                )
            }
            FakeJudgmentBehaviorKind::HugeReply => self.call_record(
                shadow,
                attempt,
                JudgmentReply::Answer {
                    value: serde_json::Value::String("x".repeat(1024 * 1024)),
                    qualification: self.qualification.clone(),
                },
                JudgmentCallOutcomeKind::Answer,
                Some(200),
                None,
                None,
                started_unix_ms,
                None,
            ),
            FakeJudgmentBehaviorKind::WrongRecord(field) => self.call_record(
                shadow,
                attempt,
                JudgmentReply::Answer {
                    value: serde_json::Value::Null,
                    qualification: self.qualification.clone(),
                },
                JudgmentCallOutcomeKind::Answer,
                Some(200),
                Some(1),
                Some(1),
                started_unix_ms,
                Some(field),
            ),
            FakeJudgmentBehaviorKind::SelfReportedCostZeroWithTokens => self.call_record(
                shadow,
                attempt,
                JudgmentReply::Answer {
                    value: serde_json::Value::Null,
                    qualification: self.qualification.clone(),
                },
                JudgmentCallOutcomeKind::Answer,
                Some(200),
                Some(11),
                Some(7),
                started_unix_ms,
                None,
            ),
            FakeJudgmentBehaviorKind::Panic | FakeJudgmentBehaviorKind::SleepMs(_) => {
                unreachable!("handled before response construction")
            }
        }
    }
}

impl FakeJudgmentPort {
    #[allow(clippy::too_many_arguments)]
    fn call_record(
        &self,
        shadow: &str,
        attempt: u32,
        reply: JudgmentReply,
        outcome: JudgmentCallOutcomeKind,
        http_status: Option<u16>,
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
        started_unix_ms: u64,
        wrong_field: Option<FakeJudgmentRecordFieldKind>,
    ) -> (JudgmentReply, JudgmentProviderCallRecord) {
        let finished_unix_ms = now_unix_ms();
        let mut record = JudgmentProviderCallRecord {
            call_id: format!("jpc-{attempt}"),
            provider_id: self.provider_id.clone(),
            kind: JudgmentProviderKind::Jev,
            shadow: shadow.to_owned(),
            attempt,
            outcome,
            http_status,
            started_unix_ms,
            finished_unix_ms,
            local_addr: self.local_addr.clone(),
            proxy_event: self.proxy_event.clone(),
            endpoint_host: JEV_ENDPOINT_HOST.to_owned(),
            model: self.qualification.model_rev.clone(),
            input_tokens,
            output_tokens,
            cost_micros: 0,
            cost_estimated: false,
            deferral: None,
            recorded_seq: Seq(0),
        };
        match wrong_field {
            Some(FakeJudgmentRecordFieldKind::Shadow) => record.shadow.push_str("-other"),
            Some(FakeJudgmentRecordFieldKind::Attempt) => {
                record.attempt = attempt.saturating_add(1)
            }
            Some(FakeJudgmentRecordFieldKind::StartedBeforeCall) => {
                record.started_unix_ms = started_unix_ms.saturating_sub(10_000)
            }
            Some(FakeJudgmentRecordFieldKind::EndpointHost) => {
                record.endpoint_host = "invalid.example".to_owned()
            }
            None => {}
        }
        (reply, record)
    }
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use thala_domain::ids::Seq;
    use thala_domain::judgment::{JudgmentPoint, JudgmentReply, QualificationKey};
    use thala_domain::judgment_provider::{JudgmentCallOutcomeKind, JudgmentOutboundRecord};

    use crate::judgment_provider::JudgmentProviderPort;

    use super::{FakeJudgmentBehaviorKind, FakeJudgmentPort};

    fn qualification() -> QualificationKey {
        QualificationKey {
            model_rev: "jev-latest".into(),
            criteria_rev: "c1".into(),
            schema_rev: "s1".into(),
            domain: "thala".into(),
            dataset_rev: "d1".into(),
        }
    }

    fn body() -> JudgmentOutboundRecord {
        JudgmentOutboundRecord::SizingAndUsageForecast {
            task_class: None,
            criteria_count: 1,
            touched_area_count: 0,
            missing_field_count: 0,
            agent_models: Vec::new(),
        }
    }

    #[test]
    fn m5_wp14_fake_queue_replays_in_order() {
        let qualification = qualification();
        let fake = FakeJudgmentPort::new(
            "fake-jev",
            BTreeSet::from([JudgmentPoint::SizingAndUsageForecast]),
            qualification.clone(),
            [
                FakeJudgmentBehaviorKind::Reply {
                    reply: JudgmentReply::Answer {
                        value: serde_json::json!({"choice": "first"}),
                        qualification: qualification.clone(),
                    },
                    outcome: JudgmentCallOutcomeKind::Answer,
                    http_status: Some(200),
                    input_tokens: Some(11),
                    output_tokens: Some(7),
                },
                FakeJudgmentBehaviorKind::Outcome(JudgmentCallOutcomeKind::Timeout),
                FakeJudgmentBehaviorKind::Reply {
                    reply: JudgmentReply::NotQualified,
                    outcome: JudgmentCallOutcomeKind::NotQualified,
                    http_status: Some(200),
                    input_tokens: None,
                    output_tokens: None,
                },
            ],
        );

        assert!(fake.supports(JudgmentPoint::SizingAndUsageForecast));
        assert_eq!(
            fake.declared_qualification(JudgmentPoint::SizingAndUsageForecast),
            Some(qualification)
        );

        let calls = (1..=3)
            .map(|attempt| fake.ask("shadow-1", &body(), attempt, 500))
            .collect::<Vec<_>>();

        assert_eq!(
            calls
                .iter()
                .map(|(_, record)| record.outcome)
                .collect::<Vec<_>>(),
            vec![
                JudgmentCallOutcomeKind::Answer,
                JudgmentCallOutcomeKind::Timeout,
                JudgmentCallOutcomeKind::NotQualified,
            ]
        );
        assert!(matches!(calls[0].0, JudgmentReply::Answer { .. }));
        assert_eq!(calls[1].0, JudgmentReply::Unavailable);
        assert_eq!(calls[2].0, JudgmentReply::NotQualified);
        assert_eq!(fake.call_count(), 3);
        assert_eq!(fake.received_bodies().len(), 3);
        assert_eq!(
            calls
                .iter()
                .map(|(_, record)| record.attempt)
                .collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        assert_eq!(calls[0].1.recorded_seq, Seq(0));
    }
}
