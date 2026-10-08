use crate::authorization::AgentModel;
use crate::digest::Digest;
use crate::ids::{CommitId, DomainError, Seq, SnapshotId};
use crate::resource::SubscriptionAvailability;
use crate::ship_candidate::TargetTip;
use crate::skill::SkillListSnapshot;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotKind {
    GitTargetTip,
    PullRequest,
    Quota,
    AgentCapability,
    ProviderStatus,
    SkillList,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FreshnessClass {
    ResourceRace,
    Correctness,
}

impl SnapshotKind {
    pub const fn freshness_class(&self) -> FreshnessClass {
        match self {
            Self::Quota | Self::AgentCapability | Self::ProviderStatus => {
                FreshnessClass::ResourceRace
            }
            Self::GitTargetTip | Self::PullRequest | Self::SkillList => FreshnessClass::Correctness,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotBody {
    GitTargetTip(TargetTip),
    PullRequest {
        number: u64,
        head: CommitId,
        reviews: Vec<String>,
        comments: Vec<String>,
        state: String,
    },
    Quota(SubscriptionAvailability),
    AgentCapability {
        available: Vec<AgentModel>,
    },
    ProviderStatus {
        provider: String,
        healthy: bool,
    },
    SkillList(SkillListSnapshot),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub id: SnapshotId,
    pub kind: SnapshotKind,
    pub observed_seq: Seq,
    pub body: SnapshotBody,
}

impl Snapshot {
    pub fn new(
        kind: SnapshotKind,
        observed_seq: Seq,
        body: SnapshotBody,
    ) -> Result<Self, DomainError> {
        let matches = matches!(
            (&kind, &body),
            (SnapshotKind::GitTargetTip, SnapshotBody::GitTargetTip(_))
                | (SnapshotKind::PullRequest, SnapshotBody::PullRequest { .. })
                | (SnapshotKind::Quota, SnapshotBody::Quota(_))
                | (
                    SnapshotKind::AgentCapability,
                    SnapshotBody::AgentCapability { .. }
                )
                | (
                    SnapshotKind::ProviderStatus,
                    SnapshotBody::ProviderStatus { .. }
                )
                | (SnapshotKind::SkillList, SnapshotBody::SkillList(_))
        );
        if !matches {
            return Err(DomainError::SnapshotKindBodyMismatch);
        }
        let id = SnapshotId(Digest::of(&(&kind, observed_seq, &body)).to_string());
        Ok(Self {
            id,
            kind,
            observed_seq,
            body,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{BranchName, RepoId};

    #[test]
    fn snapshot_new_accepts_matching_kind_and_rejects_mismatch() {
        let tip = TargetTip {
            repo: RepoId("repo".into()),
            branch: BranchName("main".into()),
            commit: CommitId::from("abc"),
        };
        let valid = Snapshot::new(
            SnapshotKind::GitTargetTip,
            Seq(1),
            SnapshotBody::GitTargetTip(tip.clone()),
        )
        .unwrap();
        assert_eq!(valid.kind, SnapshotKind::GitTargetTip);
        assert_eq!(
            Snapshot::new(SnapshotKind::Quota, Seq(1), SnapshotBody::GitTargetTip(tip)),
            Err(DomainError::SnapshotKindBodyMismatch)
        );
    }

    #[test]
    fn freshness_class_covers_all_six_snapshot_kinds() {
        let cases = [
            (SnapshotKind::GitTargetTip, FreshnessClass::Correctness),
            (SnapshotKind::PullRequest, FreshnessClass::Correctness),
            (SnapshotKind::Quota, FreshnessClass::ResourceRace),
            (SnapshotKind::AgentCapability, FreshnessClass::ResourceRace),
            (SnapshotKind::ProviderStatus, FreshnessClass::ResourceRace),
            (SnapshotKind::SkillList, FreshnessClass::Correctness),
        ];
        for (kind, expected) in cases {
            assert_eq!(kind.freshness_class(), expected);
        }
    }
}
