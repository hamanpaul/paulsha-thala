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
    // #91 的原文有省略號；其他案例為合成資料。
    // #88 原文的省略號與未保存欄位保持原樣。
    let stderr_real = "error: Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 95h35m49s.\nAGY_ERROR: {\"short_error\":\"RESOURCE_EXHAUSTED (code 429): Individual quota reached. …\",\"status\":\"RESOURCE_EXHAUSTED\",\"error_code\":429,…,\"retryable\":true,…}";
    let real_event =
        r#"{"event":"result","result":{"status":"ERROR","error":"Individual quota reached…"}}"#;
    let cases = [
        (
            real_event,
            stderr_real,
            FailureClass::WeeklyQuotaExhausted,
            Recovery::Reassign,
        ),
        (
            r#"{"event":"result","result":{"status":"ERROR","error":"Individual quota reached…"}}"#,
            "",
            FailureClass::WeeklyQuotaExhausted,
            Recovery::Reassign,
        ),
        (
            r#"{"event":"result","result":{"status":"ERROR","error":"RESOURCE_EXHAUSTED (code 429)"}}"#,
            "",
            FailureClass::RateLimited,
            Recovery::Wait(WaitKind::RateLimit),
        ),
        (
            r#"{"event":"result","result":{"status":"ERROR"}}"#,
            "AGY_ERROR: {\"status\":\"RESOURCE_EXHAUSTED\",\"error_code\":429}",
            FailureClass::RateLimited,
            Recovery::Wait(WaitKind::RateLimit),
        ),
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
        if stderr == stderr_real {
            assert_eq!(result.quota_windows.len(), 1);
            let window = &result.quota_windows[0];
            assert_eq!(
                window.window,
                thala_domain::resource::QuotaWindowKind::Weekly
            );
            assert_eq!(window.used_pct, Some(100));
            assert_eq!(
                window.source,
                thala_domain::resource::QuotaSourceKind::RealJobEvent
            );
            assert_eq!(
                window.resets_at_unix.unwrap() - window.observed_unix,
                344149
            );
        } else {
            assert!(result.quota_windows.is_empty());
        }
        let class = classify_failure(&HarnessFailureFacts {
            exit_code: Some(3),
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
            r#"{"event":"result","result":{"status":"ERROR","error":"PERMISSION_DENIED (code 403)"}}"#,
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

#[test]
fn agy_ignores_non_error_events() {
    let table =
        load_harness_command_table(concat!(env!("CARGO_MANIFEST_DIR"), "/harness/agy.json"))
            .unwrap();
    let root = tempfile::tempdir().unwrap();
    // 以下事件皆為合成資料。
    for event in [
        r#"{"event":"result","result":{"status":"SUCCESS","response":"Individual quota reached","error":"Individual quota reached"}}"#,
        r#"{"event":"step_update","step_update":{"error":"Individual quota reached"}}"#,
        r#"{"type":"result","status":"ERROR","error":"Individual quota reached"}"#,
    ] {
        let out = root.path().join("out");
        let err = root.path().join("err");
        fs::write(&out, event).unwrap();
        fs::write(&err, "").unwrap();
        let facts = adapter_for(HarnessKind::Agy, false, &table)
            .unwrap()
            .collect(out.to_str().unwrap(), err.to_str().unwrap(), "missing");
        assert!(facts.failure_markers.is_empty(), "{event}");
    }
}
