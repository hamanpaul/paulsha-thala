use crate::authorization::AgentModel;
use crate::candidate::{Candidate, CandidateOrigin, SubjectSurfaces, Surface};
use crate::digest::Digest;
use crate::gate::Gate;
use crate::gate::GateIdentity;
use crate::ids::{
    AcceptanceCriterionId, BuildId, CandidateId, ClaimId, DomainError, EvidenceId, NonEmptyString,
    PlanId, Seq, ShipCandidateId, SpecVersionRef,
};
use crate::job::{Job, JobOutcome, JobRef, JobResult, ResultAcceptance};
use crate::persona::Persona;
use crate::workflow::WorkflowKind;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum EvidenceSubject {
    Candidate(CandidateId),
    ShipCandidate(ShipCandidateId),
    Spec(SpecVersionRef),
    CandidatePair {
        left: CandidateId,
        right: CandidateId,
    },
    Plan {
        plan: PlanId,
        revision: u32,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
enum EvidenceSubjectWire {
    Candidate(CandidateId),
    ShipCandidate(ShipCandidateId),
    Spec(SpecVersionRef),
    CandidatePair {
        left: CandidateId,
        right: CandidateId,
    },
    Plan {
        plan: PlanId,
        revision: u32,
    },
}

impl<'de> Deserialize<'de> for EvidenceSubject {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        match EvidenceSubjectWire::deserialize(deserializer)? {
            EvidenceSubjectWire::Candidate(id) => Ok(Self::Candidate(id)),
            EvidenceSubjectWire::ShipCandidate(id) => Ok(Self::ShipCandidate(id)),
            EvidenceSubjectWire::Spec(spec) => Ok(Self::Spec(spec)),
            EvidenceSubjectWire::CandidatePair { left, right } if left < right => {
                Ok(Self::CandidatePair { left, right })
            }
            EvidenceSubjectWire::CandidatePair { .. } => Err(serde::de::Error::custom(
                "candidate pair must have distinct ids in ascending order",
            )),
            EvidenceSubjectWire::Plan { plan, revision } => Ok(Self::Plan { plan, revision }),
        }
    }
}

impl EvidenceSubject {
    pub fn candidate_pair(a: CandidateId, b: CandidateId) -> Result<Self, DomainError> {
        if a == b {
            return Err(DomainError::CandidatePairDegenerate);
        }
        let (left, right) = if a < b { (a, b) } else { (b, a) };
        Ok(Self::CandidatePair { left, right })
    }
}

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
    Preferred { winner: CandidateId },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EvidenceWire {
    id: EvidenceId,
    claim: ClaimId,
    subject: EvidenceSubject,
    producer: EvidenceProducer,
    criteria: BTreeSet<AcceptanceCriterionId>,
    required_surfaces: BTreeMap<Surface, Digest>,
    verdict: EvidenceVerdict,
    origin: JobRef,
    provenance: Provenance,
    freshness: Option<FreshnessRule>,
    accepted: bool,
}

impl<'de> Deserialize<'de> for Evidence {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let wire = EvidenceWire::deserialize(deserializer)?;
        let value = Self {
            id: wire.id,
            claim: wire.claim,
            subject: wire.subject,
            producer: wire.producer,
            criteria: wire.criteria,
            required_surfaces: wire.required_surfaces,
            verdict: wire.verdict,
            origin: wire.origin,
            provenance: wire.provenance,
            freshness: wire.freshness,
            accepted: wire.accepted,
        };
        validate_preferred_wire_shape(&value.subject, &value.verdict)
            .map_err(serde::de::Error::custom)?;
        let persona = value.provenance.persona;
        Self::new(value, persona).map_err(serde::de::Error::custom)
    }
}

impl Evidence {
    pub fn new(value: Self, origin_persona: Persona) -> Result<Self, DomainError> {
        if origin_persona == Persona::Builder || value.provenance.persona == Persona::Builder {
            return Err(DomainError::EvidenceBuilderOrigin);
        }
        Ok(value)
    }
}

fn validate_preferred_wire_shape(
    subject: &EvidenceSubject,
    verdict: &EvidenceVerdict,
) -> Result<(), DomainError> {
    if matches!(verdict, EvidenceVerdict::Preferred { .. })
        && !matches!(subject, EvidenceSubject::CandidatePair { .. })
    {
        return Err(DomainError::EvidenceVerdictSubjectMismatch);
    }
    Ok(())
}

