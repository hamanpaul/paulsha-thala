//! 依任務類型選用流程：預設、附理由指定、拒絕，以及送件紀錄。
use super::{request, template, Site};
use serde_json::{json, Value};
use thala_domain::workflow::ProducerOutput;
use thala_store::facts;

/// 送出後讀回 `[流程, 版本, 審查角色數]` 與統計的 `[依任務類型, 附理由, 未記錄, 理由]`。
fn sent(site: &Site, input: &Value, args: &[&str]) -> (Value, Value) {
    let db = site.store();
    let output = site.invoke(input, args);
    assert!(output.status.success(), "{output:?}");
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    let claim = reply["claim"].as_str().unwrap().into();
    let workflow = facts::load_claim_facts(&db, &claim).unwrap().workflow;
    let reviews = workflow
        .producers
        .iter()
        .filter(|role| role.output == ProducerOutput::Review)
        .count();
    let stats = facts::load_workflow_stats(&db, None, None, None).unwrap();
    let usage = stats
        .workflows
        .iter()
        .find(|usage| usage.workflow == workflow.kind)
        .unwrap();
    assert_eq!(usage.claims, 1);
    assert_eq!(usage.interventions, 0);
    (
        json!([workflow.kind, workflow.version, reviews]),
        json!([
            usage.by_task_class,
            usage.by_reason,
            usage.unrecorded,
            stats.claims[0].reason
        ]),
    )
}

#[test]
fn task_class_selects_the_workflow() {
    for (task_class, expected) in [
        ("normal_development", json!(["satisfy_until_done", 1, 1])),
        // 擇優與比較之外，還有一個獨立審查。
        ("refactor_alternatives", json!(["generate_select", 2, 2])),
        ("evaluation_comparison", json!(["compare_tournament", 2, 2])),
    ] {
        let site = Site::new();
        site.put("alpha", &template("alpha"));
        let mut input = request("alpha");
        input["task_class"] = json!(task_class);
        let (workflow, source) = sent(&site, &input, &["--from-template"]);
        assert_eq!(workflow, expected);
        assert_eq!(source, json!([1, 0, 0, null]));
    }
}

#[test]
fn choosing_another_workflow_needs_a_reason() {
    let site = Site::new();
    site.put("alpha", &template("alpha"));
    let mut input = request("alpha");
    input["workflow"] = json!("cross_validation");
    let refused = site.refused(&input);
    for word in [
        "normal_development",
        "satisfy_until_done",
        "cross_validation",
        "workflow_reason",
    ] {
        assert!(refused.contains(word), "{refused}");
    }
    input["workflow_reason"] = json!("  ");
    assert!(site.refused(&input).contains("不可空白"));

    input["workflow_reason"] = json!("涉及計費，需要兩個審查者");
    let output = site.invoke(&input, &["--from-template", "--dry-run"]);
    assert!(output.status.success(), "{output:?}");
    let preview: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        preview["workflow_preview"],
        json!({"task_class":"normal_development", "default_workflow":"satisfy_until_done",
               "minimum_jobs":5, "budget":16})
    );
    // 預覽檔直接送出，理由要跟著保存。
    let (workflow, source) = sent(&site, &preview, &[]);
    assert_eq!(workflow, json!(["cross_validation", 1, 1]));
    assert_eq!(source, json!([0, 1, 0, "涉及計費，需要兩個審查者"]));
}

#[test]
fn template_workflow_applies_to_its_own_task_class() {
    let mut defaults = template("alpha");
    defaults["workflow"] = json!("cross_validation");
    let site = Site::new();
    site.put("alpha", &defaults);
    let (workflow, source) = sent(&site, &request("alpha"), &["--from-template"]);
    assert_eq!(workflow[0], "cross_validation");
    assert_eq!(source, json!([0, 1, 0, "授權範本指定"]));

    let site = Site::new();
    site.put("alpha", &defaults);
    let mut input = request("alpha");
    input["task_class"] = json!("refactor_alternatives");
    let (workflow, source) = sent(&site, &input, &["--from-template"]);
    assert_eq!(workflow[0], "generate_select");
    assert_eq!(source, json!([1, 0, 0, null]));

    defaults.as_object_mut().unwrap().remove("workflow");
    let site = Site::new();
    site.put("alpha", &defaults);
    let (workflow, source) = sent(&site, &request("alpha"), &["--from-template"]);
    assert_eq!(workflow[0], "satisfy_until_done");
    assert_eq!(source, json!([1, 0, 0, null]));
}

