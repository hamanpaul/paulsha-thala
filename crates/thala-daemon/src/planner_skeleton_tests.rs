use serde_json::json;

#[test]
fn planner_owned_fields_are_completed_and_conflicts_rejected() {
    let skeleton = json!({"id":"p", "claim":"c", "revision":1, "spec_version":1,
        "workflow":{"name":"w"}, "gate_pins":[], "skill_list_digest":"digest"});
    for field in [
        "id",
        "claim",
        "revision",
        "spec_version",
        "workflow",
        "gate_pins",
        "skill_list_digest",
    ] {
        let mut payload = skeleton.clone();
        payload.as_object_mut().unwrap().remove(field);
        super::complete_planner_owned_fields(&mut payload, &skeleton).unwrap();
        assert_eq!(payload, skeleton);
        payload[field] = json!("秘密值");
        let error = super::complete_planner_owned_fields(&mut payload, &skeleton).unwrap_err();
        assert!(!error.to_string().contains("秘密值"));
    }
}

#[test]
fn legacy_launch_prompt_recovers_original_skeleton() {
    let dir = tempfile::tempdir().unwrap();
    let skeleton = json!({"id":"original", "revision":1});
    std::fs::write(
        dir.path().join("prompt.md"),
        format!(
            "前文\n預填 Plan JSON；完成規劃後將整個 object 寫入 payload 檔：\n<!-- plan-json -->\n{}\n<!-- /plan-json -->\n後文",
            skeleton
        ),
    )
    .unwrap();
    assert_eq!(super::read_planner_skeleton(dir.path()).unwrap(), skeleton);
}

#[test]
fn planner_gate_pins_in_a_different_order_are_accepted_and_normalized() {
    // PR #83 CI（root-mode s11_6）：假 planner 的 gate_pins 與骨架同一組、順序不同，曾被判為不一致。
    let skeleton = json!({"id":"p", "claim":"c", "revision":1, "spec_version":1,
        "workflow":{"name":"w"}, "skill_list_digest":"digest",
        "gate_pins":[{"gate":"integration","revision":1},{"gate":"unit","revision":1}]});
    let mut payload = skeleton.clone();
    payload["gate_pins"] =
        json!([{"gate":"unit","revision":1},{"gate":"integration","revision":1}]);
    super::complete_planner_owned_fields(&mut payload, &skeleton).unwrap();
    assert_eq!(payload, skeleton);

    for different in [
        json!([{"gate":"unit","revision":2},{"gate":"integration","revision":1}]),
        json!([{"gate":"unit","revision":1}]),
        json!([{"gate":"unit","revision":1},{"gate":"unit","revision":1}]),
        json!("not-a-list"),
    ] {
        let mut payload = skeleton.clone();
        payload["gate_pins"] = different;
        assert!(super::complete_planner_owned_fields(&mut payload, &skeleton).is_err());
    }
}
