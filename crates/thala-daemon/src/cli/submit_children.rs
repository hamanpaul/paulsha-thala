//! 送件檔的 `children`：主 agent 列出每個子 claim 的 spec，父 claim 負責整合與合併。
//!
//! `SubmitRecord` 不含子 claim。這裡補上父 claim 需要的驗收標準與授權，並組出這張 claim 的流程定義。

use super::{built_in_workflow, CliError};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use thala_domain::budget::Units;
use thala_domain::child_claim::{child_claim_id, ChildClaimAllowanceRecord};
use thala_domain::git_operation::GitOperationKind;
use thala_domain::ids::ChildName;
use thala_domain::projection::SubmitRecord;
use thala_domain::spec::{AcceptanceCriterion, Spec, VerificationKind};
use thala_domain::workflow::{
    child_criterion, child_workflow, reviewed_workflow, ChildClaimDeclaration, Workflow,
    WorkflowKind,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SubmitChild {
    pub name: ChildName,
    pub spec: Spec,
}

/// 從送件 JSON 取出 `children`，其餘內容才是 `SubmitRecord`。
pub(super) fn take(input: &mut Value) -> Result<Vec<SubmitChild>, CliError> {
    input
        .as_object_mut()
        .and_then(|fields| fields.remove("children"))
        .map_or_else(
            || Ok(Vec::new()),
            |value| {
                serde_json::from_value(value).map_err(|e| {
                    CliError::ConfigRejected(format!(
                        "children 格式錯誤，{}",
                        super::json_diagnostic(&e)
                    ))
                })
            },
        )
}

/// 送件使用的流程定義。同一份紀錄重做一次的結果相同，所以預覽檔可以直接送出。
pub(super) fn workflow(
    record: &mut SubmitRecord,
    children: &[SubmitChild],
) -> Result<Workflow, CliError> {
    let splits = matches!(
        record.workflow,
        WorkflowKind::MultiProducerIntegrate | WorkflowKind::ClassifyChildren
    );
    if !splits {
        if !children.is_empty() {
            return Err(CliError::Input("這種 workflow 不能列出 children"));
        }
        return reviewed_workflow(record.workflow, Vec::new())
            .map_or_else(|| built_in_workflow(&record.workflow), Ok);
    }
    if children.len() < 2 {
        return Err(CliError::Input(
            "這種 workflow 需要在 children 列出至少兩個子 claim",
        ));
    }
    // 子 claim 的成果以 candidate ref 交給父 claim。
    if !record
        .authorization
        .allowed_git_operations
        .contains(&GitOperationKind::CreateCandidateRef)
    {
        return Err(CliError::Input(
            "有子 claim 時，授權需要允許 create_candidate_ref",
        ));
    }
    let mut names = BTreeSet::new();
    let mut declared = Vec::new();
    for child in children {
        let reject = |detail: &str| {
            Err(CliError::ConfigRejected(format!(
                "子 claim {} {detail}",
                child.name
            )))
        };
        let Some(id) = child_claim_id(&record.claim, &child.name) else {
            return reject("的名稱只能用英數字與 . _ -，且不可過長");
        };
        if !names.insert(&child.name) {
            return reject("重複");
        }
        if child.spec.validate().is_err()
            || child.spec.goal.trim().is_empty()
            || child.spec.acceptance_criteria.is_empty()
        {
            return reject("的 spec 需要目標和至少一項有效的驗收標準");
        }
        let spec = Spec {
            id: id.as_ref().into(),
            version: 1,
            ..child.spec.clone()
        };
        declared.push(ChildClaimDeclaration {
            name: child.name.clone(),
            workflow: child_workflow().identity(),
            spec_template: serde_json::to_string(&spec).map_err(|_| CliError::Io)?,
        });
    }
    let gate = record
        .spec
        .acceptance_criteria
        .iter()
        .find(|criterion| matches!(criterion.verification, VerificationKind::MachineGate { .. }))
        .map(|criterion| criterion.verification.clone())
        .ok_or(CliError::Input(
            "有子 claim 時，父 claim 需要至少一條 machine_gate 驗收標準",
        ))?;
    for child in children {
        let id = child_criterion(&child.name);
        let criteria = &mut record.spec.acceptance_criteria;
        // 這個 id 保留給子 claim。預覽檔已經補好，內容不同就表示另有用途。
        if let Some(existing) = criteria.iter().find(|criterion| criterion.id == id) {
            if existing.verification != gate {
                return Err(CliError::ConfigRejected(format!(
                    "驗收標準 {id} 保留給子 claim {}，請改用其他 id",
                    child.name
                )));
            }
            continue;
        }
        criteria.push(AcceptanceCriterion {
            id,
            statement: format!("整合子 claim {} 的成果：{}", child.name, child.spec.goal),
            verification: gate.clone(),
            gherkin: Vec::new(),
        });
    }
    // 送件檔逐一列出的子 claim 就是主 agent 的核准。父 claim 自己也留一份 budget 做整合。
    let count = children.len() as u64;
    let allowance = record
        .authorization
        .child_claim_allowance
        .get_or_insert_with(|| {
            let each = record.budget.limit.0 / (count + 1);
            ChildClaimAllowanceRecord {
                allowed_children: children.iter().map(|child| child.name.clone()).collect(),
                budget_units_per_child: Units(each),
                total_budget_units: Units(each * count),
                max_children: children.len() as u32,
            }
        });
    if allowance.budget_units_per_child.0 == 0
        || allowance.budget_units_per_child.0.saturating_mul(count) > allowance.total_budget_units.0
        || allowance.total_budget_units > record.budget.limit
        || u64::from(allowance.max_children) < count
    {
        return Err(CliError::Input("budget 不足以分給每個子 claim"));
    }
    if let Some(child) = children
        .iter()
        .find(|child| !allowance.allowed_children.contains(&child.name))
    {
        return Err(CliError::ConfigRejected(format!(
            "授權的 child_claim_allowance 沒有包含子 claim {}",
            child.name
        )));
    }
    reviewed_workflow(record.workflow, declared).ok_or(CliError::Input("找不到對應的內建 workflow"))
}

/// 預覽輸出補回 `children`，存檔後可直接送件。
pub(super) fn restore(output: &mut Value, children: &[SubmitChild]) {
    if !children.is_empty() {
        output["children"] = json!(children);
    }
}
