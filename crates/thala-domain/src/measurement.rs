//! M5 量測凍結、cohort、lane、時鐘、報表、價格、對照組、cleanup 與並行上限的領域型別（規格 §4.2～§4.6）。
//!
//! 型別與純函式由 WP1（`m5-domain-types`）交付；store 查詢與 CLI 接線歸 WP3～WP7。

use crate::agent::{api_profile_for_model, ApiEndpointKind, ApiProfileRecord};
use crate::authorization::{AgentModel, Authorization};
use crate::budget::{HoldSettlementRefusalReason, Units, UsageRecord, UsageSourceKind};
use crate::capability::{
    tier_coverage_gaps, CapabilityTierSetRecord, ReviewerTierRuleKind, ShadowAuditView,
};
use crate::child_claim::ChildClaimAllowanceRecord;
use crate::claim::Claim;
use crate::digest::Digest;
use crate::evidence::ModelEvidenceView;
use crate::ids::{BudgetId, BuildId, ClaimId, DomainError, NonEmptyString, Seq, ShipCandidateId};
use crate::intervention::{
    CommandClassRecord, FollowUpIssueVerdict, InterventionActionKind, InterventionFollowUpRecord,
    InterventionKind, InterventionRecord, InterventionSourceKind, OperatorAuditVerdict,
    WitnessVerdict,
};
use crate::job::{Job, JobRef, SlotUsage};
use crate::lookup::first_by_key;
use crate::projection::{SubmitPlacementRecord, SubmitRecord};
use crate::resource::ConcurrencyLimitRecord;
use crate::trial::{InjectionKind, ProviderKind, SuspensionCauseKind, TrialEnvelopeRecord};
use crate::workflow::WorkflowKind;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

// ---- §4.2 量測凍結 ----

/// 凍結檔（docs/m5-exit/freeze.json）的內容。freeze_digest = Digest::of(本結構去掉 freeze_digest 欄)。
/// 安裝時刻、安裝 seq 只存在 measurement_freezes 列，不屬內容。一次只有一列 active；試跑中不得更動。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeasurementFreezeRecord {
    pub freeze_digest: Digest,
    pub schema_version: u32,                                    // 1
    pub source_repo: String,     // m5-owner-1："hamanpaul/paulsha-thala"
    pub rc_build_id: BuildId,    // m5-owner-1：起算時的 RC build-id
    pub target_repo: String,     // 受管 repo 的 claims.repo 值
    pub trial_branch: String,    // 暫定 "m5-trial"：cohort 與 coverage claim 的唯一 target
    pub inject_branch: String,   // 暫定 "m5-inject"：fault_injection lane 的唯一 target；永不推送
    pub evidence_branch: String, // 暫定 "m5-evidence"：證據與簽註；永不成為任何 claim 的 target
    pub base_commit: String,     // 40 hex；= RC image label source_tree 的 commit
    pub issue_registry_digest: Digest, // docs/m5-exit/issues.json
    pub taxonomy_revision: String, // TAXONOMY_REVISION（§4.4）
    pub counted_kinds: Vec<InterventionKind>, // 必須等於 counted_intervention_kinds()
    pub min_cohort_items: u32,   // 8
    pub wall_limit_secs: u64,    // 172_800；一律以 raw_wall_secs 判定 Timeout
    pub wall_clock_policy: WallClockPolicyKind, // 只影響 adjusted_wall_secs
    pub suspension_clock: SuspensionClockKind, // 只扣 cause=EnvelopeTrialUsage，只影響 adjusted
    pub approval_wait_cap_secs: u64, // 43_200
    pub deduction_total_cap_secs: u64, // 86_400
    pub mean_intervention_max_milli: u32, // 1000
    pub zero_intervention_min_milli: u32, // 750
    pub cost_ratio_max_milli: u32, // 1500
    pub statistic: StatDefinitionKind, // NearestRank
    pub regression_window_secs: u64, // 604_800
    pub parallel_window_secs: u64, // 1800
    pub parallel_min_active_claims: u32, // 3
    pub parallel_gap_tolerance_secs: u64, // r2 暫定 300
    pub price_table_digest: Digest, // docs/m5-exit/price-table.json
    pub control_group_schema_revision: String, // "m5-control-1"
    pub size_rule_revision: String, // r2："m5-size-1"
    pub route_version: RouteVersionKind, // Full；NoCopilot 只在 owner 豁免時
    pub tier_set_revision: String, // r2：T1 前凍結的 tier 表
    pub tier_set_digest: Digest, // = Digest::of(CapabilityTierSetRecord.entries)
    pub command_map: Vec<CommandClassRecord>, // r2：ops 命令 → 候選介入種類
    pub envelope: TrialEnvelopeRecord, // §4.8
    pub lane_caps: BTreeMap<LaneKind, u32>, // 暫定 coverage 6、fault_injection 14
    pub skip_cap: u32,           // r2 暫定 1
    pub break_glass_readiness_threshold: u32, // 暫定 2
    pub rc_subset_fixtures: Vec<String>, // r2：hot upgrade 後必重跑的 F-RC1 子集 fixture ID
    pub follow_up_issue_authors: BTreeSet<String>, // r5：follow-up issue 的 user.login 白名單
    pub follow_up_check_max_age_secs: u64, // 暫定 86_400
    pub break_glass_event_gap_secs: u64, // 暫定 1_800
    pub child_allowance_cap: Option<ChildClaimAllowanceRecord>, // Q-F1：None＝不允許補
    pub judgment_outbound_revision: String, // "m5-outbound-1"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measurement_input: Option<MeasurementInputRecord>,
}

/// 凍結量測的角色、tier 與必要路由；資料完整納入 freeze digest。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeasurementInputRecord {
    pub schema_version: u32,
    pub tier_set: CapabilityTierSetRecord,
    pub planners: Vec<AgentModel>,
    pub builders: Vec<AgentModel>,
    pub reviewers: Vec<AgentModel>,
    pub required_routes: Vec<AgentModel>,
}

impl MeasurementInputRecord {
    pub fn new(
        tier_set: CapabilityTierSetRecord,
        planners: Vec<AgentModel>,
        builders: Vec<AgentModel>,
        reviewers: Vec<AgentModel>,
    ) -> Result<Self, String> {
        let required_routes = planners
            .iter()
            .chain(&builders)
            .chain(&reviewers)
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let input = Self {
            schema_version: 1,
            tier_set,
            planners,
            builders,
            reviewers,
            required_routes,
        };
        input.validate()?;
        Ok(input)
    }

    pub fn validate(&self) -> Result<(), String> {
        let invalid = || "量測輸入 schema、角色、tier 或必要路由不合法".to_owned();
        if self.schema_version != 1 || self.tier_set.revision.trim().is_empty() {
            return Err(invalid());
        }
        let legal = |m: &AgentModel| {
            matches!(
                m.harness.as_str(),
                "claude" | "pi" | "copilot" | "codex" | "agy"
            ) && !m.model.is_empty()
                && m.model
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._:/".contains(&b))
        };
        for role in [
            &self.planners,
            &self.builders,
            &self.reviewers,
            &self.required_routes,
        ] {
            if role.is_empty()
                || role.iter().collect::<BTreeSet<_>>().len() != role.len()
                || !role.iter().all(legal)
            {
                return Err(invalid());
            }
        }
        let union: BTreeSet<_> = self
            .planners
            .iter()
            .chain(&self.builders)
            .chain(&self.reviewers)
            .collect();
        let entries = &self.tier_set.entries;
        if union != self.required_routes.iter().collect()
            || union != entries.iter().map(|e| &e.agent_model).collect()
            || entries.len() != union.len()
            || entries
                .iter()
                .any(|e| e.evidence_revision.trim().is_empty())
            || !tier_coverage_gaps(
                ReviewerTierRuleKind::ReviewerAboveBuilder,
                &self.tier_set,
                &self.builders,
                &self.reviewers,
                &crate::authorization::IndependenceRequirement::DifferentAgentModel,
            )
            .is_empty()
        {
            return Err(invalid());
        }
        Ok(())
    }
}

/// R105-F11：F10 之前安裝、沒有內嵌量測輸入的舊格式凍結。F10 binary 不接續它的量測派工：
/// 各量測執行路徑逐項拒絕（launch gate 關閉、不判定試跑暫停），但不讓 Core tick 或 daemon
/// 迴圈整體失敗，使 v7 生效中的 upgrade-image 仍能完成 rc-subset 與後續 supersede（R101-F2）。
pub fn is_legacy_freeze_without_input(freeze: &MeasurementFreezeRecord) -> bool {
    freeze.measurement_input.is_none()
}

/// 執行邊界使用；歷史 reader 仍可解碼缺欄或 null，絕不回退到模型常數。
pub fn measurement_input(
    freeze: &MeasurementFreezeRecord,
) -> Result<&MeasurementInputRecord, String> {
    if freeze_digest(freeze) != freeze.freeze_digest {
        return Err("量測凍結 digest 不符".into());
    }
    let input = freeze
        .measurement_input
        .as_ref()
        .ok_or("量測凍結缺少 measurement_input")?;
    input.validate()?;
    if freeze.tier_set_revision != input.tier_set.revision
        || freeze.tier_set_digest != Digest::of(&input.tier_set.entries)
        || (freeze.route_version == RouteVersionKind::NoCopilot
            && input.required_routes.iter().any(|m| m.harness == "copilot"))
    {
        return Err("量測輸入 tier 綁定或 NoCopilot 政策不符".into());
    }
    Ok(input)
}

