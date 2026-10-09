#![allow(unused_imports)]
use crate::authorization::{AgentModel, ApiFallback, Authorization, IndependenceRequirement};
use crate::candidate::{
    candidate_ref_recyclable, candidate_ref_required, AcceptanceRecord, Candidate, CandidateChecks,
    CandidateIdentity, CandidateOrigin, CandidateRefRecord, CandidateRefRetainReason,
    ContentManifest, Lineage, Surface,
};
use crate::closure::Closure;
use crate::decision::DecisionKind;
use crate::digest::Digest;
use crate::evidence::{
    evidence_admissible, evidence_surfaces_complete, Evidence, EvidenceProducer, EvidenceSubject,
    EvidenceVerdict, Provenance,
};
use crate::gate::{bootstrap_gate_pins, gate_self_modification, ship_required_gate_ids, Gate};
use crate::ids::{
    AcceptanceCriterionId, BranchName, BuildId, CandidateId, ChildName, ClaimId, CommitId,
    DecisionId, DomainError, EvidenceId, GateId, GateRevision, JobId, OperationId, PlanId,
    ReservationId, Seq, ShipCandidateId, SpecId, SpecVersionRef, StageId, TreeId, WorkDiffId,
    WorktreeId,
};
use crate::job::{
    accept_job_result, input_manifest_covers_stage, BindingMismatch, InputManifest, Job,
    JobOutcome, JobRef, JobResult, JobResultBinding, JobState, ResultAcceptance, RuntimeEnvelope,
    Shell,
};
use crate::persona::Persona;
use crate::plan::{
    resolve_required_skills, validate_plan_against_gates, validate_plan_review, GatePin, Plan,
    PlanTask, PlanValidationError, PlanningRisk, Stage, StageInput, StageOutput,
};
use crate::projection::independent_review_count;
use crate::ship_candidate::MergeStrategy;
use crate::skill::{SkillListEntry, SkillListSnapshot, SkillValidation};
use crate::spec::{AcceptanceCriterion, JevTypedFields, Spec, VerificationKind};
use crate::workflow::Workflow;
use crate::worktree::m2_test_support::*;
use crate::worktree::*;
use std::collections::{BTreeMap, BTreeSet};

#[test]
fn m2_acceptance_source_is_exactly_one_and_m1_json_still_loads() {
    let checks = valid_checks();
    let by_job = AcceptanceRecord::new(Some(job_ref()), None, Seq(4), checks.clone()).unwrap();
    assert_eq!(by_job.by_job, Some(job_ref()));
    let by_operation = AcceptanceRecord::new(
        None,
        Some(OperationId("operation".into())),
        Seq(4),
        checks.clone(),
    )
    .unwrap();
    assert!(by_operation.by_job.is_none());
    assert!(AcceptanceRecord::new(None, None, Seq(4), checks.clone()).is_err());
    assert!(AcceptanceRecord::new(
        Some(job_ref()),
        Some(OperationId("operation".into())),
        Seq(4),
        checks
    )
    .is_err());
    let old_json = serde_json::json!({"by_job":{"job":"job","attempt":1},"seq":4,"checks":{
        "commit_exists":true,"lineage_ok":true,"within_allowed_scope":true,"branch_rules_ok":true,"terminal_collected":true
    }});
    let decoded: AcceptanceRecord = serde_json::from_value(old_json.clone()).unwrap();
    assert_eq!(serde_json::to_value(decoded).unwrap(), old_json);
}

#[test]
fn m2_content_manifest_validates_paths_and_hashes_canonically() {
    for invalid in ["", "/absolute", "a/../b", "a\\b", "e\u{301}.md"] {
        assert!(
            ContentManifest::new(
                "binary".into(),
                BTreeMap::from([(invalid.into(), Digest([1; 32]))])
            )
            .is_err(),
            "{invalid:?}"
        );
    }
    let first = ContentManifest::new(
        "binary".into(),
        BTreeMap::from([
            ("b.bin".into(), Digest([2; 32])),
            ("a.bin".into(), Digest([1; 32])),
        ]),
    )
    .unwrap();
    let second = ContentManifest::new(
        "binary".into(),
        BTreeMap::from([
            ("a.bin".into(), Digest([1; 32])),
            ("b.bin".into(), Digest([2; 32])),
        ]),
    )
    .unwrap();
    assert_eq!(first.content_hash(), second.content_hash());
    assert!(ContentManifest::new(
        "binary".into(),
        BTreeMap::from([("café.md".into(), Digest([3; 32]))])
    )
    .is_ok());
}

#[test]
fn m2_candidate_origin_archive_roundtrips_as_additive_wire_variant() {
    let origin = CandidateOrigin::Archive {
        from: CandidateId::from("archived-candidate"),
    };
    let encoded = serde_json::to_value(&origin).unwrap();
    assert_eq!(
        encoded,
        serde_json::json!({"kind":"archive","data":{"from":"archived-candidate"}})
    );
    assert_eq!(
        serde_json::from_value::<CandidateOrigin>(encoded).unwrap(),
        origin
    );
}

