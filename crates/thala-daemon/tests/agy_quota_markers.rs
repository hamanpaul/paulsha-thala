#![cfg(feature = "test-support")]

mod common;

use common::discovery::harness_tables;
use common::TestRuntime;
use std::fs;
use thala_daemon::agents::adapter_for;
use thala_domain::agent::{classify_failure, HarnessFailureFacts, HarnessKind};
use thala_domain::job::{FailureClass, Recovery, WaitKind};

#[test]
fn agy_quota_and_throttle_diagnostics_drive_recovery() {
    let table = harness_tables()
        .unwrap()
        .into_iter()
        .find(|t| t.harness == HarnessKind::Agy)
        .unwrap();
    let runtime = TestRuntime::new().unwrap();
    let cases = [
        (r#"{"type":"result","status":"ERROR"}"#, "error: Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 95h35m49s.\nAGY_ERROR: {\"short_error\":\"RESOURCE_EXHAUSTED (code 429): Individual quota reached.\",\"status\":\"RESOURCE_EXHAUSTED\",\"error_code\":429,\"retryable\":true}", FailureClass::WeeklyQuotaExhausted, Recovery::Reassign),
        (r#"{"type":"result","status":"ERROR","error":{"short_error":"RESOURCE_EXHAUSTED (code 429): Individual quota reached.","status":"RESOURCE_EXHAUSTED"}}"#, "", FailureClass::WeeklyQuotaExhausted, Recovery::Reassign),
        (r#"{"type":"result","status":"ERROR","error":{"status":"RESOURCE_EXHAUSTED"}}"#, "", FailureClass::RateLimited, Recovery::Wait(WaitKind::RateLimit)),
        (r#"{"type":"result","status":"ERROR"}"#, "AGY_ERROR: {\"status\":\"RESOURCE_EXHAUSTED\",\"error_code\":429}", FailureClass::RateLimited, Recovery::Wait(WaitKind::RateLimit)),
    ];
    for (stdout, stderr, expected, recovery) in cases {
        let out = runtime.root.path().join("out");
        let err = runtime.root.path().join("err");
        let payload = runtime.root.path().join("payload");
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