pub fn validate_measurement_authorization(
    freeze: &MeasurementFreezeRecord,
    authorization: &Authorization,
) -> Result<(), String> {
    let input = measurement_input(freeze)?;
    if authorization.measurement_freeze != Some(freeze.freeze_digest)
        || authorization
            .allowed_agent_models
            .iter()
            .any(|m| !input.required_routes.contains(m))
    {
        return Err("授權未綁定當前凍結或候選超出量測名單".into());
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WallClockPolicyKind {
    ExcludeFinalApprovalWait, // 扣 final approval 等待；額度 waiting 不扣
    Raw,                      // 不扣任何等待
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatDefinitionKind {
    NearestRank,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteVersionKind {
    Full,          // reviewer／builder 可含 copilot mai-code-1.1-flash（m5-owner-35）
    NoCopilot,     // 只含 claude 與 pi；僅在 owner 依 Q-D13 豁免時可安裝
    FullWithCodex, // m5-owner-69：Full 的 builder 加 codex luna；須先登記 RC 驗收
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SuspensionClockKind {
    ExcludeSuspended, // adjusted 不計 cause=EnvelopeTrialUsage 的暫停
    CountSuspended,   // 照計
}

/// r2：owner 簽註。存於 m5-evidence 的 docs/m5-exit/signoffs.json，不入 DB。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerSignoffRecord {
    pub signoff_id: String, // "so-<n>"
    pub subject: SignoffSubjectKind,
    pub subject_ref: String,
    pub note: NonEmptyString,
    pub signed_date: String, // YYYY-MM-DD
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignoffSubjectKind {
    LaneOpen,
    IssueSkip,
    Withdrawal,
    ManualSuspension,
    NotCountedClassification,
    WitnessRetraction,
    CredentialScope,
    BranchProtection,
    CopilotRouteWaiver,
    MeasurementRoutes,
}

pub const TAXONOMY_REVISION: &str = "m5-taxonomy-1";

pub fn freeze_digest(record: &MeasurementFreezeRecord) -> Digest {
    digest_without(record, "freeze_digest")
}

/// Digest::of(值去掉某個頂層欄位)；用於「本結構去掉自身 digest 欄」的內容 digest。
pub(crate) fn digest_without<T: Serialize>(value: &T, field: &str) -> Digest {
    let mut json = serde_json::to_value(value).expect("領域型別必可序列化為 JSON");
    if let Some(object) = json.as_object_mut() {
        object.remove(field);
    }
    // 已經過與 canonical_json 相同的排序。移除欄位不改變其餘鍵的順序，
    // 直接寫出這份 JSON，避免再複製一遍所有物件與字串。
    Digest::of_canonical_bytes(&serde_json::to_vec(&json).expect("領域型別必可序列化為 JSON"))
}

/// r2：凍結的 target 規則（與 SQL 觸發器 claim_lanes_target_branch_rule／claim_clock_target_branch_rule 同義）。
pub fn target_branch_allowed(
    freeze: &MeasurementFreezeRecord,
    repo: &str,
    branch: &str,
    lane: Option<LaneKind>,
) -> bool {
    if repo != freeze.target_repo
        || freeze.trial_branch == freeze.inject_branch
        || branch == freeze.evidence_branch
    {
        return false;
    }
    match lane {
        None | Some(LaneKind::Coverage) => branch == freeze.trial_branch,
        Some(LaneKind::FaultInjection) => branch == freeze.inject_branch,
    }
}

// ---- §4.3 cohort、lane、issue 登記 ----

/// work item 併合鍵（R2：重開同一 issue 併成同一 work item，介入累加）。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CohortItemKey {
    pub repo: String,
    pub issue: String, // 正規化：去前後空白；"#123"、"123"、issue URL 皆取 issue 號
}

/// lane 是唯一的排除途徑；cohort 沒有 lane。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaneKind {
    Coverage,       // workflow 必須不是 SatisfyUntilDone
    FaultInjection, // issue 必須是 "inject/<INJ-nn>" 且等於 scenario
}

/// append-only；先登記才可在提交時引用；lane 全列報表。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeasurementLaneRecord {
    pub lane_id: String, // "lane-<seq>"
    pub freeze: Digest,
    pub kind: LaneKind,
    pub reason: NonEmptyString,
    pub scenario: Option<InjectionKind>, // kind == FaultInjection 時必填，其餘必須 None
    pub signoff: String,                 // r2：OwnerSignoffRecord.signoff_id（subject=LaneOpen）
    pub opened_unix: u64,
    pub opened_seq: Seq,
    pub closed_unix: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CohortMembershipView {
    Cohort,
    Excluded { lane_id: String, kind: LaneKind },
    BeforeFreeze, // 授權未綁凍結，或提交早於 active 凍結的安裝時刻；含所有 v5 遺留列
    OtherFreeze,  // 授權綁的是已作廢凍結
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CohortIssueEventKind {
    Skip,          // 跳過登記清單中的 issue
    RcDefectAdded, // 試跑中為 RC 缺陷追加的 issue
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CohortIssueEventRecord {
    pub freeze: Digest,
    pub issue: CohortItemKey,
    pub kind: CohortIssueEventKind,
    pub reason: NonEmptyString,
    pub skip_reason: Option<IssueSkipReason>, // r2：kind == Skip 時必填，其餘 None
    pub evidence: Option<String>,             // r2：Skip 必填
    pub signoff: Option<String>,              // r2：Skip 必填（subject=IssueSkip）
    pub recorded_unix: u64,
    pub recorded_seq: Seq,
}

/// r2（finding 10）：skip 只允許三種封閉理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueSkipReason {
    UpstreamClosed,
    Duplicate,
    NotReproducibleAtBase,
}

/// r2（finding 1）：docs/m5-exit/issues.json 的一筆；digest 入凍結。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisteredIssueRecord {
    pub issue: CohortItemKey,
    pub title: String,
    pub created_date: String, // YYYY-MM-DD
    pub base_commit: String,  // 必須等於凍結的 base_commit
    pub reproduction: NonEmptyString,
}

pub fn cohort_item_key(repo: &str, issue: &str) -> Option<CohortItemKey> {
    let repo = repo.trim();
    if repo.is_empty() {
        return None;
    }
    let issue = issue.trim();
    let number = match issue.rsplit_once("/issues/") {
        Some((_, number)) => number,
        None => issue.strip_prefix('#').unwrap_or(issue),
    };
    if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let value: u64 = number.parse().ok()?;
    (value > 0).then(|| CohortItemKey {
        repo: repo.to_owned(),
        issue: value.to_string(),
    })
}

/// 純函式：claim 是否屬 cohort。
pub fn cohort_membership(
    active_freeze: &Digest,
    installed_unix: u64,
    claim_freeze: Option<&Digest>,
    submitted_unix: Option<u64>,
    lane: Option<&MeasurementLaneRecord>,
) -> CohortMembershipView {
    let Some(claim_freeze) = claim_freeze else {
        return CohortMembershipView::BeforeFreeze;
    };
    if claim_freeze != active_freeze {
        return CohortMembershipView::OtherFreeze;
    }
    if let Some(lane) = lane {
        return CohortMembershipView::Excluded {
            lane_id: lane.lane_id.clone(),
            kind: lane.kind,
        };
    }
    match submitted_unix {
        Some(submitted) if submitted < installed_unix => CohortMembershipView::BeforeFreeze,
        _ => CohortMembershipView::Cohort,
    }
}

/// 故障注入情境的 issue 名（INJ-01～INJ-10，依 InjectionKind 宣告順序；§11.3）。
fn injection_issue(kind: InjectionKind) -> String {
    let number = match kind {
        InjectionKind::CoreKill => 1,
        InjectionKind::DaemonKill => 2,
        InjectionKind::ContainerRestart => 3,
        InjectionKind::HotUpgrade => 4,
        InjectionKind::ProviderConfigCorruption => 5,
        InjectionKind::SelectionMismatch => 6,
        InjectionKind::CandidateStateAccess => 7,
        InjectionKind::BuildIdMismatch => 8,
        InjectionKind::TargetMovement => 9,
        InjectionKind::C9ConcurrentClaim => 10,
    };
    format!("inject/INJ-{number:02}")
}

/// claim 的 workflow identity 是否為出貨的 SatisfyUntilDone workflow（daemon 提交路徑只使用出貨 workflow）。
pub(crate) fn is_satisfy_until_done(identity: &crate::workflow::WorkflowIdentity) -> bool {
    // 只保留編譯時內嵌的 workflow identity，所有輸入都比對同一份內容。
    static SHIPPED: std::sync::OnceLock<crate::workflow::WorkflowIdentity> =
        std::sync::OnceLock::new();
    SHIPPED.get_or_init(|| {
        let shipped: crate::workflow::Workflow = serde_json::from_str(include_str!(
            "../tests/fixtures/workflow/satisfy_until_done.json"
        ))
        .expect("出貨的 SatisfyUntilDone workflow 必可解析");
        shipped.identity()
    }) == identity
}

/// 提交前純驗證（facts 由 store 預先讀出，不 I/O）。
#[allow(clippy::too_many_arguments)]
pub fn validate_submit_m5(
    record: &SubmitRecord,
    placement: &SubmitPlacementRecord,
    active_freeze: Option<&MeasurementFreezeRecord>,
    lane: Option<&MeasurementLaneRecord>,
    lane_usage: u32,
    registry_position: Option<u32>,
    unresolved_earlier_issues: u32,
    spec_inputs: &[Claim],
) -> Result<CohortMembershipView, DomainError> {
    // DomainError 沒有 M5 專用變體（規格未宣告）；比照 validate_submit 以 EmptyString 表示拒收。
    let refuse = || Err(DomainError::EmptyString);
    crate::projection::validate_submit(record)?;

    let membership = match active_freeze {
        Some(freeze) => {
            if record.authorization.measurement_freeze != Some(freeze.freeze_digest) {
                return refuse();
            }
            match (placement.lane.as_deref(), lane) {
                (None, None) => {
                    if record.workflow != WorkflowKind::SatisfyUntilDone
                        || record.issue.is_none()
                        || registry_position.is_none()
                        || unresolved_earlier_issues > 0
                        || !target_branch_allowed(freeze, &record.repo, &record.target_branch, None)
                    {
                        return refuse();
                    }
                    CohortMembershipView::Cohort
                }
                (Some(lane_id), Some(lane)) => {
                    let cap = freeze.lane_caps.get(&lane.kind).copied().unwrap_or(0);
                    let kind_ok = match lane.kind {
                        LaneKind::Coverage => {
                            record.workflow != WorkflowKind::SatisfyUntilDone
                                && lane.scenario.is_none()
                        }
                        LaneKind::FaultInjection => lane.scenario.is_some_and(|scenario| {
                            record.issue.as_deref() == Some(injection_issue(scenario).as_str())
                        }),
                    };
                    if lane.lane_id != lane_id
                        || lane.freeze != freeze.freeze_digest
                        || lane.closed_unix.is_some()
                        || !kind_ok
                        || lane_usage >= cap
                        || !target_branch_allowed(
                            freeze,
                            &record.repo,
                            &record.target_branch,
                            Some(lane.kind),
                        )
                    {
                        return refuse();
                    }
                    CohortMembershipView::Excluded {
                        lane_id: lane.lane_id.clone(),
                        kind: lane.kind,
                    }
                }
                _ => return refuse(),
            }
        }
        None => {
            if placement.lane.is_some() || lane.is_some() {
                return refuse();
            }
            CohortMembershipView::BeforeFreeze
        }
    };

    let mut by_id = first_by_key(spec_inputs, |claim| &claim.id);
    for input in &placement.spec_inputs {
        let Some(claim) = by_id(input) else {
            return refuse();
        };
        if claim.parent.is_some()
            || !matches!(claim.closure, Some(crate::closure::Closure::Done(_)))
            || is_satisfy_until_done(&claim.workflow)
        {
            return refuse();
        }
    }

    // SubmitRecord 只帶 WorkflowKind（不含 children 宣告），allowed_children ⊆ workflow.children
    // 的子集檢查須由持有 workflow 本體的呼叫端（store）補做（規格缺漏，已回報）。
    if let Some(allowance) = &record.authorization.child_claim_allowance {
        if allowance.max_children == 0
            || allowance.total_budget_units > record.budget.limit
            || allowance.budget_units_per_child > allowance.total_budget_units
        {
            return refuse();
        }
    }
    Ok(membership)
}

// ---- §4.5 時鐘、報表、價格、對照組、稽核、cleanup ----

/// Core 第一次在某 claim 的下一步看到 Question::FinalApproval(ship) 時寫入；之後不改。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalWaitRecord {
    pub claim: ClaimId,
    pub ship_candidate: ShipCandidateId,
    pub opened_unix: u64,
    pub opened_seq: Seq,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimClockView {
    pub claim: ClaimId,
    pub submitted_unix: Option<u64>,
    pub closure_unix: Option<u64>,
    pub approval_wait_secs: u64,
    pub suspended_secs: u64,
    pub raw_wall_secs: Option<u64>,
    pub adjusted_wall_secs: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CohortOutcomeKind {
    Merged,       // done 且有 MergeReceipt
    Rejected,     // reject
    Withdrawn,    // reject 且 decided_by 以 "cancel-" 起頭
    Timeout,      // raw_wall_secs > wall_limit_secs
    Open,         // 出報表時未終態
    Unmeasurable, // 時間戳缺失
}

/// 每個 work item 一列（同 CohortItemKey 的多張 claim 併入；介入累加；outcome 取最後一張）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CohortItemView {
    pub item: CohortItemKey,
    pub claims: Vec<ClaimId>,
    pub child_claims: Vec<ClaimId>,
    pub outcome: CohortOutcomeKind,
    pub first_claim_outcome: CohortOutcomeKind,
    pub reopen_count: u32,
    pub clocks: Vec<ClaimClockView>,
    pub raw_wall_secs: Option<u64>,
    pub adjusted_wall_secs: Option<u64>,
    pub interventions: Vec<InterventionRecord>,
    pub counted_interventions: u32,
    pub distinct_counted_kinds: u32,
    pub first_review_pass: Option<bool>,
    pub review_rounds: u32,
    pub rework_attempts: u32,
    pub cost: NormalizedCostRecord,
    pub regression_found: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatSummaryView {
    pub n: u32,
    pub mean_milli: u64,
    pub median_milli: u64,
    pub p90: u64,               // nearest-rank：第 ceil(0.9·n) 小
    pub worst_decile: Vec<u64>, // 最大的 ceil(0.1·n) 個值
    pub worst_decile_mean_milli: u64,
    pub max: u64,
}

/// 每模型一列（S-37）；按次計價者填 per_request_micros。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PriceRecord {
    pub agent_model: AgentModel,
    pub input_micros_per_mtok: u64,
    pub output_micros_per_mtok: u64,
    pub cache_read_micros_per_mtok: u64,
    pub cache_write_micros_per_mtok: u64,
    pub per_request_micros: Option<u64>,
}

/// docs/m5-exit/price-table.json；不入 DB，digest 寫入凍結。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PriceTableRecord {
    pub revision: String,
    pub effective_date: String,    // YYYY-MM-DD
    pub currency: String,          // "USD"
    pub entries: Vec<PriceRecord>, // agent_model 不得重複
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NormalizedCostRecord {
    pub micros: u64,
    pub estimated_jobs: u32, // usage 不可觀測、以預留上限計價的 job 數
    pub unpriced_jobs: u32,  // 價格表無此 AgentModel 的 job 數；> 0 → 成本面不可判且阻擋定稿
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArmKind {
    Thala,
    DirectSubagent,
}

/// docs/m5-exit/control-group/<pair>.json 的一筆（schema revision m5-control-1；不入 DB）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlSampleRecord {
    /// v1 歷史缺少 review；v2 reader 必須另驗契約。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<ControlReviewRecord>,
    pub pair: CohortItemKey,
    /// m5-owner-42/43: pair identifies the Thala issue; this identifies the adjacent control issue.
    #[serde(default)]
    pub control_issue: Option<u64>,
    pub arm: ArmKind,
    pub agent_model: AgentModel,
    pub reviewer: AgentModel,
    pub usage_source: UsageSourceKind,
    pub raw_usage_digest: String,
    pub size_bucket: String,
    pub harness_version: String,
    pub image_id: String,
    pub base_commit: String,
    pub started_unix: u64,
    pub finished_unix: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub requests: u64,
    pub first_review_passed: bool,
    pub mergeable: bool,
    pub integration_gate_passed: bool,
    pub scratch_merged: bool,
    pub regression_found: Option<bool>,
    pub rework_rounds: u32,
    pub interventions: u32,
    pub load_avg_start_milli: u32,
    pub notes: String,
}

/// Host 證據格式，不寫入 SQLite 或 monitor wire。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlReviewRecord {
    pub candidate_commit: String,
    pub reviewed_commit: String,
    pub raw_usage_digest: String,
    pub usage_source: UsageSourceKind,
    pub started_unix: u64,
    pub finished_unix: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub requests: u64,
}

impl ControlSampleRecord {
    pub fn evidence_contract_valid(&self, revision: &str) -> bool {
        match revision {
            "m5-control-1" => true,
            "m5-control-2" => self.review.as_ref().is_some_and(|review| {
                let hex = |s: &str, size| {
                    s.len() == size
                        && s.bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                };
                hex(&review.candidate_commit, 40)
                    && review.candidate_commit == review.reviewed_commit
                    && hex(&review.raw_usage_digest, 64)
                    && hex(&self.raw_usage_digest, 64)
                    && self.started_unix <= review.started_unix
                    && review.started_unix <= review.finished_unix
                    && review.finished_unix <= self.finished_unix
                    && !self.reviewer.harness.is_empty()
                    && !self.reviewer.model.is_empty()
            }),
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeBypassVerdict {
    Clean { checked_commits: u32 },
    Bypassed { foreign_commits: Vec<String> },
    TargetUnreadable, // fetch 失敗或 ref 不存在（不得當 Clean）
}

/// thala doctor --exit-gate 的輸出（X5 四個數字＋輔助計數）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CleanupGateView {
    pub orphan_worktrees: u32,
    pub residual_local_branches: u32,
    pub residual_temporary_refs: u32,
    pub candidate_refs_retained: u32,
    pub candidate_refs_unaccounted: u32,
    pub active_jobs: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExitGateVerdict {
    Pass,
    Fail { reasons: Vec<String> },
    RefusedActiveJobs, // active_jobs > 0 時不判定（退出 3）
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CohortReportView {
    pub freeze: Digest,
    pub superseded_freezes: Vec<Digest>,
    #[serde(default)]
    pub superseded_cohorts: Vec<SupersededCohortView>,
    pub rc_build_ids: Vec<BuildId>,
    pub build_cohorts: Vec<BuildCohortView>,
    pub items: Vec<CohortItemView>,
    pub lanes: Vec<(MeasurementLaneRecord, u32)>,
    pub issue_events: Vec<CohortIssueEventRecord>,
    pub denominator: u32,
    pub merged: u32,
    pub merged_first_claim: u32,
    pub interventions: StatSummaryView,
    pub zero_intervention_milli: u32,
    pub unattributed_break_glass: Vec<UnattributedBreakGlassView>,
    pub follow_up_issues: Vec<(
        String,
        Option<CohortItemKey>,
        FollowUpIssueVerdict,
        Option<String>,
    )>,
    pub unattributed_non_direct: u32,
    pub break_glass_events: u32,
    pub not_counted_ops: Vec<(String, InterventionKind)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_counted_auto_ops: Vec<String>,
    pub signoff_gaps: Vec<String>,
    pub raw_wall_secs: StatSummaryView,
    pub adjusted_wall_secs: StatSummaryView,
    pub cost_micros: StatSummaryView,
    pub control: Vec<ControlSampleRecord>,
    pub cost_ratio_milli: Option<u32>,
    pub judgment_provider_cost_micros: u64,
    pub cost_ratio_with_judgment_milli: Option<u32>,
    pub parallel_windows: Vec<ParallelWindowView>,
    #[serde(default)]
    pub historical_parallel_windows: Vec<ParallelWindowView>,
    pub reservation_audit: Vec<ReservationAuditView>,
    pub queue: Vec<QueueTelemetryView>,
    pub shadow: Vec<ShadowAuditView>,
    pub model_evidence: Vec<ModelEvidenceView>,
    pub operator_audit: OperatorAuditVerdict,
    pub witness: Vec<WitnessVerdict>,
    pub direct_rescue_violations: Vec<String>,
    pub break_glass_without_follow_up: Vec<String>,
    pub bypass: Option<MergeBypassVerdict>,
    pub target_identity_mismatches: u32,
    pub restart_lost_jobs: u32,
    pub throttle_events: u32,
    pub suspended_secs_total: u64,
    pub finalizable: bool,
    pub blockers: Vec<String>,
}

/// r4（m5-owner-8）：claim=None 的 break-glass；只列報表、不計入平均介入與零介入率。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnattributedBreakGlassView {
    pub intervention: String,
    pub source: InterventionSourceKind,
    pub actions: BTreeSet<InterventionActionKind>,
    pub occurred_unix: u64,
    pub recorded_unix: u64,
    pub direct: bool,
    pub retracted: bool,
    pub follow_up: Option<CohortItemKey>,
    pub follow_up_verdict: FollowUpIssueVerdict,
}

/// r2（finding 21）：同一 build-id 期間提交的 cohort item 與該 build 的 F-RC1 子集結果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildCohortView {
    pub build: BuildId,
    pub promoted_unix: u64,
    pub items: Vec<CohortItemKey>,
    pub rc_subset_passed: Option<bool>, // None＝未跑；最後一個 build 必須為 Some(true) 才可定稿
}

/// 作廢凍結的 cohort；保留明細，且不計入現行 cohort 的統計。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupersededCohortView {
    pub freeze: Digest,
    pub superseded_seq: u64,
    pub reason: String,
    pub items: Vec<CohortItemView>,
}

/// r2：回傳 (raw, adjusted)。
pub fn wall_time_secs(
    submitted: Option<u64>,
    closure: Option<u64>,
    now: u64,
    waits: &[(u64, Option<u64>)],
    suspensions: &[(SuspensionCauseKind, u64, Option<u64>)],
    freeze: &MeasurementFreezeRecord,
) -> (Option<u64>, Option<u64>) {
    let Some(submitted) = submitted else {
        return (None, None);
    };
    let end = closure.unwrap_or(now).max(submitted);
    let raw = end - submitted;
    let clipped = |start: u64, stop: Option<u64>| {
        let start = start.max(submitted);
        let stop = stop.unwrap_or(end).min(end);
        stop.saturating_sub(start)
    };
    let waits_total = match freeze.wall_clock_policy {
        WallClockPolicyKind::ExcludeFinalApprovalWait => waits
            .iter()
            .map(|(opened, closed)| clipped(*opened, *closed).min(freeze.approval_wait_cap_secs))
            .fold(0_u64, u64::saturating_add),
        WallClockPolicyKind::Raw => 0,
    };
    let suspended_total = match freeze.suspension_clock {
        SuspensionClockKind::ExcludeSuspended => suspensions
            .iter()
            .filter(|(cause, _, _)| *cause == SuspensionCauseKind::EnvelopeTrialUsage)
            .map(|(_, start, stop)| clipped(*start, *stop))
            .fold(0_u64, u64::saturating_add),
        SuspensionClockKind::CountSuspended => 0,
    };
    let deduction = waits_total
        .saturating_add(suspended_total)
        .min(freeze.deduction_total_cap_secs)
        .min(raw);
    (Some(raw), Some(raw - deduction))
}

/// r4（m5-owner-8）：claim=None 的 break-glass 一律進未歸屬區（只列不計）。
pub fn unattributed_break_glass(
    records: &[InterventionRecord],
    retracted: &BTreeSet<String>,
    follow_ups: &[InterventionFollowUpRecord],
    verdicts: &BTreeMap<String, FollowUpIssueVerdict>,
) -> Vec<UnattributedBreakGlassView> {
    records
        .iter()
        .filter(|record| record.kind == InterventionKind::BreakGlass && record.claim.is_none())
        .map(|record| UnattributedBreakGlassView {
            intervention: record.id.clone(),
            source: record.source,
            actions: record.actions.clone(),
            occurred_unix: record.occurred_unix,
            recorded_unix: record.recorded_unix,
            direct: crate::intervention::has_direct_action(&record.actions),
            retracted: record.source == InterventionSourceKind::DetectedByWitness
                && retracted.contains(&record.id),
            follow_up: follow_ups
                .iter()
                .filter(|follow_up| follow_up.intervention == record.id)
                .max_by_key(|follow_up| follow_up.recorded_seq)
                .map(|follow_up| follow_up.issue.clone()),
            follow_up_verdict: verdicts
                .get(&record.id)
                .copied()
                .unwrap_or(FollowUpIssueVerdict::Missing),
        })
        .collect()
}

/// 空集合回 None。
pub fn stat_summary(values: &[u64]) -> Option<StatSummaryView> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let n = sorted.len();
    let sum = sorted
        .iter()
        .fold(0_u128, |sum, value| sum + u128::from(*value));
    let milli = |total: u128, count: usize| {
        u64::try_from(total * 1_000 / count as u128).unwrap_or(u64::MAX)
    };
    let median_milli = if n % 2 == 1 {
        milli(u128::from(sorted[n / 2]), 1)
    } else {
        milli(u128::from(sorted[n / 2 - 1]) + u128::from(sorted[n / 2]), 2)
    };
    let p90_rank = (9 * n).div_ceil(10).max(1);
    let worst_count = n.div_ceil(10).max(1);
    let worst_decile: Vec<u64> = sorted.iter().rev().take(worst_count).copied().collect();
    let worst_sum = worst_decile
        .iter()
        .fold(0_u128, |sum, value| sum + u128::from(*value));
    Some(StatSummaryView {
        n: u32::try_from(n).unwrap_or(u32::MAX),
        mean_milli: milli(sum, n),
        median_milli,
        p90: sorted[p90_rank - 1],
        worst_decile_mean_milli: milli(worst_sum, worst_count),
        worst_decile,
        max: sorted[n - 1],
    })
}

/// micros＝Σ tokens × 每百萬 token 單價，無條件進位到整數 micro。
fn micros_for<const N: usize>(tokens_and_rates: &[(u64, u64); N]) -> u64 {
    let total = tokens_and_rates.iter().fold(0_u128, |sum, (tokens, rate)| {
        sum + u128::from(*tokens) * u128::from(*rate)
    });
    // 乘加仍用 u128。總額放得下時，以 u64 做相同的無條件進位。
    if let Ok(n) = u64::try_from(total) {
        n.div_ceil(1_000_000)
    } else {
        u64::try_from(total.div_ceil(1_000_000)).unwrap_or(u64::MAX)
    }
}

pub fn normalized_cost(
    usage: &[UsageRecord],
    reserve_upper: &[(JobRef, Units)],
    table: &PriceTableRecord,
) -> NormalizedCostRecord {
    let mut cost = NormalizedCostRecord {
        micros: 0,
        estimated_jobs: 0,
        unpriced_jobs: 0,
    };
    let mut price_for = first_by_key(&table.entries, |row| &row.agent_model);
    let mut upper_for = first_by_key(reserve_upper, |row| &row.0);
    for record in usage {
        let matching_price = match table.entries.as_slice() {
            [price] => (price.agent_model == record.agent_model).then_some(price),
            _ => price_for(&record.agent_model),
        };
        let Some(price) = matching_price else {
            cost.unpriced_jobs += 1;
            continue;
        };
        let request = price.per_request_micros.unwrap_or(0);
        let micros = if record.source == UsageSourceKind::Unobservable {
            let max_rate = price
                .input_micros_per_mtok
                .max(price.output_micros_per_mtok)
                .max(price.cache_read_micros_per_mtok)
                .max(price.cache_write_micros_per_mtok);
            // R26：明確的全零價格列不需要預留上限；未知模型仍在上方 fail-closed。
            if max_rate == 0 && request == 0 {
                cost.estimated_jobs += 1;
                0
            } else {
                // 寧高估：預留上限（千 token）全部以最貴單價計。
                let Some((_, upper)) = upper_for(&record.job) else {
                    cost.unpriced_jobs += 1;
                    continue;
                };
                cost.estimated_jobs += 1;
                micros_for(&[(upper.0.saturating_mul(1_000), max_rate)])
            }
        } else {
            micros_for(&[
                (record.input_tokens, price.input_micros_per_mtok),
                (record.output_tokens, price.output_micros_per_mtok),
                (record.cache_read_tokens, price.cache_read_micros_per_mtok),
                (record.cache_write_tokens, price.cache_write_micros_per_mtok),
            ])
        };
        cost.micros = cost.micros.saturating_add(micros).saturating_add(request);
    }
    cost
}

pub fn merge_bypass_verdict(
    first_parent_chain: Option<&[String]>,
    thala_merge_results: &BTreeSet<String>,
) -> MergeBypassVerdict {
    let Some(chain) = first_parent_chain else {
        return MergeBypassVerdict::TargetUnreadable;
    };
    let foreign: Vec<String> = chain
        .iter()
        .filter(|commit| !thala_merge_results.contains(*commit))
        .cloned()
        .collect();
    if foreign.is_empty() {
        MergeBypassVerdict::Clean {
            checked_commits: u32::try_from(chain.len()).unwrap_or(u32::MAX),
        }
    } else {
        MergeBypassVerdict::Bypassed {
            foreign_commits: foreign,
        }
    }
}

pub fn cleanup_gate_verdict(view: &CleanupGateView) -> ExitGateVerdict {
    if view.active_jobs > 0 {
        return ExitGateVerdict::RefusedActiveJobs;
    }
    let reasons: Vec<String> = [
        ("orphan_worktrees", view.orphan_worktrees),
        ("residual_local_branches", view.residual_local_branches),
        ("residual_temporary_refs", view.residual_temporary_refs),
        (
            "candidate_refs_unaccounted",
            view.candidate_refs_unaccounted,
        ),
    ]
    .into_iter()
    .filter(|(_, count)| *count > 0)
    .map(|(name, count)| format!("{name}={count}"))
    .collect();
    if reasons.is_empty() {
        ExitGateVerdict::Pass
    } else {
        ExitGateVerdict::Fail { reasons }
    }
}

/// §7.2 定稿鎖中可由報表本身判定的各項。
pub fn finalize_blockers(
    report: &CohortReportView,
    freeze: &MeasurementFreezeRecord,
    now: u64,
) -> Vec<String> {
    // (e)(l)(n)(q)(t)(u) 需要報表以外的事實（repo 檔、checkout HEAD、實機證據、原始檔），由 CLI（WP6）補判。
    let _ = now;
    let mut blockers = Vec::new();
    let open = report
        .items
        .iter()
        .filter(|item| item.outcome == CohortOutcomeKind::Open)
        .count();
    if open > 0 {
        blockers.push(format!("(a) open_items={open}"));
    }
    let closed = report.items.len() - open;
    if closed < freeze.min_cohort_items as usize {
        blockers.push(format!(
            "(b) closed_items={closed} < {}",
            freeze.min_cohort_items
        ));
    }
    if report.operator_audit != OperatorAuditVerdict::Clean {
        blockers.push(format!("(c) operator_audit={:?}", report.operator_audit));
    }
    let inconsistent = report
        .witness
        .iter()
        .filter(|verdict| **verdict != WitnessVerdict::Consistent)
        .count();
    if inconsistent > 0 {
        blockers.push(format!("(d) witness_mismatches={inconsistent}"));
    }
    let unpriced: u32 = report
        .items
        .iter()
        .map(|item| item.cost.unpriced_jobs)
        .sum();
    if unpriced > 0 {
        blockers.push(format!("(f) unpriced_jobs={unpriced}"));
    }
    let unobserved = report
        .items
        .iter()
        .filter(|item| item.regression_found.is_none())
        .count();
    if unobserved > 0 {
        blockers.push(format!("(g) regression_unobserved={unobserved}"));
    }
    // M5 出關整合修正包 P8b：`issue_events` 含作廢凍結的歷史事件（報表照列揭露），只有目前凍結的 skip
    // 計入 skip_cap；作廢凍結的 skip 屬於它自己的 cohort。
    let skips = report
        .issue_events
        .iter()
        .filter(|event| {
            event.freeze == freeze.freeze_digest && event.kind == CohortIssueEventKind::Skip
        })
        .count();
    if skips > freeze.skip_cap as usize {
        blockers.push(format!("(h) skips={skips} > {}", freeze.skip_cap));
    }
    if !report.break_glass_without_follow_up.is_empty() {
        blockers.push(format!(
            "(i) break_glass_without_follow_up={}",
            report.break_glass_without_follow_up.join(",")
        ));
    }
    // M5 出關整合修正包 P8b（編排者裁決，與 (q) 一致）：只認凍結 target repo 的認證視窗；
    // `parallel_windows` 含 store 內所有 repo 的視窗，其他 repo 的認證視窗不得替目標 repo 背書。
    if !report
        .parallel_windows
        .iter()
        .any(|window| window.certified && window.repo == freeze.target_repo)
    {
        blockers.push("(j) no_certified_parallel_window".to_owned());
    }
    let mut coverage_total = 0_u64;
    for (lane, claims) in &report.lanes {
        if lane.freeze != freeze.freeze_digest {
            continue;
        }
        let cap = freeze.lane_caps.get(&lane.kind).copied().unwrap_or(0);
        if lane.kind == LaneKind::Coverage {
            coverage_total += u64::from(*claims);
        }
        if *claims > cap {
            blockers.push(format!("(k) lane {} claims={claims} > {cap}", lane.lane_id));
        }
    }
    let coverage_cap = freeze
        .lane_caps
        .get(&LaneKind::Coverage)
        .copied()
        .unwrap_or(0);
    if coverage_total > u64::from(coverage_cap) {
        blockers.push(format!(
            "(k) coverage claims={coverage_total} > {coverage_cap}"
        ));
    }
    if !matches!(report.bypass, Some(MergeBypassVerdict::Clean { .. })) {
        blockers.push(format!("(m) bypass={:?}", report.bypass));
    }
    if !report.signoff_gaps.is_empty() {
        blockers.push(format!(
            "(o) signoff_gaps={}",
            report.signoff_gaps.join(",")
        ));
    }
    if report
        .build_cohorts
        .last()
        .and_then(|build| build.rc_subset_passed)
        != Some(true)
    {
        blockers.push("(r) last_build_rc_subset_not_passed".to_owned());
    }
    let pending: u32 = report.shadow.iter().map(|view| view.pending_results).sum();
    if pending > 0 {
        blockers.push(format!("(v) shadow_pending_results={pending}"));
    }
    blockers
}

// ---- §4.6 並行上限、並行時段、預留對帳、queue 觀測 ----

/// 3+ 並行時段（Q-A9 (a)）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParallelWindowView {
    pub repo: String,
    pub start_unix: u64,
    pub end_unix: u64,
    pub claims: BTreeSet<ClaimId>,
    pub min_concurrent_claims: u32,
    pub gap_tolerance_secs: u64,
    pub isolation_violations: u32,
    pub certified: bool,
}

/// X4「不重複扣、不超支」的對帳。每個訂閱或 API budget provider 一列。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReservationAuditView {
    pub scope: String,
    pub reserved_total: u64,
    pub settled_total: u64,
    pub released_total: u64,
    pub open_total: u64,
    pub double_settled: Vec<String>,
    pub orphan_reservations: Vec<String>,
    pub budgets_over_limit: Vec<BudgetId>,
    pub open_holds: Vec<String>,
    pub stale_holds: Vec<(String, HoldSettlementRefusalReason)>,
    pub slots_peak: u32,
    pub limit: u32,
}

