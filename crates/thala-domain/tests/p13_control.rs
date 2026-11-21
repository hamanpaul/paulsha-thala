use thala_domain::measurement::ControlSampleRecord;

fn sample() -> serde_json::Value {
    serde_json::json!({
        "pair":{"repo":"owner/repo","issue":"1"},"arm":"direct_subagent",
        "agent_model":{"harness":"claude","model":"builder"},
        "reviewer":{"harness":"claude","model":"reviewer"},
        "usage_source":"harness_events","raw_usage_digest":"ab".repeat(32),
        "size_bucket":"small","harness_version":"1","image_id":"image",
        "base_commit":"a".repeat(40),"started_unix":100,"finished_unix":200,
        "input_tokens":10,"output_tokens":2,"cache_read_tokens":0,"cache_write_tokens":0,
        "requests":1,"first_review_passed":true,"mergeable":true,
        "integration_gate_passed":true,"scratch_merged":true,"regression_found":null,
        "rework_rounds":0,"interventions":0,"load_avg_start_milli":0,"notes":""
    })
}

#[test]
fn control_v1_history_remains_readable() {
    assert!(serde_json::from_value::<ControlSampleRecord>(sample()).is_ok());
}

#[test]
fn control_v2_requires_review_evidence() {
    let mut value = sample();
    value["review"] = serde_json::json!({
        "candidate_commit":"b".repeat(40),"reviewed_commit":"b".repeat(40),
        "raw_usage_digest":"cd".repeat(32),"usage_source":"harness_events",
        "started_unix":150,"finished_unix":190,
        "input_tokens":7,"output_tokens":3,"cache_read_tokens":0,"cache_write_tokens":0,
        "requests":1
    });
    let record = serde_json::from_value::<ControlSampleRecord>(value);
    assert!(
        record.is_ok(),
        "v2 complete review must be readable: {record:?}"
    );
    let mut record = record.unwrap();
    assert!(record.evidence_contract_valid("m5-control-2"));
    record.review.as_mut().unwrap().reviewed_commit = "c".repeat(40);
    assert!(!record.evidence_contract_valid("m5-control-2"));
    record.review = None;
    assert!(!record.evidence_contract_valid("m5-control-2"));
}

#[test]
fn rollback_rejects_incompatible_evidence_contract() {
    let record: ControlSampleRecord = serde_json::from_value(sample()).unwrap();
    assert!(!record.evidence_contract_valid("m5-control-2"));
    assert!(!record.evidence_contract_valid("m5-control-unknown"));
}
