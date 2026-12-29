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
    evidence_admissible_with_results(
        ev,
        origin,
        results,
        |identity| gates.iter().find(|gate| gate.identity() == identity),
        |id| candidates.iter().find(|input| &input.id == id),
    )
}

// 直接使用借來的結果，與 store 傳入的自有結果共用所有檢查和拒絕順序。
pub(crate) fn evidence_admissible_with_results<'a, R: std::borrow::Borrow<JobResult>>(
    ev: &Evidence,
    origin: &Job,
    results: &[(R, ResultAcceptance)],
    gate_by_identity: impl FnOnce(GateIdentity) -> Option<&'a Gate>,
    mut candidate_by_id: impl FnMut(&CandidateId) -> Option<&'a Candidate>,
) -> Result<(), DomainError> {
    if origin.persona == Persona::Builder || ev.provenance.persona == Persona::Builder {
        return Err(DomainError::EvidenceBuilderOrigin);
    }
    if origin.r#ref != ev.origin {
        return Err(DomainError::EvidenceOriginNotCompleted);
    }
    let completed = results.iter().find_map(|(result, acceptance)| {
        let result = result.borrow();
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
        let Some(gate) = gate_by_identity(identity) else {
            return Err(DomainError::EvidenceGateUnknown(identity));
        };
        evidence_surfaces_complete(ev, gate)?;
    }
    validate_subject_verdict(&ev.subject, &ev.verdict)?;
    let subject_is_job_input = match &ev.subject {
        EvidenceSubject::Candidate(candidate) => {
            origin.input.candidate_input.as_ref() == Some(candidate)
                || (matches!(ev.producer, EvidenceProducer::Reviewer { .. })
                    && origin.input.candidate_input.is_none()
                    && origin.input.ship_candidate_input.is_none()
                    && candidate_by_id(candidate).is_some_and(|input| {
                        origin.input.seed_inputs.get(candidate.as_ref())
                            == Some(&BuildId::of_candidate(&input.identity).0)
                    }))
        }
        EvidenceSubject::ShipCandidate(ship_candidate) => {
            origin.input.ship_candidate_input.as_ref() == Some(ship_candidate)
        }
        EvidenceSubject::CandidatePair { left, right } => {
            let mut candidate_build = |id: &CandidateId| {
                candidate_by_id(id).map(|candidate| BuildId::of_candidate(&candidate.identity).0)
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
    evidence_applicability_with_pins(ev, subject, current, |id| pins.contains(id))
}

pub(crate) fn evidence_applicability_with_pins(
    ev: &Evidence,
    subject: &EvidenceSubject,
    current: &SubjectSurfaces,
    pinned: impl FnOnce(&GateIdentity) -> bool,
) -> Applicability {
    if !ev.accepted {
        return Applicability::NotApplicable(NotApplicableReason::NotAccepted);
    }
    if ev.subject != *subject {
        return Applicability::NotApplicable(NotApplicableReason::SubjectMismatch);
    }
    if let EvidenceProducer::Gate { identity } = ev.producer {
        if !pinned(&identity) {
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

// ---- M5 first-review quality（規格 §4.11、§10.4；WP1）----

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualityDimensionKind {
    Correctness,
    Maintainability,
    ScopeDiscipline,
    TestChangeQuality,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualityMissingReason {
    Absent,     // payload 沒有 quality 鍵
    Malformed,  // 不是物件、鍵不認得、值不是整數
    OutOfRange, // 分數不在 1..=5
    Incomplete, // 四維缺任一
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualityCaptureKind {
    Reported {
        scores: BTreeMap<QualityDimensionKind, u8>,
    }, // 四維齊全且 1..=5
    Missing {
        reason: QualityMissingReason,
    },
}

/// 每份 reviewer evidence 一列（harvest 同交易）；「第一份被接受」由查詢決定（S-24）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewQualityRecord {
    pub evidence: EvidenceId,
    pub claim: ClaimId,
    pub stage: crate::ids::StageId,
    pub reviewer: AgentModel,
    pub builder: Option<AgentModel>, // 受審 candidate 的 origin job 的 agent＋model；查不到為 None
    pub capture: QualityCaptureKind,
    pub prompt_revision: String, // build_prompt 的 quality 指示版本（S-25）
    pub recorded_seq: Seq,
}

/// model evidence（L1499）：依 builder agent＋model 彙總每個 (claim, stage) 第一份被接受的 review。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelEvidenceView {
    pub builder: AgentModel,
    pub first_reviews: u32,
    pub reported: u32,
    pub missing: u32,
    pub first_review_pass: u32,
    pub score_sums: BTreeMap<QualityDimensionKind, u32>, // 只計 Reported
}

/// 純解析：從 reviewer payload 的 "quality" 鍵取值；任何錯誤都回 Missing，永遠不回 Err。
pub fn parse_quality_block(payload: &serde_json::Value) -> QualityCaptureKind {
    let missing = |reason| QualityCaptureKind::Missing { reason };
    let Some(quality) = payload.get("quality") else {
        return missing(QualityMissingReason::Absent);
    };
    let Some(object) = quality.as_object() else {
        return missing(QualityMissingReason::Malformed);
    };
    let mut parsed = Vec::with_capacity(object.len());
    for (key, value) in object {
        let Ok(dimension) =
            serde_json::from_value::<QualityDimensionKind>(serde_json::Value::String(key.clone()))
        else {
            return missing(QualityMissingReason::Malformed);
        };
        let score = match value {
            serde_json::Value::Number(number) if number.is_i64() || number.is_u64() => {
                number.as_i64()
            }
            _ => return missing(QualityMissingReason::Malformed),
        };
        parsed.push((dimension, score));
    }
    let mut scores = BTreeMap::new();
    for (dimension, score) in parsed {
        match score.and_then(|score| u8::try_from(score).ok()) {
            Some(score @ 1..=5) => {
                scores.insert(dimension, score);
            }
            _ => return missing(QualityMissingReason::OutOfRange),
        }
    }
    if scores.len() != 4 {
        return missing(QualityMissingReason::Incomplete);
    }
    QualityCaptureKind::Reported { scores }
}

#[cfg(test)]
mod m5_quality_tests {
    use super::*;

    fn payload(quality: serde_json::Value) -> serde_json::Value {
        serde_json::json!({"findings": [], "verdict": "pass", "quality": quality})
    }

    #[test]
    fn r23_out_of_range_score_recorded_as_missing() {
        let full = serde_json::json!({
            "correctness": 5,
            "maintainability": 4,
            "scope_discipline": 3,
            "test_change_quality": 1
        });
        assert_eq!(
            parse_quality_block(&payload(full.clone())),
            QualityCaptureKind::Reported {
                scores: BTreeMap::from([
                    (QualityDimensionKind::Correctness, 5),
                    (QualityDimensionKind::Maintainability, 4),
                    (QualityDimensionKind::ScopeDiscipline, 3),
                    (QualityDimensionKind::TestChangeQuality, 1),
                ]),
            }
        );
        let missing = |reason| QualityCaptureKind::Missing { reason };
        let with = |key: &str, value: serde_json::Value| {
            let mut quality = full.clone();
            quality[key] = value;
            payload(quality)
        };
        assert_eq!(
            parse_quality_block(&with("correctness", 0.into())),
            missing(QualityMissingReason::OutOfRange)
        );
        assert_eq!(
            parse_quality_block(&with("correctness", 6.into())),
            missing(QualityMissingReason::OutOfRange)
        );
        assert_eq!(
            parse_quality_block(&with("correctness", (-1).into())),
            missing(QualityMissingReason::OutOfRange)
        );
        assert_eq!(
            parse_quality_block(&with("correctness", "5".into())),
            missing(QualityMissingReason::Malformed)
        );
        assert_eq!(
            parse_quality_block(&with("correctness", 4.5.into())),
            missing(QualityMissingReason::Malformed)
        );
        assert_eq!(
            parse_quality_block(&with("style", 3.into())),
            missing(QualityMissingReason::Malformed)
        );
        let mut incomplete = full.clone();
        incomplete
            .as_object_mut()
            .unwrap()
            .remove("test_change_quality");
        assert_eq!(
            parse_quality_block(&payload(incomplete)),
            missing(QualityMissingReason::Incomplete)
        );
        assert_eq!(
            parse_quality_block(&payload(serde_json::json!([1, 2]))),
            missing(QualityMissingReason::Malformed)
        );
        assert_eq!(
            parse_quality_block(&serde_json::json!({"findings": []})),
            missing(QualityMissingReason::Absent)
        );
        assert_eq!(
            parse_quality_block(&serde_json::json!("text")),
            missing(QualityMissingReason::Absent)
        );
    }
}
