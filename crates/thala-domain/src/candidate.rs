use crate::digest::Digest;
use crate::ids::{
    CandidateId, ClaimId, CommitId, DomainError, Seq, ShipCandidateId, TreeId, WorkDiffId,
};
use crate::job::JobRef;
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptanceRecord {
    pub by_job: JobRef,
    pub seq: Seq,
    pub checks: CandidateChecks,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AcceptanceRecordWire {
    by_job: JobRef,
    seq: Seq,
    checks: CandidateChecks,
}

impl<'de> Deserialize<'de> for AcceptanceRecord {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let wire = AcceptanceRecordWire::deserialize(deserializer)?;
        Self::new(wire.by_job, wire.seq, wire.checks)
            .map_err(<D::Error as serde::de::Error>::custom)
    }
}

impl AcceptanceRecord {
    pub fn new(by_job: JobRef, seq: Seq, checks: CandidateChecks) -> Result<Self, DomainError> {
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
            seq,
            checks,
        })
    }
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
        assert!(AcceptanceRecord::new(job.clone(), Seq(1), all_pass.clone()).is_ok());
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
                AcceptanceRecord::new(job.clone(), Seq(1), checks),
                Err(DomainError::CandidateChecksInvalid)
            );
        }
    }

    #[test]
    fn acceptance_record_deserialization_rejects_invalid_checks() {
        let record = AcceptanceRecord::new(
            JobRef {
                job: JobId("job".into()),
                attempt: 1,
            },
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
