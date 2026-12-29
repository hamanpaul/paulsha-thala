use crate::agent::DiscoveryRecord;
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

// 這些紀錄的欄位名皆為 ASCII。鍵名直接寫入，字串值仍交給 serde 處理跳脫。
// 完整解構使增減欄位時編譯器能提醒這裡同步更新。選填欄位沿用 serde 的省略條件。
macro_rules! sorted_fields {
    ($out:expr, $value:expr, $ty:ident { $first:ident, $($field:ident $(if $cond:ident)?),+ $(,)? }) => {{
        let $ty { $first, $($field),+ } = $value;
        let out = &mut *$out;
        out.extend_from_slice(concat!("{\"", stringify!($first), "\":").as_bytes());
        sorted_fields!(@first out, $first, $first);
        $(sorted_fields!(@field out, $field $(if $cond)?);)+
        out.push(b'}');
    }};
    (@first $out:ident, agent_model, $value:expr) => {
        append_model($out, $value);
    };
    (@first $out:ident, $name:ident, $value:expr) => {
        serde_json::to_writer(&mut *$out, $value).expect("欄位可序列化");
    };
    (@field $out:ident, $field:ident if $cond:ident) => {
        if $field.$cond() {
            sorted_fields!(@field $out, $field);
        }
    };
    (@field $out:ident, $field:ident) => {
        $out.extend_from_slice(concat!(",\"", stringify!($field), "\":").as_bytes());
        serde_json::to_writer(&mut *$out, $field).expect("欄位可序列化");
    };
}

fn append_model(bytes: &mut Vec<u8>, value: &AgentModel) {
    sorted_fields!(bytes, value, AgentModel { harness, model });
}

fn append_array<T>(bytes: &mut Vec<u8>, values: &[T], append: impl Fn(&mut Vec<u8>, &T)) {
    bytes.push(b'[');
    for (index, item) in values.iter().enumerate() {
        if index != 0 {
            bytes.push(b',');
        }
        append(bytes, item);
    }
    bytes.push(b']');
}

