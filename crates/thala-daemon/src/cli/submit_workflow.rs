//! 決定送件使用的流程：依任務類型選用，或由主 agent 附理由指定。
//!
//! `SubmitRecord` 只有流程的種類。理由與子 claim 另外從送件檔取出，這裡補上父 claim 需要的驗收標準
//! 與授權，並組出這張 claim 的流程定義。

use super::{built_in_workflow, CliError};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use thala_domain::budget::Units;
use thala_domain::child_claim::{child_claim_id, ChildClaimAllowanceRecord};
use thala_domain::git_operation::GitOperationKind;
use thala_domain::ids::{ChildName, NonEmptyString};
use thala_domain::projection::SubmitRecord;
use thala_domain::spec::{AcceptanceCriterion, Spec, VerificationKind};
use thala_domain::workflow::{
    child_criterion, child_workflow, default_workflow, reviewed_workflow, route,
    ChildClaimDeclaration, RoutingOverride, TaskClass, Workflow, WorkflowKind,
};

const REASON: &str = "workflow_reason";
const PREVIEW: &str = "workflow_preview";

/// 選用的依據。只有和任務類型的預設不同時才有理由。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Selection {
    task_class: Option<TaskClass>,
    reason: Option<NonEmptyString>,
}

/// `SubmitRecord` 以外的送件內容。
#[derive(Debug)]
pub(super) struct Extras {
    pub children: Vec<SubmitChild>,
    pub selection: Selection,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SubmitChild {
    pub name: ChildName,
    pub spec: Spec,
}

/// 取出送件 JSON 中不屬於 `SubmitRecord` 的欄位，並決定 `workflow`。
pub(super) fn take(input: &mut Value) -> Result<Extras, CliError> {
    let fields = input
        .as_object_mut()
        .ok_or(CliError::Input("送件須為 JSON 物件"))?;
    // 預覽附上的說明，送出時重新計算。
    fields.remove(PREVIEW);
    fn parse<T: DeserializeOwned>(name: &str, value: Option<Value>) -> Result<Option<T>, CliError> {
        value
            .filter(|value| !value.is_null())
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| {
                CliError::ConfigRejected(format!("{name} 格式錯誤，{}", super::json_diagnostic(&e)))
            })
    }
    let children = parse("children", fields.remove("children"))?.unwrap_or_default();
    let reason: Option<String> = parse(REASON, fields.remove(REASON))?;
    let reason = reason
        .map(|reason| NonEmptyString::new(&reason))
        .transpose()
        .map_err(|_| CliError::Input("workflow_reason 不可空白"))?;
    let task_class = parse(
        "task_class",
        fields
            .get("spec")
            .map(|spec| spec["jev_fields"]["task_class"].clone()),
    )?;
    let proposed = parse("workflow", fields.get("workflow").cloned())?;
    let kind = match (task_class, proposed, &reason) {
        (None, None, _) => {
            return Err(CliError::Input("請填 task_class，或指定 workflow"));
        }
        (None, Some(kind), _) => kind,
        (Some(class), None, _) => route(class, None),
        (Some(class), Some(proposed), Some(reason)) => route(
            class,
            Some(&RoutingOverride {
                proposed,
                reason: reason.clone(),
            }),
        ),
        (Some(class), Some(proposed), None) => {
            let kind = route(class, None);
            if proposed != kind {
                return Err(CliError::ConfigRejected(format!(
                    "任務類型 {} 預設使用 {}，改用 {} 時請在 {REASON} 說明理由",
                    json!(class).as_str().unwrap_or_default(),
                    json!(kind).as_str().unwrap_or_default(),
                    json!(proposed).as_str().unwrap_or_default(),
                )));
            }
            kind
        }
    };
    // 結果和預設相同就是依任務類型選用，不算附理由指定。
    let reason = reason.filter(|_| task_class.map(default_workflow) != Some(kind));
    fields.insert("workflow".into(), json!(kind));
    Ok(Extras {
        children,
        selection: Selection { task_class, reason },
    })
}

impl Selection {
    /// 存進送件紀錄的內容，供 `workflow stats` 統計。符合任務類型的預設時不必記錄。
    pub(super) fn detail(&self) -> Option<NonEmptyString> {
        let reason = self.reason.as_ref()?;
        NonEmptyString::new(&json!({ "workflow_reason": reason }).to_string()).ok()
    }
}

/// 送件使用的流程定義。同一份紀錄重做一次的結果相同，所以預覽檔可以直接送出。
pub(super) fn workflow(
    record: &mut SubmitRecord,
    children: &[SubmitChild],
) -> Result<Workflow, CliError> {
    let workflow = definition(record, children)?;
    let required = required_budget(record, &workflow);
    if workflow.kind != WorkflowKind::SatisfyUntilDone && record.budget.limit.0 < required {
        return Err(CliError::ConfigRejected(format!(
            "budget {} 不足以執行 {}，每一步都一次通過也需要 {required}",
            record.budget.limit.0,
            json!(workflow.kind).as_str().unwrap_or_default(),
        )));
    }
    Ok(workflow)
}

fn definition(record: &mut SubmitRecord, children: &[SubmitChild]) -> Result<Workflow, CliError> {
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
    if allowance.budget_units_per_child.0 < child_workflow().minimum_jobs()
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

/// 預覽輸出補回理由與子 claim，存檔後可直接送件。另附選用依據與至少需要的 job 數。
pub(super) fn restore(
    output: &mut Value,
    record: &SubmitRecord,
    workflow: &Workflow,
    extras: &Extras,
) {
    let Selection { task_class, reason } = &extras.selection;
    if !extras.children.is_empty() {
        output["children"] = json!(extras.children);
    }
    if let Some(reason) = reason {
        output[REASON] = json!(reason);
    }
    output[PREVIEW] = json!({
        "task_class": task_class,
        "default_workflow": task_class.map(default_workflow),
        "minimum_jobs": workflow.minimum_jobs()
            + gate_count(record)
            + child_workflow().minimum_jobs() * workflow.children.len() as u64,
        "budget": record.budget.limit,
    });
}

fn gate_count(record: &SubmitRecord) -> u64 {
    let gates: BTreeSet<_> = record
        .spec
        .acceptance_criteria
        .iter()
        .filter_map(|criterion| match &criterion.verification {
            VerificationKind::MachineGate { gate } => Some(gate),
            _ => None,
        })
        .collect();
    gates.len() as u64
}

/// 每個 job 用 1 單位 budget。父 claim 每一步都一次通過的數量，加上先保留給子 claim 的額度。
fn required_budget(record: &SubmitRecord, workflow: &Workflow) -> u64 {
    let children = record
        .authorization
        .child_claim_allowance
        .as_ref()
        .map_or(0, |allowance| {
            allowance
                .budget_units_per_child
                .0
                .saturating_mul(workflow.children.len() as u64)
        });
    (workflow.minimum_jobs() + gate_count(record)).saturating_add(children)
}
