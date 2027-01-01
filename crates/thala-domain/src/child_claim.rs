//! M5 子 claim 自動建立（spawn、allowance、意圖與拒絕原因）的領域型別（規格 §4.3a、§11.2）。
//!
//! 型別與純函式由 WP1（`m5-domain-types`）交付；推導接線（`next_step.rs`）歸 WP16。

use crate::authorization::Authorization;
use crate::budget::{BudgetOwner, BudgetScope, Units};
use crate::candidate::{CandidateIdentity, CandidateOrigin};
use crate::decision::DecisionKind;
use crate::digest::Digest;
use crate::facts::ClaimFacts;
use crate::git_operation::GitOperationKind;
use crate::ids::{CandidateId, ChildName, ClaimId, DecisionId, ReservationId, Seq};
use crate::job::JobState;
use crate::plan::{Plan, StageInput};
use crate::workflow::WorkflowIdentity;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// 父 claim 授權中的「子 claim 自動建立許可」（Authorization additive 欄位 child_claim_allowance 的型別）。
/// allowed_children 內的名稱由 Core 自行授權並建立；名稱不在其內者走既有 Question::ApproveChildClaim，
/// 主 agent 核准後仍由 Core 建立並沿用本結構的預算數字。本欄為 None → 沒有預算數字，任何子 claim 都不得建立。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChildClaimAllowanceRecord {
    pub allowed_children: BTreeSet<ChildName>, // 必須是父 workflow.children 名稱的子集（提交時驗證）；空集合＝全部需主 agent 核准
    pub budget_units_per_child: Units, // 每個子 claim 的 claim budget；從父 claim budget 預留扣除
    pub total_budget_units: Units,     // 全部子 claim 配額合計上限；≤ 父 claim budget 的 limit
    pub max_children: u32,             // 每個父 claim 最多建立的子 claim 數（含已結案者）
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChildAuthorizationSourceKind {
    ParentAllowance, // 父授權的 child_claim_allowance 涵蓋：Core 在建立交易內寫 ChildClaimAuthorized（origin=core）
    MainAgentDecision, // 既有 ApproveChildClaim 的核准 decision（origin=main_agent_cli）
}

/// next_step 推導出的「建立子 claim」意圖（NextAction::CreateChildClaim 的內容）；只依 facts 推得，Core 重啟後重推得同值。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChildClaimIntent {
    pub parent: ClaimId,
    pub root: ClaimId,  // = 父 claim 的 root
    pub child: ClaimId, // = child_claim_id(parent, name)，即 "<parent>+<name>"
    pub name: ChildName,
    pub workflow: WorkflowIdentity, // 取自父 workflow.children 的宣告
    pub spec_template_digest: Digest, // = Digest::of(宣告的 spec_template)
    pub authorization: Authorization, // derive_child_authorization 的結果（authorization_within 必為 true）
    pub budget_units: Units,          // = allowance.budget_units_per_child
    pub source: ChildAuthorizationSourceKind,
    pub authorizing_decision: Option<DecisionId>, // MainAgentDecision 時必填；ParentAllowance 時 None
    pub parent_authorization_version: u32,        // r5：推導所據的父授權版本；spawn 交易以此做 CAS
    pub intent_digest: Digest, // = Digest::of(本結構去掉 intent_digest)；store 冪等比對用
}

/// 子 claim 無法建立或失敗時的阻擋原因（BlockedReason::ChildClaim 的內容）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChildClaimRefusalReason {
    UndeclaredChild,    // plan 對到的名稱不在父 workflow.children
    ChildNameInvalid,   // 名稱不符 [A-Za-z0-9._-]{1,64}，或組出的 id 超過 claims 長度限制
    WorkflowNotAllowed, // 子 workflow 是 SatisfyUntilDone（M5 不做巢狀 development）
    DepthExceeded,      // 父 claim 本身是子 claim（CHILD_CLAIM_MAX_DEPTH = 1）
    CountExceeded,      // 已達 max_children
    BudgetInsufficient { requested: Units, remaining: Units }, // 父 budget 餘額或 total_budget_units 不足
    AuthorizationNotDerivable, // allowance 為 None，或子授權會寬於父授權
    SpecTemplateInvalid,       // spec_template 套用佔位符後不是合法 Spec，或要求合併前的 gate
    LaneClosed,                // 父 claim 的 lane 已關閉（子 claim 必須繼承同一 lane）
    SpawnConflict,             // 同 (parent, name) 已有內容不同的子 claim 或 spawn 列
    ChildNotDone { child: ClaimId }, // Core 建立的子 claim 以 reject 結案；不自動重建
    SpawnRecordMissing { child: ClaimId }, // r5：M5 父 claim 下有子 claim 卻無 spawn 列
    ParentAuthorizationChanged { expected: u32, actual: u32 }, // r5：spawn 交易時父授權版本已非 intent 所據版本
}

/// 0006 child_claim_spawns 的一列（建立交易內寫入；append-only）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChildClaimSpawnRecord {
    pub child: ClaimId,
    pub parent: ClaimId,
    pub name: ChildName,
    pub source: ChildAuthorizationSourceKind,
    pub decision: DecisionId, // ChildClaimAuthorized decision（兩種來源都有一列）
    pub child_authorization_digest: Digest,
    pub parent_authorization_version: u32,
    pub budget_units: Units,
    pub parent_reservation: ReservationId, // r5："hold:<child>"：父 claim budget 上的 hold 類 reservation（§4.3b）
    pub intent_digest: Digest,
    pub recorded_unix: u64,
    pub recorded_seq: Seq,
}

pub const CHILD_CLAIM_MAX_DEPTH: u32 = 1;

/// Whether an integrator stage in the plan declares this child's output as an input.
pub fn plan_declares_child_output(plan: &Plan, child_name: &ChildName) -> bool {
    plan.stages.iter().any(|stage| {
        stage
            .inputs
            .iter()
            .any(|input| matches!(input, StageInput::ChildOutput(name) if name == child_name))
    })
}

