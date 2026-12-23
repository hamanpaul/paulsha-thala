use std::fs;
use thala_daemon::agents::{adapter_for, load_harness_command_table};
use thala_domain::agent::{classify_failure, HarnessFailureFacts, HarnessKind};
use thala_domain::job::{FailureClass, Recovery, WaitKind};

#[test]
fn agy_quota_and_throttle_diagnostics_drive_recovery() {
    let table =
        load_harness_command_table(concat!(env!("CARGO_MANIFEST_DIR"), "/harness/agy.json"))
            .unwrap();
    let root = tempfile::tempdir().unwrap();
    let cases = [
        (r#"{"type":"result","status":"ERROR"}"#, "error: Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 95h35m49s.\nAGY_ERROR: {\"short_error\":\"RESOURCE_EXHAUSTED (code 429): Individual quota reached.\",\"status\":\"RESOURCE_EXHAUSTED\",\"error_code\":429,\"retryable\":true}", FailureClass::WeeklyQuotaExhausted, Recovery::Reassign),
        (r#"{"type":"result","status":"ERROR","error":{"short_error":"RESOURCE_EXHAUSTED (code 429): Individual quota reached.","status":"RESOURCE_EXHAUSTED"}}"#, "", FailureClass::WeeklyQuotaExhausted, Recovery::Reassign),
        (r#"{"type":"result","status":"ERROR","error":{"status":"RESOURCE_EXHAUSTED"}}"#, "", FailureClass::RateLimited, Recovery::Wait(WaitKind::RateLimit)),
        (r#"{"type":"result","status":"ERROR"}"#, "AGY_ERROR: {\"status\":\"RESOURCE_EXHAUSTED\",\"error_code\":429}", FailureClass::RateLimited, Recovery::Wait(WaitKind::RateLimit)),
    ];
    for (stdout, stderr, expected, recovery) in cases {
        let out = root.path().join("out");
        let err = root.path().join("err");
        let payload = root.path().join("payload");
        fs::write(&out, stdout).unwrap();
        fs::write(&err, stderr).unwrap();
        fs::write(&payload, "{}").unwrap();
        let result = adapter_for(HarnessKind::Agy, false, &table)
            .unwrap()
            .collect(
                out.to_str().unwrap(),
                err.to_str().unwrap(),
                payload.to_str().unwrap(),
            );
        let class = classify_failure(&HarnessFailureFacts {
            exit_code: Some(1),
            timed_out: false,
            killed_without_terminal: false,
            markers: result.failure_markers,
        });
        assert_eq!(class, Some(expected));
        assert_eq!(class.unwrap().recovery(), recovery);
    }
}

#[test]
fn agy_login_required_markers_exclude_permission_errors() {
    let table =
        load_harness_command_table(concat!(env!("CARGO_MANIFEST_DIR"), "/harness/agy.json"))
            .unwrap();
    let root = tempfile::tempdir().unwrap();
    for (stdout, stderr, exit, expected) in [
        ("", "HTTP 403", 1, Some(FailureClass::Unknown)),
        (
            "",
            "AGY_ERROR: {\"status\":\"PERMISSION_DENIED\",\"error_code\":403}",
            1,
            Some(FailureClass::Unknown),
        ),
        (
            r#"{"type":"result","status":"ERROR","error":{"status":"PERMISSION_DENIED","error_code":403}}"#,
            "",
            1,
            Some(FailureClass::Unknown),
        ),
        ("", "HTTP 403", 0, None),
        (
            "",
            "Error: authentication required. Run 'agy' to log in, then retry.",
            1,
            Some(FailureClass::Auth),
        ),
    ] {
        let out = root.path().join("out");
        let err = root.path().join("err");
        let payload = root.path().join("payload");
        fs::write(&out, stdout).unwrap();
        fs::write(&err, stderr).unwrap();
        fs::write(&payload, "{}").unwrap();
        let result = adapter_for(HarnessKind::Agy, false, &table)
            .unwrap()
            .collect(
                out.to_str().unwrap(),
                err.to_str().unwrap(),
                payload.to_str().unwrap(),
            );
        assert_eq!(
            classify_failure(&HarnessFailureFacts {
                exit_code: Some(exit),
                timed_out: false,
                killed_without_terminal: false,
                markers: result.failure_markers
            }),
            expected
        );
    }
}
