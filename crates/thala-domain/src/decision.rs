use crate::digest::Digest;
use crate::evidence::FindingDisposition;
use crate::ids::{
    CandidateId, ChildName, ClaimId, CommitId, DecisionId, EvidenceId, JudgmentId, NonEmptyString,
    PlanId, Seq, ShipCandidateId, SpecVersionRef,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinalApproval {
    pub work_diff: crate::ids::WorkDiffId,
    pub spec_version: u32,
    pub source_candidate: CandidateId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ship_candidate_id: Option<ShipCandidateId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    pub id: DecisionId,
    pub claim: Option<ClaimId>,
    pub kind: DecisionKind,
    pub seq: Seq,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionKind {
    FinalApproval(FinalApproval),
    DerivedApproval {
        original: DecisionId,
        new_source: CandidateId,
        resolution_diff: Digest,
        reviewer_evidence: EvidenceId,
        judgment: JudgmentId,
        authorization_version: u32,
    },
    Reject {
        reason: NonEmptyString,
    },
    /// 主 agent 駁回一份衝突解法，交回 builder 重解。資料庫的 kind 欄位沿用 `reject`。
    ConflictResolutionRejected {
        resolution: CandidateId,
        reason: NonEmptyString,
    },
    SpecAdopted {
        spec: SpecVersionRef,
        derived_from: Option<CandidateId>,
    },
    PlanAdopted {
        plan: PlanId,
        revision: u32,
        plan_review: Option<EvidenceId>,
    },
    AuthorizationChanged {
        version: u32,
    },
    ChildClaimAuthorized {
        child: ClaimId,
        #[serde(default)]
        name: ChildName,
    },
    CandidateSelected {
        selected: CandidateId,
        considered: BTreeSet<CandidateId>,
        selection_evidence: BTreeSet<EvidenceId>,
        spec_version: u32,
    },
    CandidateNotRetained {
        commit: CommitId,
        job: crate::job::JobRef,
        reason: NonEmptyString,
    },
    BlockedResolved {
        reason_resolved: String,
    },
    FindingDispositionOverride {
        evidence: EvidenceId,
        finding: String,
        disposition: FindingDisposition,
    },
    /// 附說明的 finding 處置。資料庫的 kind 欄位沿用 `finding_disposition_override`。
    FindingRuling(FindingRulingRecord),
}

/// 主 agent 對一筆 finding 的裁定。`note` 會帶進後續 builder 與 reviewer 的輸入。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FindingRulingRecord {
    pub evidence: EvidenceId,
    pub finding: String,
    pub disposition: FindingDisposition,
    pub note: NonEmptyString,
}

impl DecisionKind {
    /// 主 agent 對某筆 finding 的處置，不論有沒有附說明。
    pub fn finding_disposition(&self) -> Option<(&EvidenceId, &str, &FindingDisposition)> {
        match self {
            Self::FindingDispositionOverride {
                evidence,
                finding,
                disposition,
            } => Some((evidence, finding, disposition)),
            Self::FindingRuling(ruling) => {
                Some((&ruling.evidence, &ruling.finding, &ruling.disposition))
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
/// Identifies the source of a decision. `ManualRecovery` is decision telemetry only;
/// process-exit evidence uses the daemon-owned origin contract and cannot be manually asserted.
pub enum DecisionOrigin {
    Core,
    MainAgentCli,
    ManualRecovery,
}

/// 不認得的欄位必須拒絕，否則主 agent 附上的內容會被默默捨棄。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum AnswerRecord {
    Approve,
    Reject {
        reason: NonEmptyString,
    },
    Select {
        candidate: CandidateId,
    },
    Disposition {
        #[serde(deserialize_with = "complete_disposition")]
        disposition: FindingDisposition,
    },
    /// 與 `Disposition` 相同，另附裁定說明。
    Ruling {
        #[serde(deserialize_with = "complete_disposition")]
        disposition: FindingDisposition,
        note: NonEmptyString,
    },
    Retry(crate::retry::RetryAnswerRecord),
}

/// `FindingDisposition` 也用來解析 reviewer 輸出，那裡容許多餘的鍵。主 agent 的回答則要整份保留。
fn complete_disposition<'de, D>(deserializer: D) -> Result<FindingDisposition, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error;
    let value = serde_json::Value::deserialize(deserializer)?;
    let parsed = FindingDisposition::deserialize(&value).map_err(D::Error::custom)?;
    if serde_json::to_value(&parsed).map_err(D::Error::custom)? != value {
        return Err(D::Error::custom(format!(
            "disposition 含有不認得的欄位：收到 {value}"
        )));
    }
    Ok(parsed)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnswerRequest {
    pub claim: ClaimId,
    pub question: crate::next_step::Question,
    pub answer: AnswerRecord,
    pub origin: DecisionOrigin,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AnswerError {
    #[error("問題不在目前的下一步中")]
    QuestionNotOpen,
    #[error("此問題不接受這種回答")]
    AnswerNotApplicable,
    #[error("再給的重試次數須為 1 到 {}", crate::retry::MAX_ADDITIONAL)]
    RetryCountOutOfRange,
    #[error("指定的模型不在授權名單，或不符合這個 stage 的角色、等級、獨立性或調度策略")]
    ModelNotAllowed,
    #[error("M3 不支援此問題的核准回答；可 reject，或以 submit 提交新版本")]
    Unsupported,
}

pub fn decision_for_answer(
    question: &crate::next_step::Question,
    answer: &AnswerRecord,
    facts: &crate::facts::ClaimFacts,
) -> Result<DecisionKind, AnswerError> {
    use crate::next_step::Question as Q;
    if let AnswerRecord::Reject { reason } = answer {
        let reason = reason.clone();
        return Ok(match question {
            Q::ConflictScopeNeedsApproval {
                resolution_candidate,
                ..
            } => DecisionKind::ConflictResolutionRejected {
                resolution: resolution_candidate.clone(),
                reason,
            },
            _ => DecisionKind::Reject { reason },
        });
    }
    match (question, answer) {
        (
            Q::SplitPlan {
                plan,
                revision,
                digest,
            },
            AnswerRecord::Approve,
        ) => {
            let (output, _) = crate::next_step::plan_review::latest_output(facts)
                .ok_or(AnswerError::AnswerNotApplicable)?;
            if output.id != *plan
                || output.revision != *revision
                || Digest::of(&output) != *digest
                || !crate::next_step::plan_review::sizing_needs_answer(facts, &output)
            {
                return Err(AnswerError::AnswerNotApplicable);
            }
            Ok(DecisionKind::BlockedResolved {
                reason_resolved: crate::next_step::plan_review::sizing_resolution(&output),
            })
        }
        (Q::ApproveGateChange { gate, candidate }, AnswerRecord::Approve) => {
            // 綁定內容無法從 facts 解出（無 plan、gate 未 pin、candidate 不存在）時，視為目前不支援。
            let pin = facts
                .plan
                .as_ref()
                .and_then(|plan| plan.gate_pins.iter().find(|pin| &pin.gate == gate))
                .ok_or(AnswerError::Unsupported)?;
            if !facts.candidates.iter().any(|value| &value.id == candidate) {
                return Err(AnswerError::Unsupported);
            }
            let reason_resolved = crate::gate::gate_change_resolution(
                &facts.claim.id,
                facts.spec.version,
                candidate,
                gate,
                &pin.identity(),
            );
            // 已有相同綁定的核准時，重送同一回答不再新增 decision。
            if facts.decisions.iter().any(|decision| {
                decision.claim.as_ref() == Some(&facts.claim.id)
                    && matches!(&decision.kind, DecisionKind::BlockedResolved { reason_resolved: existing } if *existing == reason_resolved)
            }) {
                return Err(AnswerError::AnswerNotApplicable);
            }
            Ok(DecisionKind::BlockedResolved { reason_resolved })
        }
        (Q::FinalApproval(id), AnswerRecord::Approve) => {
            let ship = facts
                .ship_candidates
                .iter()
                .find(|ship| &ship.id == id)
                .ok_or(AnswerError::AnswerNotApplicable)?;
            let candidate = facts
                .candidates
                .iter()
                .find(|candidate| candidate.id == ship.source)
                .ok_or(AnswerError::AnswerNotApplicable)?;
            final_approval(candidate, None, facts)
        }
        (
            Q::ConflictScopeNeedsApproval {
                ship_candidate_id,
                resolution_candidate,
            },
            AnswerRecord::Approve,
        ) => {
            let ship = facts
                .ship_candidates
                .iter()
                .find(|ship| ship.id == *ship_candidate_id && ship.conflict.is_some())
                .filter(|ship| ship.expected_target.commit == facts.merge_queue.current_tip)
                .ok_or(AnswerError::AnswerNotApplicable)?;
            let candidate = facts
                .candidates
                .iter()
                .filter(|candidate| candidate.claim == facts.claim.id)
                .filter(|candidate| {
                    matches!(
                        &candidate.lineage.origin,
                        crate::candidate::CandidateOrigin::ConflictResolution {
                            ship_candidate,
                            ..
                        } if ship_candidate == &ship.id
                    )
                })
                .max_by(|left, right| {
                    (
                        left.accepted.as_ref().map_or(0, |accepted| accepted.seq.0),
                        &left.id,
                    )
                        .cmp(&(
                            right.accepted.as_ref().map_or(0, |accepted| accepted.seq.0),
                            &right.id,
                        ))
                })
                .ok_or(AnswerError::AnswerNotApplicable)?;
            if candidate.id != *resolution_candidate || candidate.accepted.is_none() {
                return Err(AnswerError::AnswerNotApplicable);
            }
            final_approval(candidate, Some(ship.id.clone()), facts)
        }
        _ => match (question, answer) {
            (Q::SelectCandidate { considered }, AnswerRecord::Select { candidate }) => {
                if !considered.contains(candidate)
                    || !facts
                        .candidates
                        .iter()
                        .any(|value| &value.id == candidate && value.accepted.is_some())
                {
                    return Err(AnswerError::AnswerNotApplicable);
                }
                let selection_evidence = facts
                    .evidence
                    .iter()
                    .filter(|evidence| {
                        evidence.accepted
                            && match (&evidence.subject, &evidence.verdict) {
                                (
                                    crate::evidence::EvidenceSubject::CandidatePair { left, right },
                                    crate::evidence::EvidenceVerdict::Preferred { winner },
                                ) => {
                                    considered.contains(left)
                                        && considered.contains(right)
                                        && considered.contains(winner)
                                }
                                _ => false,
                            }
                    })
                    .map(|evidence| evidence.id.clone())
                    .collect();
                Ok(DecisionKind::CandidateSelected {
                    selected: candidate.clone(),
                    considered: considered.clone(),
                    selection_evidence,
                    spec_version: facts.spec.version,
                })
            }
            (Q::ApproveChildClaim(name), AnswerRecord::Approve) => {
                Ok(DecisionKind::ChildClaimAuthorized {
                    child: ClaimId::from(name.as_ref()),
                    name: name.clone(),
                })
            }
            (
                Q::ResolveBlocked(crate::next_step::BlockedReason::RetryExhausted(stage)),
                AnswerRecord::Retry(answer),
            ) => crate::retry::grant(facts, stage, answer),
            // R101-C2（F9）：這兩種耗盡次數只增不減、推導不讀 `BlockedResolved`，Approve 只會多記一筆
            // 無法前進的介入。已排入的 request（升級前或舊 view 送出）以「回答不適用」結清。
            (
                Q::ResolveBlocked(
                    crate::next_step::BlockedReason::RetryExhausted(_)
                    | crate::next_step::BlockedReason::AdversarialReviewExhausted { .. },
                ),
                AnswerRecord::Approve,
            ) => Err(AnswerError::AnswerNotApplicable),
            (Q::ResolveBlocked(reason), AnswerRecord::Approve)
                if crate::next_step::authorization_revision_block(reason).is_some() =>
            {
                Err(AnswerError::AnswerNotApplicable)
            }
            (Q::ResolveBlocked(reason), AnswerRecord::Approve) => {
                Ok(DecisionKind::BlockedResolved {
                    reason_resolved: blocked_reason_resolution(reason),
                })
            }
            (
                Q::FindingDisposition { evidence, finding }
                | Q::BuilderBlocker {
                    blocker:
                        crate::job::BuilderBlockerRecord {
                            evidence, finding, ..
                        },
                    ..
                },
                AnswerRecord::Disposition { disposition }
                | AnswerRecord::Ruling { disposition, .. },
            ) => Ok(finding_decision(
                evidence,
                finding.clone(),
                disposition,
                answer,
            )),
            // M5 出關 P1（B-06，issue #41）：spec_issue 以 Disposition 回答，覆寫該 evidence 中仍為
            // SpecIssue 的第一筆 finding；回答本身是 SpecIssue 或已無 SpecIssue 時不寫 decision。
            (
                Q::ApproveSpecChange { evidence },
                AnswerRecord::Disposition { disposition }
                | AnswerRecord::Ruling { disposition, .. },
            ) => {
                if *disposition == FindingDisposition::SpecIssue {
                    return Err(AnswerError::AnswerNotApplicable);
                }
                let finding = crate::next_step::first_spec_issue_finding(facts, evidence)
                    .ok_or(AnswerError::AnswerNotApplicable)?;
                Ok(finding_decision(evidence, finding, disposition, answer))
            }
            (
                Q::ApproveSpecChange { .. }
                | Q::RejectOrAdjustAuthorization(_)
                | Q::JudgmentFallback(_),
                AnswerRecord::Approve,
            ) => Err(AnswerError::Unsupported),
            _ => Err(AnswerError::AnswerNotApplicable),
        },
    }
}

fn finding_decision(
    evidence: &EvidenceId,
    finding: String,
    disposition: &FindingDisposition,
    answer: &AnswerRecord,
) -> DecisionKind {
    let (evidence, disposition) = (evidence.clone(), disposition.clone());
    match answer {
        AnswerRecord::Ruling { note, .. } => DecisionKind::FindingRuling(FindingRulingRecord {
            evidence,
            finding,
            disposition,
            note: note.clone(),
        }),
        _ => DecisionKind::FindingDispositionOverride {
            evidence,
            finding,
            disposition,
        },
    }
}

fn final_approval(
    candidate: &crate::candidate::Candidate,
    ship_candidate_id: Option<ShipCandidateId>,
    facts: &crate::facts::ClaimFacts,
) -> Result<DecisionKind, AnswerError> {
    let crate::candidate::CandidateIdentity::Git { work_diff, .. } = &candidate.identity else {
        return Err(AnswerError::AnswerNotApplicable);
    };
    Ok(DecisionKind::FinalApproval(FinalApproval {
        work_diff: work_diff.clone(),
        spec_version: facts.spec.version,
        source_candidate: candidate.id.clone(),
        ship_candidate_id,
    }))
}

fn blocked_reason_resolution(reason: &crate::next_step::BlockedReason) -> String {
    crate::projection::blocked_label(reason)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::SpecId;

    #[test]
    fn decision_kind_all_variants_serialize_and_round_trip() {
        let candidate = CandidateId("candidate".into());
        let evidence = EvidenceId("evidence".into());
        let values = vec![
            DecisionKind::FinalApproval(FinalApproval {
                work_diff: crate::ids::WorkDiffId::from("diff"),
                spec_version: 1,
                source_candidate: candidate.clone(),
                ship_candidate_id: None,
            }),
            DecisionKind::DerivedApproval {
                original: DecisionId("d0".into()),
                new_source: candidate.clone(),
                resolution_diff: Digest([1; 32]),
                reviewer_evidence: evidence.clone(),
                judgment: JudgmentId("j".into()),
                authorization_version: 1,
            },
            DecisionKind::Reject {
                reason: NonEmptyString::new("no").unwrap(),
            },
            DecisionKind::SpecAdopted {
                spec: SpecVersionRef {
                    spec_id: SpecId("s".into()),
                    version: 1,
                },
                derived_from: Some(candidate.clone()),
            },
            DecisionKind::PlanAdopted {
                plan: PlanId("p".into()),
                revision: 1,
                plan_review: Some(evidence.clone()),
            },
            DecisionKind::AuthorizationChanged { version: 2 },
            DecisionKind::ChildClaimAuthorized {
                child: ClaimId("child".into()),
                name: ChildName::default(),
            },
            DecisionKind::BlockedResolved {
                reason_resolved: "fixed".into(),
            },
            DecisionKind::FindingDispositionOverride {
                evidence,
                finding: "f".into(),
                disposition: FindingDisposition::Repair,
            },
        ];
        for value in values {
            let encoded = serde_json::to_string(&value).unwrap();
            assert_eq!(
                serde_json::from_str::<DecisionKind>(&encoded).unwrap(),
                value
            );
        }
    }
}