#[test]
fn m2_candidate_ref_required_tracks_acceptance_evidence_and_child_output() {
    let plain = candidate(false);
    assert!(!candidate_ref_required(&plain, &[], &[]));
    assert!(candidate_ref_required(&candidate(true), &[], &[]));
    let ev = evidence(
        EvidenceSubject::Candidate(plain.id.clone()),
        EvidenceProducer::Reviewer { round: 1 },
        EvidenceVerdict::Pass,
        BTreeMap::new(),
        Persona::Reviewer,
        "reviewer",
    );
    assert!(candidate_ref_required(&plain, &[ev], &[]));
    let child = crate::facts::ChildClaimFact {
        id: ClaimId("child".into()),
        name: ChildName("child".into()),
        closure: None,
        terminal_candidate: Some(plain.id.clone()),
    };
    assert!(candidate_ref_required(&plain, &[], &[child]));
}

#[test]
fn m2_candidate_ref_recyclable_checks_claim_parent_retention_and_references() {
    let candidate = candidate(false);
    let record = candidate_ref(&candidate);
    let mut facts = closed_facts();
    assert_eq!(candidate_ref_recyclable(&record, &facts, None, 100), Ok(()));
    facts.claim.closure = None;
    assert_eq!(
        candidate_ref_recyclable(&record, &facts, None, 100),
        Err(CandidateRefRetainReason::ClaimOpen)
    );
    facts = closed_facts();
    let early = CandidateRefRecord {
        retain_until_unix: Some(101),
        ..record.clone()
    };
    assert_eq!(
        candidate_ref_recyclable(&early, &facts, None, 100),
        Err(CandidateRefRetainReason::RetentionNotExpired)
    );
    let mut referenced = evidence(
        EvidenceSubject::Candidate(candidate.id.clone()),
        EvidenceProducer::Reviewer { round: 1 },
        EvidenceVerdict::Pass,
        BTreeMap::new(),
        Persona::Reviewer,
        "reviewer",
    );
    referenced.id = EvidenceId("referring-evidence".into());
    facts.evidence.push(referenced);
    assert_eq!(
        candidate_ref_recyclable(&record, &facts, None, 100),
        Err(CandidateRefRetainReason::ReferencedByEvidence(EvidenceId(
            "referring-evidence".into()
        )))
    );
    facts.evidence.clear();
    facts.children.push(crate::facts::ChildClaimFact {
        id: ClaimId("child".into()),
        name: ChildName("child".into()),
        closure: None,
        terminal_candidate: Some(candidate.id.clone()),
    });
    assert_eq!(
        candidate_ref_recyclable(&record, &facts, None, 100),
        Err(CandidateRefRetainReason::ReferencedByChildClaim(ClaimId(
            "child".into()
        )))
    );
    facts.children.clear();
    facts.claim.parent = Some(ClaimId("parent".into()));
    assert_eq!(
        candidate_ref_recyclable(&record, &facts, Some(false), 100),
        Err(CandidateRefRetainReason::ParentClaimOpen(ClaimId(
            "parent".into()
        )))
    );
}

#[test]
fn s17f_7_ship_candidate_evidence_retains_source_candidate_ref() {
    let candidate = candidate(false);
    let ship = ship_candidate_for(&candidate);
    let mut facts = closed_facts();
    facts.ship_candidates.push(ship.clone());
    facts.evidence.push(evidence(
        EvidenceSubject::ShipCandidate(ship.id),
        EvidenceProducer::Reviewer { round: 1 },
        EvidenceVerdict::Pass,
        BTreeMap::new(),
        Persona::Reviewer,
        "reviewer",
    ));
    assert_eq!(
        candidate_ref_recyclable(&candidate_ref(&candidate), &facts, None, 100),
        Err(CandidateRefRetainReason::ReferencedByEvidence(EvidenceId(
            "evidence".into()
        )))
    );
}

#[test]
fn m2_content_manifest_nfc_rule_is_exact() {
    // §13.8 wp3-dev-01：NFC 以 unicode-normalization 判定——分解序列拒、預組字形收、
    // 沒有預組字形的合法 NFC 序列（q + U+0307）也收，不再以 combining mark 粗判。
    let manifest = |path: &str| {
        ContentManifest::new(
            "binary".into(),
            BTreeMap::from([(path.into(), Digest([7; 32]))]),
        )
    };
    assert!(matches!(
        manifest("docs/re\u{301}sume\u{301}.md"),
        Err(DomainError::ManifestPathInvalid { .. })
    ));
    assert!(manifest("docs/r\u{e9}sum\u{e9}.md").is_ok());
    assert!(manifest("docs/q\u{307}.md").is_ok());
}
