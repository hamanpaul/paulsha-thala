//! 判斷點測試替身：依判斷點回傳預設答覆或指定答覆。它不是 production 實作（§10）。

use std::collections::BTreeMap;

use thala_domain::judgment::{JudgmentPoint, JudgmentReply, JudgmentRequest, QualificationKey};
use thala_domain::ports::JudgmentPort;

/// 純查詢的判斷替身：同一 request 必得同一 reply。
#[derive(Debug, Clone, PartialEq)]
pub struct JudgmentStub {
    default: JudgmentReply,
    answers: BTreeMap<JudgmentPoint, JudgmentReply>,
}

impl JudgmentStub {
    /// 所有判斷點皆 `Unavailable`。
    pub fn unavailable() -> Self {
        Self {
            default: JudgmentReply::Unavailable,
            answers: BTreeMap::new(),
        }
    }

    /// 所有判斷點皆 `NotQualified`。
    pub fn not_qualified() -> Self {
        Self {
            default: JudgmentReply::NotQualified,
            answers: BTreeMap::new(),
        }
    }

    /// 指定判斷點回傳 `Answer { value, qualification: key }`；其餘判斷點為 `Unavailable`。
    pub fn answer(point: JudgmentPoint, value: serde_json::Value, key: QualificationKey) -> Self {
        Self::unavailable().with_answer(point, value, key)
    }

    /// 在既有替身上追加另一個判斷點的答覆（可鏈式呼叫）。
    pub fn with_answer(
        mut self,
        point: JudgmentPoint,
        value: serde_json::Value,
        key: QualificationKey,
    ) -> Self {
        self.answers.insert(
            point,
            JudgmentReply::Answer {
                value,
                qualification: key,
            },
        );
        self
    }
}

impl JudgmentPort for JudgmentStub {
    fn ask(&self, request: &JudgmentRequest) -> JudgmentReply {
        self.answers
            .get(&request.point)
            .cloned()
            .unwrap_or_else(|| self.default.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::JudgmentStub;
    use thala_domain::judgment::{
        JudgmentInput, JudgmentPoint, JudgmentReply, JudgmentRequest, QualificationKey,
    };
    use thala_domain::ports::JudgmentPort;

    fn key(model_rev: &str) -> QualificationKey {
        QualificationKey {
            model_rev: model_rev.into(),
            criteria_rev: "criteria-1".into(),
            schema_rev: "schema-1".into(),
            domain: "domain".into(),
            dataset_rev: "dataset-1".into(),
        }
    }

    fn request(point: JudgmentPoint) -> JudgmentRequest {
        JudgmentRequest {
            point,
            claim: None,
            input: JudgmentInput::Opaque(serde_json::Value::Null),
        }
    }

    #[test]
    fn unavailable_and_not_qualified_answer_every_point_the_same_way() {
        for point in [
            JudgmentPoint::ConflictResolutionScope,
            JudgmentPoint::AgentModelSelection,
        ] {
            assert_eq!(
                JudgmentStub::unavailable().ask(&request(point)),
                JudgmentReply::Unavailable
            );
            assert_eq!(
                JudgmentStub::not_qualified().ask(&request(point)),
                JudgmentReply::NotQualified
            );
        }
    }

    #[test]
    fn answer_applies_only_to_its_point_and_carries_the_key() {
        let stub = JudgmentStub::answer(
            JudgmentPoint::ConflictResolutionScope,
            serde_json::json!({"scope_unchanged": true}),
            key("model-1"),
        );

        assert_eq!(
            stub.ask(&request(JudgmentPoint::ConflictResolutionScope)),
            JudgmentReply::Answer {
                value: serde_json::json!({"scope_unchanged": true}),
                qualification: key("model-1"),
            }
        );
        assert_eq!(
            stub.ask(&request(JudgmentPoint::AgentModelSelection)),
            JudgmentReply::Unavailable
        );
    }

    #[test]
    fn with_answer_chains_and_is_pure() {
        let stub = JudgmentStub::unavailable()
            .with_answer(
                JudgmentPoint::AgentModelSelection,
                serde_json::json!(1),
                key("a"),
            )
            .with_answer(
                JudgmentPoint::FailureClassification,
                serde_json::json!(2),
                key("b"),
            );
        let first = stub.ask(&request(JudgmentPoint::FailureClassification));
        let second = stub.ask(&request(JudgmentPoint::FailureClassification));
        assert_eq!(first, second);
        assert!(matches!(first, JudgmentReply::Answer { .. }));
    }
}
