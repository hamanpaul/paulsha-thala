use crate::authorization::AgentModel;
use crate::digest::{append_canonical_json, Digest};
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

impl SnapshotBody {
    pub fn validate_kind(&self, kind: SnapshotKind) -> Result<(), DomainError> {
        let expected = match self {
            Self::GitTargetTip(_) => SnapshotKind::GitTargetTip,
            Self::PullRequest { .. } => SnapshotKind::PullRequest,
            Self::Quota(_) => SnapshotKind::Quota,
            Self::AgentCapability { .. } => SnapshotKind::AgentCapability,
            Self::ProviderStatus { .. } => SnapshotKind::ProviderStatus,
            Self::SkillList(_) => SnapshotKind::SkillList,
        };
        if kind != expected {
            return Err(DomainError::SnapshotKindBodyMismatch);
        }
        Ok(())
    }

    pub fn body_digest(&self) -> Digest {
        self.digest_with(|| {
            let mut bytes = Vec::with_capacity(128);
            self.append_canonical(&mut bytes);
            Digest::of_canonical_bytes(&bytes)
        })
    }

    fn append_canonical(&self, bytes: &mut Vec<u8>) {
        // available 中每個 AgentModel 的欄位順序已符合 JSON 鍵序，逐項轉為物件再排序會放大暫存。
        if let SnapshotBody::AgentCapability {
            available,
            discovered,
        } = self
        {
            bytes.extend_from_slice(br#"{"agent_capability":{"available":"#);
            serde_json::to_writer(&mut *bytes, available).expect("模型可序列化");
            if !discovered.is_empty() {
                bytes.extend_from_slice(br#","discovered":"#);
                append_canonical_json(bytes, discovered);
            }
            bytes.extend_from_slice(b"}}");
        } else {
            append_canonical_json(bytes, self);
        }
    }

    fn digest_with(&self, canonical: impl FnOnce() -> Digest) -> Digest {
        match self {
            Self::SkillList(list) => list.list_digest(),
            _ => canonical(),
        }
    }
}

impl Snapshot {
    pub fn new(
        kind: SnapshotKind,
        observed_seq: Seq,
        body: SnapshotBody,
    ) -> Result<Self, DomainError> {
        Ok(Self::with_identity(kind, observed_seq, body, |_, _| ())?.0)
    }

    /// 同一份已排序的 JSON 同時核對 snapshot id 與 body 摘要，避免重編整個 body。
    pub fn new_with_body_digest(
        kind: SnapshotKind,
        observed_seq: Seq,
        body: SnapshotBody,
    ) -> Result<(Self, Digest), DomainError> {
        Self::with_identity(kind, observed_seq, body, |body, bytes| {
            body.digest_with(|| Digest::of_canonical_bytes(bytes))
        })
    }

    fn with_identity<T>(
        kind: SnapshotKind,
        observed_seq: Seq,
        body: SnapshotBody,
        inspect: impl FnOnce(&SnapshotBody, &[u8]) -> T,
    ) -> Result<(Self, T), DomainError> {
        body.validate_kind(kind)?;
        // canonical_json 的 tuple 是無空白的 JSON 陣列。接上第三項前先記住其起點。
        // 前兩項只有字串和整數，沒有需要重新排列的物件鍵。
        let mut bytes = serde_json::to_vec(&(kind, observed_seq)).expect("kind 和序號可序列化");
        *bytes.last_mut().expect("JSON 陣列必有右括號") = b',';
        let start = bytes.len();
        body.append_canonical(&mut bytes);
        let result = inspect(&body, &bytes[start..]);
        bytes.push(b']');
        let id = SnapshotId(Digest::of_canonical_bytes(&bytes).to_string());
        Ok((
            Self {
                id,
                kind,
                observed_seq,
                body,
            },
            result,
        ))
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
    fn shared_identity_keeps_canonical_body_digest_and_skill_list_rule() {
        for (kind, body) in [
            (
                SnapshotKind::PullRequest,
                SnapshotBody::PullRequest {
                    number: 9,
                    head: CommitId::from("abc"),
                    reviews: vec![],
                    comments: vec!["換行\r\n\"".into()],
                    state: "open".into(),
                },
            ),
            (
                SnapshotKind::AgentCapability,
                SnapshotBody::AgentCapability {
                    available: vec![],
                    discovered: vec![],
                },
            ),
            (
                SnapshotKind::SkillList,
                SnapshotBody::SkillList(SkillListSnapshot {
                    entries: vec![],
                    scanned_seq: Seq(51),
                    source: None,
                }),
            ),
        ] {
            let id = Digest::of(&(kind, Seq(u64::MAX), &body));
            let digest = match &body {
                SnapshotBody::SkillList(list) => list.list_digest(),
                other => Digest::of(other),
            };
            let (snapshot, actual) =
                Snapshot::new_with_body_digest(kind, Seq(u64::MAX), body).unwrap();
            assert_eq!(snapshot.id.as_ref(), id.to_string());
            assert_eq!(actual, digest);
            assert_eq!(snapshot.body.body_digest(), digest);
        }
    }

    proptest::proptest! {
        #[test]
        fn capability_bytes_follow_canonical_json(
            models in proptest::collection::vec(".{0,32}", 0..8),
            with_discovery in proptest::bool::ANY,
        ) {
            use crate::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
            let discovered = with_discovery.then(|| DiscoveryRecord {
                harness: HarnessKind::Codex,
                cli_present: true,
                version: Some("\0\r\n\"版本\\".into()),
                available_models: models.clone(),
                login: LoginState::Unknown,
                quota_readable: false,
                skill_support: SkillSupport::Unknown,
                signals: Default::default(),
                observed_unix: u64::MAX,
                login_failure_valid_until_unix: None,
                unavailable_reason: None,
            });
            let body = SnapshotBody::AgentCapability {
                available: models.into_iter().map(|model| AgentModel {
                    harness: "測試\t\"\\\0".into(),
                    model,
                }).collect(),
                discovered: discovered.into_iter().collect(),
            };
            let mut bytes = Vec::new();
            body.append_canonical(&mut bytes);
            proptest::prop_assert_eq!(bytes, crate::digest::canonical_json(&body));
        }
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