/// 範本的流程代表該 repo 怎麼處理這種任務類型。送件寫明同一種類型、寫成 null，或只寫部分
/// `jev_fields`，都不能讓它默默失效。
#[test]
fn template_workflow_survives_equivalent_requests() {
    let mut defaults = template("alpha");
    defaults["workflow"] = json!("cross_validation");
    let plain = request("alpha");
    let mut same = plain.clone();
    same["task_class"] = json!("normal_development");
    let mut null = plain.clone();
    null["task_class"] = json!(null);
    let mut partial = plain.clone();
    partial["spec"]["jev_fields"] = json!({"uncertainty":"high", "agent_model_context":[]});
    for input in [same, null, partial] {
        let site = Site::new();
        site.put("alpha", &defaults);
        let output = site.invoke(&input, &["--from-template", "--dry-run"]);
        assert!(output.status.success(), "{output:?}");
        let preview: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            preview["spec"]["jev_fields"]["task_class"],
            "normal_development"
        );
        let (workflow, source) = sent(&site, &input, &["--from-template"]);
        assert_eq!(workflow[0], "cross_validation", "{input}");
        assert_eq!(source, json!([0, 1, 0, "授權範本指定"]));
    }
}

#[test]
fn conflicting_task_classes_are_refused() {
    let site = Site::new();
    site.put("alpha", &template("alpha"));
    let mut input = request("alpha");
    input["task_class"] = json!("refactor_alternatives");
    input["spec"]["jev_fields"] =
        json!({"task_class":"normal_development", "agent_model_context":[]});
    assert!(site.refused(&input).contains("task_class"));
    // 只寫在 spec 裡也有效。
    input.as_object_mut().unwrap().remove("task_class");
    input["spec"]["jev_fields"]["task_class"] = json!("evaluation_comparison");
    assert_eq!(site.preview(&input)["workflow"], "compare_tournament");
}

/// 附了理由但沒有改用別種流程，仍是依任務類型選用。
#[test]
fn a_reason_without_another_workflow_is_not_an_override() {
    let site = Site::new();
    site.put("alpha", &template("alpha"));
    let mut input = request("alpha");
    input["task_class"] = json!("refactor_alternatives");
    input["workflow_reason"] = json!("想多看幾種做法");
    let (workflow, source) = sent(&site, &input, &["--from-template"]);
    assert_eq!(workflow[0], "generate_select");
    assert_eq!(source, json!([1, 0, 0, null]));
}

/// 沒有任務類型的完整送件檔照舊使用指定的流程，統計列為未記錄。
#[test]
fn full_records_without_a_task_class_keep_their_workflow() {
    let site = Site::new();
    site.put("alpha", &template("alpha"));
    let mut record = site.preview(&request("alpha"));
    record["spec"]["jev_fields"]["task_class"] = json!(null);
    let mut unclassified = record.clone();
    unclassified.as_object_mut().unwrap().remove("workflow");
    let output = site.invoke(&unclassified, &["--dry-run"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("task_class"),
        "{output:?}"
    );
    record["workflow"] = json!("cross_validation");
    let (workflow, source) = sent(&site, &record, &[]);
    assert_eq!(workflow[0], "cross_validation");
    assert_eq!(source, json!([0, 0, 1, null]));
}

#[test]
fn budget_must_cover_the_whole_workflow() {
    let site = Site::new();
    let mut defaults = template("alpha");
    defaults["budget_limit"] = json!(6);
    site.put("alpha", &defaults);
    let mut input = request("alpha");
    input["task_class"] = json!("refactor_alternatives");
    let refused = site.refused(&input);
    // 規劃、3 個方案、擇優、審查與 1 個 gate。
    for word in ["budget 6", "generate_select", "需要 7"] {
        assert!(refused.contains(word), "{refused}");
    }
    // 規劃、2 個方案、比較、審查與 1 個 gate，剛好足夠。
    input["task_class"] = json!("evaluation_comparison");
    let output = site.invoke(&input, &["--from-template", "--dry-run"]);
    let preview: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(preview["workflow_preview"]["minimum_jobs"], 6);
    // 一般流程維持原本的行為，不因額度偏少而拒絕。
    defaults["budget_limit"] = json!(1);
    site.put("alpha", &defaults);
    site.preview(&request("alpha"));
}
