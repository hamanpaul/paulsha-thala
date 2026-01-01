use crate::digest::Digest;
use serde::de::Error as _;
use serde::{Deserialize, Serialize};
use std::fmt::{Display, Formatter};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ClaimId(pub String);

impl From<String> for ClaimId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for ClaimId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for ClaimId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Display for ClaimId {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RepoId(pub String);

impl From<String> for RepoId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for RepoId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for RepoId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Display for RepoId {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BranchName(pub String);

impl From<String> for BranchName {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for BranchName {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for BranchName {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Display for BranchName {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SpecId(pub String);

impl From<String> for SpecId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for SpecId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for SpecId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Display for SpecId {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CandidateId(pub String);

impl From<String> for CandidateId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for CandidateId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for CandidateId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Display for CandidateId {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AcceptanceCriterionId(pub String);

impl From<String> for AcceptanceCriterionId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for AcceptanceCriterionId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for AcceptanceCriterionId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Display for AcceptanceCriterionId {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GateId(pub String);

impl From<String> for GateId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for GateId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for GateId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Display for GateId {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DecisionId(pub String);

impl From<String> for DecisionId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for DecisionId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for DecisionId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Display for DecisionId {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ShipCandidateId(pub String);

impl From<String> for ShipCandidateId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for ShipCandidateId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for ShipCandidateId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Display for ShipCandidateId {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OperationId(pub String);

impl From<String> for OperationId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for OperationId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for OperationId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Display for OperationId {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EvidenceId(pub String);

impl From<String> for EvidenceId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for EvidenceId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for EvidenceId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Display for EvidenceId {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PlanId(pub String);

impl From<String> for PlanId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for PlanId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for PlanId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Display for PlanId {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct StageId(pub String);

impl StageId {
    /// Canonical stage identifier for the bootstrap planner stage.
    pub const PLANNING: &'static str = "planning";
}

impl From<String> for StageId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for StageId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for StageId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Display for StageId {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SnapshotId(pub String);

impl From<String> for SnapshotId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for SnapshotId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for SnapshotId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Display for SnapshotId {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BudgetId(pub String);

impl From<String> for BudgetId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for BudgetId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for BudgetId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Display for BudgetId {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PreparationId(pub String);

impl From<String> for PreparationId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for PreparationId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for PreparationId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Display for PreparationId {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LedgerEntryId(pub String);

impl From<String> for LedgerEntryId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for LedgerEntryId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for LedgerEntryId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Display for LedgerEntryId {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ReservationId(pub String);

impl From<String> for ReservationId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for ReservationId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for ReservationId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Display for ReservationId {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct JobId(pub String);

impl From<String> for JobId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for JobId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for JobId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Display for JobId {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct JudgmentId(pub String);

impl From<String> for JudgmentId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for JudgmentId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for JudgmentId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Display for JudgmentId {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ChildName(pub String);

impl From<String> for ChildName {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for ChildName {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for ChildName {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Display for ChildName {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[allow(clippy::derivable_impls)]
impl Default for ChildName {
    fn default() -> Self {
        Self(String::new())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CommitId(String);

impl From<String> for CommitId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for CommitId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for CommitId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Display for CommitId {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TreeId(String);

impl From<String> for TreeId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for TreeId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for TreeId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Display for TreeId {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorkDiffId(String);

impl From<String> for WorkDiffId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for WorkDiffId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for WorkDiffId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Display for WorkDiffId {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// worktree 登記列的 id，canonical 字串為 `<job_id>@<attempt>`。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorktreeId(pub String);

/// candidate target identity；domain 只用它比對執行 target。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BuildId(pub Digest);

impl BuildId {
    pub fn of_candidate(identity: &crate::candidate::CandidateIdentity) -> BuildId {
        match identity {
            crate::candidate::CandidateIdentity::Git { tree, .. } => {
                Self(Digest::of(&("git-tree", tree)))
            }
            crate::candidate::CandidateIdentity::Blob {
                content_hash,
                artifact_type,
            } => Self(Digest::of(&("blob", content_hash, artifact_type))),
        }
    }

    pub fn of_integration_tree(result_tree: &TreeId) -> BuildId {
        Self(Digest::of(&("git-tree", result_tree)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Seq(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GateRevision(pub u32);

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
    #[error("agent＋model 清單含重複項")]
    DuplicateAgentModel,
    #[error("candidate 驗收檢查未全部通過")]
    CandidateChecksInvalid,
    #[error("builder 不可自行產生 evidence")]
    EvidenceBuilderOrigin,
    #[error("snapshot kind 與 body 不一致")]
    SnapshotKindBodyMismatch,
    #[error("required skill 不存在：{name}")]
    RequiredSkillMissing { name: String },
    #[error("required skill 無效：{name}: {reason}")]
    RequiredSkillInvalid { name: String, reason: String },
    #[error("evidence 的來源 job 沒有已套用且成功（terminal exit 0）的結果")]
    EvidenceOriginNotCompleted,
    #[error("gate evidence 缺少 gate 宣告的 surface：{0:?}")]
    EvidenceSurfacesIncomplete(crate::candidate::Surface),
    #[error("gate evidence 的 gate identity 不在權威 gate 清單")]
    EvidenceGateUnknown(crate::gate::GateIdentity),
    #[error("evidence verdict 與 subject 形狀不一致")]
    EvidenceVerdictSubjectMismatch,
    #[error("comparison pair 的兩端不可相同")]
    CandidatePairDegenerate,
    #[error("required skill 名稱無法解析到清單：{name}")]
    RequiredSkillUnresolved { name: String },
    #[error("worktree 事件在目前狀態不合法")]
    WorktreeEventIllegal,
    #[error("blob manifest 路徑不合法：{path}")]
    ManifestPathInvalid { path: String },
    #[error("acceptance 必須恰由一個 job 或一個 git 操作建立")]
    AcceptanceSourceInvalid,
    #[error("evidence 的 subject 不是來源 job 的輸入")]
    EvidenceSubjectNotJobInput,
    #[error("evidence 的 provenance 與來源 job 不符")]
    EvidenceProvenanceMismatch,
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

    #[test]
    fn non_empty_string_unicode_whitespace_and_preservation() {
        // 純 Unicode 空白：constructor 與 JSON deserialize 都必須拒絕。
        for blank in [
            "\u{3000}",
            "\u{3000}\u{3000}",
            "\u{00A0}",
            "\u{00A0}\u{3000}\u{00A0}",
            " \u{3000}\u{00A0}\t\u{3000} ",
        ] {
            assert_eq!(
                NonEmptyString::new(blank),
                Err(DomainError::EmptyString),
                "constructor 應拒絕純 Unicode 空白 {blank:?}"
            );
            let json = serde_json::to_string(blank).unwrap();
            assert!(
                serde_json::from_str::<NonEmptyString>(&json).is_err(),
                "deserialize 應拒絕純 Unicode 空白 {blank:?}"
            );
        }

        // 含中文與前後空白的有效原因：完整位元組原樣保留，不得 trim。
        let raw = "\u{3000}原因：測試 候選 版本\u{00A0} ";
        let value = NonEmptyString::new(raw).unwrap();
        assert_eq!(value.as_str(), raw);
        assert_eq!(value.as_str().as_bytes(), raw.as_bytes());
        assert_eq!(value.to_string(), raw);
        let json = serde_json::to_string(&value).unwrap();
        let back: NonEmptyString = serde_json::from_str(&json).unwrap();
        assert_eq!(back.as_str().as_bytes(), raw.as_bytes());
        assert_eq!(back, value);
    }

    #[test]
    fn domain_error_display_uses_unified_domain_names() {
        assert_eq!(
            DomainError::DuplicateAgentModel.to_string(),
            "agent＋model 清單含重複項"
        );
        assert_eq!(
            DomainError::CandidateChecksInvalid.to_string(),
            "candidate 驗收檢查未全部通過"
        );
    }
}
#[cfg(test)]
#[path = "m2_domain_type_tests/ids.rs"]
mod m2_ids_wp1_tests;
