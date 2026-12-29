use thala_daemon::trial_sampler::load_host_events_checked;

#[test]
fn nonempty_partial_capture_cannot_finalize() {
    let dir = tempfile::tempdir().unwrap();
    let event = serde_json::json!({"observed_unix_ms":1100,"container_addr":"172.17.0.2:1234","remote_addr":"1.1.1.1:443","proto":"tcp","sni":null,"dns_qname":null,"session":"s1"});
    std::fs::write(dir.path().join("s1.jsonl"), format!("{event}\n")).unwrap();
    assert!(load_host_events_checked(dir.path(), [1000, 2000]).is_err());
}

#[test]
fn all_egress_entries_share_integrity_check() {
    use sha2::{Digest as _, Sha256};
    use thala_daemon::trial_sampler::CaptureIntegrityRecord;
    let dir = tempfile::tempdir().unwrap();
    let bytes = b"";
    std::fs::write(dir.path().join("s1.jsonl"), bytes).unwrap();
    for source in ["conntrack", "docker0"] {
        std::fs::write(dir.path().join(format!("s1.jsonl.{source}.stderr")), b"").unwrap();
    }
    let mut receipt = serde_json::json!({
        "version":1,"session":"s1","boot_id":"boot","container_id":"id","container_ip":"172.17.0.2",
        "processes":[[100,"1000"]],"started_unix_ms":1000,"checked_unix_ms":2000,
        "ended_unix_ms":2000,"invalid":[],"events_digest":thala_domain::digest::Digest::of(&Vec::<serde_json::Value>::new()),
        "events_sha256":format!("{:x}",Sha256::digest(bytes))
    });
    let path = dir.path().join("s1.jsonl.integrity.json");
    std::fs::write(&path, receipt.to_string()).unwrap();
    let parsed: CaptureIntegrityRecord = serde_json::from_value(receipt.clone()).unwrap();
    assert!(parsed.covers([1000, 2000], false));
    assert!(load_host_events_checked(dir.path(), [1000, 2000]).is_ok());
    let event = serde_json::from_value(serde_json::json!({"observed_unix_ms":1100,"container_addr":"172.17.0.2:1234","remote_addr":"1.1.1.1:443","proto":"tcp","sni":null,"dns_qname":null,"session":"s1"})).unwrap();
    assert!(
        !parsed.valid_events(&[event], [1000, 2000], false),
        "stdin event replacement must fail digest validation"
    );
    std::fs::write(dir.path().join("s1.jsonl"), b" \n").unwrap();
    assert!(
        load_host_events_checked(dir.path(), [1000, 2000]).is_err(),
        "sealed raw bytes cannot change"
    );
    std::fs::write(dir.path().join("s1.jsonl"), bytes).unwrap();
    assert!(load_host_events_checked(dir.path(), [999, 2000]).is_err());
    assert!(load_host_events_checked(dir.path(), [1000, 2001]).is_err());
    receipt["invalid"] = serde_json::json!(["packets dropped"]);
    std::fs::write(&path, receipt.to_string()).unwrap();
    let parsed: CaptureIntegrityRecord = serde_json::from_value(receipt).unwrap();
    assert!(!parsed.covers([1000, 2000], false));
    assert!(load_host_events_checked(dir.path(), [1000, 2000]).is_err());
}

#[path = "support/capture.rs"]
mod capture;

#[test]
fn checked_event_lines_preserve_raw_bytes_and_each_session_digest() {
    use std::fs;
    use thala_daemon::trial_sampler::load_host_events;

    let dir = tempfile::tempdir().unwrap();
    let window = [1000, 2000];
    for session in ["s1", "s2"] {
        let path = dir.path().join(format!("{session}.jsonl"));
        let event = serde_json::json!({
            "observed_unix_ms": 1100, "container_addr": "172.17.0.2:1000",
            "remote_addr": "203.0.113.1:443", "proto": "tcp", "session": session,
            "sni": "長".repeat(8193), "dns_qname": null,
        });
        fs::write(&path, format!(" \r\n{event}\r\n\t\n{event}")).unwrap();
        capture::seal(&path, window);
    }
    let events = load_host_events_checked(dir.path(), window).unwrap();
    assert_eq!(events, load_host_events(dir.path()).unwrap());
    assert_eq!(events.len(), 4);
    assert_eq!(events[2].session, "s2");

    let path = dir.path().join("s1.jsonl");
    let mut raw = fs::read(&path).unwrap();
    raw.push(b'\n');
    fs::write(&path, &raw).unwrap();
    // JSON 相同，檔案摘要不同。
    assert_eq!(events, load_host_events(dir.path()).unwrap());
    assert!(load_host_events_checked(dir.path(), window).is_err());
    let mut receipt = capture::seal(&path, window);
    assert_eq!(
        events,
        load_host_events_checked(dir.path(), window).unwrap()
    );
    // 檔案摘要相同，事件摘要不同。
    receipt["events_digest"] = serde_json::json!("0".repeat(64));
    fs::write(
        dir.path().join("s1.jsonl.integrity.json"),
        receipt.to_string(),
    )
    .unwrap();
    assert!(load_host_events_checked(dir.path(), window).is_err());
    // 即使原始摘要符合，仍不可略過無法解析的列。
    for invalid in [b"\xff\n".as_slice(), b"{\n"] {
        let mut damaged = raw.clone();
        damaged.extend_from_slice(invalid);
        fs::write(&path, &damaged).unwrap();
        let receipt = capture::receipt("s1", &serde_json::json!(&events[..2]), &damaged, window);
        fs::write(
            dir.path().join("s1.jsonl.integrity.json"),
            receipt.to_string(),
        )
        .unwrap();
        assert!(load_host_events_checked(dir.path(), window).is_err());
    }
}