/// S3 規格層斷言的觀測量（唯讀查詢）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueueTelemetryView {
    pub repo: String,
    pub target_branch: String,
    pub head_merged_events: u32,
    pub resync_operations: u32,
    pub reused_approvals: u32,
    pub re_approvals: u32,
    pub conflict_flows: u32,
    pub max_queue_wait_secs: Option<u64>,
}

/// 回傳 (global, per_subscription, per_provider) 的實際上限。
pub fn effective_concurrency_limit(
    auths: &[&Authorization],
    limits: Option<&ConcurrencyLimitRecord>,
    subscription: Option<&str>,
    provider: Option<ProviderKind>,
) -> (u32, Option<u32>, Option<u32>) {
    let auth_global = auths
        .iter()
        .map(|auth| auth.max_concurrent_jobs_global)
        .min();
    let auth_per_subscription = auths
        .iter()
        .map(|auth| auth.max_concurrent_jobs_per_subscription)
        .min();
    let min_of = |values: [Option<u32>; 2]| values.into_iter().flatten().min();
    // 設定與授權皆缺時 fail-closed 為 0（不派工）。
    let global = min_of([limits.map(|limits| limits.global), auth_global]).unwrap_or(0);
    let per_subscription = subscription.map(|subscription| {
        let configured = limits.map(|limits| {
            limits
                .per_subscription
                .get(subscription)
                .copied()
                .unwrap_or(limits.default_per_subscription)
        });
        min_of([configured, auth_per_subscription]).unwrap_or(0)
    });
    let per_provider = provider
        .and_then(|provider| limits.and_then(|limits| limits.per_provider.get(&provider).copied()));
    (global, per_subscription, per_provider)
}

