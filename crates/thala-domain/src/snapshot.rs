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
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        discovered: Vec<crate::agent::DiscoveryRecord>,
    },
    ProviderStatus {
        provider: String,
        healthy: bool,
    },
    SkillList(SkillListSnapshot),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub id: SnapshotId,
    pub kind: SnapshotKind,
    pub observed_seq: Seq,
    pub body: SnapshotBody,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SnapshotWire {
    id: SnapshotId,
    kind: SnapshotKind,
    observed_seq: Seq,
    body: SnapshotBody,
}

impl<'de> Deserialize<'de> for Snapshot {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let wire = SnapshotWire::deserialize(deserializer)?;
        let snapshot =
            Self::new(wire.kind, wire.observed_seq, wire.body).map_err(serde::de::Error::custom)?;
        if snapshot.id != wire.id {
            return Err(serde::de::Error::custom(
                "snapshot id does not match kind, observed sequence, and body",
            ));
        }
        Ok(snapshot)
    }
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
        assert_eq!(
            Snapshot::new(
                SnapshotKind::ProviderStatus,
                Seq(1),
                SnapshotBody::AgentCapability {
                    available: vec![],
                    discovered: Vec::new(),
                },
            ),
            Err(DomainError::SnapshotKindBodyMismatch)
        );

        let mut encoded = serde_json::to_value(valid).unwrap();
        encoded["kind"] = serde_json::json!("provider_status");
        assert!(serde_json::from_value::<Snapshot>(encoded).is_err());

        let mut encoded = serde_json::to_value(
            Snapshot::new(
                SnapshotKind::SkillList,
                Seq(2),
                SnapshotBody::SkillList(SkillListSnapshot {
                    entries: vec![],
                    scanned_seq: Seq(2),
                    source: None,
                }),
            )
            .unwrap(),
        )
        .unwrap();
        encoded["kind"] = serde_json::json!("quota");
        assert!(serde_json::from_value::<Snapshot>(encoded).is_err());

        let mut encoded = serde_json::to_value(
            Snapshot::new(
                SnapshotKind::ProviderStatus,
                Seq(3),
                SnapshotBody::ProviderStatus {
                    provider: "p".into(),
                    healthy: true,
                },
            )
            .unwrap(),
        )
        .unwrap();
        encoded["id"] = serde_json::json!("00".repeat(32));
        assert!(serde_json::from_value::<Snapshot>(encoded).is_err());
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
