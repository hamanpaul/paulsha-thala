use crate::digest::Digest;
use crate::evidence::{Evidence, EvidenceSubject};
use crate::facts::{ChildClaimFact, ClaimFacts};
use crate::ids::{
    CandidateId, ClaimId, CommitId, DomainError, EvidenceId, OperationId, Seq, ShipCandidateId,
    TreeId, WorkDiffId,
};
use crate::job::JobRef;
use crate::ship_candidate::ShipCandidate;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub type ArtifactType = String;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateIdentity {
    Git {
        tree: TreeId,
        base: CommitId,
        work_diff: WorkDiffId,
    },
    Blob {
        content_hash: Digest,
        artifact_type: ArtifactType,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub id: CandidateId,
    pub claim: ClaimId,
    pub identity: CandidateIdentity,
    pub spec_version: u32,
    pub lineage: Lineage,
    pub accepted: Option<AcceptanceRecord>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CandidateWire {
    id: CandidateId,
    claim: ClaimId,
    identity: CandidateIdentity,
    spec_version: u32,
    lineage: Lineage,
    accepted: Option<AcceptanceRecord>,
}

impl<'de> Deserialize<'de> for Candidate {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let wire = CandidateWire::deserialize(deserializer)?;
        let candidate = Self::new(
            wire.claim,
            wire.identity,
            wire.spec_version,
            wire.lineage,
            wire.accepted,
        );
        if wire.id != candidate.id {
            return Err(serde::de::Error::custom(
                "candidate id does not match claim and identity",
            ));
        }
        Ok(candidate)
    }
}

impl Candidate {
    pub fn new(
        claim: ClaimId,
        identity: CandidateIdentity,
        spec_version: u32,
        lineage: Lineage,
        accepted: Option<AcceptanceRecord>,
    ) -> Self {
        let id = candidate_id(&claim, &identity);
        Self {
            id: CandidateId(id.to_string()),
            claim,
            identity,
            spec_version,
            lineage,
            accepted,
        }
    }

    pub fn surfaces(&self, spec_digest: Digest) -> SubjectSurfaces {
        let mut surfaces = BTreeMap::new();
        match &self.identity {
            CandidateIdentity::Git {
                tree: _,
                base,
                work_diff,
            } => {
                surfaces.insert(Surface::WorkDiff, Digest::of(work_diff));
                surfaces.insert(Surface::Base, Digest::of(base));
                surfaces.insert(Surface::Spec, spec_digest);
            }
            CandidateIdentity::Blob { content_hash, .. } => {
                surfaces.insert(Surface::Content, *content_hash);
                surfaces.insert(Surface::Spec, spec_digest);
            }
        }
        // This projection has no observed-sequence input; Seq(0) marks it unavailable.
        // Freshness checks fail closed until the caller supplies an observed sequence.
        SubjectSurfaces {
            surfaces,
            observed_seq: crate::ids::Seq(0),
        }
    }
}

fn candidate_id(claim: &ClaimId, identity: &CandidateIdentity) -> Digest {
    match identity {
        CandidateIdentity::Git { tree, base, .. } => Digest::of(&(claim, tree, base)),
        CandidateIdentity::Blob {
            content_hash,
            artifact_type,
        } => Digest::of(&(claim, content_hash, artifact_type)),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lineage {
    pub parent: Option<CandidateId>,
    pub origin: CandidateOrigin,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum CandidateOrigin {
    JobOutput(JobRef),
    Resync {
        from: CandidateId,
        new_base: CommitId,
    },
    ConflictResolution {
        from: CandidateId,
        ship_candidate: ShipCandidateId,
    },
    ChildOutput(ClaimId),
    Imported,
    Archive {
        from: CandidateId,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptanceRecord {
    pub by_job: Option<JobRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by_operation: Option<OperationId>,
    pub seq: Seq,
    pub checks: CandidateChecks,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AcceptanceRecordWire {
    by_job: Option<JobRef>,
    #[serde(default)]
    by_operation: Option<OperationId>,
    seq: Seq,
    checks: CandidateChecks,
}

impl<'de> Deserialize<'de> for AcceptanceRecord {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let wire = AcceptanceRecordWire::deserialize(deserializer)?;
        Self::new(wire.by_job, wire.by_operation, wire.seq, wire.checks)
            .map_err(<D::Error as serde::de::Error>::custom)
    }
}

impl AcceptanceRecord {
    pub fn new(
        by_job: Option<JobRef>,
        by_operation: Option<OperationId>,
        seq: Seq,
        checks: CandidateChecks,
    ) -> Result<Self, DomainError> {
        if by_job.is_some() == by_operation.is_some() {
            return Err(DomainError::AcceptanceSourceInvalid);
        }
        if !checks.commit_exists
            || !checks.lineage_ok
            || !checks.within_allowed_scope
            || !checks.branch_rules_ok
            || !checks.terminal_collected
        {
            return Err(DomainError::CandidateChecksInvalid);
        }
        Ok(Self {
            by_job,
            by_operation,
            seq,
            checks,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContentManifest {
    pub artifact_type: ArtifactType,
    pub entries: BTreeMap<String, Digest>,
}

impl ContentManifest {
    pub fn new(
        artifact_type: ArtifactType,
        entries: BTreeMap<String, Digest>,
    ) -> Result<Self, DomainError> {
        for path in entries.keys() {
            if !manifest_path_is_valid(path) {
                return Err(DomainError::ManifestPathInvalid { path: path.clone() });
            }
        }
        Ok(Self {
            artifact_type,
            entries,
        })
    }

    pub fn content_hash(&self) -> Digest {
        Digest::of(self)
    }
}

fn manifest_path_is_valid(path: &str) -> bool {
    // Without a direct normalization dependency, reject decomposed combining sequences
    // conservatively. This keeps common decomposed NFC violations fail-closed.
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
        && !path.chars().any(is_combining_mark)
}

fn is_combining_mark(ch: char) -> bool {
    matches!(ch as u32,
        0x0300..=0x036f | 0x0483..=0x0489 | 0x0591..=0x05bd | 0x05bf | 0x05c1..=0x05c2 |
        0x05c4..=0x05c5 | 0x0610..=0x061a | 0x064b..=0x065f | 0x0670 | 0x06d6..=0x06ed |
        0x0711 | 0x0730..=0x074a | 0x07a6..=0x07b0 | 0x07eb..=0x07f3 | 0x0816..=0x082d |
        0x0859..=0x085b | 0x08d3..=0x0903 | 0x093a..=0x094f | 0x0951..=0x0957 |
        0x0962..=0x0963 | 0x1ab0..=0x1aff | 0x1dc0..=0x1dff | 0x20d0..=0x20ff | 0xfe20..=0xfe2f)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateRefRecord {
    pub claim: ClaimId,
    pub candidate: CandidateId,
    pub ref_name: String,
    pub created_by: OperationId,
    pub recycled_by: Option<OperationId>,
    pub retain_until_unix: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateRefRetainReason {
    ClaimOpen,
    RetentionNotExpired,
    ReferencedByEvidence(EvidenceId),
    ReferencedByChildClaim(ClaimId),
    ParentClaimOpen(ClaimId),
    ReferencedByJevDataset,
}

pub fn candidate_ref_required(
    candidate: &Candidate,
    evidence: &[Evidence],
    children: &[ChildClaimFact],
) -> bool {
    candidate.accepted.is_some()
        || evidence
            .iter()
            .any(|ev| evidence_references_candidate(ev, &candidate.id, &[]))
        || children
            .iter()
            .any(|child| child.terminal_candidate.as_ref() == Some(&candidate.id))
}

fn evidence_references_candidate(
    ev: &Evidence,
    candidate: &CandidateId,
    ship_candidates: &[ShipCandidate],
) -> bool {
    match &ev.subject {
        EvidenceSubject::Candidate(id) => id == candidate,
        EvidenceSubject::CandidatePair { left, right } => left == candidate || right == candidate,
        EvidenceSubject::ShipCandidate(id) => {
            ship_candidates
                .iter()
                .any(|ship| &ship.id == id && &ship.source == candidate)
                || ev
                    .provenance
                    .candidate_origin
                    .as_ref()
                    .is_some_and(|origin| match origin {
                        CandidateOrigin::ConflictResolution {
                            from,
                            ship_candidate,
                        } => from == candidate && ship_candidate == id,
                        _ => false,
                    })
        }
        EvidenceSubject::Spec(_) | EvidenceSubject::Plan { .. } => false,
    }
}

pub fn candidate_ref_recyclable(
    rec: &CandidateRefRecord,
    facts: &ClaimFacts,
    parent_closed: Option<bool>,
    now_unix: i64,
) -> Result<(), CandidateRefRetainReason> {
    if facts.claim.closure.is_none() {
        return Err(CandidateRefRetainReason::ClaimOpen);
    }
    if let Some(parent) = facts.claim.parent.as_ref() {
        if parent_closed != Some(true) {
            return Err(CandidateRefRetainReason::ParentClaimOpen(parent.clone()));
        }
    }
    if rec
        .retain_until_unix
        .map_or(true, |deadline| now_unix < deadline)
    {
        return Err(CandidateRefRetainReason::RetentionNotExpired);
    }
    if let Some(evidence) = facts.evidence.iter().find(|evidence| {
        evidence_references_candidate(evidence, &rec.candidate, &facts.ship_candidates)
    }) {
        return Err(CandidateRefRetainReason::ReferencedByEvidence(
            evidence.id.clone(),
        ));
    }
    if let Some(child) = facts
        .children
        .iter()
        .find(|child| child.terminal_candidate.as_ref() == Some(&rec.candidate))
    {
        return Err(CandidateRefRetainReason::ReferencedByChildClaim(
            child.id.clone(),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateChecks {
    pub commit_exists: bool,
    pub lineage_ok: bool,
    pub within_allowed_scope: bool,
    pub branch_rules_ok: bool,
    pub terminal_collected: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Surface {
    WorkDiff,
    Base,
    Spec,
    Content,
    IntegrationTree,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSurfaces {
    pub surfaces: BTreeMap<Surface, Digest>,
    pub observed_seq: crate::ids::Seq,
}

impl SubjectSurfaces {
    pub fn new(surfaces: BTreeMap<Surface, Digest>, observed_seq: crate::ids::Seq) -> Self {
        Self {
            surfaces,
            observed_seq,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::JobId;

    fn git_candidate(work_diff: &str, base: &str) -> Candidate {
        Candidate::new(
            ClaimId("claim".into()),
            CandidateIdentity::Git {
                tree: TreeId::from("tree"),
                base: CommitId::from(base),
                work_diff: WorkDiffId::from(work_diff),
            },
            1,
            Lineage {
                parent: None,
                origin: CandidateOrigin::Imported,
            },
            None,
        )
    }

    #[test]
    fn candidate_git_identity_uses_tree_and_base_not_work_diff() {
        assert_eq!(
            git_candidate("diff-a", "base").id,
            git_candidate("diff-b", "base").id
        );
        assert_ne!(
            git_candidate("diff-a", "base").id,
            git_candidate("diff-a", "other-base").id
        );
    }

    #[test]
    fn candidate_deserialization_rejects_an_id_that_does_not_match_identity() {
        let candidate = git_candidate("patch", "base");
        let mut value = serde_json::to_value(candidate).unwrap();
        value["id"] = serde_json::json!("forged");
        assert!(serde_json::from_value::<Candidate>(value).is_err());
    }

    #[test]
    fn candidate_surfaces_separate_work_diff_and_base() {
        let candidate = git_candidate("patch", "base");
        let surfaces = candidate.surfaces(Digest([9; 32]));
        assert_eq!(
            surfaces.surfaces[&Surface::WorkDiff],
            Digest::of(&WorkDiffId::from("patch"))
        );
        assert_eq!(
            surfaces.surfaces[&Surface::Base],
            Digest::of(&CommitId::from("base"))
        );
        assert_eq!(surfaces.surfaces[&Surface::Spec], Digest([9; 32]));
        assert_eq!(surfaces.observed_seq, crate::ids::Seq(0));
    }

    #[test]
    fn blob_candidate_surfaces_include_content_and_spec() {
        let content_hash = Digest([4; 32]);
        let candidate = Candidate::new(
            ClaimId("claim".into()),
            CandidateIdentity::Blob {
                content_hash,
                artifact_type: "text/plain".into(),
            },
            1,
            Lineage {
                parent: None,
                origin: CandidateOrigin::Imported,
            },
            None,
        );
        let surfaces = candidate.surfaces(Digest([9; 32]));
        assert_eq!(surfaces.surfaces.len(), 2);
        assert_eq!(surfaces.surfaces[&Surface::Content], content_hash);
        assert_eq!(surfaces.surfaces[&Surface::Spec], Digest([9; 32]));
        assert_eq!(surfaces.observed_seq, crate::ids::Seq(0));
    }

    #[test]
    fn candidate_origin_json_exposes_kind_for_store_trigger() {
        let origins = [
            CandidateOrigin::JobOutput(JobRef {
                job: JobId("job".into()),
                attempt: 1,
            }),
            CandidateOrigin::Resync {
                from: CandidateId("parent".into()),
                new_base: CommitId::from("base"),
            },
            CandidateOrigin::ConflictResolution {
                from: CandidateId("parent".into()),
                ship_candidate: ShipCandidateId("ship".into()),
            },
            CandidateOrigin::ChildOutput(ClaimId("child".into())),
            CandidateOrigin::Imported,
        ];
        for origin in origins {
            let lineage = Lineage {
                parent: Some(CandidateId("parent".into())),
                origin,
            };
            let json = serde_json::to_value(&lineage).unwrap();
            if matches!(&lineage.origin, CandidateOrigin::ConflictResolution { .. }) {
                assert_eq!(json["origin"]["kind"], "conflict_resolution");
            }
            let decoded: Lineage = serde_json::from_value(json).unwrap();
            assert_eq!(decoded, lineage);
        }
    }

    #[test]
    fn acceptance_record_requires_all_five_checks() {
        let job = JobRef {
            job: JobId("job".into()),
            attempt: 1,
        };
        let all_pass = CandidateChecks {
            commit_exists: true,
            lineage_ok: true,
            within_allowed_scope: true,
            branch_rules_ok: true,
            terminal_collected: true,
        };
        assert!(AcceptanceRecord::new(Some(job.clone()), None, Seq(1), all_pass.clone()).is_ok());
        for field in 0..5 {
            let mut checks = all_pass.clone();
            match field {
                0 => checks.commit_exists = false,
                1 => checks.lineage_ok = false,
                2 => checks.within_allowed_scope = false,
                3 => checks.branch_rules_ok = false,
                _ => checks.terminal_collected = false,
            }
            assert_eq!(
                AcceptanceRecord::new(Some(job.clone()), None, Seq(1), checks),
                Err(DomainError::CandidateChecksInvalid)
            );
        }
    }

    #[test]
    fn acceptance_record_deserialization_rejects_invalid_checks() {
        let record = AcceptanceRecord::new(
            Some(JobRef {
                job: JobId("job".into()),
                attempt: 1,
            }),
            None,
            Seq(1),
            CandidateChecks {
                commit_exists: true,
                lineage_ok: true,
                within_allowed_scope: true,
                branch_rules_ok: true,
                terminal_collected: true,
            },
        )
        .unwrap();
        let mut invalid = serde_json::to_value(&record).unwrap();
        invalid["checks"]["lineage_ok"] = serde_json::json!(false);

        assert!(serde_json::from_value::<AcceptanceRecord>(invalid).is_err());
        assert_eq!(
            serde_json::from_value::<AcceptanceRecord>(serde_json::to_value(&record).unwrap())
                .unwrap(),
            record
        );
    }
}
#[cfg(test)]
#[path = "m2_domain_type_tests/candidate.rs"]
mod m2_candidate_wp1_tests;