fn validate_subject_verdict(
    subject: &EvidenceSubject,
    verdict: &EvidenceVerdict,
) -> Result<(), DomainError> {
    match (subject, verdict) {
        (EvidenceSubject::CandidatePair { left, right }, EvidenceVerdict::Preferred { winner })
            if left < right && (winner == left || winner == right) =>
        {
            Ok(())
        }
        (EvidenceSubject::CandidatePair { .. }, EvidenceVerdict::Preferred { .. }) => {
            Err(DomainError::EvidenceVerdictSubjectMismatch)
        }
        (EvidenceSubject::CandidatePair { .. }, _) | (_, EvidenceVerdict::Preferred { .. }) => {
            Err(DomainError::EvidenceVerdictSubjectMismatch)
        }
        _ => Ok(()),
    }
}

pub fn evidence_surfaces_complete(ev: &Evidence, gate: &Gate) -> Result<(), DomainError> {
    for surface in &gate.evidence_surfaces {
        if !ev.required_surfaces.contains_key(surface) {
            return Err(DomainError::EvidenceSurfacesIncomplete(*surface));
        }
    }
    Ok(())
}

pub fn evidence_admissible(
    ev: &Evidence,
    origin: &Job,
    results: &[(JobResult, ResultAcceptance)],
    gates: &[Gate],
    candidates: &[Candidate],
) -> Result<(), DomainError> {
    if origin.persona == Persona::Builder || ev.provenance.persona == Persona::Builder {
        return Err(DomainError::EvidenceBuilderOrigin);
    }
    if origin.r#ref != ev.origin {
        return Err(DomainError::EvidenceOriginNotCompleted);
    }
    let completed = results.iter().find_map(|(result, acceptance)| {
        (result.binding.job == ev.origin
            && matches!(acceptance, ResultAcceptance::Applied)
            && matches!(result.outcome, JobOutcome::Completed { .. }))
        .then_some(result)
    });
    let Some(result) = completed else {
        return Err(DomainError::EvidenceOriginNotCompleted);
    };
    if matches!(ev.producer, EvidenceProducer::Gate { .. })
        && matches!(ev.verdict, EvidenceVerdict::Pass)
        && result.terminal_exit != Some(0)
    {
        return Err(DomainError::EvidenceOriginNotCompleted);
    }
    if let EvidenceProducer::Gate { identity } = ev.producer {
        let Some(gate) = gates.iter().find(|gate| gate.identity() == identity) else {
            return Err(DomainError::EvidenceGateUnknown(identity));
        };
        evidence_surfaces_complete(ev, gate)?;
    }
    validate_subject_verdict(&ev.subject, &ev.verdict)?;
    let subject_is_job_input = match &ev.subject {
        EvidenceSubject::Candidate(candidate) => {
            origin.input.candidate_input.as_ref() == Some(candidate)
                || candidates
                    .iter()
                    .find(|input| &input.id == candidate)
                    .is_some_and(|input| {
                        // §4.3(6) names candidate_input, while §6.4(2)'s selector
                        // explicitly receives the candidate set through seed_inputs.
                        // Treat that exact ID -> BuildId manifest entry as the same
                        // subject binding; candidates outside it remain inadmissible.
                        origin.input.seed_inputs.get(candidate.as_ref())
                            == Some(&BuildId::of_candidate(&input.identity).0)
                    })
        }
        EvidenceSubject::ShipCandidate(ship_candidate) => {
            origin.input.ship_candidate_input.as_ref() == Some(ship_candidate)
        }
        EvidenceSubject::CandidatePair { left, right } => {
            let candidate_build = |id: &CandidateId| {
                candidates
                    .iter()
                    .find(|candidate| &candidate.id == id)
                    .map(|candidate| BuildId::of_candidate(&candidate.identity).0)
            };
            let left_build = candidate_build(left);
            let right_build = candidate_build(right);
            left_build.is_some_and(|build| origin.input.seed_inputs.get("left") == Some(&build))
                && right_build
                    .is_some_and(|build| origin.input.seed_inputs.get("right") == Some(&build))
        }
        EvidenceSubject::Spec(_) | EvidenceSubject::Plan { .. } => {
            origin.input.candidate_input.is_none() && origin.input.ship_candidate_input.is_none()
        }
    };
    if !subject_is_job_input {
        return Err(DomainError::EvidenceSubjectNotJobInput);
    }
    if ev.provenance.agent_model != origin.agent_model || ev.provenance.persona != origin.persona {
        return Err(DomainError::EvidenceProvenanceMismatch);
    }
    Ok(())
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum FreshnessRule {
    ValidUntilSeq(Seq),
}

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