/// 確定性子 claim id："<parent>+<name>"；名稱不合字元集、父 id 含 `+` 或結果過長 → None（ChildNameInvalid）。
pub fn child_claim_id(parent: &ClaimId, name: &ChildName) -> Option<ClaimId> {
    let safe_root = |value: &str| {
        !value.is_empty()
            && !value.starts_with('.')
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    };
    if !safe_root(parent.as_ref()) {
        return None;
    }
    let name = name.as_ref();
    let charset_ok = (1..=CHILD_NAME_MAX_LEN).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'));
    let id = format!("{parent}+{name}");
    (charset_ok && id.len() <= CLAIM_ID_MAX_LEN).then_some(ClaimId(id))
}

/// 格式正確的子 claim id。送件不接受這種 id，查詢、worktree 與分支都要接受。
pub fn is_child_claim_id(value: &str) -> bool {
    value.split_once('+').is_some_and(|(parent, name)| {
        child_claim_id(&ClaimId::from(parent), &ChildName::from(name)).is_some()
    })
}

/// Core 建立的子 claim 一定是 `<parent>+<name>`，送件的 claim id 不含 `+`。這種 claim 由父 claim 合併。
pub(crate) fn merges_through_parent(claim: &ClaimId) -> bool {
    claim.as_ref().contains('+')
}

/// 子名稱字元集 [A-Za-z0-9._-]{1,64}。
const CHILD_NAME_MAX_LEN: usize = 64;
/// claims id 長度限制（與 projection::validate_submit 相同）。
const CLAIM_ID_MAX_LEN: usize = 128;

/// 子授權可帶的 git 操作上限集合；不含 FormShipCandidate／Merge／CreatePullRequest／CloseIssue。
const CHILD_GIT_OPERATIONS: [GitOperationKind; 5] = [
    GitOperationKind::CreateCandidateRef,
    GitOperationKind::RecycleCandidateRef,
    GitOperationKind::DeleteBranch,
    GitOperationKind::Archive,
    GitOperationKind::Resync,
];

fn child_git_operations(parent: &BTreeSet<GitOperationKind>) -> BTreeSet<GitOperationKind> {
    CHILD_GIT_OPERATIONS
        .iter()
        .filter(|kind| parent.contains(kind))
        .copied()
        .collect()
}

fn child_expiry(parent: &Authorization) -> Option<crate::authorization::AuthorizationExpiryRecord> {
    parent
        .expiry
        .as_ref()
        .map(|expiry| crate::authorization::AuthorizationExpiryRecord {
            expires_at_unix: expiry.expires_at_unix,
            restore: crate::authorization::AuthorizationRestoreKind::WithParent,
        })
}

/// 子授權＝父授權逐欄收窄（規格 §4.3a、§11.2 第 3 點）。父授權缺 allowance → Err(AuthorizationNotDerivable)。
pub fn derive_child_authorization(
    parent: &Authorization,
) -> Result<Authorization, ChildClaimRefusalReason> {
    if parent.child_claim_allowance.is_none() {
        return Err(ChildClaimRefusalReason::AuthorizationNotDerivable);
    }
    let child = Authorization {
        version: 1,
        allowed_git_operations: child_git_operations(&parent.allowed_git_operations),
        child_claim_allowance: None,
        expiry: child_expiry(parent),
        ..parent.clone()
    };
    if authorization_within(&child, parent) {
        Ok(child)
    } else {
        Err(ChildClaimRefusalReason::AuthorizationNotDerivable)
    }
}

/// child 是否不寬於 parent（逐欄）；derive 的結果與 store 寫入前都要過這一關。
pub fn authorization_within(child: &Authorization, parent: &Authorization) -> bool {
    let models_within = child
        .allowed_agent_models
        .iter()
        .all(|model| parent.allowed_agent_models.contains(model));
    let judgment_within = child
        .auto_adopt_judgment
        .iter()
        .all(|(point, key)| parent.auto_adopt_judgment.get(point) == Some(key));
    models_within
        && child.retry_limit <= parent.retry_limit
        && child.adversarial_review_limit <= parent.adversarial_review_limit
        && child
            .allowed_git_operations
            .is_subset(&child_git_operations(&parent.allowed_git_operations))
        && child.api_fallback <= parent.api_fallback
        && judgment_within
        && child.independence >= parent.independence
        && child.max_concurrent_jobs_global <= parent.max_concurrent_jobs_global
        && child.max_concurrent_jobs_per_subscription <= parent.max_concurrent_jobs_per_subscription
        && child.cancel_running_on_tighten == parent.cancel_running_on_tighten
        && (child.require_plan_review_on_risk || !parent.require_plan_review_on_risk)
        && child.blocked_ask_after_secs == parent.blocked_ask_after_secs
        && (!child.same_uid_opt_in || parent.same_uid_opt_in)
        && child.measurement_freeze == parent.measurement_freeze
        && child.child_claim_allowance.is_none()
        && child.expiry == child_expiry(parent)
}

/// spec_template 套用佔位符（值以 JSON 字串內容轉義）後須解析為合法 Spec。子 claim 不合併，
/// 所以也不能要求合併前的 gate。
fn spec_template_valid(
    template: &str,
    parent: &ClaimId,
    issue: &str,
    name: &ChildName,
    gates: &[crate::gate::Gate],
) -> bool {
    let escaped = |value: &str| {
        let quoted = serde_json::to_string(value).expect("字串必可序列化");
        quoted[1..quoted.len() - 1].to_owned()
    };
    let text = template
        .replace("{parent_claim}", &escaped(parent.as_ref()))
        .replace("{issue}", &escaped(issue))
        .replace("{child_name}", &escaped(name.as_ref()));
    serde_json::from_str::<crate::spec::Spec>(&text).is_ok_and(|spec| {
        spec.validate().is_ok()
            && !spec.acceptance_criteria.iter().any(|criterion| {
                matches!(&criterion.verification,
                    crate::spec::VerificationKind::MachineGate { gate: id }
                        if gates.iter().any(|gate| &gate.id == id && gate.ship_required))
            })
    })
}