fn append_quota(bytes: &mut Vec<u8>, value: &SubscriptionAvailability) {
    bytes.extend_from_slice(br#"{"quota":"#);
    sorted_fields!(bytes, value, SubscriptionAvailability {
        agent_model, cli_present, credential_ok, five_hour_exhausted,
        five_hour_observed_unix if is_some, five_hour_reset_unix if is_some,
        observed_unix if is_some, rate_limited_retry_after_secs, subscription,
        valid_until_unix if is_some, weekly_observed_unix if is_some,
        weekly_remaining_pct, weekly_reset_unix if is_some,
    });
    bytes.push(b'}');
}

fn append_discovery(bytes: &mut Vec<u8>, value: &DiscoveryRecord) {
    sorted_fields!(bytes, value, DiscoveryRecord {
        available_models, cli_present, harness, login, login_failure_valid_until_unix if is_some,
        observed_unix, quota_readable, signals, skill_support, unavailable_reason if is_some, version,
    });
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
        if let SnapshotBody::Quota(row) = self {
            append_quota(bytes, row);
        } else if let SnapshotBody::AgentCapability {
            available,
            discovered,
        } = self
        {
            bytes.extend_from_slice(br#"{"agent_capability":{"available":"#);
            append_array(bytes, available, append_model);
            if !discovered.is_empty() {
                bytes.extend_from_slice(br#","discovered":"#);
                append_array(bytes, discovered, append_discovery);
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
        let mut bytes = Vec::with_capacity(128);
        Self::encode(kind, observed_seq, &body, &mut bytes)?;
        Ok(Self::from_digest(
            kind,
            observed_seq,
            body,
            Digest::of_canonical_bytes(&bytes),
        ))
    }

    fn from_digest(kind: SnapshotKind, observed_seq: Seq, body: SnapshotBody, id: Digest) -> Self {
        Self {
            id: SnapshotId(id.to_string()),
            kind,
            observed_seq,
            body,
        }
    }

    /// 同一份已排序的 JSON 同時核對 snapshot id 與 body 摘要，避免重編整個 body。
    pub fn new_with_body_digest(
        kind: SnapshotKind,
        observed_seq: Seq,
        body: SnapshotBody,
    ) -> Result<(Self, Digest), DomainError> {
        Self::new_with_body_digest_in(kind, observed_seq, body, &mut Vec::with_capacity(128))
    }

    /// 批次載入時只重用暫存空間。每筆仍完整驗證種類、重建 id 與 body 摘要。
    pub fn new_with_body_digest_in(
        kind: SnapshotKind,
        observed_seq: Seq,
        body: SnapshotBody,
        buffer: &mut Vec<u8>,
    ) -> Result<(Self, Digest), DomainError> {
        let (id, digest) = Self::digests_in(kind, observed_seq, &body, buffer)?;
        Ok((Self::from_digest(kind, observed_seq, body, id), digest))
    }

    /// 重讀時以兩份摘要直接核對已儲存的文字，省去每筆重建 SnapshotId 的配置。
    pub fn digests_in(
        kind: SnapshotKind,
        observed_seq: Seq,
        body: &SnapshotBody,
        bytes: &mut Vec<u8>,
    ) -> Result<(Digest, Digest), DomainError> {
        let range = Self::encode(kind, observed_seq, body, bytes)?;
        let digest = body.digest_with(|| Digest::of_canonical_bytes(&bytes[range]));
        Ok((Digest::of_canonical_bytes(bytes), digest))
    }

    fn encode(
        kind: SnapshotKind,
        observed_seq: Seq,
        body: &SnapshotBody,
        bytes: &mut Vec<u8>,
    ) -> Result<std::ops::Range<usize>, DomainError> {
        body.validate_kind(kind)?;
        // canonical_json 的 tuple 是無空白的 JSON 陣列。接上第三項前先記住其起點。
        // 前兩項只有字串和整數，沒有需要重新排列的物件鍵。
        bytes.clear();
        serde_json::to_writer(&mut *bytes, &(kind, observed_seq)).expect("kind 和序號可序列化");
        *bytes.last_mut().expect("JSON 陣列必有右括號") = b',';
        let start = bytes.len();
        body.append_canonical(bytes);
        let range = start..bytes.len();
        bytes.push(b']');
        Ok(range)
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
        let mut buffer = vec![0xff; 4096];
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
            let (reused, actual) = Snapshot::new_with_body_digest_in(
                kind,
                snapshot.observed_seq,
                snapshot.body.clone(),
                &mut buffer,
            )
            .unwrap();
            assert_eq!(
                buffer,
                crate::digest::canonical_json(&(kind, snapshot.observed_seq, &snapshot.body))
            );
            assert_eq!(reused, snapshot);
            assert_eq!(actual, digest);
        }
    }

    #[test]
    fn runtime_snapshot_bytes_keep_optional_fields_nulls_and_escaping() {
        use crate::agent::{
            DiscoverySignalKind, HarnessKind, LoginState, SkillSupport, UnavailableReasonKind,
        };

        fn check(body: SnapshotBody) {
            let mut actual = b"prefix,".to_vec();
            body.append_canonical(&mut actual);
            let mut expected = b"prefix,".to_vec();
            expected.extend(crate::digest::canonical_json(&body));
            assert_eq!(actual, expected);
            assert_eq!(body.body_digest(), Digest::of(&body));
        }

        // 兩個 None 仍須寫成 null，另外六個 None 要省略。逐一核對全部組合。
        for mask in 0..=u8::MAX {
            let present = |bit: u8| mask & (1 << bit) != 0;
            check(SnapshotBody::Quota(SubscriptionAvailability {
                subscription: "\0台灣\r\n\"\\".into(),
                agent_model: AgentModel {
                    harness: "測試\n".into(),
                    model: "m\\\"".into(),
                },
                weekly_remaining_pct: present(0).then_some(u8::MAX),
                five_hour_exhausted: present(1),
                rate_limited_retry_after_secs: present(1).then_some(u64::MAX),
                credential_ok: present(2),
                cli_present: present(3),
                weekly_reset_unix: present(2).then_some(0),
                five_hour_reset_unix: present(3).then_some(1),
                observed_unix: present(4).then_some(2),
                valid_until_unix: present(5).then_some(3),
                weekly_observed_unix: present(6).then_some(4),
                five_hour_observed_unix: present(7).then_some(5),
            }));
        }

        let discovered = (0..8)
            .map(|mask| DiscoveryRecord {
                harness: HarnessKind::Agy,
                cli_present: true,
                version: (mask & 1 != 0).then(|| "v\t1".into()),
                available_models: vec!["一".into(), "測試\u{1f}\\\"".into()],
                login: LoginState::LoggedOut,
                quota_readable: false,
                skill_support: SkillSupport::Unsupported,
                signals: [
                    DiscoverySignalKind::CliVersion,
                    DiscoverySignalKind::LoginStatus,
                ]
                .into_iter()
                .collect(),
                observed_unix: u64::MAX,
                login_failure_valid_until_unix: (mask & 2 != 0).then_some(0),
                unavailable_reason: (mask & 4 != 0).then_some(UnavailableReasonKind::LoginRequired),
            })
            .collect();
        check(SnapshotBody::AgentCapability {
            available: vec![],
            discovered,
        });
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