pub fn evidence_applicability(
    ev: &Evidence,
    subject: &EvidenceSubject,
    current: &SubjectSurfaces,
    pins: &[GateIdentity],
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
        if current.surfaces.get(surface) != Some(digest) {
            return Applicability::NotApplicable(NotApplicableReason::SurfaceChanged(*surface));
        }
    }
    if let Some(FreshnessRule::ValidUntilSeq(valid_until)) = &ev.freshness {
        // Seq(0) is the projection helpers' unavailable-observation sentinel. Without an
        // observed sequence we cannot prove freshness, so reject the evidence closed.
        if current.observed_seq.0 == 0 || current.observed_seq.0 > valid_until.0 {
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
        SubjectSurfaces::new(BTreeMap::from([(Surface::Base, Digest([1; 32]))]), Seq(1))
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
            evidence_applicability(&ev, &subject(), &surfaces(), &pins()),
            Applicability::Applicable
        );
        let mut changed = ev.clone();
        changed.accepted = false;
        assert_eq!(
            evidence_applicability(&changed, &subject(), &surfaces(), &pins()),
            Applicability::NotApplicable(NotApplicableReason::NotAccepted)
        );
        assert_eq!(
            evidence_applicability(
                &ev,
                &EvidenceSubject::Candidate(CandidateId("other".into())),
                &surfaces(),
                &pins()
            ),
            Applicability::NotApplicable(NotApplicableReason::SubjectMismatch)
        );
        let mut changed = ev.clone();
        changed.producer = EvidenceProducer::Gate {
            identity: GateIdentity(Digest([8; 32])),
        };
        assert_eq!(
            evidence_applicability(&changed, &subject(), &surfaces(), &[]),
            Applicability::NotApplicable(NotApplicableReason::GateNotPinned(GateIdentity(Digest(
                [8; 32]
            ))))
        );
        assert_eq!(
            evidence_applicability(
                &ev,
                &subject(),
                &SubjectSurfaces::new(BTreeMap::new(), Seq(1)),
                &pins()
            ),
            Applicability::NotApplicable(NotApplicableReason::SurfaceChanged(Surface::Base))
        );
        assert_eq!(
            evidence_applicability(
                &ev,
                &subject(),
                &SubjectSurfaces::new(BTreeMap::from([(Surface::Base, Digest([2; 32]))]), Seq(1),),
                &pins()
            ),
            Applicability::NotApplicable(NotApplicableReason::SurfaceChanged(Surface::Base))
        );
        let mut expired = ev;
        expired.freshness = Some(FreshnessRule::ValidUntilSeq(Seq(3)));
        assert_eq!(
            evidence_applicability(
                &expired,
                &subject(),
                &SubjectSurfaces::new(surfaces().surfaces, Seq(4)),
                &pins()
            ),
            Applicability::NotApplicable(NotApplicableReason::FreshnessExpired)
        );
        assert_eq!(
            evidence_applicability(
                &expired,
                &subject(),
                &SubjectSurfaces::new(surfaces().surfaces, Seq(3)),
                &pins()
            ),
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
            evidence_applicability(&original, &subject(), &surfaces(), &pins()),
            evidence_applicability(&changed, &subject(), &surfaces(), &pins())
        );
    }

    #[test]
    fn evidence_applicability_fails_closed_without_an_observed_sequence() {
        let mut ev = evidence();
        ev.freshness = Some(FreshnessRule::ValidUntilSeq(Seq(100)));
        let current = SubjectSurfaces::new(surfaces().surfaces, Seq(0));

        assert_eq!(
            evidence_applicability(&ev, &subject(), &current, &pins()),
            Applicability::NotApplicable(NotApplicableReason::FreshnessExpired)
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

    #[test]
    fn evidence_deserialization_rejects_builder_provenance() {
        let mut value = serde_json::to_value(evidence()).unwrap();
        value["provenance"]["persona"] = serde_json::json!("builder");
        assert!(serde_json::from_value::<Evidence>(value).is_err());
    }
}
#[cfg(test)]
#[path = "m2_domain_type_tests/evidence.rs"]
mod m2_evidence_wp1_tests;