/// 純推導（零 I/O）：父 facts 下某子名稱可否建立。可 → Ok(intent)；否則 Err(原因)。
/// 呼叫前提：facts.children 與 facts.child_spawns 都沒有同名者。
pub fn child_spawn_evaluation(
    facts: &ClaimFacts,
    name: &ChildName,
) -> Result<ChildClaimIntent, ChildClaimRefusalReason> {
    // LaneClosed 需要父 claim 的 lane 事實，ClaimFacts 未承載（規格缺漏，已回報）；由 store 的 spawn 交易把關。
    let parent = &facts.claim;
    let Some(declaration) = facts
        .workflow
        .children
        .iter()
        .find(|declaration| &declaration.name == name)
    else {
        return Err(ChildClaimRefusalReason::UndeclaredChild);
    };
    let Some(child) = child_claim_id(&parent.id, name) else {
        return Err(ChildClaimRefusalReason::ChildNameInvalid);
    };
    if crate::measurement::is_satisfy_until_done(&declaration.workflow) {
        return Err(ChildClaimRefusalReason::WorkflowNotAllowed);
    }
    if parent.parent.is_some() {
        return Err(ChildClaimRefusalReason::DepthExceeded);
    }
    let authorization = &facts.authorization;
    let approval = facts
        .decisions
        .iter()
        .filter(|decision| decision.claim.as_ref() == Some(&parent.id))
        .filter(|decision| {
            matches!(&decision.kind, DecisionKind::ChildClaimAuthorized { child: approved, .. }
                if approved == &ClaimId::from(name.as_ref()) || approved == &child)
        })
        .max_by_key(|decision| decision.seq);
    let Some(allowance) = authorization.child_claim_allowance.as_ref() else {
        return Err(ChildClaimRefusalReason::AuthorizationNotDerivable);
    };
    let (source, authorizing_decision) = match approval {
        Some(decision) => (
            ChildAuthorizationSourceKind::MainAgentDecision,
            Some(decision.id.clone()),
        ),
        None if allowance.allowed_children.contains(name) => {
            (ChildAuthorizationSourceKind::ParentAllowance, None)
        }
        None => return Err(ChildClaimRefusalReason::AuthorizationNotDerivable),
    };
    if facts.child_spawns.len() >= allowance.max_children as usize {
        return Err(ChildClaimRefusalReason::CountExceeded);
    }
    let child_authorization = derive_child_authorization(authorization)?;
    let requested = allowance.budget_units_per_child;
    let budget_remaining = facts
        .budgets
        .iter()
        .find(|budget| {
            budget.scope == BudgetScope::Claim
                && budget.owner == BudgetOwner::Claim(parent.id.clone())
        })
        .map_or(0, |budget| {
            crate::budget::balance(budget, &facts.ledger).remaining.0
        });
    let allocated = facts
        .child_spawns
        .iter()
        .fold(0_u64, |sum, spawn| sum.saturating_add(spawn.budget_units.0));
    let allowance_remaining = allowance.total_budget_units.0.saturating_sub(allocated);
    let remaining = budget_remaining.min(allowance_remaining);
    if requested.0 > remaining {
        return Err(ChildClaimRefusalReason::BudgetInsufficient {
            requested,
            remaining: Units(remaining),
        });
    }
    if !spec_template_valid(
        &declaration.spec_template,
        &parent.id,
        parent.issue.as_deref().unwrap_or_default(),
        name,
        &facts.gates,
    ) {
        return Err(ChildClaimRefusalReason::SpecTemplateInvalid);
    }
    let mut intent = ChildClaimIntent {
        parent: parent.id.clone(),
        root: parent.root.clone(),
        child,
        name: name.clone(),
        workflow: declaration.workflow.clone(),
        spec_template_digest: Digest::of(&declaration.spec_template),
        authorization: child_authorization,
        budget_units: requested,
        source,
        authorizing_decision,
        parent_authorization_version: authorization.version,
        intent_digest: Digest([0; 32]),
    };
    intent.intent_digest = crate::measurement::digest_without(&intent, "intent_digest");
    Ok(intent)
}

/// r5：父授權新版本寫入時，對未結案的已 spawn 子 claim 重算：逐欄取較嚴者——永不放寬。
pub fn rederive_child_authorization(
    parent_new: &Authorization,
    child_current: &Authorization,
) -> Authorization {
    let derived_git = child_git_operations(&parent_new.allowed_git_operations);
    Authorization {
        version: child_current.version.saturating_add(1),
        allowed_agent_models: child_current
            .allowed_agent_models
            .iter()
            .filter(|model| parent_new.allowed_agent_models.contains(model))
            .cloned()
            .collect(),
        retry_limit: child_current.retry_limit.min(parent_new.retry_limit),
        adversarial_review_limit: child_current
            .adversarial_review_limit
            .min(parent_new.adversarial_review_limit),
        allowed_git_operations: child_current
            .allowed_git_operations
            .intersection(&derived_git)
            .copied()
            .collect(),
        api_fallback: child_current.api_fallback.min(parent_new.api_fallback),
        auto_adopt_judgment: child_current
            .auto_adopt_judgment
            .iter()
            .filter(|(point, key)| parent_new.auto_adopt_judgment.get(*point) == Some(*key))
            .map(|(point, key)| (*point, key.clone()))
            .collect(),
        independence: child_current.independence.max(parent_new.independence),
        max_concurrent_jobs_global: child_current
            .max_concurrent_jobs_global
            .min(parent_new.max_concurrent_jobs_global),
        max_concurrent_jobs_per_subscription: child_current
            .max_concurrent_jobs_per_subscription
            .min(parent_new.max_concurrent_jobs_per_subscription),
        cancel_running_on_tighten: parent_new.cancel_running_on_tighten,
        require_plan_review_on_risk: child_current.require_plan_review_on_risk
            || parent_new.require_plan_review_on_risk,
        blocked_ask_after_secs: parent_new.blocked_ask_after_secs,
        same_uid_opt_in: child_current.same_uid_opt_in && parent_new.same_uid_opt_in,
        measurement_freeze: parent_new.measurement_freeze,
        child_claim_allowance: None,
        expiry: child_expiry(parent_new),
    }
}

