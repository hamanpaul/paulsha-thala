use crate::authorization::AgentModel;
use crate::candidate::{CandidateOrigin, SubjectSurfaces, Surface};
use crate::digest::Digest;
use crate::gate::GateIdentity;
use crate::ids::{
    AcceptanceCriterionId, CandidateId, ClaimId, DomainError, EvidenceId, NonEmptyString, Seq,
    ShipCandidateId, SpecVersionRef,
};
use crate::job::JobRef;
use crate::persona::Persona;
use crate::workflow::WorkflowKind;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

macro_rules! public_enum {
    ($name:ident { $($body:tt)* }) => {
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($body)* }
    };
}

public_enum!(EvidenceSubject {
    Candidate(CandidateId),
    ShipCandidate(ShipCandidateId),
    Spec(SpecVersionRef),
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceProducer {
    Gate { identity: GateIdentity },
    Reviewer { round: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceVerdict {
    Pass,
    Fail { findings: Vec<Finding> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub id: EvidenceId,
    pub claim: ClaimId,
    pub subject: EvidenceSubject,
    pub producer: EvidenceProducer,
    pub criteria: BTreeSet<AcceptanceCriterionId>,
    pub required_surfaces: BTreeMap<Surface, Digest>,
    pub verdict: EvidenceVerdict,
    pub origin: JobRef,
    pub provenance: Provenance,
    pub freshness: Option<FreshnessRule>,
    pub accepted: bool,
}

impl Evidence {
    pub fn new(value: Self, origin_persona: Persona) -> Result<Self, DomainError> {
        if origin_persona == Persona::Builder || value.provenance.persona == Persona::Builder {
            return Err(DomainError::EvidenceBuilderOrigin);
        }
        Ok(value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Finding {
    pub id: String,
    pub disposition: FindingDisposition,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingDisposition {
    Repair,
    ReReview,
    SpecIssue,
    Dismissed { reason: NonEmptyString },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provenance {
    pub agent_model: AgentModel,
    pub persona: Persona,
    pub workflow_kind: WorkflowKind,
    pub candidate_origin: Option<CandidateOrigin>,
}

public_enum!(FreshnessRule {
    ValidUntilSeq(Seq),
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Applicability {
    Applicable,
    NotApplicable(NotApplicableReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotApplicableReason {
    NotAccepted,
    SubjectMismatch,
    SurfaceChanged(Surface),
    GateNotPinned(GateIdentity),
    FreshnessExpired,
}

/// Evaluates freshness at `current_seq`; the spec's four-argument signature omits this input.
pub fn evidence_applicability(
    ev: &Evidence,
    subject: &EvidenceSubject,
    current: &SubjectSurfaces,
    pins: &[GateIdentity],
    current_seq: Seq,
) -> Applicability {
    applicability_at(ev, subject, current, pins, current_seq)
}

fn applicability_at(
    ev: &Evidence,
    subject: &EvidenceSubject,
    current: &SubjectSurfaces,
    pins: &[GateIdentity],
    current_seq: Seq,
) -> Applicability {
    if !ev.accepted {
        return Applicability::NotApplicable(NotApplicableReason::NotAccepted);
    }
    if ev.subject != *subject {
        return Applicability::NotApplicable(NotApplicableReason::SubjectMismatch);
    }
    if let EvidenceProducer::Gate { identity } = ev.producer {
        if !pins.contains(&identity) {
            return Applicability::NotApplicable(NotApplicableReason::GateNotPinned(identity));
        }
    }
    for (surface, digest) in &ev.required_surfaces {
        if current.0.get(surface) != Some(digest) {
            return Applicability::NotApplicable(NotApplicableReason::SurfaceChanged(*surface));
        }
    }
    if let Some(FreshnessRule::ValidUntilSeq(valid_until)) = &ev.freshness {
        if current_seq.0 > valid_until.0 {
            return Applicability::NotApplicable(NotApplicableReason::FreshnessExpired);
        }
    }
    Applicability::Applicable
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::candidate::Surface;
    use crate::ids::JobId;

    fn evidence() -> Evidence {
        Evidence {
            id: EvidenceId("e".into()),
            claim: ClaimId("c".into()),
            subject: EvidenceSubject::Candidate(CandidateId("candidate".into())),
            producer: EvidenceProducer::Gate {
                identity: GateIdentity(Digest([7; 32])),
            },
            criteria: BTreeSet::new(),
            required_surfaces: BTreeMap::from([(Surface::Base, Digest([1; 32]))]),
            verdict: EvidenceVerdict::Pass,
            origin: JobRef {
                job: JobId("j".into()),
                attempt: 1,
            },
            provenance: Provenance {
                agent_model: AgentModel {
                    harness: "h".into(),
                    model: "m".into(),
                },
                persona: Persona::Reviewer,
                workflow_kind: WorkflowKind::SatisfyUntilDone,
                candidate_origin: None,
            },
            freshness: None,
            accepted: true,
        }
    }
    fn surfaces() -> SubjectSurfaces {
        SubjectSurfaces(BTreeMap::from([(Surface::Base, Digest([1; 32]))]))
    }
    fn subject() -> EvidenceSubject {
        EvidenceSubject::Candidate(CandidateId("candidate".into()))
    }
    fn pins() -> [GateIdentity; 1] {
        [GateIdentity(Digest([7; 32]))]
    }

    #[test]
    fn evidence_applicability_covers_five_not_applicable_reasons_and_applicable() {
        let ev = evidence();
        assert_eq!(
            evidence_applicability(&ev, &subject(), &surfaces(), &pins(), Seq(1)),
            Applicability::Applicable
        );
        let mut changed = ev.clone();
        changed.accepted = false;
        assert_eq!(
            evidence_applicability(&changed, &subject(), &surfaces(), &pins(), Seq(1)),
            Applicability::NotApplicable(NotApplicableReason::NotAccepted)
        );
        assert_eq!(
            evidence_applicability(
                &ev,
                &EvidenceSubject::Candidate(CandidateId("other".into())),
                &surfaces(),
                &pins(),
                Seq(1)
            ),
            Applicability::NotApplicable(NotApplicableReason::SubjectMismatch)
        );
        let mut changed = ev.clone();
        changed.producer = EvidenceProducer::Gate {
            identity: GateIdentity(Digest([8; 32])),
        };
        assert_eq!(
            evidence_applicability(&changed, &subject(), &surfaces(), &[], Seq(1)),
            Applicability::NotApplicable(NotApplicableReason::GateNotPinned(GateIdentity(Digest(
                [8; 32]
            ))))
        );
        assert_eq!(
            evidence_applicability(
                &ev,
                &subject(),
                &SubjectSurfaces(BTreeMap::new()),
                &pins(),
                Seq(1)
            ),
            Applicability::NotApplicable(NotApplicableReason::SurfaceChanged(Surface::Base))
        );
        let mut expired = ev;
        expired.freshness = Some(FreshnessRule::ValidUntilSeq(Seq(3)));
        assert_eq!(
            evidence_applicability(&expired, &subject(), &surfaces(), &pins(), Seq(4)),
            Applicability::NotApplicable(NotApplicableReason::FreshnessExpired)
        );
        assert_eq!(
            evidence_applicability(&expired, &subject(), &surfaces(), &pins(), Seq(3)),
            Applicability::Applicable
        );
    }

    #[test]
    fn evidence_applicability_ignores_provenance_changes() {
        let original = evidence();
        let mut changed = original.clone();
        changed.provenance.agent_model.model = "other".into();
        changed.provenance.persona = Persona::Planner;
        changed.provenance.workflow_kind = WorkflowKind::CrossValidation;
        assert_eq!(
            evidence_applicability(&original, &subject(), &surfaces(), &pins(), Seq(1)),
            evidence_applicability(&changed, &subject(), &surfaces(), &pins(), Seq(1))
        );
    }

    #[test]
    fn evidence_new_rejects_builder_origin() {
        let ev = evidence();
        assert_eq!(
            Evidence::new(ev.clone(), Persona::Builder),
            Err(DomainError::EvidenceBuilderOrigin)
        );
        assert_eq!(Evidence::new(ev.clone(), Persona::Reviewer), Ok(ev));
        let mut builder_record = evidence();
        builder_record.provenance.persona = Persona::Builder;
        assert_eq!(
            Evidence::new(builder_record, Persona::Reviewer),
            Err(DomainError::EvidenceBuilderOrigin)
        );
    }
}
