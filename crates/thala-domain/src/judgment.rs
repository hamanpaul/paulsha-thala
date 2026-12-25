use crate::authorization::{AgentModel, Authorization};
use crate::evidence::Finding;
use crate::ids::{ClaimId, JudgmentId, Seq, ShipCandidateId};
use crate::job::FailureClass;
use crate::persona::Persona;
use crate::ship_candidate::{ConflictHunk, ResolutionDiff};
use crate::spec::JevTypedFields;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JudgmentPoint {
    ClaimOrSkip,
    TaskTypeAndDefaultWorkflow,
    SizingAndUsageForecast,
    AgentModelSelection,
    ReviewFindingClassification,
    FailureClassification,
    PrCommentBlocking,
    CostControlOptionEvaluation,
    ModelCapabilityEvidence,
    ConflictResolutionScope,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QualificationKey {
    pub model_rev: String,
    pub criteria_rev: String,
    pub schema_rev: String,
    pub domain: String,
    pub dataset_rev: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JudgmentInput {
    TaskClass(JevTypedFields),
    Sizing(JevTypedFields),
    AgentSelection {
        persona: Persona,
        eligible: Vec<AgentModel>,
    },
    Finding(Finding),
    Failure(FailureClass),
    ConflictScope {
        ship_candidate: ShipCandidateId,
        resolution: ResolutionDiff,
        hunks: Vec<ConflictHunk>,
    },
    Opaque(serde_json::Value),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JudgmentRequest {
    pub point: JudgmentPoint,
    pub claim: Option<ClaimId>,
    pub input: JudgmentInput,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JudgmentReply {
    Answer {
        value: serde_json::Value,
        qualification: QualificationKey,
    },
    Unavailable,
    NotQualified,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum AskReason {
    Unavailable,
    NotQualified,
    KeyMismatch {
        authorized: QualificationKey,
        replied: QualificationKey,
    },
    NotAuthorized,
    NoDeterministicRule,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum JudgmentOutcome {
    Adopted,
    Fallback,
    AskMainAgent(AskReason),
}

pub fn promote(
    reply: &JudgmentReply,
    auth: &Authorization,
    point: JudgmentPoint,
) -> JudgmentOutcome {
    let deterministic = has_deterministic_rule(point);
    match reply {
        JudgmentReply::Unavailable if deterministic => JudgmentOutcome::Fallback,
        JudgmentReply::Unavailable => JudgmentOutcome::AskMainAgent(AskReason::NoDeterministicRule),
        JudgmentReply::NotQualified if deterministic => JudgmentOutcome::Fallback,
        JudgmentReply::NotQualified => JudgmentOutcome::AskMainAgent(AskReason::NotQualified),
        JudgmentReply::Answer { qualification, .. } => match auth.auto_adopt_judgment.get(&point) {
            Some(authorized) if authorized == qualification => JudgmentOutcome::Adopted,
            Some(_) if deterministic => JudgmentOutcome::Fallback,
            Some(authorized) => JudgmentOutcome::AskMainAgent(AskReason::KeyMismatch {
                authorized: authorized.clone(),
                replied: qualification.clone(),
            }),
            None if deterministic => JudgmentOutcome::Fallback,
            None => JudgmentOutcome::AskMainAgent(AskReason::NotAuthorized),
        },
    }
}

pub const fn has_deterministic_rule(point: JudgmentPoint) -> bool {
    matches!(
        point,
        JudgmentPoint::TaskTypeAndDefaultWorkflow
            | JudgmentPoint::AgentModelSelection
            | JudgmentPoint::ReviewFindingClassification
            | JudgmentPoint::FailureClassification
    )
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Judgment {
    pub id: JudgmentId,
    pub request: JudgmentRequest,
    pub reply: JudgmentReply,
    pub outcome: JudgmentOutcome,
    pub seq: Seq,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authorization::{ApiFallback, IndependenceRequirement};
    use crate::git_operation::GitOperationKind;
    use std::collections::{BTreeMap, BTreeSet};

    fn key(rev: &str) -> QualificationKey {
        QualificationKey {
            model_rev: rev.into(),
            criteria_rev: "c".into(),
            schema_rev: "s".into(),
            domain: "d".into(),
            dataset_rev: "data".into(),
        }
    }
    fn auth(point: JudgmentPoint, authorized: Option<QualificationKey>) -> Authorization {
        Authorization {
            version: 1,
            allowed_agent_models: Vec::new(),
            retry_limit: 1,
            adversarial_review_limit: 8,
            allowed_git_operations: BTreeSet::<GitOperationKind>::new(),
            api_fallback: ApiFallback::Forbidden,
            auto_adopt_judgment: authorized
                .map(|key| BTreeMap::from([(point, key)]))
                .unwrap_or_default(),
            independence: IndependenceRequirement::None,
            max_concurrent_jobs_global: 1,
            max_concurrent_jobs_per_subscription: 1,
            cancel_running_on_tighten: false,
            require_plan_review_on_risk: false,
            blocked_ask_after_secs: None,
            same_uid_opt_in: false,
            measurement_freeze: None,
            child_claim_allowance: None,
            expiry: None,
        }
    }

    #[test]
    fn promote_truth_table_has_five_adjudicated_cases() {
        let point = JudgmentPoint::ConflictResolutionScope;
        assert_eq!(
            promote(&JudgmentReply::Unavailable, &auth(point, None), point),
            JudgmentOutcome::AskMainAgent(AskReason::NoDeterministicRule)
        );
        assert_eq!(
            promote(&JudgmentReply::NotQualified, &auth(point, None), point),
            JudgmentOutcome::AskMainAgent(AskReason::NotQualified)
        );
        assert_eq!(
            promote(
                &JudgmentReply::Answer {
                    value: serde_json::json!(true),
                    qualification: key("a")
                },
                &auth(point, Some(key("a"))),
                point
            ),
            JudgmentOutcome::Adopted
        );
        assert_eq!(
            promote(
                &JudgmentReply::Answer {
                    value: serde_json::json!(true),
                    qualification: key("b")
                },
                &auth(point, Some(key("a"))),
                point
            ),
            JudgmentOutcome::AskMainAgent(AskReason::KeyMismatch {
                authorized: key("a"),
                replied: key("b")
            })
        );
        assert_eq!(
            promote(
                &JudgmentReply::Answer {
                    value: serde_json::json!(true),
                    qualification: key("a")
                },
                &auth(point, None),
                point
            ),
            JudgmentOutcome::AskMainAgent(AskReason::NotAuthorized)
        );
    }

    #[test]
    fn deterministic_points_fallback_for_every_non_adopted_reply() {
        let points = [
            JudgmentPoint::TaskTypeAndDefaultWorkflow,
            JudgmentPoint::AgentModelSelection,
            JudgmentPoint::ReviewFindingClassification,
            JudgmentPoint::FailureClassification,
        ];
        for point in points {
            let authorized = auth(point, Some(key("approved")));
            let without_authorization = auth(point, None);
            let cases = [
                (
                    JudgmentReply::Unavailable,
                    authorized.clone(),
                    JudgmentOutcome::Fallback,
                ),
                (
                    JudgmentReply::NotQualified,
                    authorized.clone(),
                    JudgmentOutcome::Fallback,
                ),
                (
                    JudgmentReply::Answer {
                        value: serde_json::json!(true),
                        qualification: key("different"),
                    },
                    authorized.clone(),
                    JudgmentOutcome::Fallback,
                ),
                (
                    JudgmentReply::Answer {
                        value: serde_json::json!(true),
                        qualification: key("approved"),
                    },
                    without_authorization,
                    JudgmentOutcome::Fallback,
                ),
            ];
            for (reply, authorization, expected) in cases {
                assert_eq!(promote(&reply, &authorization, point), expected);
            }
            assert_eq!(
                promote(
                    &JudgmentReply::Answer {
                        value: serde_json::json!(true),
                        qualification: key("approved"),
                    },
                    &authorized,
                    point
                ),
                JudgmentOutcome::Adopted
            );
        }
    }

    #[test]
    fn deterministic_rule_table_matches_m1_only_rules() {
        let cases = [
            (JudgmentPoint::ClaimOrSkip, false),
            (JudgmentPoint::TaskTypeAndDefaultWorkflow, true),
            (JudgmentPoint::SizingAndUsageForecast, false),
            (JudgmentPoint::AgentModelSelection, true),
            (JudgmentPoint::ReviewFindingClassification, true),
            (JudgmentPoint::FailureClassification, true),
            (JudgmentPoint::PrCommentBlocking, false),
            (JudgmentPoint::CostControlOptionEvaluation, false),
            (JudgmentPoint::ModelCapabilityEvidence, false),
            (JudgmentPoint::ConflictResolutionScope, false),
        ];
        for (point, expected) in cases {
            assert_eq!(has_deterministic_rule(point), expected);
        }
    }
}