/// r5（m5-owner-26）：主 agent approve 子名稱時要補的 allowance；數值永不超過 cap。
pub fn approve_allowance_for(
    name: &ChildName,
    current: Option<&ChildClaimAllowanceRecord>,
    cap: Option<&ChildClaimAllowanceRecord>,
) -> Option<ChildClaimAllowanceRecord> {
    if current.is_some_and(|current| current.allowed_children.contains(name)) {
        return None;
    }
    let cap = cap?;
    let clamp = |allowance: ChildClaimAllowanceRecord| ChildClaimAllowanceRecord {
        budget_units_per_child: allowance
            .budget_units_per_child
            .min(cap.budget_units_per_child),
        total_budget_units: allowance.total_budget_units.min(cap.total_budget_units),
        max_children: allowance.max_children.min(cap.max_children),
        ..allowance
    };
    let next = match current {
        Some(current) => {
            let mut allowed_children = current.allowed_children.clone();
            allowed_children.insert(name.clone());
            ChildClaimAllowanceRecord {
                allowed_children,
                ..current.clone()
            }
        }
        None => ChildClaimAllowanceRecord {
            allowed_children: BTreeSet::from([name.clone()]),
            budget_units_per_child: cap.budget_units_per_child,
            total_budget_units: cap.budget_units_per_child,
            max_children: 1,
        },
    };
    Some(clamp(next))
}

/// 與 `derive_next_step` 相同：claim 尚未改採但內容已載入的最新授權版本優先。
/// daemon 的 tick 推導（M5 出關 P10b 等待出口）也用它取重試上限。
pub fn effective_authorization(facts: &ClaimFacts) -> &Authorization {
    facts
        .latest_authorization
        .as_ref()
        .filter(|latest| {
            facts.authorization_latest_version > facts.claim.authorization_version
                && latest.version == facts.authorization_latest_version
        })
        .unwrap_or(&facts.authorization)
}

/// r7c（m5-owner-64）：子 claim 端可交父整合的 candidate（§4.3a）。Some(c) 當且僅當：spawn_record 為 Some；
/// definitions ok；驗收標準全滿足（與 merge 後 Close 同一判定）；current source＝最新已採信 candidate＝c；
/// 沒有 current 的 Ready／Launched job；沒有未對帳的 git 操作；不在 merge queue；plan 的
/// required_closing_operations ⊆ {CreateCandidateRef} 且其中要求者已在 c 上成功；c 為 Git candidate 時
/// plan 要求且授權含 CreateCandidateRef、並有 live candidate ref。
pub fn child_output_ready(facts: &ClaimFacts) -> Option<CandidateId> {
    child_output_at_queue_position(facts, facts.merge_queue.position)
}

// 就緒判定只關心 child 是否仍在佇列。推導預演離隊時也必須保留當前的目標 commit。
pub(crate) fn child_output_at_queue_position(
    facts: &ClaimFacts,
    position: Option<usize>,
) -> Option<CandidateId> {
    facts.spawn_record.as_ref()?;
    let reconciled = crate::next_step::reconcile_from_facts(facts);
    let definitions = crate::next_step::check_definitions(facts, &reconciled, None);
    if !definitions.ok {
        return None;
    }
    // ＝evaluate_criteria_for_progress（同一 reconcile 與 definitions）。
    let evaluations = crate::next_step::evaluate_criteria(facts, &reconciled, &definitions);
    if !crate::next_step::criteria_all_satisfied(facts, &evaluations) {
        return None;
    }
    let latest = facts
        .candidates
        .iter()
        .filter(|candidate| candidate.claim == facts.claim.id)
        .filter_map(|candidate| Some((candidate.accepted.as_ref()?.seq, candidate)))
        .max_by(|left, right| (left.0, &left.1.id).cmp(&(right.0, &right.1.id)))
        .map(|(_, candidate)| candidate)?;
    if reconciled.current_source.as_ref() != Some(&latest.id) {
        return None;
    }
    let busy = facts
        .jobs
        .iter()
        .any(|job| job.current && matches!(job.state, JobState::Ready | JobState::Launched(_)));
    if busy || !reconciled.pending_git_ops.is_empty() || position.is_some() {
        return None;
    }
    let required = &facts.plan.as_ref()?.required_closing_operations;
    if required
        .iter()
        .any(|kind| *kind != GitOperationKind::CreateCandidateRef)
    {
        return None;
    }
    let succeeded = crate::next_step::successful_closing_operations(facts, &latest.id);
    if !required
        .iter()
        .all(|kind| succeeded.iter().any(|operation| operation.kind == *kind))
    {
        return None;
    }
    if matches!(latest.identity, CandidateIdentity::Git { .. }) {
        let ref_allowed = required.contains(&GitOperationKind::CreateCandidateRef)
            && effective_authorization(facts)
                .allowed_git_operations
                .contains(&GitOperationKind::CreateCandidateRef);
        let live_ref = facts
            .candidate_refs
            .iter()
            .any(|reference| reference.candidate == latest.id && reference.recycled_by.is_none());
        if !ref_allowed || !live_ref {
            return None;
        }
    }
    Some(latest.id.clone())
}

/// r7c（m5-owner-64）：父端自 from 沿 lineage 回溯是否到達 output（§4.3a）。走訪：JobOutput(job) → 該 job 的
/// input.candidate_input 與 input.child_inputs；Resync／ConflictResolution／Archive → from；legacy
/// ChildOutput(child) → 該子 claim 的 terminal candidate；Imported → 停止。不走 selection
/// （CandidateSelected 的未選中→選中不是內容祖先），也不讀 lineage.parent。
pub fn child_output_integrated(
    parent: &ClaimFacts,
    from: &CandidateId,
    output: &CandidateId,
) -> bool {
    child_output_lookup(parent, from)(output)
}

