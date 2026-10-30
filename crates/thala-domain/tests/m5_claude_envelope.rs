use serde_json::json;
use thala_domain::digest::Digest;
use thala_domain::trial::TrialEnvelopeRecord;

#[test]
fn m5_env7_claude_conversion_freeze_field_roundtrips_without_changing_legacy_bytes() {
    let legacy = json!({
        "per_harness": [], "per_claim_job_max": 24, "warn_basis_points": 8000,
        "suspend_basis_points": 10000, "max_consecutive_429": 6,
        "cooldown_secs": 300, "throttle_suspend_secs": 7200
    });
    let envelope: TrialEnvelopeRecord = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(serde_json::to_value(&envelope).unwrap(), legacy);
    let mut calibrated = legacy.clone();
    calibrated["claude_kilo_tokens_per_basis_point"] = json!([
        [{"harness": "claude", "model": "haiku"}, 4],
        [{"harness": "claude", "model": "sonnet"}, 2]
    ]);
    let envelope: TrialEnvelopeRecord =
        serde_json::from_value(calibrated.clone()).expect("非空的每模型換算必須可以寫入凍結 JSON");
    assert_eq!(serde_json::to_value(&envelope).unwrap(), calibrated);
    let mut reversed = calibrated.clone();
    reversed["claude_kilo_tokens_per_basis_point"]
        .as_array_mut()
        .unwrap()
        .reverse();
    let reordered: TrialEnvelopeRecord = serde_json::from_value(reversed).unwrap();
    assert_eq!(
        serde_json::to_value(reordered).unwrap(),
        calibrated,
        "凍結欄位依模型排序"
    );

    // 凍結以 canonical JSON 算 digest；校準值必須參與雜湊。
    let calibrated_digest = Digest::of(&envelope);
    calibrated["claude_kilo_tokens_per_basis_point"][0][1] = json!(5);
    let changed: TrialEnvelopeRecord = serde_json::from_value(calibrated).unwrap();
    assert_ne!(calibrated_digest, Digest::of(&changed));
}

#[test]
fn m5_env7_claude_conversion_rejects_duplicate_model_calibration() {
    let duplicate = json!({
        "per_harness": [], "per_claim_job_max": 24, "warn_basis_points": 8000,
        "suspend_basis_points": 10000, "max_consecutive_429": 6,
        "cooldown_secs": 300, "throttle_suspend_secs": 7200,
        "claude_kilo_tokens_per_basis_point": [
            [{"harness": "claude", "model": "haiku"}, 4],
            [{"harness": "claude", "model": "haiku"}, 2]
        ]
    });
    assert!(serde_json::from_value::<TrialEnvelopeRecord>(duplicate).is_err());
}
