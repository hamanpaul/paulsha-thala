//! 送件前只讀指定 repo 的範本。展開結果沿用 SubmitRecord 的驗證和儲存格式。

use super::submit_workflow::{self, Extras};
use super::{CliError, DaemonConfig};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use thala_domain::authorization::Authorization;
use thala_domain::budget::Units;
use thala_domain::digest::Digest;
use thala_domain::projection::SubmitRecord;
use thala_domain::spec::VerificationKind;
use thala_domain::workflow::{TaskClass, WorkflowKind};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Template {
    repo: String,
    target_branch: Option<String>,
    authorization: Authorization,
    /// 省略時依任務類型選用。
    workflow: Option<WorkflowKind>,
    budget_limit: Units,
    spec: SpecDefaults,
    verification_by_id: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SpecDefaults {
    scope: String,
    #[serde(default)]
    non_goals: Vec<String>,
    #[serde(default)]
    constraints: Vec<String>,
    task_class: TaskClass,
    touched_areas: Vec<String>,
    uncertainty: String,
    candidate_context: String,
}

// 既有 VerificationKind 允許略過多餘欄位。簡式送件須拒絕會被丟棄的內容（如 gate revision）。
fn valid_verification(raw: &Value) -> bool {
    VerificationKind::deserialize(raw).is_ok_and(|kind| {
        json!(kind) == *raw
            && !matches!(kind, VerificationKind::MachineGate { gate } if gate.as_ref().trim().is_empty())
    })
}

fn read_template(path: &Path, repo: &str) -> Result<Template, CliError> {
    let reject = |detail: &str| {
        CliError::ConfigRejected(format!(
            "repo {repo} 的授權範本 {} 無法使用，{detail}",
            path.display()
        ))
    };
    let uid = crate::platform::unix::current_uid_gid().0;
    let parent = path.parent().unwrap();
    crate::config::check_directory_chain(parent, false)
        .map_err(|_| reject("請確認範本目錄存在且未經連結"))?;
    for dir in parent.ancestors().take(repo.split('/').count()) {
        let info = fs::symlink_metadata(dir).map_err(|_| reject("讀不到範本目錄"))?;
        if !info.is_dir() || info.uid() != uid || info.mode() & 0o7777 != 0o700 {
            return Err(reject("目錄須由部署帳號擁有並設為 0700"));
        }
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| reject("請確認範本檔存在、可讀且未經連結"))?;
    let info = file.metadata().map_err(|_| reject("讀不到檔案屬性"))?;
    if !info.is_file() || info.nlink() != 1 || info.uid() != uid || info.mode() & 0o7777 != 0o600 {
        return Err(reject("須為部署帳號擁有且無連結的 0600 一般檔案"));
    }
    let template: Template =
        serde_json::from_reader(file).map_err(|e| reject(&super::json_diagnostic(&e)))?;
    if template.repo != repo {
        return Err(reject("repo 與送件不符"));
    }
    for (id, value) in &template.verification_by_id {
        if id.trim().is_empty() || !valid_verification(value) {
            return Err(reject(&format!(
                "verification_by_id 的 {id} 格式錯誤，gate 只填識別"
            )));
        }
    }
    let auth = &template.authorization;
    if auth.version != 1
        || auth.measurement_freeze.is_some()
        || auth.expiry.is_some()
        || auth.validate().is_err()
    {
        return Err(reject(
            "authorization 須為有效的第 1 版授權，不能預設量測凍結或到期還原",
        ));
    }
    Ok(template)
}

pub(super) fn expand(
    config: &DaemonConfig,
    config_path: &Path,
    input: Value,
) -> Result<(SubmitRecord, Extras, PathBuf), CliError> {
    if !crate::gates::supports_sync(config) {
        return Err(CliError::Rejected("授權範本只支援同 UID 直接部署"));
    }
    let id = input["repo"]
        .as_str()
        .ok_or(CliError::Input("請指定 repo"))?;
    let entry = config.repos.iter().find(|r| r.repo_id == id);
    if !crate::config::valid_repo_id(id)
        || (entry.is_none() && (!config.repos.is_empty() || config.repo_id != id))
    {
        return Err(CliError::Input("授權範本須指定已登記的 repo"));
    }
    let path = config_path
        .with_file_name("submit-templates")
        .join(format!("{id}.json"));
    let template = read_template(&path, id)?;
    let (record, extras) = template
        .fill(input, entry.and_then(|r| r.target_branch.as_deref()))
        .map_err(|e| {
            CliError::ConfigRejected(format!("套用 {} 時，{}", path.display(), e.message()))
        })?;
    Ok((record, extras, path))
}

impl Template {
    // 只補不存在的欄位。null、false、0 和空集合都交由既有型別照原值解析。
    fn fill(
        self,
        mut input: Value,
        branch: Option<&str>,
    ) -> Result<(SubmitRecord, Extras), CliError> {
        if input.get("claim").is_none() {
            let digest = Digest::of(&input).to_string();
            input["claim"] = json!(format!("claim-{}", &digest[..16]));
        }
        let fields = input
            .as_object_mut()
            .ok_or(CliError::Input("送件須為 JSON 物件"))?;
        let claim = fields
            .get("claim")
            .and_then(Value::as_str)
            .ok_or(CliError::Input("claim 格式錯誤"))?
            .to_owned();
        let target = fields
            .entry("target_branch")
            .or_insert(json!(self.target_branch.as_deref().or(branch)));
        if !target.as_str().is_some_and(|s| !s.trim().is_empty()) {
            return Err(CliError::Input("請在送件、範本或登記中指定 target_branch"));
        }
        let task_class = self.task_class(fields)?;
        // 範本的 `workflow` 是這個 repo 處理該任務類型的流程，其他類型用各自的預設。
        if let Some(workflow) = self
            .workflow
            .filter(|_| task_class == json!(self.spec.task_class))
        {
            if !fields.contains_key("workflow") {
                fields.insert("workflow".into(), json!(workflow));
                fields
                    .entry("workflow_reason")
                    .or_insert(json!("授權範本指定"));
            }
        }
        let mut children = fields.remove("children").unwrap_or_else(|| json!([]));
        let children = children
            .as_array_mut()
            .ok_or(CliError::Input("children 須為陣列"))?;
        // `budget_limit` 是一張 claim 的額度。子 claim 的額度由父 claim 一起保留。
        fields.entry("budget").or_insert(json!({
            "id":format!("budget-{claim}"), "scope":"claim", "owner":{"claim":claim},
            "limit":self.budget_limit.0 * (children.len() as u64 + 1)
        }));
        // 授權只可整段替換，不能因為少寫一項而繼承額外權限。
        let auth = fields
            .entry("authorization")
            .or_insert_with(|| json!(self.authorization));
        let models = auth["allowed_agent_models"].clone();
        // 子 claim 不合併，範本的 gate 是給父 claim 用的。子 claim 沒寫驗證方式就是獨立審查。
        let review = json!({"review":{"independence":auth["independence"]}});
        for child in children.iter_mut() {
            let name = child["name"].as_str().unwrap_or_default().to_owned();
            self.fill_spec(
                child.get_mut("spec"),
                &format!("{claim}+{name}"),
                &models,
                &json!(TaskClass::NormalDevelopment),
                Some(&review),
            )?;
        }
        self.fill_spec(
            fields.get_mut("spec"),
            &format!("spec-{claim}"),
            &models,
            &task_class,
            None,
        )?;
        let children = json!(children);
        input["children"] = children;
        let extras = submit_workflow::take(&mut input)?;
        let record: SubmitRecord = serde_json::from_value(input).map_err(|e| {
            CliError::ConfigRejected(format!(
                "展開後的送件格式錯誤，{}",
                super::json_diagnostic(&e)
            ))
        })?;
        if record.spec.goal.trim().is_empty()
            || record
                .spec
                .acceptance_criteria
                .iter()
                .any(|ac| ac.statement.trim().is_empty())
        {
            return Err(CliError::Input("目標和驗收標準內容不可空白"));
        }
        Ok((record, extras))
    }

    /// 任務類型寫在最外層或 `spec.jev_fields`，都沒寫時用範本的。
    fn task_class(&self, fields: &mut serde_json::Map<String, Value>) -> Result<Value, CliError> {
        let inner = fields
            .get("spec")
            .map_or(Value::Null, |spec| spec["jev_fields"]["task_class"].clone());
        let outer = fields.remove("task_class").unwrap_or_default();
        match (outer.is_null(), inner.is_null()) {
            (false, false) if outer != inner => Err(CliError::Input(
                "task_class 與 spec.jev_fields.task_class 不同",
            )),
            (false, _) => Ok(outer),
            (true, false) => Ok(inner),
            (true, true) => Ok(json!(self.spec.task_class)),
        }
    }

    fn fill_spec(
        &self,
        spec: Option<&mut Value>,
        id: &str,
        models: &Value,
        task_class: &Value,
        review: Option<&Value>,
    ) -> Result<(), CliError> {
        let spec = spec
            .and_then(Value::as_object_mut)
            .ok_or(CliError::Input("請提供 spec.goal 和驗收標準"))?;
        let criteria = spec
            .get_mut("acceptance_criteria")
            .and_then(Value::as_array_mut)
            .ok_or(CliError::Input("請提供 spec.acceptance_criteria"))?;
        let count = criteria.len();
        for criterion in criteria {
            let ac = criterion
                .as_object_mut()
                .ok_or(CliError::Input("驗收標準格式錯誤"))?;
            let id = ac
                .get("id")
                .and_then(Value::as_str)
                .ok_or(CliError::Input("驗收標準缺少 id"))?;
            if let Some(value) = ac.get("verification") {
                if !valid_verification(value) {
                    return Err(CliError::ConfigRejected(format!(
                        "驗收標準 {id} 的 verification 格式錯誤"
                    )));
                }
            } else {
                let verification = review
                    .or_else(|| self.verification_by_id.get(id))
                    .ok_or_else(|| {
                        CliError::ConfigRejected(format!(
                            "驗收標準 {id} 缺少 verification，範本也沒有對應項目"
                        ))
                    })?;
                ac.insert("verification".into(), verification.clone());
            }
            ac.entry("gherkin").or_insert(json!([]));
        }
        spec.entry("id").or_insert(json!(id));
        spec.entry("version").or_insert(json!(1));
        spec.entry("scope").or_insert(json!(self.spec.scope));
        spec.entry("non_goals")
            .or_insert(json!(self.spec.non_goals));
        spec.entry("constraints")
            .or_insert(json!(self.spec.constraints));
        // 自己寫的 `jev_fields` 不補其他欄位，但一定有任務類型。
        if let Some(fields) = spec.get_mut("jev_fields").and_then(Value::as_object_mut) {
            fields.insert("task_class".into(), task_class.clone());
        }
        spec.entry("jev_fields").or_insert(json!({
            "task_class":task_class,
            "sizing_inputs":{"criteria_count":count,"touched_areas":self.spec.touched_areas},
            "uncertainty":self.spec.uncertainty, "candidate_context":self.spec.candidate_context,
            "agent_model_context":models
        }));
        Ok(())
    }
}