// 同一來源的多個子產出共用走訪進度。只沿實際的內容來源往回找。
pub(crate) fn child_output_lookup<'a>(
    parent: &'a ClaimFacts,
    from: &'a CandidateId,
) -> impl FnMut(&CandidateId) -> bool + 'a {
    let mut pending = vec![from];
    let mut visited = BTreeSet::new();
    let mut candidates = None;
    let mut find_job = crate::next_step::job_lookup(&parent.jobs, parent.candidates.len());
    move |output| {
        if visited.contains(output) {
            return true;
        }
        while let Some(&id) = pending.last() {
            // 命中時保留這個 id。下一筆查詢仍可能要沿它的來源繼續。
            if id == output {
                return true;
            }
            pending.pop();
            if !visited.insert(id) {
                continue;
            }
            let candidate = if visited.len() == 1 || parent.candidates.len() <= 48 {
                parent
                    .candidates
                    .iter()
                    .find(|candidate| &candidate.id == id)
            } else {
                candidates
                    .get_or_insert_with(|| crate::next_step::candidates_by_id(&parent.candidates))
                    .get(id)
                    .copied()
            };
            let Some(candidate) = candidate else {
                continue;
            };
            match &candidate.lineage.origin {
                CandidateOrigin::JobOutput(job) => {
                    if let Some(job) = find_job(job) {
                        pending.extend(job.input.candidate_input.iter());
                        pending.extend(job.input.child_inputs.values());
                    }
                }
                CandidateOrigin::Resync { from, .. }
                | CandidateOrigin::ConflictResolution { from, .. }
                | CandidateOrigin::Archive { from } => pending.push(from),
                CandidateOrigin::ChildOutput(child) => pending.extend(
                    parent
                        .children
                        .iter()
                        .filter(|fact| &fact.id == child)
                        .filter_map(|fact| fact.terminal_candidate.as_ref()),
                ),
                CandidateOrigin::Imported => {}
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authorization::{AgentModel, ApiFallback, IndependenceRequirement};
    use crate::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind};
    use crate::decision::{Decision, DecisionKind};
    use crate::git_operation::GitOperationKind;
    use crate::ids::{BudgetId, LedgerEntryId};
    use crate::next_step::BlockedReason;
    use crate::workflow::{ChildClaimDeclaration, Workflow};
    use proptest::prelude::*;

    const ALL_GIT: [GitOperationKind; 9] = [
        GitOperationKind::FormShipCandidate,
        GitOperationKind::CreatePullRequest,
        GitOperationKind::Merge,
        GitOperationKind::CloseIssue,
        GitOperationKind::Archive,
        GitOperationKind::CreateCandidateRef,
        GitOperationKind::RecycleCandidateRef,
        GitOperationKind::DeleteBranch,
        GitOperationKind::Resync,
    ];

    const TEMPLATE: &str = r#"{"id":"{parent_claim}+{child_name}","version":1,"goal":"research for {issue}","scope":"scope","non_goals":[],"constraints":[],"acceptance_criteria":[{"id":"ac","statement":"statement","verification":{"review":{"independence":"none"}},"gherkin":[]}],"derived_from":null,"jev_fields":{"task_class":null,"sizing_inputs":null,"uncertainty":null,"candidate_context":null,"agent_model_context":[]}}"#;

    fn workflow_identity(json: &str) -> WorkflowIdentity {
        serde_json::from_str::<Workflow>(json).unwrap().identity()
    }

    fn research_identity() -> WorkflowIdentity {
        workflow_identity(include_str!(
            "../tests/fixtures/workflow/multi_producer_integrate.json"
        ))
    }

    fn allowance(names: &[&str], per: u64, total: u64, max: u32) -> ChildClaimAllowanceRecord {
        ChildClaimAllowanceRecord {
            allowed_children: names.iter().map(|name| ChildName::from(*name)).collect(),
            budget_units_per_child: Units(per),
            total_budget_units: Units(total),
            max_children: max,
        }
    }

    fn parent_facts() -> ClaimFacts {
        let mut facts = crate::facts::tests::test_claim_facts();
        facts.claim.issue = Some("#7".into());
        let declaration = |name: &str, workflow| ChildClaimDeclaration {
            name: ChildName::from(name),
            workflow,
            spec_template: TEMPLATE.into(),
        };
        facts.workflow.children = vec![
            declaration("research", research_identity()),
            declaration("other", research_identity()),
            declaration(
                "dev",
                workflow_identity(include_str!(
                    "../tests/fixtures/workflow/satisfy_until_done.json"
                )),
            ),
            declaration("bad/name", research_identity()),
        ];
        facts.authorization.allowed_git_operations = ALL_GIT.iter().copied().collect();
        facts.authorization.measurement_freeze = Some(Digest([6; 32]));
        facts.authorization.child_claim_allowance =
            Some(allowance(&["research", "dev", "bad/name"], 40, 100, 3));
        facts.budgets = vec![Budget::new(
            BudgetId::from("budget-claim"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .unwrap()];
        facts.ledger = Vec::new();
        facts
    }

    fn name(value: &str) -> ChildName {
        ChildName::from(value)
    }

    fn spawn(facts: &mut ClaimFacts, child: &str, seq: u64) {
        let child_id = child_claim_id(&facts.claim.id, &name(child)).unwrap();
        facts.ledger.push(LedgerEntry {
            id: LedgerEntryId(format!("hold-{seq}")),
            budget: BudgetId::from("budget-claim"),
            reservation: crate::budget::hold_reservation_id(&child_id),
            kind: LedgerKind::Hold,
            amount: Units(40),
            job: None,
            settlement_key: None,
            seq: Seq(seq),
        });
        facts.child_spawns.push(ChildClaimSpawnRecord {
            child: child_id.clone(),
            parent: facts.claim.id.clone(),
            name: name(child),
            source: ChildAuthorizationSourceKind::ParentAllowance,
            decision: DecisionId(format!("decision-{seq}")),
            child_authorization_digest: Digest([1; 32]),
            parent_authorization_version: 1,
            budget_units: Units(40),
            parent_reservation: crate::budget::hold_reservation_id(&child_id),
            intent_digest: Digest([2; 32]),
            recorded_unix: seq,
            recorded_seq: Seq(seq),
        });
    }

    #[test]
    fn child_claim_id_is_deterministic_and_bounded() {
        let parent = ClaimId::from("claim");
        assert_eq!(
            child_claim_id(&parent, &name("research")),
            Some(ClaimId::from("claim+research"))
        );
        assert_eq!(
            child_claim_id(&parent, &name("a.B_9-")),
            Some(ClaimId::from("claim+a.B_9-"))
        );
        assert_eq!(
            child_claim_id(&ClaimId::from("claim+invalid"), &name("research")),
            None,
            "根 claim ID 不得包含子 claim 分隔符"
        );
        for bad in ["", "bad/name", "a b", "é", "a~b"] {
            assert_eq!(child_claim_id(&parent, &name(bad)), None, "{bad:?}");
        }
        assert!(child_claim_id(&parent, &name(&"a".repeat(64))).is_some());
        assert_eq!(child_claim_id(&parent, &name(&"a".repeat(65))), None);
        let long_parent = ClaimId::from("p".repeat(100).as_str());
        assert_eq!(
            child_claim_id(&long_parent, &name(&"a".repeat(30))),
            None,
            "超過 claims 長度限制"
        );
    }

    #[test]
    fn m5_chd3_allowance_covered_child_spawned_by_core_with_core_decision() {
        let facts = parent_facts();
        let intent = child_spawn_evaluation(&facts, &name("research")).unwrap();
        assert_eq!(intent.parent, facts.claim.id);
        assert_eq!(intent.root, facts.claim.root);
        assert_eq!(intent.child, ClaimId::from("claim+research"));
        assert_eq!(intent.workflow, research_identity());
        assert_eq!(intent.spec_template_digest, Digest::of(TEMPLATE));
        assert_eq!(intent.source, ChildAuthorizationSourceKind::ParentAllowance);
        assert_eq!(intent.authorizing_decision, None);
        assert_eq!(intent.budget_units, Units(40));
        assert_eq!(
            intent.parent_authorization_version,
            facts.authorization.version
        );
        assert!(authorization_within(
            &intent.authorization,
            &facts.authorization
        ));
        assert_eq!(intent.authorization.child_claim_allowance, None);
        assert_eq!(
            intent.authorization.measurement_freeze,
            facts.authorization.measurement_freeze
        );
        let mut value = serde_json::to_value(&intent).unwrap();
        value.as_object_mut().unwrap().remove("intent_digest");
        assert_eq!(intent.intent_digest, Digest::of(&value));
        // 只依 facts 推得：重推同值。
        assert_eq!(
            child_spawn_evaluation(&facts, &name("research")).unwrap(),
            intent
        );
    }

    #[test]
    fn m5_chd4_uncovered_child_asks_main_agent_then_core_creates() {
        let mut facts = parent_facts();
        // allowance 不含且無核准 → 不可建立（producers_for_criterion 走既有 Ask，WP16）。
        assert_eq!(
            child_spawn_evaluation(&facts, &name("other")),
            Err(ChildClaimRefusalReason::AuthorizationNotDerivable)
        );
        assert_eq!(
            child_spawn_evaluation(&facts, &name("missing")),
            Err(ChildClaimRefusalReason::UndeclaredChild)
        );
        assert_eq!(
            child_spawn_evaluation(&facts, &name("bad/name")),
            Err(ChildClaimRefusalReason::ChildNameInvalid)
        );
        // 主 agent 核准（M1 形式 child id）→ MainAgentDecision。
        facts.decisions.push(Decision {
            id: DecisionId::from("approve-other"),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::ChildClaimAuthorized {
                child: ClaimId::from("other"),
                name: name("other"),
            },
            seq: Seq(20),
        });
        let intent = child_spawn_evaluation(&facts, &name("other")).unwrap();
        assert_eq!(
            intent.source,
            ChildAuthorizationSourceKind::MainAgentDecision
        );
        assert_eq!(
            intent.authorizing_decision,
            Some(DecisionId::from("approve-other"))
        );
        // 確定性 id 形式的核准同樣承認。
        let mut deterministic = parent_facts();
        deterministic.decisions.push(Decision {
            id: DecisionId::from("approve-det"),
            claim: Some(deterministic.claim.id.clone()),
            kind: DecisionKind::ChildClaimAuthorized {
                child: ClaimId::from("claim+other"),
                name: name("other"),
            },
            seq: Seq(21),
        });
        assert_eq!(
            child_spawn_evaluation(&deterministic, &name("other"))
                .unwrap()
                .authorizing_decision,
            Some(DecisionId::from("approve-det"))
        );
        // 核准但父授權無 allowance → AuthorizationNotDerivable。
        facts.authorization.child_claim_allowance = None;
        assert_eq!(
            child_spawn_evaluation(&facts, &name("other")),
            Err(ChildClaimRefusalReason::AuthorizationNotDerivable)
        );
    }

    #[test]
    fn m5_chd5_depth_workflow_and_template_refusals() {
        let facts = parent_facts();
        assert_eq!(
            child_spawn_evaluation(&facts, &name("dev")),
            Err(ChildClaimRefusalReason::WorkflowNotAllowed)
        );
        let mut child_parent = parent_facts();
        child_parent.claim.parent = Some(ClaimId::from("grandparent"));
        assert_eq!(
            child_spawn_evaluation(&child_parent, &name("research")),
            Err(ChildClaimRefusalReason::DepthExceeded)
        );
        let mut bad_template = parent_facts();
        bad_template.workflow.children[0].spec_template = "{not a spec}".into();
        assert_eq!(
            child_spawn_evaluation(&bad_template, &name("research")),
            Err(ChildClaimRefusalReason::SpecTemplateInvalid)
        );
        // 子 claim 不合併，合併前的 gate 永遠不會有結果。其他 gate 可以使用。
        let mut ship_gate = parent_facts();
        ship_gate.gates = vec![crate::gate::Gate {
            id: crate::ids::GateId::from("integration"),
            revision: crate::ids::GateRevision(1),
            how_to_execute: "check".into(),
            required_environment: String::new(),
            evidence_surfaces: BTreeSet::new(),
            ship_required: false,
            implementation_paths: BTreeSet::new(),
        }];
        ship_gate.workflow.children[0].spec_template = TEMPLATE.replace(
            r#"{"review":{"independence":"none"}}"#,
            r#"{"machine_gate":{"gate":"integration"}}"#,
        );
        for (required, expected) in [
            (false, None),
            (true, Some(ChildClaimRefusalReason::SpecTemplateInvalid)),
        ] {
            ship_gate.gates[0].ship_required = required;
            assert_eq!(
                child_spawn_evaluation(&ship_gate, &name("research")).err(),
                expected
            );
        }
        assert_eq!(
            derive_child_authorization(&{
                let mut auth = facts.authorization.clone();
                auth.child_claim_allowance = None;
                auth
            }),
            Err(ChildClaimRefusalReason::AuthorizationNotDerivable)
        );
    }

    fn arb_authorization() -> impl Strategy<Value = Authorization> {
        (
            (0u32..6, 0u32..10, 0u16..512, 1u32..8, 1u32..8),
            (
                any::<bool>(),
                0usize..3,
                any::<bool>(),
                any::<bool>(),
                any::<bool>(),
            ),
            (
                proptest::option::of(0u64..1000),
                proptest::option::of(any::<u8>()),
                0u8..8,
                proptest::option::of(1u64..1000),
            ),
        )
            .prop_map(|(numbers, flags, rest)| {
                let (retry, adversarial, git_mask, global, per_sub) = numbers;
                let (api, independence, cancel, plan_review, same_uid) = flags;
                let (blocked, freeze, model_mask, expiry) = rest;
                let mut auth = crate::facts::tests::test_claim_facts().authorization;
                auth.version = 2;
                auth.expiry =
                    expiry.map(
                        |expires_at_unix| crate::authorization::AuthorizationExpiryRecord {
                            expires_at_unix,
                            restore: crate::authorization::AuthorizationRestoreKind::Version(1),
                        },
                    );
                auth.retry_limit = retry;
                auth.adversarial_review_limit = adversarial;
                auth.allowed_git_operations = ALL_GIT
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| git_mask & (1 << index) != 0)
                    .map(|(_, kind)| *kind)
                    .collect();
                auth.max_concurrent_jobs_global = global;
                auth.max_concurrent_jobs_per_subscription = per_sub;
                auth.api_fallback = if api {
                    ApiFallback::AllowedAfterSubscriptions
                } else {
                    ApiFallback::Forbidden
                };
                auth.independence = [
                    IndependenceRequirement::None,
                    IndependenceRequirement::DifferentAgentModel,
                    IndependenceRequirement::DifferentHarness,
                ][independence];
                auth.cancel_running_on_tighten = cancel;
                auth.require_plan_review_on_risk = plan_review;
                auth.same_uid_opt_in = same_uid;
                auth.blocked_ask_after_secs = blocked;
                auth.measurement_freeze = freeze.map(|byte| Digest([byte; 32]));
                auth.allowed_agent_models = ["a", "b", "c"]
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| model_mask & (1 << index) != 0)
                    .map(|(_, model)| AgentModel {
                        harness: "pi".into(),
                        model: (*model).into(),
                    })
                    .collect();
                auth.child_claim_allowance = Some(allowance(&["research"], 10, 20, 2));
                auth
            })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]
        #[test]
        fn m5_chd5_child_authorization_never_wider_than_parent(parent in arb_authorization()) {
            let child = derive_child_authorization(&parent).unwrap();
            prop_assert!(authorization_within(&child, &parent));
            for forbidden in [
                GitOperationKind::FormShipCandidate,
                GitOperationKind::Merge,
                GitOperationKind::CreatePullRequest,
                GitOperationKind::CloseIssue,
            ] {
                prop_assert!(!child.allowed_git_operations.contains(&forbidden));
            }
            prop_assert_eq!(child.expiry.as_ref().map(|e| (e.expires_at_unix, e.restore)), parent.expiry.as_ref().map(|e| (e.expires_at_unix, crate::authorization::AuthorizationRestoreKind::WithParent)));
            prop_assert_eq!(child.measurement_freeze, parent.measurement_freeze);
            prop_assert_eq!(child.child_claim_allowance.clone(), None);
            prop_assert_eq!(child.max_concurrent_jobs_global, parent.max_concurrent_jobs_global);
            prop_assert_eq!(
                child.max_concurrent_jobs_per_subscription,
                parent.max_concurrent_jobs_per_subscription
            );
            prop_assert_eq!(
                crate::measurement::effective_concurrency_limit(&[&parent], None, Some("pi"), None),
                crate::measurement::effective_concurrency_limit(&[&parent, &child], None, Some("pi"), None)
            );
            // 任一欄放寬即不在範圍內。
            let mut wider = child.clone();
            wider.retry_limit = parent.retry_limit + 1;
            prop_assert!(!authorization_within(&wider, &parent));
            let mut wider = child.clone();
            wider.max_concurrent_jobs_global = parent.max_concurrent_jobs_global + 1;
            prop_assert!(!authorization_within(&wider, &parent));
        }

        #[test]
        fn m5_chd14_rederive_never_widens(parent in arb_authorization(), parent_new in arb_authorization()) {
            let child = derive_child_authorization(&parent).unwrap();
            let next = rederive_child_authorization(&parent_new, &child);
            prop_assert!(authorization_within(&next, &parent_new));
            prop_assert!(next.retry_limit <= child.retry_limit);
            prop_assert!(next.allowed_git_operations.is_subset(&child.allowed_git_operations));
            prop_assert!(next.max_concurrent_jobs_global <= child.max_concurrent_jobs_global);
            prop_assert_eq!(next.expiry.as_ref().map(|e| (e.expires_at_unix, e.restore)), parent_new.expiry.as_ref().map(|e| (e.expires_at_unix, crate::authorization::AuthorizationRestoreKind::WithParent)));
            prop_assert_eq!(next.measurement_freeze, parent_new.measurement_freeze);
        }
    }

    #[test]
    fn m5_chd6_child_budget_held_from_parent_never_overspends() {
        let mut facts = parent_facts();
        facts.authorization.child_claim_allowance =
            Some(allowance(&["research", "other", "x"], 40, 100, 3));
        facts.workflow.children[1].name = name("x");
        spawn(&mut facts, "a", 1);
        spawn(&mut facts, "b", 2);
        let budget = facts.budgets[0].clone();
        assert_eq!(
            crate::budget::balance(&budget, &facts.ledger).remaining,
            Units(20)
        );
        assert_eq!(
            child_spawn_evaluation(&facts, &name("research")),
            Err(ChildClaimRefusalReason::BudgetInsufficient {
                requested: Units(40),
                remaining: Units(20)
            })
        );
        // total_budget_units 也限制：limit 足夠但合計上限不足。
        let mut by_total = parent_facts();
        by_total.budgets[0].limit = Units(1_000);
        by_total.authorization.child_claim_allowance = Some(allowance(&["research"], 40, 100, 5));
        spawn(&mut by_total, "a", 1);
        spawn(&mut by_total, "b", 2);
        assert_eq!(
            child_spawn_evaluation(&by_total, &name("research")),
            Err(ChildClaimRefusalReason::BudgetInsufficient {
                requested: Units(40),
                remaining: Units(20)
            })
        );
        let mut by_count = parent_facts();
        by_count.authorization.child_claim_allowance = Some(allowance(&["research"], 10, 100, 2));
        spawn(&mut by_count, "a", 1);
        spawn(&mut by_count, "b", 2);
        assert_eq!(
            child_spawn_evaluation(&by_count, &name("research")),
            Err(ChildClaimRefusalReason::CountExceeded)
        );
        // 父沒有 claim budget → 視為餘額 0。
        let mut no_budget = parent_facts();
        no_budget.budgets.clear();
        assert_eq!(
            child_spawn_evaluation(&no_budget, &name("research")),
            Err(ChildClaimRefusalReason::BudgetInsufficient {
                requested: Units(40),
                remaining: Units(0)
            })
        );
    }

    #[test]
    fn m5_chd9_child_not_done_blocked_reason_roundtrip() {
        // 半邊（WP1）：BlockedReason::ChildClaim 變體骨架；推導與 doctor 由 WP16 接線。
        let reason = BlockedReason::ChildClaim {
            name: name("research"),
            reason: ChildClaimRefusalReason::ChildNotDone {
                child: ClaimId::from("claim+research"),
            },
        };
        let json = serde_json::to_value(&reason).unwrap();
        assert_eq!(
            json["child_claim"]["reason"]["child_not_done"]["child"],
            "claim+research"
        );
        assert_eq!(
            serde_json::from_value::<BlockedReason>(json).unwrap(),
            reason
        );
    }

    #[test]
    fn m5_chd14_parent_authorization_change_narrows_open_children() {
        let parent = parent_facts().authorization;
        let child = derive_child_authorization(&parent).unwrap();
        let mut tightened = parent.clone();
        tightened.version = 2;
        tightened.retry_limit = 0;
        tightened.max_concurrent_jobs_global = 1;
        tightened.allowed_git_operations = BTreeSet::from([GitOperationKind::Archive]);
        let next = rederive_child_authorization(&tightened, &child);
        assert!(authorization_within(&next, &tightened));
        assert_eq!(next.retry_limit, 0);
        assert_eq!(next.max_concurrent_jobs_global, 1);
        assert_eq!(
            next.allowed_git_operations,
            BTreeSet::from([GitOperationKind::Archive])
        );
        assert_eq!(next.version, child.version + 1);
        // approve 補 allowance（放寬父）→ 子授權不變寬。
        let mut loosened = parent.clone();
        loosened.retry_limit = parent.retry_limit + 5;
        loosened.child_claim_allowance = Some(allowance(&["research", "other"], 40, 100, 3));
        let next = rederive_child_authorization(&loosened, &child);
        assert_eq!(next.retry_limit, child.retry_limit);
        assert_eq!(next.child_claim_allowance, None);
        assert!(authorization_within(&next, &loosened));
    }

    #[test]
    fn approve_allowance_for_never_exceeds_cap() {
        let cap = allowance(&[], 30, 60, 4);
        let research = name("research");
        assert_eq!(approve_allowance_for(&research, None, None), None);
        assert_eq!(
            approve_allowance_for(&research, None, Some(&cap)),
            Some(allowance(&["research"], 30, 30, 1))
        );
        let current = allowance(&["other"], 20, 40, 2);
        assert_eq!(
            approve_allowance_for(&research, Some(&current), Some(&cap)),
            Some(allowance(&["other", "research"], 20, 40, 2))
        );
        let covered = allowance(&["research"], 20, 40, 2);
        assert_eq!(
            approve_allowance_for(&research, Some(&covered), Some(&cap)),
            None
        );
        assert_eq!(approve_allowance_for(&research, Some(&current), None), None);
        let big = allowance(&["other"], 50, 90, 9);
        assert_eq!(
            approve_allowance_for(&research, Some(&big), Some(&cap)),
            Some(allowance(&["other", "research"], 30, 60, 4))
        );
    }
}
