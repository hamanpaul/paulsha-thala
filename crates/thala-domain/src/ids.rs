use serde::de::Error as _;
use serde::{Deserialize, Serialize};
use std::fmt::{Display, Formatter};
use thiserror::Error;

macro_rules! string_id {
    ($($name:ident),+ $(,)?) => {
        $(
            #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
            #[serde(transparent)]
            pub struct $name(pub String);

            impl From<String> for $name {
                fn from(value: String) -> Self {
                    Self(value)
                }
            }

            impl From<&str> for $name {
                fn from(value: &str) -> Self {
                    Self(value.to_owned())
                }
            }

            impl AsRef<str> for $name {
                fn as_ref(&self) -> &str {
                    &self.0
                }
            }

            impl Display for $name {
                fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
                    f.write_str(&self.0)
                }
            }
        )+
    };
}

macro_rules! numeric_id {
    ($name:ident, $value:ty) => {
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
        )]
        #[serde(transparent)]
        pub struct $name(pub $value);
    };
}

macro_rules! private_string_id {
    ($($name:ident),+ $(,)?) => {
        $(
            #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
            #[serde(transparent)]
            pub struct $name(String);

            impl From<String> for $name {
                fn from(value: String) -> Self {
                    Self(value)
                }
            }

            impl From<&str> for $name {
                fn from(value: &str) -> Self {
                    Self(value.to_owned())
                }
            }

            impl AsRef<str> for $name {
                fn as_ref(&self) -> &str {
                    &self.0
                }
            }

            impl Display for $name {
                fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
                    f.write_str(&self.0)
                }
            }
        )+
    };
}

string_id!(
    ClaimId,
    RepoId,
    BranchName,
    SpecId,
    CandidateId,
    AcceptanceCriterionId,
    GateId,
    DecisionId,
    ShipCandidateId,
    OperationId,
    EvidenceId,
    PlanId,
    StageId,
    SnapshotId,
    BudgetId,
    PreparationId,
    LedgerEntryId,
    ReservationId,
    JobId,
    JudgmentId,
    ChildName,
);

private_string_id!(CommitId, TreeId, WorkDiffId);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Seq(pub u64);

numeric_id!(GateRevision, u32);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpecVersionRef {
    pub spec_id: SpecId,
    pub version: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct NonEmptyString(String);

impl NonEmptyString {
    pub fn new(value: &str) -> Result<Self, DomainError> {
        if value.trim().is_empty() {
            return Err(DomainError::EmptyString);
        }
        Ok(Self(value.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for NonEmptyString {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::new(&value).map_err(D::Error::custom)
    }
}

impl Display for NonEmptyString {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DomainError {
    #[error("必要文字不可為空")]
    EmptyString,
    #[error("budget scope 與 owner 不一致")]
    BudgetScopeOwnerMismatch,
    #[error("allowed agent/model 清單含重複項")]
    DuplicateAgentModel,
    #[error("候選驗收檢查未全部通過")]
    CandidateChecksInvalid,
    #[error("builder 不可自行產生 evidence")]
    EvidenceBuilderOrigin,
    #[error("snapshot kind 與 body 不一致")]
    SnapshotKindBodyMismatch,
    #[error("required skill 不存在：{name}")]
    RequiredSkillMissing { name: String },
    #[error("required skill 無效：{name}: {reason}")]
    RequiredSkillInvalid { name: String, reason: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s7_4_reject_requires_reason() {
        assert!(NonEmptyString::new("").is_err());
    }

    #[test]
    fn s7_4_serde_rejects_empty_and_whitespace_reasons() {
        assert!(serde_json::from_str::<NonEmptyString>("\"\"").is_err());
        assert!(serde_json::from_str::<NonEmptyString>(r#"" \t\r\n""#).is_err());
        assert_eq!(
            serde_json::from_str::<NonEmptyString>("\"reason\"").unwrap(),
            NonEmptyString::new("reason").unwrap()
        );
    }
}
