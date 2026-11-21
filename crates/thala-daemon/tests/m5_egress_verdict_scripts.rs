//! F-EGR1/8 的 host CLI 邊界：Docker stub 只記 argv/stdin，不冒充容器或網路實測。
#![cfg(unix)]

#[path = "support/capture.rs"]
mod capture;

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
    // 完整、已停止的 host session 仍保留兩條管線的空 stderr。
    for source in ["conntrack", "docker0"] {
        fs::write(
            host.join(format!("audit/egress/session-1.jsonl.{source}.stderr")),
            "",
        )
        .unwrap();
    }
    let integrity = capture::seal(&host.join("audit/egress/session-1.jsonl"), [1000, 4000]);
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
    assert_eq!(
        input,
        json!({"session":"session-1", "events":[event], "integrity":integrity})
    );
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
    assert_eq!(
        input,
        json!({"session":"missing", "events":[], "integrity":null})
    );

    fs::remove_file(&argv_log).unwrap();
    fs::write(host.join("audit/egress/bad.jsonl"), "{broken\n").unwrap();
    for session in ["bad", "../escape"] {
        let output = run(session, "100");
        assert!(!output.status.success(), "{output:?}");
        // WP5 併入後，失敗路徑會以 `thala ops receipt` 記錄 host 操作；壞輸入本身仍不得送進 egress-verdict。
        let argv = fs::read_to_string(&argv_log).unwrap_or_default();
        assert!(!argv.contains("egress-verdict"), "壞輸入不得送進 Docker");
        let _ = fs::remove_file(&argv_log);
    }
}

// F-EGR8 / finding #9：部分證據不能因另一來源仍有事件而送成可判 Clean 的集合。
// 只 stub Docker 邊界；執行正式 host script，並以正式 domain 函式確認 NoHostEvidence。
#[test]
fn m5_egr8_host_verdict_rejects_incomplete_capture_session() {
    use std::collections::BTreeSet;
    use thala_domain::ids::JobId;
    use thala_domain::job::JobRef;
    use thala_domain::trial::{egress_verdict, EgressSampleRecord, EgressVerdict};

    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    let host = tmp.path().join("host");
    let dir = host.join("audit/egress");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&dir).unwrap();
    let input_log = tmp.path().join("stdin");
    fs::write(
        bin.join("docker"),
        "#!/bin/bash\nif [[ \"${1:-}\" == inspect ]]; then if [[ \"$*\" == *GlobalIPv6Address* ]]; then :; elif [[ \"$*\" == *State.Running* ]]; then echo true; elif [[ \"$*\" == *Id* ]]; then echo fixture-container; else echo 172.18.0.2; fi; exit 0; fi\ncat >\"$DOCKER_INPUT\"\nexit 103\n",
    )
    .unwrap();
    fs::set_permissions(bin.join("docker"), fs::Permissions::from_mode(0o755)).unwrap();
    let ctl = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container/thala-ctl");
    let parent = fs::read_to_string("/proc/self/status").unwrap();
    let parent = parent
        .lines()
        .find_map(|s| s.strip_prefix("PPid:"))
        .unwrap()
        .trim();
    let live = format!("{} {parent}", std::process::id());
    let event = json!({"observed_unix_ms":2000, "container_addr":"172.18.0.2:40000",
        "remote_addr":"203.0.113.9:443", "proto":"tcp", "sni":"allowed.example",
        "dns_qname":null, "session":"session-1"});
    let jsonl = dir.join("session-1.jsonl");
    fs::write(&jsonl, format!("{event}\n")).unwrap();
    let job = JobRef {
        job: JobId::from("job"),
        attempt: 1,
    };
    let samples = [EgressSampleRecord {
        job: Some(job.clone()),
        proto: "tcp".into(),
        socket_state: "01".into(),
        observed_unix_ms: 2000,
        remote_addr: "203.0.113.9:443".into(),
        uid: Some(23100),
        local_addr: Some("172.18.0.2:40000".into()),
    }];

    for case in [
        "healthy-active",
        "healthy-stopped",
        "dead-conntrack",
        "dead-docker0",
        "stderr-conntrack",
        "stderr-docker0",
        "missing-stderr-conntrack",
        "missing-stderr-docker0",
        "missing-pid",
    ] {
        let mut integrity = capture::seal(&jsonl, [1000, 4_000_000_000_000]);
        integrity["boot_id"] = json!(fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .unwrap()
            .trim());
        integrity["processes"] = json!([std::process::id(), parent.parse::<u32>().unwrap()]
            .into_iter()
            .map(|pid| {
                let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
                let start = stat
                    .rsplit_once(") ")
                    .unwrap()
                    .1
                    .split_whitespace()
                    .nth(19)
                    .unwrap()
                    .to_owned();
                json!([pid, start])
            })
            .collect::<Vec<_>>());
        if case != "healthy-stopped" {
            integrity["ended_unix_ms"] = Value::Null;
        }
        fs::write(
            format!("{}.integrity.json", jsonl.display()),
            integrity.to_string(),
        )
        .unwrap();
        for source in ["conntrack", "docker0"] {
            let path = dir.join(format!("session-1.jsonl.{source}.stderr"));
            fs::write(&path, "").unwrap();
            if case == format!("stderr-{source}") {
                fs::write(&path, "capture failed\n").unwrap();
            }
            if case == format!("missing-stderr-{source}") {
                fs::remove_file(&path).unwrap();
            }
        }
        let pids = match case {
            "dead-conntrack" => format!("2147483647 {parent}"),
            "dead-docker0" => format!("{} 2147483647", std::process::id()),
            "missing-pid" => std::process::id().to_string(),
            _ => live.clone(),
        };
        fs::write(
            dir.join(".state"),
            format!("session=session-1\npids={pids}\n"),
        )
        .unwrap();
        if case == "healthy-stopped" {
            fs::remove_file(dir.join(".state")).unwrap();
        }
        let output = Command::new("/bin/bash")
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("HOME", tmp.path())
            .env("THALA_HOST_ROOT", &host)
            .env("DOCKER_INPUT", &input_log)
            .arg(&ctl)
            .args(["m5", "egress-verdict", "--session", "session-1"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(3), "{case}: {output:?}");
        let input: Value = serde_json::from_slice(&fs::read(&input_log).unwrap()).unwrap();
        let events: Vec<thala_domain::trial::EgressHostEventRecord> =
            serde_json::from_value(input["events"].clone()).unwrap();
        let verdict = egress_verdict(
            &job,
            (1000, 3000),
            &samples,
            &events,
            &BTreeSet::from(["allowed.example".into()]),
            &BTreeSet::new(),
            &[],
            &BTreeSet::new(),
        );
        let expected = if case.starts_with("healthy-") {
            EgressVerdict::Clean
        } else {
            EgressVerdict::NoHostEvidence
        };
        assert_eq!(
            verdict, expected,
            "{case}: partial evidence must never become Clean"
        );
        assert_eq!(
            fs::read_to_string(&jsonl).unwrap(),
            format!("{event}\n"),
            "raw evidence must be retained"
        );
    }
}
