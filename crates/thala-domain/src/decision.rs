use crate::digest::Digest;
use crate::evidence::FindingDisposition;
use crate::ids::{
    CandidateId, ChildName, ClaimId, CommitId, DecisionId, EvidenceId, JudgmentId, NonEmptyString,
    PlanId, Seq, SpecVersionRef,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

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