/// Verified provider classification. Legacy classified values keep their provider string;
/// a legal profile without a provider category serializes as null.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ProviderClassKind {
    Classified(ProviderKind),
    Unclassified,
}

impl ProviderClassKind {
    /// Shared resolution for domain scheduling, store dispatch and Core counting.
    /// Only pi requires a verified profile entry; other harnesses retain M4 behavior.
    pub fn for_model(model: &AgentModel, providers: &BTreeMap<AgentModel, Self>) -> Option<Self> {
        providers
            .get(model)
            .copied()
            .or_else(|| provider_of(model, &[]))
            .or_else(|| (model.harness != "pi").then_some(Self::Unclassified))
    }

    pub fn provider(self) -> Option<ProviderKind> {
        match self {
            Self::Classified(provider) => Some(provider),
            Self::Unclassified => None,
        }
    }
}

/// 由 agent＋model 與唯一合法 pi profile 推分類；None 表示 profile 缺失、重複或不合法。
pub fn provider_of(model: &AgentModel, profiles: &[ApiProfileRecord]) -> Option<ProviderClassKind> {
    use ProviderClassKind::{Classified, Unclassified};
    match model.harness.as_str() {
        "claude" => Some(Classified(ProviderKind::Anthropic)),
        "codex" => Some(Classified(ProviderKind::OpenAi)),
        "copilot" => Some(Classified(ProviderKind::Copilot)),
        "pi" => {
            let profile = api_profile_for_model(profiles, &model.model)?;
            if crate::agent::api_profile_login_state(profile, true)
                != crate::agent::LoginState::LoggedIn
                || profiles
                    .iter()
                    .filter(|other| other.profile == profile.profile)
                    .count()
                    != 1
                || profile
                    .models
                    .iter()
                    .filter(|candidate| *candidate == &model.model)
                    .count()
                    != 1
                || profile.provider_env.iter().any(|(key, value)| {
                    !crate::agent::provider_env_allowed(profile.endpoint).contains(&key.as_str())
                        || value.contains(['\r', '\n'])
                })
            {
                return None;
            }
            Some(match profile.endpoint {
                ApiEndpointKind::Anthropic => Classified(ProviderKind::Anthropic),
                ApiEndpointKind::GoogleVertex => Classified(ProviderKind::GoogleVertex),
                ApiEndpointKind::AzureOpenAi => Classified(ProviderKind::OpenAi),
                ApiEndpointKind::LiteLlm => Unclassified,
            })
        }
        _ => None,
    }
}

/// 派工容量不足時的原因（依判定順序：全域、provider、訂閱、worktree）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchCapacityShortfallKind {
    Global,
    Provider,
    Subscription,
    Worktree,
}

/// job.rs `dispatch_capacity_ok` 的 M5 版。
#[allow(clippy::too_many_arguments)]
pub fn dispatch_capacity_within(
    usage: &SlotUsage,
    harness: Option<&str>,
    provider: Option<ProviderKind>,
    needs_worktree: bool,
    global: u32,
    per_subscription: Option<u32>,
    per_provider: Option<u32>,
    worktree_capacity: u32,
) -> bool {
    dispatch_capacity_shortfall(
        usage,
        harness,
        provider,
        needs_worktree,
        global,
        per_subscription,
        per_provider,
        worktree_capacity,
    )
    .is_none()
}

/// `dispatch_capacity_within` 的判定，回傳第一個不足的項目；都足夠回 None。
#[allow(clippy::too_many_arguments)]
pub fn dispatch_capacity_shortfall(
    usage: &SlotUsage,
    harness: Option<&str>,
    provider: Option<ProviderKind>,
    needs_worktree: bool,
    global: u32,
    per_subscription: Option<u32>,
    per_provider: Option<u32>,
    worktree_capacity: u32,
) -> Option<DispatchCapacityShortfallKind> {
    if usage
        .pending_ready_global
        .saturating_add(usage.launched_global)
        .saturating_add(1)
        > global
    {
        return Some(DispatchCapacityShortfallKind::Global);
    }
    if let (Some(provider), Some(limit)) = (provider, per_provider) {
        let used = usage
            .pending_ready_per_provider
            .get(&provider)
            .copied()
            .unwrap_or(0)
            .saturating_add(
                usage
                    .launched_per_provider
                    .get(&provider)
                    .copied()
                    .unwrap_or(0),
            );
        if used.saturating_add(1) > limit {
            return Some(DispatchCapacityShortfallKind::Provider);
        }
    }
    if let (Some(harness), Some(limit)) = (harness, per_subscription) {
        let used = usage
            .pending_ready_per_subscription
            .get(harness)
            .copied()
            .unwrap_or(0)
            .saturating_add(
                usage
                    .launched_per_subscription
                    .get(harness)
                    .copied()
                    .unwrap_or(0),
            );
        if used.saturating_add(1) > limit {
            return Some(DispatchCapacityShortfallKind::Subscription);
        }
    }
    (needs_worktree
        && usage
            .live_worktrees
            .saturating_add(usage.reserved_worktrees)
            .saturating_add(1)
            > worktree_capacity)
        .then_some(DispatchCapacityShortfallKind::Worktree)
}

