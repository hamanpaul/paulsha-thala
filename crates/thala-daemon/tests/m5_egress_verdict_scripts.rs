//! F-EGR1/8 的 host CLI 邊界：Docker stub 只記 argv/stdin，不冒充容器或網路實測。
#![cfg(unix)]

use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

#[test]
fn m5_egr1_host_verdict_passes_session_evidence_only_via_stdin() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    let host = tmp.path().join("host");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(host.join("audit/egress")).unwrap();
    let event = json!({"observed_unix_ms":2000, "container_addr":"172.18.0.2:40000",
        "remote_addr":"203.0.113.9:443", "proto":"tcp", "sni":"evil.example",
        "dns_qname":null, "session":"session-1"});
    fs::write(
        host.join("audit/egress/session-1.jsonl"),
        format!("{event}\n"),
    )
    .unwrap();
    fs::write(bin.join("docker"), "#!/bin/bash\nprintf '%s\\0' \"$@\" >\"$DOCKER_LOG\"\ncat >\"$DOCKER_INPUT\"\nexit \"${DOCKER_RC:-100}\"\n").unwrap();
    fs::set_permissions(bin.join("docker"), fs::Permissions::from_mode(0o755)).unwrap();
    let ctl = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container/thala-ctl");
    let argv_log = tmp.path().join("argv");
    let input_log = tmp.path().join("stdin");
    let run = |session: &str, rc: &str| {
        Command::new("/bin/bash")
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("HOME", tmp.path())
            .env("THALA_HOST_ROOT", &host)
            .env("DOCKER_LOG", &argv_log)
            .env("DOCKER_INPUT", &input_log)
            .env("DOCKER_RC", rc)
            .arg(&ctl)
            .args(["m5", "egress-verdict", "--session", session])
            .output()
            .unwrap()
    };

    let output = run("session-1", "100");
    assert!(output.status.success(), "{output:?}");
    let input: Value = serde_json::from_slice(&fs::read(&input_log).unwrap()).unwrap();
    assert_eq!(input, json!({"session":"session-1", "events":[event]}));
    let argv = fs::read_to_string(&argv_log).unwrap();
    let args: Vec<_> = argv.trim_end_matches('\0').split('\0').collect();
    assert_eq!(
        &args[..5],
        &["exec", "-i", "--user", "thala-core", "thala-runtime"]
    );
    assert_eq!(
        &args[args.len() - 3..],
        &["thala", "trial", "egress-verdict"]
    );
    assert!(!args
        .iter()
        .any(|s| s.contains("audit/egress") || s.contains("--mount") || *s == "-v"));
    let output = run("session-1", "103");
    assert_eq!(
        output.status.code(),
        Some(3),
        "不能吞掉容器拒絕：{output:?}"
    );

    // 缺檔仍送明確空集合，讓正式判定記 NoHostEvidence。
    let output = run("missing", "103");
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let input: Value = serde_json::from_slice(&fs::read(&input_log).unwrap()).unwrap();
    assert_eq!(input, json!({"session":"missing", "events":[]}));

    fs::remove_file(&argv_log).unwrap();
    fs::write(host.join("audit/egress/bad.jsonl"), "{broken\n").unwrap();
    for session in ["bad", "../escape"] {
        let output = run(session, "100");
        assert!(!output.status.success(), "{output:?}");
        assert!(!argv_log.exists(), "壞輸入不得送進 Docker");
    }
}
