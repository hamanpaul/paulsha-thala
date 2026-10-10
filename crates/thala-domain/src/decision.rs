use crate::digest::Digest;
use crate::evidence::FindingDisposition;
use crate::ids::{
    CandidateId, ChildName, ClaimId, CommitId, DecisionId, EvidenceId, JudgmentId, NonEmptyString,
    PlanId, Seq, SpecVersionRef,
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionOrigin {
    Core,
    MainAgentCli,
    ManualRecovery,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnswerRecord {
    Approve,
    Reject { reason: NonEmptyString },
    Select { candidate: CandidateId },
    Disposition { disposition: FindingDisposition },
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
        return Ok(DecisionKind::Reject {
            reason: reason.clone(),
        });
    }
    match (question, answer) {
        (Q::FinalApproval(id) | Q::ConflictScopeNeedsApproval(id), AnswerRecord::Approve) => {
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
            let crate::candidate::CandidateIdentity::Git { work_diff, .. } = &candidate.identity
            else {
                return Err(AnswerError::AnswerNotApplicable);
            };
            Ok(DecisionKind::FinalApproval(FinalApproval {
                work_diff: work_diff.clone(),
                spec_version: facts.spec.version,
                source_candidate: candidate.id.clone(),
            }))
        }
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
        (Q::ResolveBlocked(reason), AnswerRecord::Approve) => Ok(DecisionKind::BlockedResolved {
            reason_resolved: blocked_reason_resolution(reason).into(),
        }),
        (
            Q::FindingDisposition { evidence, finding },
            AnswerRecord::Disposition { disposition },
        ) => Ok(DecisionKind::FindingDispositionOverride {
            evidence: evidence.clone(),
            finding: finding.clone(),
            disposition: disposition.clone(),
        }),
        (
            Q::ApproveSpecChange { .. }
            | Q::RejectOrAdjustAuthorization(_)
            | Q::ApproveGateChange { .. }
            | Q::JudgmentFallback(_),
            AnswerRecord::Approve,
        ) => Err(AnswerError::Unsupported),
        _ => Err(AnswerError::AnswerNotApplicable),
    }
}

fn blocked_reason_resolution(reason: &crate::next_step::BlockedReason) -> &'static str {
    use crate::next_step::BlockedReason as B;
    match reason {
        B::SpecContradiction(_) => "規格衝突已排除",
        B::DefinitionUnresolved(_) => "定義問題已處理",
        B::JobRecoveryBlocked(_) => "工作結果阻擋已處理",
        B::InputManifestUnavailable => "輸入清單問題已處理",
        B::AdversarialReviewExhausted { .. } => "對抗審查限制已處理",
        B::RetryExhausted(_) => "重試限制已處理",
        B::AuthorizationInsufficient(_) => "授權問題已處理",
        B::NoEligibleAgentModel => "agent model 可用性已恢復",
        B::BudgetExhausted(_) => "budget 限制已處理",
        B::MergeResultMismatch(_) => "合併結果差異已排除",
        B::RequiredSkillInvalid { .. } => "必要 skill 已修復",
        B::RequiredSkillMissing { .. } => "必要 skill 已補齊",
        B::NoLegalPath { .. } => "可執行路徑已確認",
    }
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