/// job.rs `launch_capacity_ok` 的 M5 版。
#[allow(clippy::too_many_arguments)]
pub fn launch_capacity_within(
    usage: &SlotUsage,
    job: &Job,
    provider: Option<ProviderKind>,
    needs_worktree: bool,
    own_worktree_created: bool,
    global: u32,
    per_subscription: Option<u32>,
    per_provider: Option<u32>,
    worktree_capacity: u32,
) -> bool {
    if usage.launched_global.saturating_add(1) > global {
        return false;
    }
    if let (Some(provider), Some(limit)) = (provider, per_provider) {
        let launched = usage
            .launched_per_provider
            .get(&provider)
            .copied()
            .unwrap_or(0);
        if launched.saturating_add(1) > limit {
            return false;
        }
    }
    if !job.agent_model.is_local_gate() {
        if let Some(limit) = per_subscription {
            if usage
                .launched_per_subscription
                .get(&job.agent_model.harness)
                .copied()
                .unwrap_or(0)
                .saturating_add(1)
                > limit
            {
                return false;
            }
        }
    }
    !needs_worktree
        || own_worktree_created
        || usage.live_worktrees.saturating_add(1) <= worktree_capacity
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::budget::{Budget, BudgetOwner, BudgetScope};
    use crate::intervention::counted_intervention_kinds;
    use crate::trial::{EnvelopeLimitKind, HarnessEnvelopeRecord};
    use crate::workflow::WorkflowKind;

    pub(crate) const HOUR: u64 = 3_600;

    #[test]
    fn digest_without_matches_canonical_json_after_removing_only_the_top_field() {
        let mut freeze = sample_freeze();
        freeze.target_repo = "測試/\"a\\b\n".into();
        let mut json = serde_json::to_value(&freeze).unwrap();
        json.as_object_mut()
            .unwrap()
            .remove("freeze_digest")
            .unwrap();
        assert_eq!(freeze_digest(&freeze), Digest::of(&json));

        let nested = serde_json::json!({"z": [null, -1, {"id": "保留", "a": "🦀"}], "id": "移除"});
        assert_eq!(
            digest_without(&nested, "id"),
            Digest::of(&serde_json::json!({"z":nested["z"]}))
        );
        assert_eq!(digest_without(&nested, "missing"), Digest::of(&nested));
        assert_eq!(digest_without(&nested["z"], "id"), Digest::of(&nested["z"]));
    }

    pub(crate) fn sample_freeze() -> MeasurementFreezeRecord {
        let mut freeze = MeasurementFreezeRecord {
            measurement_input: None,
            freeze_digest: Digest([0; 32]),
            schema_version: 1,
            source_repo: "owner/repo".into(),
            rc_build_id: BuildId(Digest([9; 32])),
            target_repo: "owner/repo".into(),
            trial_branch: "m5-trial".into(),
            inject_branch: "m5-inject".into(),
            evidence_branch: "m5-evidence".into(),
            base_commit: "a".repeat(40),
            issue_registry_digest: Digest([1; 32]),
            taxonomy_revision: TAXONOMY_REVISION.into(),
            counted_kinds: counted_intervention_kinds(),
            min_cohort_items: 8,
            wall_limit_secs: 172_800,
            wall_clock_policy: WallClockPolicyKind::ExcludeFinalApprovalWait,
            suspension_clock: SuspensionClockKind::ExcludeSuspended,
            approval_wait_cap_secs: 43_200,
            deduction_total_cap_secs: 86_400,
            mean_intervention_max_milli: 1_000,
            zero_intervention_min_milli: 750,
            cost_ratio_max_milli: 1_500,
            statistic: StatDefinitionKind::NearestRank,
            regression_window_secs: 604_800,
            parallel_window_secs: 1_800,
            parallel_min_active_claims: 3,
            parallel_gap_tolerance_secs: 300,
            price_table_digest: Digest([2; 32]),
            control_group_schema_revision: "m5-control-1".into(),
            size_rule_revision: "m5-size-1".into(),
            route_version: RouteVersionKind::Full,
            tier_set_revision: "m5-owner-tier-draft".into(),
            tier_set_digest: Digest([3; 32]),
            command_map: Vec::new(),
            envelope: TrialEnvelopeRecord {
                tokens_per_job_p90: None,
                tokens_per_job_p90_by_route: None,
                claude_kilo_tokens_per_basis_point: Default::default(),
                per_harness: vec![HarnessEnvelopeRecord {
                    harness: crate::agent::HarnessKind::Pi,
                    model: Some("gemini-4-argon".into()),
                    profile: Some("vertex".into()),
                    limit: EnvelopeLimitKind::KiloTokens(10_000),
                    share_basis_points: None,
                }],
                per_claim_job_max: 24,
                warn_basis_points: 8_000,
                suspend_basis_points: 10_000,
                max_consecutive_429: 6,
                cooldown_secs: 300,
                throttle_suspend_secs: 7_200,
            },
            lane_caps: BTreeMap::from([(LaneKind::Coverage, 6), (LaneKind::FaultInjection, 14)]),
            skip_cap: 1,
            break_glass_readiness_threshold: 2,
            rc_subset_fixtures: vec!["F-RC1".into()],
            follow_up_issue_authors: BTreeSet::from(["owner".to_owned()]),
            follow_up_check_max_age_secs: 86_400,
            break_glass_event_gap_secs: 1_800,
            child_allowance_cap: None,
            judgment_outbound_revision: "m5-outbound-1".into(),
        };
        freeze.freeze_digest = freeze_digest(&freeze);
        freeze
    }

    fn lane(kind: LaneKind, freeze: &MeasurementFreezeRecord) -> MeasurementLaneRecord {
        MeasurementLaneRecord {
            lane_id: "lane-1".into(),
            freeze: freeze.freeze_digest,
            kind,
            reason: NonEmptyString::new("coverage sample").unwrap(),
            scenario: (kind == LaneKind::FaultInjection).then_some(InjectionKind::CoreKill),
            signoff: "so-1".into(),
            opened_unix: 10,
            opened_seq: Seq(1),
            closed_unix: None,
        }
    }

    fn submit_record(
        freeze: Option<&MeasurementFreezeRecord>,
        workflow: WorkflowKind,
        issue: Option<&str>,
        branch: &str,
    ) -> SubmitRecord {
        let facts = crate::facts::tests::test_claim_facts();
        let mut spec = facts.spec;
        spec.acceptance_criteria = vec![crate::spec::AcceptanceCriterion {
            id: crate::ids::AcceptanceCriterionId("ac".into()),
            statement: "statement".into(),
            verification: crate::spec::VerificationKind::Review {
                independence: crate::authorization::IndependenceRequirement::None,
            },
            gherkin: Vec::new(),
        }];
        let mut authorization = facts.authorization;
        authorization.measurement_freeze = freeze.map(|freeze| freeze.freeze_digest);
        SubmitRecord {
            claim: ClaimId::from("claim"),
            issue: issue.map(str::to_owned),
            repo: "owner/repo".into(),
            target_branch: branch.into(),
            spec,
            authorization,
            budget: Budget::new(
                BudgetId::from("budget"),
                BudgetScope::Claim,
                BudgetOwner::Claim(ClaimId::from("claim")),
                Units(100),
            )
            .unwrap(),
            workflow,
        }
    }

    #[test]
    fn s18_1_counted_kinds_must_equal_domain_list() {
        let freeze = sample_freeze();
        assert_eq!(freeze.counted_kinds, counted_intervention_kinds());
        let mut short = freeze.clone();
        short
            .counted_kinds
            .retain(|kind| *kind != InterventionKind::ManualRetry);
        assert_ne!(short.counted_kinds, counted_intervention_kinds());
        assert_ne!(freeze_digest(&short), freeze.freeze_digest);
    }

    #[test]
    fn s18_1_freeze_binds_target_repo_branches_and_base_commit() {
        let freeze = sample_freeze();
        // freeze_digest 不含自身欄位，且綁 base_commit 與分支。
        let mut copy = freeze.clone();
        copy.freeze_digest = Digest([7; 32]);
        assert_eq!(freeze_digest(&copy), freeze.freeze_digest);
        copy.base_commit = "b".repeat(40);
        assert_ne!(freeze_digest(&copy), freeze.freeze_digest);

        let repo = "owner/repo";
        assert!(target_branch_allowed(&freeze, repo, "m5-trial", None));
        assert!(target_branch_allowed(
            &freeze,
            repo,
            "m5-trial",
            Some(LaneKind::Coverage)
        ));
        assert!(target_branch_allowed(
            &freeze,
            repo,
            "m5-inject",
            Some(LaneKind::FaultInjection)
        ));
        assert!(!target_branch_allowed(&freeze, repo, "m5-inject", None));
        assert!(!target_branch_allowed(
            &freeze,
            repo,
            "m5-trial",
            Some(LaneKind::FaultInjection)
        ));
        assert!(!target_branch_allowed(&freeze, repo, "m5-evidence", None));
        assert!(!target_branch_allowed(&freeze, repo, "main", None));
        assert!(!target_branch_allowed(
            &freeze,
            "other/repo",
            "m5-trial",
            None
        ));
        let mut same = freeze.clone();
        same.inject_branch = same.trial_branch.clone();
        assert!(!target_branch_allowed(&same, repo, "m5-trial", None));
    }

    #[test]
    fn m5_lne1_cohort_membership_default_in() {
        let freeze = sample_freeze();
        let active = freeze.freeze_digest;
        let other = Digest([5; 32]);
        assert_eq!(
            cohort_membership(&active, 100, Some(&active), Some(150), None),
            CohortMembershipView::Cohort
        );
        assert_eq!(
            cohort_membership(&active, 100, Some(&active), Some(99), None),
            CohortMembershipView::BeforeFreeze
        );
        assert_eq!(
            cohort_membership(&active, 100, None, Some(150), None),
            CohortMembershipView::BeforeFreeze
        );
        assert_eq!(
            cohort_membership(&active, 100, None, None, None),
            CohortMembershipView::BeforeFreeze
        );
        assert_eq!(
            cohort_membership(&active, 100, Some(&other), Some(150), None),
            CohortMembershipView::OtherFreeze
        );
        assert_eq!(
            cohort_membership(&active, 100, Some(&active), None, None),
            CohortMembershipView::Cohort
        );
        let coverage = lane(LaneKind::Coverage, &freeze);
        assert_eq!(
            cohort_membership(&active, 100, Some(&active), Some(150), Some(&coverage)),
            CohortMembershipView::Excluded {
                lane_id: "lane-1".into(),
                kind: LaneKind::Coverage,
            }
        );
    }

    #[test]
    fn s18_1_lane_kind_constrains_workflow_and_issue() {
        let freeze = sample_freeze();
        let coverage = lane(LaneKind::Coverage, &freeze);
        let fault = lane(LaneKind::FaultInjection, &freeze);
        let on_lane = SubmitPlacementRecord {
            lane: Some("lane-1".into()),
            spec_inputs: Vec::new(),
        };
        let none = SubmitPlacementRecord::default();
        let ok = |record: &SubmitRecord, placement, lane| {
            validate_submit_m5(record, placement, Some(&freeze), lane, 0, Some(1), 0, &[])
        };

        // cohort：無 lane、SatisfyUntilDone、登記 issue、trial 分支 → Cohort。
        let cohort = submit_record(
            Some(&freeze),
            WorkflowKind::SatisfyUntilDone,
            Some("#1"),
            "m5-trial",
        );
        assert_eq!(ok(&cohort, &none, None), Ok(CohortMembershipView::Cohort));
        // 無 lane 的 GenerateSelect → 拒。
        let generate = submit_record(
            Some(&freeze),
            WorkflowKind::GenerateSelect,
            Some("#1"),
            "m5-trial",
        );
        assert!(ok(&generate, &none, None).is_err());
        // coverage＋SatisfyUntilDone → 拒；coverage＋GenerateSelect → Excluded。
        assert!(ok(&cohort, &on_lane, Some(&coverage)).is_err());
        assert_eq!(
            ok(&generate, &on_lane, Some(&coverage)),
            Ok(CohortMembershipView::Excluded {
                lane_id: "lane-1".into(),
                kind: LaneKind::Coverage,
            })
        );
        // fault lane：issue 必須是 inject/<INJ-nn> 且等於 scenario，target 為 inject 分支。
        let no_inject = submit_record(
            Some(&freeze),
            WorkflowKind::SatisfyUntilDone,
            Some("#2"),
            "m5-inject",
        );
        assert!(ok(&no_inject, &on_lane, Some(&fault)).is_err());
        let wrong_scenario = submit_record(
            Some(&freeze),
            WorkflowKind::SatisfyUntilDone,
            Some("inject/INJ-02"),
            "m5-inject",
        );
        assert!(ok(&wrong_scenario, &on_lane, Some(&fault)).is_err());
        let injected = submit_record(
            Some(&freeze),
            WorkflowKind::SatisfyUntilDone,
            Some("inject/INJ-01"),
            "m5-inject",
        );
        assert!(ok(&injected, &on_lane, Some(&fault)).is_ok());
        let injected_on_trial = submit_record(
            Some(&freeze),
            WorkflowKind::SatisfyUntilDone,
            Some("inject/INJ-01"),
            "m5-trial",
        );
        assert!(ok(&injected_on_trial, &on_lane, Some(&fault)).is_err());
        // 授權未綁 active digest → 拒；cohort 指向非 trial 分支 → 拒。
        let unbound = submit_record(None, WorkflowKind::SatisfyUntilDone, Some("#1"), "m5-trial");
        assert!(ok(&unbound, &none, None).is_err());
        let main_branch = submit_record(
            Some(&freeze),
            WorkflowKind::SatisfyUntilDone,
            Some("#1"),
            "main",
        );
        assert!(ok(&main_branch, &none, None).is_err());
        // issue 不在登記清單、或有更小編號未處理 → 拒；lane 超 cap、lane 已關 → 拒。
        assert!(validate_submit_m5(&cohort, &none, Some(&freeze), None, 0, None, 0, &[]).is_err());
        assert!(
            validate_submit_m5(&cohort, &none, Some(&freeze), None, 0, Some(2), 1, &[]).is_err()
        );
        assert!(validate_submit_m5(
            &generate,
            &on_lane,
            Some(&freeze),
            Some(&coverage),
            6,
            None,
            0,
            &[]
        )
        .is_err());
        let mut closed = coverage.clone();
        closed.closed_unix = Some(20);
        assert!(ok(&generate, &on_lane, Some(&closed)).is_err());
        // 無凍結 → BeforeFreeze。
        assert_eq!(
            validate_submit_m5(&unbound, &none, None, None, 0, None, 0, &[]),
            Ok(CohortMembershipView::BeforeFreeze)
        );
    }

    #[test]
    fn spec_inputs_use_the_first_matching_claim_even_out_of_order() {
        let record = submit_record(None, WorkflowKind::SatisfyUntilDone, None, "main");
        let mut research = crate::facts::tests::test_claim_facts().claim;
        research.workflow = serde_json::from_str::<crate::workflow::Workflow>(include_str!(
            "../tests/fixtures/workflow/multi_producer_integrate.json"
        ))
        .unwrap()
        .identity();
        research.closure = Some(crate::closure::Closure::Done(crate::closure::DoneRecord {
            ship_candidate: ShipCandidateId::from("ship"),
            merge_operation: crate::ids::OperationId::from("merge"),
            merge_commit: crate::ids::CommitId::from("commit"),
            closing_operations: Vec::new(),
        }));
        let mut claims: Vec<_> = (0..64)
            .map(|i| Claim {
                id: ClaimId(format!("input-{i:02}")),
                ..research.clone()
            })
            .collect();
        let placement = SubmitPlacementRecord {
            lane: None,
            spec_inputs: claims.iter().rev().map(|c| c.id.clone()).collect(),
        };
        let allowed = |rows: &[Claim]| {
            validate_submit_m5(&record, &placement, None, None, 0, None, 0, rows).is_ok()
        };
        assert!(allowed(&claims));
        assert!(!allowed(&claims[1..]));
        claims.rotate_left(17);
        let mut child = claims[0].clone();
        child.parent = Some(ClaimId::from("parent"));
        claims.push(child);
        assert!(allowed(&claims));
        claims.swap(0, 64);
        assert!(!allowed(&claims));
    }

    #[test]
    fn validate_submit_m5_spec_inputs_and_child_allowance() {
        let freeze = sample_freeze();
        let record = submit_record(None, WorkflowKind::SatisfyUntilDone, None, "main");
        let facts = crate::facts::tests::test_claim_facts();
        let mut research = facts.claim.clone();
        research.id = ClaimId::from("research");
        research.workflow = serde_json::from_str::<crate::workflow::Workflow>(include_str!(
            "../tests/fixtures/workflow/multi_producer_integrate.json"
        ))
        .unwrap()
        .identity();
        let placement = SubmitPlacementRecord {
            lane: None,
            spec_inputs: vec![ClaimId::from("research")],
        };
        // 未 done → 拒；done → 過；SatisfyUntilDone 的 claim → 拒；找不到 → 拒。
        assert!(validate_submit_m5(
            &record,
            &placement,
            None,
            None,
            0,
            None,
            0,
            &[research.clone()]
        )
        .is_err());
        research.closure = Some(crate::closure::Closure::Done(crate::closure::DoneRecord {
            ship_candidate: ShipCandidateId::from("ship"),
            merge_operation: crate::ids::OperationId::from("merge"),
            merge_commit: crate::ids::CommitId::from("commit"),
            closing_operations: Vec::new(),
        }));
        assert!(validate_submit_m5(
            &record,
            &placement,
            None,
            None,
            0,
            None,
            0,
            &[research.clone()]
        )
        .is_ok());
        assert!(validate_submit_m5(&record, &placement, None, None, 0, None, 0, &[]).is_err());
        let mut development = research.clone();
        development.workflow = facts.claim.workflow.clone();
        assert!(
            validate_submit_m5(&record, &placement, None, None, 0, None, 0, &[development])
                .is_err()
        );

        let mut with_allowance = record.clone();
        with_allowance.authorization.child_claim_allowance = Some(ChildClaimAllowanceRecord {
            allowed_children: BTreeSet::new(),
            budget_units_per_child: Units(40),
            total_budget_units: Units(100),
            max_children: 2,
        });
        let none = SubmitPlacementRecord::default();
        assert!(validate_submit_m5(&with_allowance, &none, None, None, 0, None, 0, &[]).is_ok());
        let mut over = with_allowance.clone();
        over.authorization
            .child_claim_allowance
            .as_mut()
            .unwrap()
            .total_budget_units = Units(101);
        assert!(validate_submit_m5(&over, &none, None, None, 0, None, 0, &[]).is_err());
        let mut zero = with_allowance.clone();
        zero.authorization
            .child_claim_allowance
            .as_mut()
            .unwrap()
            .max_children = 0;
        assert!(validate_submit_m5(&zero, &none, None, None, 0, None, 0, &[]).is_err());
        let mut per_child = with_allowance;
        per_child
            .authorization
            .child_claim_allowance
            .as_mut()
            .unwrap()
            .budget_units_per_child = Units(101);
        assert!(validate_submit_m5(&per_child, &none, None, None, 0, None, 0, &[]).is_err());
        let _ = freeze;
    }

    #[test]
    fn m5_wp16_done_child_is_not_spec_input() {
        let record = submit_record(None, WorkflowKind::SatisfyUntilDone, None, "main");
        let placement = SubmitPlacementRecord {
            lane: None,
            spec_inputs: vec![ClaimId::from("parent+research")],
        };
        let mut input = crate::facts::tests::test_claim_facts().claim;
        input.id = ClaimId::from("parent+research");
        input.workflow = serde_json::from_str::<crate::workflow::Workflow>(include_str!(
            "../tests/fixtures/workflow/multi_producer_integrate.json"
        ))
        .unwrap()
        .identity();
        input.closure = Some(crate::closure::Closure::Done(crate::closure::DoneRecord {
            ship_candidate: ShipCandidateId::from("ship"),
            merge_operation: crate::ids::OperationId::from("merge"),
            merge_commit: crate::ids::CommitId::from("commit"),
            closing_operations: Vec::new(),
        }));

        assert!(validate_submit_m5(
            &record,
            &placement,
            None,
            None,
            0,
            None,
            0,
            &[input.clone()]
        )
        .is_ok());

        input.parent = Some(ClaimId::from("parent"));
        assert!(validate_submit_m5(&record, &placement, None, None, 0, None, 0, &[input]).is_err());
    }

    #[test]
    fn s18_1_reopened_issue_merges_into_one_cohort_item() {
        let expected = Some(CohortItemKey {
            repo: "owner/repo".into(),
            issue: "12".into(),
        });
        assert_eq!(cohort_item_key("owner/repo", "#12"), expected);
        assert_eq!(cohort_item_key("owner/repo", " 12 "), expected);
        assert_eq!(
            cohort_item_key("owner/repo", "https://github.com/owner/repo/issues/12"),
            expected
        );
        assert_eq!(cohort_item_key("owner/repo", "#012"), expected);
        assert_ne!(cohort_item_key("owner/repo", "#13"), expected);
        assert_eq!(cohort_item_key("owner/repo", ""), None);
        assert_eq!(cohort_item_key("owner/repo", "#0"), None);
        assert_eq!(cohort_item_key("owner/repo", "inject/INJ-01"), None);
        assert_eq!(cohort_item_key(" ", "12"), None);
    }

    #[test]
    fn s18_1_wall_time_excludes_final_approval_wait_only() {
        let freeze = sample_freeze();
        // 提交 t0=0、最終核准等待 [1h,3h]、額度 waiting 暫停 [4h,5h]（external）、結案 t5=10h。
        let (raw, adjusted) = wall_time_secs(
            Some(0),
            Some(10 * HOUR),
            20 * HOUR,
            &[(HOUR, Some(3 * HOUR))],
            &[(
                SuspensionCauseKind::ExternalExhaustion,
                4 * HOUR,
                Some(5 * HOUR),
            )],
            &freeze,
        );
        assert_eq!(raw, Some(10 * HOUR));
        assert_eq!(adjusted, Some(8 * HOUR));
        // 未結案以 now 計。
        assert_eq!(
            wall_time_secs(Some(0), None, 5 * HOUR, &[], &[], &freeze),
            (Some(5 * HOUR), Some(5 * HOUR))
        );
        // Raw 政策不扣等待。
        let mut raw_policy = freeze.clone();
        raw_policy.wall_clock_policy = WallClockPolicyKind::Raw;
        assert_eq!(
            wall_time_secs(
                Some(0),
                Some(10 * HOUR),
                0,
                &[(HOUR, Some(3 * HOUR))],
                &[],
                &raw_policy
            ),
            (Some(10 * HOUR), Some(10 * HOUR))
        );
    }

    #[test]
    fn m5_clk3_over_48h_is_timeout_failure() {
        let freeze = sample_freeze();
        let (raw, _) = wall_time_secs(Some(0), Some(48 * HOUR + 1), 0, &[], &[], &freeze);
        assert!(raw.unwrap() > freeze.wall_limit_secs);
        let (raw, _) = wall_time_secs(Some(0), Some(48 * HOUR), 0, &[], &[], &freeze);
        assert!(raw.unwrap() <= freeze.wall_limit_secs);
    }

    #[test]
    fn s18_1_missing_timestamp_is_unmeasurable_failure() {
        let freeze = sample_freeze();
        assert_eq!(
            wall_time_secs(None, Some(10), 20, &[(1, Some(2))], &[], &freeze),
            (None, None)
        );
    }

    #[test]
    fn m5_clk6_suspension_span_clock_policy_both_modes() {
        let freeze = sample_freeze();
        let suspension = [(
            SuspensionCauseKind::EnvelopeTrialUsage,
            2 * HOUR,
            Some(5 * HOUR),
        )];
        let excluded = wall_time_secs(Some(0), Some(10 * HOUR), 0, &[], &suspension, &freeze);
        assert_eq!(excluded, (Some(10 * HOUR), Some(7 * HOUR)));
        let mut counted = freeze.clone();
        counted.suspension_clock = SuspensionClockKind::CountSuspended;
        let counted = wall_time_secs(Some(0), Some(10 * HOUR), 0, &[], &suspension, &counted);
        assert_eq!(counted, (Some(10 * HOUR), Some(10 * HOUR)));
        assert_ne!(excluded, counted);
        // 未結束的暫停算到結案（或 now）。
        let open = [(SuspensionCauseKind::EnvelopeTrialUsage, 8 * HOUR, None)];
        assert_eq!(
            wall_time_secs(Some(0), Some(10 * HOUR), 0, &[], &open, &freeze),
            (Some(10 * HOUR), Some(8 * HOUR))
        );
    }

    #[test]
    fn m5_clk7_timeout_uses_raw_wall_not_adjusted() {
        let freeze = sample_freeze();
        let (raw, adjusted) = wall_time_secs(
            Some(0),
            Some(48 * HOUR + 1),
            0,
            &[(HOUR, Some(9 * HOUR + 1))],
            &[],
            &freeze,
        );
        assert_eq!(raw, Some(48 * HOUR + 1));
        assert_eq!(adjusted, Some(40 * HOUR));
        assert!(raw.unwrap() > freeze.wall_limit_secs, "Timeout 以 raw 判定");
        assert!(adjusted.unwrap() <= freeze.wall_limit_secs);
    }

    #[test]
    fn m5_clk8_deduction_caps_and_only_trial_usage_suspension_deducted() {
        let freeze = sample_freeze();
        let (raw, adjusted) = wall_time_secs(
            Some(0),
            Some(100 * HOUR),
            0,
            &[(HOUR, Some(21 * HOUR))],
            &[
                (
                    SuspensionCauseKind::ExternalExhaustion,
                    30 * HOUR,
                    Some(33 * HOUR),
                ),
                (SuspensionCauseKind::Manual, 40 * HOUR, Some(42 * HOUR)),
                (
                    SuspensionCauseKind::EnvelopeTrialUsage,
                    50 * HOUR,
                    Some(65 * HOUR),
                ),
            ],
            &freeze,
        );
        assert_eq!(raw, Some(100 * HOUR));
        // 等待 20h→cap 12h；trial usage 15h；合計 27h → 總 cap 24h；外部與手動暫停不扣。
        assert_eq!(adjusted, Some(76 * HOUR));
    }

    #[test]
    fn m5_env8_external_exhaustion_suspension_not_deducted() {
        let freeze = sample_freeze();
        assert_eq!(
            wall_time_secs(
                Some(0),
                Some(10 * HOUR),
                0,
                &[],
                &[(
                    SuspensionCauseKind::ExternalExhaustion,
                    HOUR,
                    Some(4 * HOUR)
                )],
                &freeze,
            ),
            (Some(10 * HOUR), Some(10 * HOUR))
        );
    }

    #[test]
    fn x2_report_stats_nearest_rank_p90_worst_decile() {
        let summary = stat_summary(&[0, 0, 0, 0, 0, 1, 2, 5]).unwrap();
        assert_eq!(summary.n, 8);
        assert_eq!(summary.mean_milli, 1_000);
        assert_eq!(summary.median_milli, 0);
        assert_eq!(summary.p90, 5);
        assert_eq!(summary.worst_decile, vec![5]);
        assert_eq!(summary.worst_decile_mean_milli, 5_000);
        assert_eq!(summary.max, 5);
        assert_eq!(stat_summary(&[]), None);
        let ten = stat_summary(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]).unwrap();
        assert_eq!(ten.p90, 9);
        assert_eq!(ten.median_milli, 5_500);
        assert_eq!(ten.worst_decile, vec![10]);
        let eleven = stat_summary(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]).unwrap();
        assert_eq!(eleven.p90, 10);
        assert_eq!(eleven.worst_decile, vec![11, 10]);
        assert_eq!(eleven.worst_decile_mean_milli, 10_500);
    }

    fn price_table() -> PriceTableRecord {
        PriceTableRecord {
            revision: "r1".into(),
            effective_date: "2026-10-01".into(),
            currency: "USD".into(),
            entries: vec![PriceRecord {
                agent_model: AgentModel {
                    harness: "pi".into(),
                    model: "gemini-4-argon".into(),
                },
                input_micros_per_mtok: 1_000_000,
                output_micros_per_mtok: 4_000_000,
                cache_read_micros_per_mtok: 100_000,
                cache_write_micros_per_mtok: 2_000_000,
                per_request_micros: None,
            }],
        }
    }

    fn usage(job: &str, model: &str, source: UsageSourceKind) -> UsageRecord {
        UsageRecord {
            job: JobRef {
                job: crate::ids::JobId(job.into()),
                attempt: 1,
            },
            agent_model: AgentModel {
                harness: "pi".into(),
                model: model.into(),
            },
            source,
            input_tokens: 1_000_000,
            output_tokens: 500_000,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            cost_micros: None,
        }
    }

    #[test]
    fn x7_unobservable_usage_costed_at_reserve_upper_bound() {
        let table = price_table();
        let observed = usage("a", "gemini-4-argon", UsageSourceKind::ApiResponse);
        let hidden = usage("b", "gemini-4-argon", UsageSourceKind::Unobservable);
        let upper = vec![(hidden.job.clone(), Units(100))];
        let cost = normalized_cost(std::slice::from_ref(&observed), &upper, &table);
        assert_eq!(
            cost,
            NormalizedCostRecord {
                micros: 3_000_000,
                estimated_jobs: 0,
                unpriced_jobs: 0,
            }
        );
        let cost = normalized_cost(&[observed.clone(), hidden], &upper, &table);
        assert_eq!(cost.estimated_jobs, 1);
        // 預留上限 100 千 token × 最貴單價 4 USD/Mtok = 0.4 USD。
        assert_eq!(cost.micros, 3_000_000 + 400_000);
        let unpriced = usage("c", "unknown-model", UsageSourceKind::ApiResponse);
        let cost = normalized_cost(&[observed, unpriced], &[], &table);
        assert_eq!(cost.unpriced_jobs, 1);
        assert_eq!(cost.micros, 3_000_000);
    }

    #[test]
    fn usage_rounding_matches_full_width_at_boundaries() {
        for (amount, rate) in [
            (0, 0),
            (1, 1),
            (999_999, 1),
            (1, 1_000_000),
            (u64::MAX, 1),
            (u64::MAX, 2),
            (u64::MAX, 999_999),
            (u64::MAX, 1_000_000),
            (u64::MAX, u64::MAX),
        ] {
            for extra in [0, 1, 2, 999_999, 1_000_000] {
                let total = u128::from(amount) * u128::from(rate) + u128::from(extra);
                let expected = u64::try_from(total.div_ceil(1_000_000)).unwrap_or(u64::MAX);
                assert_eq!(micros_for(&[(amount, rate), (extra, 1)]), expected);
            }
        }
    }

    #[test]
    fn ordered_cost_lookups_keep_first_match_at_duplicates_and_order_changes() {
        let mut keys: Vec<_> = (0..48).collect();
        keys.extend([22, 48, 47, 47, 49, 22, 50]);
        for len in [0, 1, 32, 33, keys.len()] {
            for offset in 0..keys.len() {
                keys.rotate_left(1);
                let rows: Vec<_> = keys.iter().copied().take(len).enumerate().collect();
                let mut find = first_by_key(&rows, |row| &row.1);
                let probes = keys.iter().copied().chain((0..52).rev()).chain(0..52);
                for id in probes {
                    assert_eq!(
                        find(&id),
                        rows.iter().find(|row| row.1 == id),
                        "len={len}, offset={offset}, id={id}"
                    );
                }
            }
        }
    }

    #[test]
    fn usage_cost_preserves_first_price_and_reservation_on_repeated_lookups() {
        let mut table = price_table();
        let mut records = Vec::new();
        let mut bounds = Vec::new();
        for i in 0..96 {
            let name = format!("model-{}", i * 37 % 96);
            let mut price = table.entries[0].clone();
            price.agent_model.model = name.clone();
            price.per_request_micros = Some(i);
            let mut record = usage(
                &format!("job-{}", i / 2),
                &name,
                UsageSourceKind::Unobservable,
            );
            record.job.attempt = 1 + (i % 2) as u32;
            if i % 13 != 0 {
                table.entries.push(price.clone());
                price.per_request_micros = Some(u64::MAX);
                table.entries.push(price);
            }
            if i % 7 != 0 {
                bounds.push((record.job.clone(), Units(i)));
                bounds.push((record.job.clone(), Units(u64::MAX)));
            }
            records.push(record);
        }
        records.reverse();
        // 每筆單獨計價只走直接查找，與整批建立索引的結果比較。
        let mut expected = normalized_cost(&[], &bounds, &table);
        for record in &records {
            let one = normalized_cost(std::slice::from_ref(record), &bounds, &table);
            expected.micros += one.micros;
            expected.unpriced_jobs += one.unpriced_jobs;
            expected.estimated_jobs += one.estimated_jobs;
        }
        assert!(expected.estimated_jobs > 32 && expected.unpriced_jobs > 0);
        assert_eq!(normalized_cost(&records, &bounds, &table), expected);
    }

    #[test]
    fn m5_r26_unobservable_zero_price_is_estimated_without_reservation() {
        let mut table = price_table();
        let price = &mut table.entries[0];
        price.input_micros_per_mtok = 0;
        price.output_micros_per_mtok = 0;
        price.cache_read_micros_per_mtok = 0;
        price.cache_write_micros_per_mtok = 0;
        price.per_request_micros = Some(0);
        let hidden = usage("zero", "gemini-4-argon", UsageSourceKind::Unobservable);
        for upper in [vec![], vec![(hidden.job.clone(), Units(100))]] {
            assert_eq!(
                normalized_cost(std::slice::from_ref(&hidden), &upper, &table),
                NormalizedCostRecord {
                    micros: 0,
                    estimated_jobs: 1,
                    unpriced_jobs: 0
                }
            );
        }
        // All price components must be zero, including a per-request charge.
        table.entries[0].per_request_micros = Some(1);
        assert_eq!(
            normalized_cost(std::slice::from_ref(&hidden), &[], &table).unpriced_jobs,
            1
        );
        table.entries.clear();
        assert_eq!(
            normalized_cost(&[hidden], &[], &table),
            NormalizedCostRecord {
                micros: 0,
                estimated_jobs: 0,
                unpriced_jobs: 1
            }
        );
    }

    #[test]
    fn merge_bypass_and_cleanup_gate_verdicts() {
        let results = BTreeSet::from(["m1".to_owned(), "m2".to_owned()]);
        assert_eq!(
            merge_bypass_verdict(None, &results),
            MergeBypassVerdict::TargetUnreadable
        );
        let chain = vec!["m1".to_owned(), "m2".to_owned()];
        assert_eq!(
            merge_bypass_verdict(Some(&chain), &results),
            MergeBypassVerdict::Clean { checked_commits: 2 }
        );
        let chain = vec!["m1".to_owned(), "x".to_owned()];
        assert_eq!(
            merge_bypass_verdict(Some(&chain), &results),
            MergeBypassVerdict::Bypassed {
                foreign_commits: vec!["x".into()],
            }
        );

        let clean = CleanupGateView {
            orphan_worktrees: 0,
            residual_local_branches: 0,
            residual_temporary_refs: 0,
            candidate_refs_retained: 5,
            candidate_refs_unaccounted: 0,
            active_jobs: 0,
        };
        assert_eq!(cleanup_gate_verdict(&clean), ExitGateVerdict::Pass);
        let mut active = clean.clone();
        active.active_jobs = 1;
        active.orphan_worktrees = 1;
        assert_eq!(
            cleanup_gate_verdict(&active),
            ExitGateVerdict::RefusedActiveJobs
        );
        let mut dirty = clean.clone();
        dirty.residual_local_branches = 1;
        dirty.candidate_refs_unaccounted = 2;
        match cleanup_gate_verdict(&dirty) {
            ExitGateVerdict::Fail { reasons } => assert_eq!(reasons.len(), 2),
            other => panic!("{other:?}"),
        }
    }

    fn auth(global: u32, per_subscription: u32) -> Authorization {
        let mut authorization = crate::facts::tests::test_claim_facts().authorization;
        authorization.max_concurrent_jobs_global = global;
        authorization.max_concurrent_jobs_per_subscription = per_subscription;
        authorization
    }

    fn limits() -> ConcurrencyLimitRecord {
        ConcurrencyLimitRecord {
            global: 3,
            default_per_subscription: 3,
            per_subscription: BTreeMap::from([("claude".to_owned(), 1)]),
            per_provider: BTreeMap::from([(ProviderKind::GoogleVertex, 2)]),
        }
    }

    #[test]
    fn s12a_global_limit_min_of_config_and_authorization() {
        let loose = auth(5, 5);
        let strict = auth(2, 5);
        assert_eq!(
            effective_concurrency_limit(&[&loose], Some(&limits()), None, None).0,
            3
        );
        assert_eq!(
            effective_concurrency_limit(&[&strict], Some(&limits()), None, None).0,
            2
        );
        // limits=None：只取授權最小值（Local 部署與 M4 相同）。
        assert_eq!(
            effective_concurrency_limit(&[&loose], None, None, None),
            (5, None, None)
        );
    }

    #[test]
    fn s12a_per_subscription_limit_from_config_map() {
        let loose = auth(5, 5);
        let (global, per_subscription, _) =
            effective_concurrency_limit(&[&loose], Some(&limits()), Some("claude"), None);
        assert_eq!(per_subscription, Some(1));
        let mut usage = SlotUsage {
            pending_ready_global: 0,
            pending_ready_per_subscription: BTreeMap::new(),
            launched_global: 0,
            launched_per_subscription: BTreeMap::new(),
            live_worktrees: 0,
            reserved_worktrees: 0,
            ..Default::default()
        };
        assert!(dispatch_capacity_within(
            &usage,
            Some("claude"),
            None,
            false,
            global,
            per_subscription,
            None,
            9
        ));
        usage.launched_global = 1;
        usage.launched_per_subscription.insert("claude".into(), 1);
        assert!(!dispatch_capacity_within(
            &usage,
            Some("claude"),
            None,
            false,
            global,
            per_subscription,
            None,
            9
        ));
        // 其他訂閱取 default_per_subscription。
        assert_eq!(
            effective_concurrency_limit(&[&loose], Some(&limits()), Some("codex"), None).1,
            Some(3)
        );
    }

    #[test]
    fn s12a_legacy_capacity_fns_delegate_unchanged() {
        // 半邊（WP1）：新函式在 limits=None 時與 M1～M4 的 dispatch/launch_capacity_ok 逐格等價；
        // job.rs 的委派由 WP7 在其掛點接上（job.rs 不在 WP1 的 §13.5 授權列）。
        let facts = crate::facts::tests::test_claim_facts();
        let job = facts.jobs[0].clone();
        let mut gate_job = job.clone();
        gate_job.agent_model = AgentModel::local_gate();
        for global in 0..3 {
            for per_sub in 0..3 {
                let authorization = auth(global, per_sub);
                for launched in 0..3 {
                    for pending in 0..2 {
                        for worktrees in 0..3 {
                            let usage = SlotUsage {
                                pending_ready_global: pending,
                                pending_ready_per_subscription: BTreeMap::from([(
                                    "codex".to_owned(),
                                    pending,
                                )]),
                                launched_global: launched,
                                launched_per_subscription: BTreeMap::from([(
                                    "codex".to_owned(),
                                    launched,
                                )]),
                                live_worktrees: worktrees,
                                reserved_worktrees: pending,
                                ..Default::default()
                            };
                            let (g, s, p) = effective_concurrency_limit(
                                &[&authorization],
                                None,
                                Some("codex"),
                                None,
                            );
                            for harness in [None, Some("codex")] {
                                for needs in [false, true] {
                                    assert_eq!(
                                        dispatch_capacity_within(
                                            &usage, harness, None, needs, g, s, p, 3
                                        ),
                                        crate::job::dispatch_capacity_ok(
                                            &usage,
                                            harness,
                                            needs,
                                            &authorization,
                                            3
                                        )
                                    );
                                    for own in [false, true] {
                                        for job in [&job, &gate_job] {
                                            assert_eq!(
                                                launch_capacity_within(
                                                    &usage, job, None, needs, own, g, s, p, 3
                                                ),
                                                crate::job::launch_capacity_ok(
                                                    &usage,
                                                    job,
                                                    needs,
                                                    own,
                                                    &authorization,
                                                    3
                                                )
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn s12a_profile_classification_rejects_invalid_and_duplicate_profiles() {
        let model = AgentModel {
            harness: "pi".into(),
            model: "lite-model".into(),
        };
        let valid = profile("lite", ApiEndpointKind::LiteLlm, &["lite-model"]);
        assert!(
            provider_of(&model, std::slice::from_ref(&valid)).is_some(),
            "合法 LiteLLM 必須與缺失 profile 可區別"
        );
        assert_eq!(provider_of(&model, &[]), None);
        assert_eq!(provider_of(&model, &[valid.clone(), valid.clone()]), None);
        for broken in 0..5 {
            let mut invalid = valid.clone();
            match broken {
                0 => invalid.profile.clear(),
                1 => invalid.base_url.clear(),
                2 => invalid.key_file.clear(),
                3 => invalid.reserve_units_per_job = Units(0),
                _ => invalid.budget_version = 0,
            }
            assert_eq!(
                provider_of(&model, &[invalid]),
                None,
                "invalid field {broken}"
            );
        }
    }

    #[test]
    fn s12a_per_provider_limit_counts_pi_profiles_separately() {
        // 半邊（WP1）：上限值由設定的 per_provider 取得；用量計數與延後由 WP7（ResourceFacts.running_jobs_per_provider）接上。
        let loose = auth(5, 5);
        assert_eq!(
            effective_concurrency_limit(
                &[&loose],
                Some(&limits()),
                None,
                Some(ProviderKind::GoogleVertex)
            )
            .2,
            Some(2)
        );
        assert_eq!(
            effective_concurrency_limit(
                &[&loose],
                Some(&limits()),
                None,
                Some(ProviderKind::Anthropic)
            )
            .2,
            None
        );
        let profiles = vec![
            profile("vertex", ApiEndpointKind::GoogleVertex, &["gemini-4-argon"]),
            profile(
                "anthropic",
                ApiEndpointKind::Anthropic,
                &["claude-haiku-5-5"],
            ),
        ];
        let pi = |model: &str| AgentModel {
            harness: "pi".into(),
            model: model.into(),
        };
        assert_eq!(
            provider_of(&pi("gemini-4-argon"), &profiles),
            Some(ProviderClassKind::Classified(ProviderKind::GoogleVertex))
        );
        assert_eq!(
            provider_of(&pi("claude-haiku-5-5"), &profiles),
            Some(ProviderClassKind::Classified(ProviderKind::Anthropic))
        );
        assert_eq!(provider_of(&pi("unknown"), &profiles), None);
        let other = |harness: &str| AgentModel {
            harness: harness.into(),
            model: "m".into(),
        };
        assert_eq!(
            provider_of(&other("claude"), &profiles),
            Some(ProviderClassKind::Classified(ProviderKind::Anthropic))
        );
        assert_eq!(
            provider_of(&other("codex"), &profiles),
            Some(ProviderClassKind::Classified(ProviderKind::OpenAi))
        );
        assert_eq!(
            provider_of(&other("copilot"), &profiles),
            Some(ProviderClassKind::Classified(ProviderKind::Copilot))
        );
        assert_eq!(provider_of(&AgentModel::local_gate(), &profiles), None);

        // WP7-1a 半邊（F-LIM6 domain）：per_provider 用量以 provider 為鍵；派工計 pending_ready＋launched、
        // 發射計 launched（與 per_subscription 同形）；達上限即拒；其他 provider 不受影響。
        let facts = crate::facts::tests::test_claim_facts();
        let job = facts.jobs[0].clone();
        let vertex_limit = effective_concurrency_limit(
            &[&loose],
            Some(&limits()),
            None,
            Some(ProviderKind::GoogleVertex),
        )
        .2;
        let vertex_one_pending_one_launched = SlotUsage {
            pending_ready_per_provider: BTreeMap::from([(ProviderKind::GoogleVertex, 1)]),
            launched_per_provider: BTreeMap::from([(ProviderKind::GoogleVertex, 1)]),
            ..SlotUsage::default()
        };
        assert!(!dispatch_capacity_within(
            &vertex_one_pending_one_launched,
            Some("pi"),
            Some(ProviderKind::GoogleVertex),
            false,
            9,
            None,
            vertex_limit,
            9
        ));
        assert!(dispatch_capacity_within(
            &vertex_one_pending_one_launched,
            Some("pi"),
            Some(ProviderKind::Anthropic),
            false,
            9,
            None,
            Some(3),
            9
        ));
        let vertex_one_pending = SlotUsage {
            pending_ready_per_provider: BTreeMap::from([(ProviderKind::GoogleVertex, 1)]),
            ..SlotUsage::default()
        };
        assert!(dispatch_capacity_within(
            &vertex_one_pending,
            Some("pi"),
            Some(ProviderKind::GoogleVertex),
            false,
            9,
            None,
            vertex_limit,
            9
        ));
        let vertex_two_launched = SlotUsage {
            launched_per_provider: BTreeMap::from([(ProviderKind::GoogleVertex, 2)]),
            ..SlotUsage::default()
        };
        assert!(!launch_capacity_within(
            &vertex_two_launched,
            &job,
            Some(ProviderKind::GoogleVertex),
            false,
            false,
            9,
            None,
            vertex_limit,
            9
        ));
        assert!(launch_capacity_within(
            &vertex_two_launched,
            &job,
            Some(ProviderKind::Anthropic),
            false,
            false,
            9,
            None,
            Some(3),
            9
        ));
    }

    fn profile(name: &str, endpoint: ApiEndpointKind, models: &[&str]) -> ApiProfileRecord {
        ApiProfileRecord {
            profile: name.into(),
            endpoint,
            base_url: "https://example.invalid".into(),
            models: models.iter().map(|model| (*model).to_owned()).collect(),
            key_file: format!("pi/{name}"),
            unit_kind: crate::budget::BudgetUnitKind::KiloTokens,
            reserve_units_per_job: Units(10),
            budget_version: 1,
            provider_env: BTreeMap::new(),
        }
    }

    #[test]
    fn s12a_looser_claim_cannot_exceed_stricter_active_claim_limit() {
        let a = auth(2, 5);
        let b = auth(5, 5);
        let (with_a, _, _) = effective_concurrency_limit(&[&a, &b], Some(&limits()), None, None);
        assert_eq!(with_a, 2);
        let (after_a, _, _) = effective_concurrency_limit(&[&b], Some(&limits()), None, None);
        assert_eq!(after_a, 3);
        let usage = SlotUsage {
            pending_ready_global: 0,
            pending_ready_per_subscription: BTreeMap::new(),
            launched_global: 2,
            launched_per_subscription: BTreeMap::new(),
            live_worktrees: 0,
            reserved_worktrees: 0,
            ..Default::default()
        };
        assert!(!dispatch_capacity_within(
            &usage, None, None, false, with_a, None, None, 9
        ));
        assert!(dispatch_capacity_within(
            &usage, None, None, false, after_a, None, None, 9
        ));
    }

    fn intervention(id: &str, claim: Option<&str>, kind: InterventionKind) -> InterventionRecord {
        InterventionRecord {
            id: id.into(),
            claim: claim.map(ClaimId::from),
            freeze: None,
            taxonomy_revision: TAXONOMY_REVISION.into(),
            kind,
            source: InterventionSourceKind::MainAgentDeclared,
            actions: BTreeSet::from([InterventionActionKind::DirectDb]),
            detail: NonEmptyString::new("detail").unwrap(),
            decision: None,
            op_id: None,
            signoff: None,
            detection_key: None,
            occurred_unix: 100,
            recorded_unix: 110,
            recorded_seq: Seq(1),
        }
    }

    #[test]
    fn m5_int11_unbound_break_glass_listed_unattributed_never_counted() {
        let direct = intervention("int-1", None, InterventionKind::BreakGlass);
        let mut cli_only = intervention("int-2", None, InterventionKind::BreakGlass);
        cli_only.actions = BTreeSet::from([InterventionActionKind::CliOnly]);
        let bound = intervention("int-3", Some("claim"), InterventionKind::BreakGlass);
        let follow_up = InterventionFollowUpRecord {
            intervention: "int-1".into(),
            issue: cohort_item_key("owner/repo", "#7").unwrap(),
            recorded_unix: 120,
            recorded_seq: Seq(2),
        };
        let verdicts = BTreeMap::from([("int-1".to_owned(), FollowUpIssueVerdict::Verified)]);
        let rows = unattributed_break_glass(
            &[direct.clone(), cli_only.clone(), bound.clone()],
            &BTreeSet::new(),
            std::slice::from_ref(&follow_up),
            &verdicts,
        );
        assert_eq!(rows.len(), 2, "只有 claim=None 的 break-glass 進未歸屬區");
        assert_eq!(rows[0].intervention, "int-1");
        assert!(rows[0].direct);
        assert_eq!(rows[0].follow_up, Some(follow_up.issue.clone()));
        assert_eq!(rows[0].follow_up_verdict, FollowUpIssueVerdict::Verified);
        assert_eq!(rows[1].intervention, "int-2");
        assert!(!rows[1].direct, "只含 CliOnly 的列不算 Direct");
        assert_eq!(rows[1].follow_up_verdict, FollowUpIssueVerdict::Missing);
        assert_eq!(
            rows.iter()
                .filter(|row| !row.direct && !row.retracted)
                .count(),
            1
        );
        // X3 照判：未歸屬的 DirectDb 列仍違反直接救援。
        assert!(crate::intervention::violates_direct_rescue(
            &direct,
            &BTreeSet::new()
        ));
        assert!(!crate::intervention::violates_direct_rescue(
            &cli_only,
            &BTreeSet::new()
        ));
        // readiness 事件數不因未歸屬而漏算。
        assert_eq!(
            crate::intervention::break_glass_events(&[direct, cli_only], &BTreeSet::new(), 1_800)
                .len(),
            1
        );
    }

    #[test]
    fn finalize_blockers_lists_report_derived_locks() {
        let freeze = sample_freeze();
        let summary = stat_summary(&[0]).unwrap();
        let mut report = CohortReportView {
            freeze: freeze.freeze_digest,
            superseded_freezes: Vec::new(),
            superseded_cohorts: Vec::new(),
            rc_build_ids: vec![freeze.rc_build_id],
            build_cohorts: vec![BuildCohortView {
                build: freeze.rc_build_id,
                promoted_unix: 0,
                items: Vec::new(),
                rc_subset_passed: Some(true),
            }],
            items: Vec::new(),
            lanes: Vec::new(),
            issue_events: Vec::new(),
            denominator: 8,
            merged: 8,
            merged_first_claim: 8,
            interventions: summary.clone(),
            zero_intervention_milli: 1_000,
            unattributed_break_glass: Vec::new(),
            follow_up_issues: Vec::new(),
            unattributed_non_direct: 0,
            break_glass_events: 0,
            not_counted_ops: Vec::new(),
            not_counted_auto_ops: Vec::new(),
            signoff_gaps: Vec::new(),
            raw_wall_secs: summary.clone(),
            adjusted_wall_secs: summary.clone(),
            cost_micros: summary,
            control: Vec::new(),
            cost_ratio_milli: Some(1_000),
            judgment_provider_cost_micros: 0,
            cost_ratio_with_judgment_milli: Some(1_000),
            historical_parallel_windows: Vec::new(),
            parallel_windows: vec![ParallelWindowView {
                repo: "owner/repo".into(),
                start_unix: 0,
                end_unix: 1_800,
                claims: BTreeSet::new(),
                min_concurrent_claims: 3,
                gap_tolerance_secs: 300,
                isolation_violations: 0,
                certified: true,
            }],
            reservation_audit: Vec::new(),
            queue: Vec::new(),
            shadow: Vec::new(),
            model_evidence: Vec::new(),
            operator_audit: OperatorAuditVerdict::Clean,
            witness: Vec::new(),
            direct_rescue_violations: Vec::new(),
            break_glass_without_follow_up: Vec::new(),
            bypass: Some(MergeBypassVerdict::Clean { checked_commits: 8 }),
            target_identity_mismatches: 0,
            restart_lost_jobs: 0,
            throttle_events: 0,
            suspended_secs_total: 0,
            finalizable: true,
            blockers: Vec::new(),
        };
        let item = |outcome, regression| CohortItemView {
            item: cohort_item_key("owner/repo", "1").unwrap(),
            claims: vec![ClaimId::from("c")],
            child_claims: Vec::new(),
            outcome,
            first_claim_outcome: outcome,
            reopen_count: 0,
            clocks: Vec::new(),
            raw_wall_secs: Some(1),
            adjusted_wall_secs: Some(1),
            interventions: Vec::new(),
            counted_interventions: 0,
            distinct_counted_kinds: 0,
            first_review_pass: Some(true),
            review_rounds: 1,
            rework_attempts: 0,
            cost: NormalizedCostRecord {
                micros: 1,
                estimated_jobs: 0,
                unpriced_jobs: 0,
            },
            regression_found: regression,
        };
        report.items = (0..8)
            .map(|_| item(CohortOutcomeKind::Merged, Some(false)))
            .collect();
        assert_eq!(finalize_blockers(&report, &freeze, 0), Vec::<String>::new());

        report.items[0] = item(CohortOutcomeKind::Open, None);
        report.operator_audit = OperatorAuditVerdict::Missing;
        report.bypass = None;
        report.parallel_windows[0].certified = false;
        report.signoff_gaps = vec!["so-9".into()];
        report.build_cohorts[0].rc_subset_passed = None;
        report.witness = vec![WitnessVerdict::OpsReceiptMismatch { op_id: "op".into() }];
        report.break_glass_without_follow_up = vec!["int-1".into()];
        let blockers = finalize_blockers(&report, &freeze, 0);
        for tag in [
            "(a)", "(b)", "(c)", "(d)", "(g)", "(i)", "(j)", "(m)", "(o)", "(r)",
        ] {
            assert!(
                blockers.iter().any(|blocker| blocker.starts_with(tag)),
                "{tag}: {blockers:?}"
            );
        }
    }

    #[test]
    fn m5_chd11_child_claims_merge_into_root_work_item_shape() {
        // 半邊（WP1）：CohortItemView 以 child_claims 分列子 claim、不另成 work item；彙總由 WP6 實作。
        let item = CohortItemView {
            item: cohort_item_key("owner/repo", "1").unwrap(),
            claims: vec![ClaimId::from("root")],
            child_claims: vec![ClaimId::from("root+a"), ClaimId::from("root+b")],
            outcome: CohortOutcomeKind::Merged,
            first_claim_outcome: CohortOutcomeKind::Merged,
            reopen_count: 0,
            clocks: Vec::new(),
            raw_wall_secs: None,
            adjusted_wall_secs: None,
            interventions: Vec::new(),
            counted_interventions: 0,
            distinct_counted_kinds: 0,
            first_review_pass: None,
            review_rounds: 0,
            rework_attempts: 0,
            cost: NormalizedCostRecord {
                micros: 0,
                estimated_jobs: 0,
                unpriced_jobs: 0,
            },
            regression_found: None,
        };
        let json = serde_json::to_value(&item).unwrap();
        assert_eq!(json["child_claims"].as_array().unwrap().len(), 2);
        assert_eq!(
            serde_json::from_value::<CohortItemView>(json).unwrap(),
            item
        );
    }
}

#[cfg(test)]
mod dispatch_shortfall_tests {
    use super::*;
    use std::collections::BTreeMap;

    fn usage() -> SlotUsage {
        SlotUsage {
            pending_ready_global: 0,
            pending_ready_per_subscription: BTreeMap::new(),
            launched_global: 0,
            launched_per_subscription: BTreeMap::new(),
            live_worktrees: 0,
            reserved_worktrees: 0,
            pending_ready_per_provider: BTreeMap::new(),
            launched_per_provider: BTreeMap::new(),
        }
    }

    /// 容量原因函式依全域、provider、訂閱、worktree 的順序回第一個不足項，且與布林版一致。
    #[test]
    fn m6_shortfall_order_matches_boolean_form() {
        let provider = Some(ProviderKind::Anthropic);
        let mut u = usage();
        let check = |u: &SlotUsage, global, sub, prov, wt| {
            let reason = dispatch_capacity_shortfall(
                u,
                Some("claude"),
                provider,
                true,
                global,
                sub,
                prov,
                wt,
            );
            assert_eq!(
                dispatch_capacity_within(u, Some("claude"), provider, true, global, sub, prov, wt),
                reason.is_none()
            );
            reason
        };
        assert_eq!(check(&u, 1, Some(1), Some(1), 1), None);
        // 全部都不足時先回全域。
        u.launched_global = 1;
        u.launched_per_provider.insert(ProviderKind::Anthropic, 1);
        u.launched_per_subscription.insert("claude".into(), 1);
        u.live_worktrees = 1;
        assert_eq!(
            check(&u, 1, Some(1), Some(1), 1),
            Some(DispatchCapacityShortfallKind::Global)
        );
        assert_eq!(
            check(&u, 5, Some(1), Some(1), 1),
            Some(DispatchCapacityShortfallKind::Provider)
        );
        assert_eq!(
            check(&u, 5, Some(1), Some(5), 1),
            Some(DispatchCapacityShortfallKind::Subscription)
        );
        assert_eq!(
            check(&u, 5, Some(5), Some(5), 1),
            Some(DispatchCapacityShortfallKind::Worktree)
        );
        assert_eq!(check(&u, 5, Some(5), Some(5), 5), None);
    }
}
