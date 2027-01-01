//! 送件檔列出的子 claim：展開、預覽後送出，以及拒絕的情形。
use super::{request, template, Site};
use serde_json::{json, Value};
use thala_domain::workflow::child_workflow;
use thala_store::facts;

fn child(name: &str, goal: &str) -> Value {
    json!({"name":name, "spec":{"goal":goal, "acceptance_criteria":[
        {"id":"AC-1", "statement":"不影響其他欄位"}
    ]}})
}

fn defaults() -> Value {
    let mut value = template("alpha");
    value["authorization"]["allowed_git_operations"]
        .as_array_mut()
        .unwrap()
        .push(json!("create_candidate_ref"));
    value
}

fn split(task_class: &str) -> Value {
    let mut input = request("alpha");
    input["task_class"] = json!(task_class);
    input["children"] = json!([child("store", "新增欄位"), child("cli", "顯示欄位")]);
    input
}

#[test]
fn listed_children_expand_preview_and_submit() {
    for (task_class, kind) in [
        ("complex_issue_decomposition", "classify_children"),
        ("research", "multi_producer_integrate"),
    ] {
        let site = Site::new();
        site.put("alpha", &defaults());
        let output = site.invoke(&split(task_class), &["--from-template", "--dry-run"]);
        assert!(output.status.success(), "{output:?}");
        let preview: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(preview["workflow"], kind);
        // 父 claim 規劃、整合、審查與一個 gate，兩個子 claim 各規劃、建置、審查。
        assert_eq!(
            preview["workflow_preview"],
            json!({"task_class":task_class, "default_workflow":kind, "minimum_jobs":10, "budget":48})
        );
        // 每張 claim 各 16，父 claim 一起保留。
        assert_eq!(preview["budget"]["limit"], 48);
        assert_eq!(
            preview["authorization"]["child_claim_allowance"],
            json!({"allowed_children":["cli","store"], "budget_units_per_child":16,
                   "total_budget_units":32, "max_children":2})
        );
        let criteria = preview["spec"]["acceptance_criteria"].as_array().unwrap();
        assert_eq!(criteria.len(), 4);
        assert_eq!(criteria[2]["id"], "child-store");
        assert_eq!(
            criteria[2]["statement"],
            "整合子 claim store 的成果：新增欄位"
        );
        assert_eq!(criteria[2]["verification"], criteria[1]["verification"]);
        // 子 claim 沿用範本的範圍，只做獨立審查，不用範本的 gate。
        let spec = &preview["children"][0]["spec"];
        assert_eq!(spec["scope"], "src");
        assert_eq!(
            spec["acceptance_criteria"][0]["verification"],
            json!({"review":{"independence":preview["authorization"]["independence"]}})
        );

        let again = site.invoke(&preview, &["--dry-run"]);
        assert!(again.status.success(), "{again:?}");
        assert_eq!(
            serde_json::from_slice::<Value>(&again.stdout).unwrap(),
            preview
        );

        let db = site.store();
        let sent = site.invoke(&preview, &[]);
        assert!(sent.status.success(), "{sent:?}");
        let claim = preview["claim"].as_str().unwrap();
        let stored = facts::load_claim_facts(&db, &claim.into()).unwrap();
        assert_eq!(json!(stored.workflow.kind), kind);
        assert_eq!(stored.workflow.version, 2);
        assert_eq!(stored.workflow.children.len(), 2);
        for child in &stored.workflow.children {
            assert_eq!(child.workflow, child_workflow().identity());
            let spec: Value = serde_json::from_str(&child.spec_template).unwrap();
            assert_eq!(spec["id"], format!("{claim}+{}", child.name));
        }
        // Core 建立子 claim 時要能找到它的流程定義。
        let known: i64 = db
            .query_row(
                "SELECT count(*) FROM workflows WHERE kind='satisfy_until_done' AND version=2",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(known, 1);
    }
}

#[test]
fn unusable_children_are_refused_before_submission() {
    let site = Site::new();
    site.put("alpha", &defaults());
    let valid = split("complex_issue_decomposition");
    let changed = |edit: &dyn Fn(&mut Value)| {
        let mut input = valid.clone();
        edit(&mut input);
        site.refused(&input)
    };
    for (expected, edit) in [
        (
            "至少兩個",
            &(|v: &mut Value| v["children"] = json!([child("only", "一個")]))
                as &dyn Fn(&mut Value),
        ),
        ("至少兩個", &|v| {
            v.as_object_mut().unwrap().remove("children");
        }),
        ("不能列出 children", &|v| {
            v["task_class"] = json!("normal_development")
        }),
        ("重複", &|v| v["children"][1]["name"] = json!("store")),
        ("名稱", &|v| v["children"][1]["name"] = json!("a+b")),
        ("驗收標準", &|v| {
            v["children"][1]["spec"]["acceptance_criteria"] = json!([])
        }),
        ("children", &|v| v["children"][1]["extra"] = json!(1)),
        ("budget 不足", &|v| {
            v["claim"] = json!("small");
            v["budget"] = json!({"id":"b","scope":"claim","owner":{"claim":"small"},"limit":2});
        }),
        ("保留給子 claim", &|v| {
            let criteria = v["spec"]["acceptance_criteria"].as_array_mut().unwrap();
            criteria.push(json!({"id":"child-cli", "statement":"另有用途",
                "verification":{"review":{"independence":"different_agent_model"}}}));
        }),
        ("沒有包含子 claim cli", &|v| {
            v["claim"] = json!("partial");
            v["budget"] = json!({"id":"b","scope":"claim","owner":{"claim":"partial"},"limit":48});
            v["authorization"] = defaults()["authorization"].clone();
            v["authorization"]["child_claim_allowance"] = json!({"allowed_children":["store"],
                "budget_units_per_child":16, "total_budget_units":32, "max_children":2});
        }),
        // 額度全分給子 claim，父 claim 沒有 budget 可以整合。
        ("不足以執行", &|v| {
            v["claim"] = json!("no-room");
            v["budget"] = json!({"id":"b","scope":"claim","owner":{"claim":"no-room"},"limit":16});
            v["authorization"] = defaults()["authorization"].clone();
            v["authorization"]["child_claim_allowance"] = json!({"allowed_children":["cli","store"],
                "budget_units_per_child":8, "total_budget_units":16, "max_children":2});
        }),
        ("machine_gate", &|v| {
            for criterion in v["spec"]["acceptance_criteria"].as_array_mut().unwrap() {
                criterion["verification"] =
                    json!({"review":{"independence":"different_agent_model"}});
            }
        }),
    ] {
        let message = changed(edit);
        assert!(message.contains(expected), "{expected}：{message}");
    }
}

#[test]
fn children_need_permission_to_hand_over_candidates() {
    let site = Site::new();
    site.put("alpha", &template("alpha"));
    let message = site.refused(&split("complex_issue_decomposition"));
    assert!(message.contains("create_candidate_ref"), "{message}");
}
