//! WP8-10: Host egress-capture lifecycle (start, stop, status).
//! PATH stub conntrack / tcpdump / sudo; no real root or network inspection.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use thala_domain::trial::EgressHostEventRecord;

fn create_executable(path: &Path, content: &str) {
    fs::write(path, content).unwrap();
    let mut perms = fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).unwrap();
}

fn find_tool(tool: &str) -> Option<PathBuf> {
    for dir in ["/usr/bin", "/bin"] {
        let p = Path::new(dir).join(tool);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

struct StubEnv {
    _root_dir: tempfile::TempDir,
    bin_dir: PathBuf,
    system_bin: PathBuf,
    thala_host_root: PathBuf,
    stub_log: PathBuf,
}

impl StubEnv {
    fn new() -> Self {
        let root_dir = tempfile::tempdir().unwrap();
        let bin_dir = root_dir.path().join("bin");
        let system_bin = root_dir.path().join("system_bin");
        let thala_host_root = root_dir.path().join("thala_host_root");
        let stub_log = root_dir.path().join("stub.log");
        fs::create_dir_all(&bin_dir).unwrap();
        fs::create_dir_all(&system_bin).unwrap();
        fs::create_dir_all(&thala_host_root).unwrap();
        fs::write(&stub_log, "").unwrap();

        // Symlink standard system utilities to system_bin to isolate from host conntrack/tcpdump
        let standard_tools = [
            "bash", "sh", "python3", "python", "date", "cut", "grep", "sed", "find", "touch",
            "chmod", "kill", "sleep", "awk", "mktemp", "rm", "mv", "wc", "head", "tail", "cat",
            "uname", "basename", "dirname", "which", "mkdir", "tr", "env", "setsid",
        ];
        for tool in standard_tools {
            if let Some(path) = find_tool(tool) {
                let _ = std::os::unix::fs::symlink(path, system_bin.join(tool));
            }
        }

        // sudo -n true 是權限檢查；其餘 sudo -n <cmd> 去掉 -n 後執行，並把 argv 寫進 log。
        let sudo_stub = bin_dir.join("sudo");
        create_executable(
            &sudo_stub,
            r#"#!/usr/bin/env bash
if [[ -n "${THALA_EGRESS_STUB_LOG:-}" ]]; then
  printf 'sudo %s\n' "$*" >>"$THALA_EGRESS_STUB_LOG"
fi
if [[ "${1:-}" == "-n" && "${2:-}" == "true" ]]; then
  if [[ "${SUDO_FAIL:-0}" == "1" ]]; then
    exit 1
  fi
  exit 0
fi
if [[ "${1:-}" == "-n" ]]; then
  shift
fi
exec "$@"
"#,
        );

        let conntrack_stub = bin_dir.join("conntrack");
        create_executable(
            &conntrack_stub,
            r#"#!/usr/bin/env bash
if [[ -n "${THALA_EGRESS_STUB_LOG:-}" ]]; then
  printf 'tool %s %s\n' "$0" "$*" >>"$THALA_EGRESS_STUB_LOG"
fi
if [[ "$*" == *"--version"* ]]; then
  echo "conntrack v1.4.8 (conntrack-tools)"
  exit 0
fi
trap 'exit 0' TERM INT
while true; do
  sleep 1
done
"#,
        );

        let tcpdump_stub = bin_dir.join("tcpdump");
        create_executable(
            &tcpdump_stub,
            r#"#!/usr/bin/env bash
if [[ -n "${THALA_EGRESS_STUB_LOG:-}" ]]; then
  printf 'tool %s %s\n' "$0" "$*" >>"$THALA_EGRESS_STUB_LOG"
fi
if [[ "$*" == *"--version"* ]]; then
  echo "tcpdump version 4.99.4"
  exit 0
fi
trap 'exit 0' TERM INT
while true; do
  sleep 1
done
"#,
        );

        Self {
            _root_dir: root_dir,
            bin_dir,
            system_bin,
            thala_host_root,
            stub_log,
        }
    }

    fn argv_log(&self) -> String {
        fs::read_to_string(&self.stub_log).unwrap_or_default()
    }

    fn run_ctl(&self, args: &[&str]) -> std::process::Output {
        self.run_ctl_env(args, &[])
    }

    fn run_ctl_stdin(&self, args: &[&str], stdin_data: &[u8]) -> std::process::Output {
        use std::io::Write;
        let ctl_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container/thala-ctl");
        let new_path = format!("{}:{}", self.bin_dir.display(), self.system_bin.display());

        let mut cmd = Command::new("/bin/bash");
        cmd.arg(&ctl_path)
            .args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .env("PATH", new_path)
            .env("THALA_HOST_ROOT", &self.thala_host_root)
            .env("THALA_EGRESS_STUB_LOG", &self.stub_log);
        let mut child = cmd.spawn().unwrap();
        child.stdin.as_mut().unwrap().write_all(stdin_data).unwrap();
        child.wait_with_output().unwrap()
    }

    fn run_ctl_env(&self, args: &[&str], extra_envs: &[(&str, &str)]) -> std::process::Output {
        let ctl_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container/thala-ctl");
        let new_path = format!("{}:{}", self.bin_dir.display(), self.system_bin.display());

        let mut cmd = Command::new("/bin/bash");
        cmd.arg(&ctl_path)
            .args(args)
            .env("PATH", new_path)
            .env("THALA_HOST_ROOT", &self.thala_host_root)
            .env("THALA_EGRESS_STUB_LOG", &self.stub_log);
        for (k, v) in extra_envs {
            cmd.env(k, v);
        }
        cmd.output().unwrap()
    }
}

impl Drop for StubEnv {
    fn drop(&mut self) {
        let _ = self.run_ctl(&["m5", "egress-capture", "stop"]);
    }
}

fn is_session_id(session: &str) -> bool {
    let Some((stamp, seq)) = session.split_once('-') else {
        return false;
    };
    stamp.len() == 14
        && seq.len() == 4
        && stamp.chars().all(|c| c.is_ascii_digit())
        && seq.chars().all(|c| c.is_ascii_digit())
}

fn argv_has_payload_flag(line: &str) -> bool {
    line.split_whitespace()
        .any(|token| matches!(token, "-w" | "-A" | "-X" | "-xx" | "-XX"))
}

fn assert_capture_argv(log: &str) {
    let lines: Vec<&str> = log.lines().collect();
    assert!(
        lines.iter().any(|line| {
            line.starts_with("sudo -n ")
                && line.contains(" conntrack ")
                && line.contains("-E")
                && line.contains("NEW,DESTROY")
        }),
        "conntrack 必須以 sudo -n -E -e NEW,DESTROY 啟動: {log}"
    );
    assert!(
        lines.iter().any(|line| {
            line.starts_with("sudo -n ")
                && line.contains(" tcpdump ")
                && line.contains("-i docker0")
                && line.contains("0x16")
                && line.contains("0x01")
                && line.contains("tcp port 53")
                && line.contains("udp port 53")
        }),
        "docker0 必須只收 TLS ClientHello 與 TCP/UDP 53: {log}"
    );
    assert!(
        lines.iter().any(|line| {
            line.starts_with("sudo -n ")
                && line.contains(" tcpdump ")
                && line.contains("-i eth0")
                && line.contains("port 53")
        }),
        "必須另開 eth0 port 53: {log}"
    );
    assert!(
        lines
            .iter()
            .all(|line| !line.contains("-i any") && !argv_has_payload_flag(line)),
        "不得使用 -i any 或會把 payload 寫進紀錄的旗標: {log}"
    );
}

#[test]
fn m5_egr_capture_missing_tool_fails_closed_stub() {
    // 1. Missing conntrack -> FAILED, exit code 4
    {
        let env = StubEnv::new();
        fs::remove_file(env.bin_dir.join("conntrack")).unwrap();
        let out = env.run_ctl(&["m5", "egress-capture", "start"]);
        assert_eq!(
            out.status.code(),
            Some(4),
            "missing conntrack must fail with code 4"
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        let combined = format!("{stdout}\n{stderr}");
        assert!(
            combined.contains("FAILED"),
            "output must indicate FAILED: {combined}"
        );
        assert!(
            combined.contains("conntrack") || combined.contains("apt install"),
            "output must mention conntrack or install hint: {combined}"
        );
    }

    // 2. Missing tcpdump -> FAILED, exit code 4
    {
        let env = StubEnv::new();
        fs::remove_file(env.bin_dir.join("tcpdump")).unwrap();
        let out = env.run_ctl(&["m5", "egress-capture", "start"]);
        assert_eq!(
            out.status.code(),
            Some(4),
            "missing tcpdump must fail with code 4"
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        let combined = format!("{stdout}\n{stderr}");
        assert!(
            combined.contains("FAILED"),
            "output must indicate FAILED: {combined}"
        );
        assert!(
            combined.contains("tcpdump") || combined.contains("apt install"),
            "output must mention tcpdump or install hint: {combined}"
        );
    }

    // 3. sudo -n true fails -> FAILED, exit code 4
    {
        let env = StubEnv::new();
        let out = env.run_ctl_env(&["m5", "egress-capture", "start"], &[("SUDO_FAIL", "1")]);
        assert_eq!(
            out.status.code(),
            Some(4),
            "sudo failure must fail with code 4"
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        let combined = format!("{stdout}\n{stderr}");
        assert!(
            combined.contains("FAILED"),
            "output must indicate FAILED: {combined}"
        );
        assert!(
            combined.contains("sudo"),
            "output must mention sudo: {combined}"
        );
        assert!(
            !env.thala_host_root.join("audit/egress/.state").exists(),
            "failed start must not leave a capture session"
        );
    }
}

#[test]
fn m5_egr_capture_lifecycle_start_stop_status_stub() {
    let env = StubEnv::new();

    // 1. Initial status before start: running=false, session=none
    let out = env.run_ctl(&["m5", "egress-capture", "status"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.starts_with("OK"),
        "status stdout must start with OK: {stdout}"
    );
    assert!(
        stdout.contains("running=false"),
        "must report running=false: {stdout}"
    );
    assert!(
        stdout.contains("session=none"),
        "must report session=none: {stdout}"
    );
    assert!(
        stdout.contains("events_last_60s=0"),
        "must report events_last_60s=0: {stdout}"
    );
    assert!(
        stdout.contains("sni_last_60s=0"),
        "must report sni_last_60s=0: {stdout}"
    );

    // 2. Start capture
    let out = env.run_ctl(&["m5", "egress-capture", "start"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.starts_with("OK"),
        "start stdout must start with OK: {stdout}"
    );

    let egress_dir = env.thala_host_root.join("audit/egress");
    let state_file = egress_dir.join(".state");
    assert!(state_file.exists(), ".state must exist after start");

    let state_content = fs::read_to_string(&state_file).unwrap();
    let first_line = state_content.lines().next().unwrap_or("");
    assert!(
        first_line.contains("conntrack") && first_line.contains("tcpdump"),
        "first line of .state must record tool and kernel versions: {first_line}"
    );
    assert!(
        state_content.contains("session="),
        ".state must record session"
    );
    assert!(state_content.contains("pids="), ".state must record pids");

    // Extract session name and verify <session>.jsonl permissions (0600)
    let session = state_content
        .lines()
        .find(|line| line.starts_with("session="))
        .map(|line| line.strip_prefix("session=").unwrap())
        .unwrap();
    assert!(
        is_session_id(session),
        "session 必須是時間戳加序號: {session}"
    );
    assert!(
        first_line.contains("Linux ") || first_line.contains("kernel="),
        "第一行必須含核心版本: {first_line}"
    );
    let pids: Vec<&str> = state_content
        .lines()
        .find(|line| line.starts_with("pids="))
        .and_then(|line| line.strip_prefix("pids="))
        .unwrap()
        .split_whitespace()
        .collect();
    assert_eq!(
        pids.len(),
        3,
        "必須有 conntrack、docker0、eth0 三條擷取: {pids:?}"
    );
    for pid in &pids {
        assert!(Path::new("/proc").join(pid).is_dir(), "pid {pid} 必須在跑");
    }
    assert_capture_argv(&env.argv_log());
    let jsonl_file = egress_dir.join(format!("{session}.jsonl"));
    assert!(jsonl_file.exists(), "{jsonl_file:?} must exist");
    let mode = fs::metadata(&jsonl_file).unwrap().permissions().mode();
    assert_eq!(
        mode & 0o777,
        0o600,
        "jsonl file permissions must be 0600, got {:o}",
        mode & 0o777
    );

    // 3. Second start (idempotent) returns OK and does not spawn another capture.
    let tcpdump_lines = env.argv_log().matches(" tcpdump ").count();
    let out_idem = env.run_ctl(&["m5", "egress-capture", "start"]);
    assert_eq!(out_idem.status.code(), Some(0), "{out_idem:?}");
    let stdout_idem = String::from_utf8_lossy(&out_idem.stdout);
    assert!(
        stdout_idem.starts_with("OK"),
        "idempotent start must return OK: {stdout_idem}"
    );
    assert_eq!(
        env.argv_log().matches(" tcpdump ").count(),
        tcpdump_lines,
        "冪等 start 不得再啟動 tcpdump"
    );
    let state_after = fs::read_to_string(&state_file).unwrap();
    assert!(
        state_after.contains(&format!("pids={}", pids.join(" "))),
        "冪等 start 不得更換 pid: {state_after}"
    );

    // 4. Status while running (simulate some events written to <session>.jsonl)
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;

    let old_ms = now_ms.saturating_sub(120_000);
    let sample_events = format!(
        concat!(
            r#"{{"observed_unix_ms":{},"container_addr":"172.17.0.2:12345","remote_addr":"93.184.216.34:443","proto":"tcp","sni":"example.com","dns_qname":null,"session":"{}"}}"#,
            "\n",
            r#"{{"observed_unix_ms":{},"container_addr":"172.17.0.2:12346","remote_addr":"1.1.1.1:53","proto":"udp","sni":null,"dns_qname":"example.com","session":"{}"}}"#,
            "\n",
            r#"{{"observed_unix_ms":{},"container_addr":"172.17.0.2:9","remote_addr":"203.0.113.5:443","proto":"tcp","sni":"old.example","dns_qname":null,"session":"{}"}}"#,
            "\n"
        ),
        now_ms, session, now_ms, session, old_ms, session
    );
    fs::write(&jsonl_file, sample_events).unwrap();

    let out_status = env.run_ctl(&["m5", "egress-capture", "status"]);
    assert_eq!(out_status.status.code(), Some(0), "{out_status:?}");
    let stdout_status = String::from_utf8_lossy(&out_status.stdout);
    assert!(
        stdout_status.starts_with("OK"),
        "status must return OK: {stdout_status}"
    );
    assert!(
        stdout_status.contains("running=true"),
        "must report running=true: {stdout_status}"
    );
    assert!(
        stdout_status.contains(&format!("session={session}")),
        "must report active session: {stdout_status}"
    );
    assert!(
        stdout_status.contains("events_last_60s=2"),
        "must report 2 events: {stdout_status}"
    );
    assert!(
        stdout_status.contains("sni_last_60s=1"),
        "must report 1 sni: {stdout_status}"
    );

    // 5. Stop capture
    let out_stop = env.run_ctl(&["m5", "egress-capture", "stop"]);
    assert_eq!(out_stop.status.code(), Some(0), "{out_stop:?}");
    let stdout_stop = String::from_utf8_lossy(&out_stop.stdout);
    assert!(
        stdout_stop.starts_with("OK"),
        "stop must return OK: {stdout_stop}"
    );
    assert!(!state_file.exists(), ".state must be removed after stop");
    for pid in &pids {
        assert!(
            !Path::new("/proc").join(pid).exists(),
            "stop 後不得殘留 pid {pid}"
        );
    }

    // 6. Status after stop
    let out_after_stop = env.run_ctl(&["m5", "egress-capture", "status"]);
    assert_eq!(out_after_stop.status.code(), Some(0), "{out_after_stop:?}");
    let stdout_after_stop = String::from_utf8_lossy(&out_after_stop.stdout);
    assert!(
        stdout_after_stop.contains("running=false"),
        "must report running=false: {stdout_after_stop}"
    );

    // 7. Stop again (idempotent)
    let out_stop_idem = env.run_ctl(&["m5", "egress-capture", "stop"]);
    assert_eq!(out_stop_idem.status.code(), Some(0), "{out_stop_idem:?}");
    let stdout_stop_idem = String::from_utf8_lossy(&out_stop_idem.stdout);
    assert!(
        stdout_stop_idem.starts_with("OK"),
        "stop must be idempotent: {stdout_stop_idem}"
    );
}

#[test]
fn m5_egr8_short_connection_and_quic_caught_by_host_capture() {
    let env = StubEnv::new();
    let fixture_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/egress/f_egr8_short_and_quic.txt");
    assert!(
        fixture_path.exists(),
        "fixture must exist: {fixture_path:?}"
    );

    let session = "f-egr8-session-0001";
    let out = env.run_ctl(&[
        "m5",
        "egress-capture",
        "transform",
        "--session",
        session,
        fixture_path.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(0), "transform failed: {out:?}");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = stdout
        .lines()
        .map(|l| l.trim())
        .filter(|l| l.starts_with('{'))
        .collect();
    assert_eq!(
        lines.len(),
        2,
        "必須精確轉出對應的兩筆事件（短 TCP 1 筆 + QUIC UDP 443 1 筆）: {stdout}"
    );

    let allowed_keys: std::collections::BTreeSet<&str> = [
        "observed_unix_ms",
        "container_addr",
        "remote_addr",
        "proto",
        "sni",
        "dns_qname",
        "session",
    ]
    .into_iter()
    .collect();

    let mut records: Vec<EgressHostEventRecord> = Vec::new();
    for line in &lines {
        // 1. 嚴格比對欄位名集合，無額外未知欄位、無 payload
        let val: serde_json::Value = serde_json::from_str(line).expect("must be valid json");
        let obj = val.as_object().expect("must be json object");
        let obj_keys: std::collections::BTreeSet<&str> = obj.keys().map(|k| k.as_str()).collect();
        assert_eq!(
            obj_keys, allowed_keys,
            "JSON 欄位必須嚴格符合 EgressHostEventRecord 規格，不可包含未知欄位或 payload"
        );

        // 2. 以 Rust 側 EgressHostEventRecord 反序列化驗證
        let rec: EgressHostEventRecord =
            serde_json::from_str(line).expect("must deserialize into EgressHostEventRecord");
        records.push(rec);
    }

    // 驗證 TCP 事件：帶 ClientHello 合併的 SNI
    let tcp_rec = records
        .iter()
        .find(|r| r.proto == "tcp")
        .expect("必須有一筆 tcp 事件");
    assert_eq!(tcp_rec.container_addr, "172.17.0.2:45678");
    assert_eq!(tcp_rec.remote_addr, "93.184.216.34:443");
    assert_eq!(tcp_rec.sni, Some("example.com".to_string()));
    assert_eq!(tcp_rec.dns_qname, None);
    assert_eq!(tcp_rec.session, session);
    assert_eq!(tcp_rec.observed_unix_ms, 1729814400010);

    // 驗證 UDP 事件：QUIC 抓不到 SNI，填 null
    let udp_rec = records
        .iter()
        .find(|r| r.proto == "udp")
        .expect("必須有一筆 udp 事件");
    assert_eq!(udp_rec.container_addr, "172.17.0.2:54321");
    assert_eq!(udp_rec.remote_addr, "198.51.100.1:443");
    assert_eq!(udp_rec.sni, None, "QUIC 無法抓取 SNI，必須為 null/None");
    assert_eq!(udp_rec.dns_qname, None);
    assert_eq!(udp_rec.session, session);
    assert_eq!(udp_rec.observed_unix_ms, 1729814400080);
}

#[test]
fn m5_egr_transform_dns_and_no_payload_leaked() {
    let env = StubEnv::new();
    let fixture_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/egress/dns_and_payload_samples.txt");
    assert!(
        fixture_path.exists(),
        "fixture must exist: {fixture_path:?}"
    );

    let session = "dns-session-0002";
    let out = env.run_ctl(&[
        "m5",
        "egress-capture",
        "transform",
        "--session",
        session,
        fixture_path.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(0), "transform failed: {out:?}");

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !stdout.contains("secret-data"),
        "輸出不得包含 payload 或敏感資料"
    );
    assert!(
        !stdout.contains("SECRET_TOKEN"),
        "輸出不得包含 Authorization header 等 payload"
    );
    assert!(
        !stdout.contains("sensitive-payload"),
        "輸出不得包含 HTTP request body payload"
    );

    let lines: Vec<&str> = stdout
        .lines()
        .map(|l| l.trim())
        .filter(|l| l.starts_with('{'))
        .collect();
    let mut dns_qnames = Vec::new();
    for line in &lines {
        let rec: EgressHostEventRecord =
            serde_json::from_str(line).expect("must deserialize into EgressHostEventRecord");
        if let Some(qname) = rec.dns_qname {
            dns_qnames.push(qname);
        }
    }
    assert!(
        dns_qnames.contains(&"example.com".to_string()),
        "DNS 查詢 example.com 必須被轉出"
    );
    assert!(
        dns_qnames.contains(&"api.typesafe.ai".to_string()),
        "DNS 查詢 api.typesafe.ai 必須被轉出"
    );
}

#[test]
fn m5_egr_transform_destroy_only_and_multiline_clienthello_stub() {
    let env = StubEnv::new();

    // 測試：
    // 1. 只有 DESTROY 的短連線（NEW 丟失，DESTROY 補短連線）
    // 2. 多行 ClientHello（第一行 IP 標頭，第二行 Server Name: multiline.example）
    // 3. IPv6 DNS 查詢
    // 4. 通過 stdin 輸入
    let sample_input = r#"[1729814400.200000] [DESTROY] tcp 6 src=172.17.0.2 dst=203.0.113.10 sport=41111 dport=443 packets=2 bytes=200 src=203.0.113.10 dst=172.17.0.2 sport=443 dport=41111
[1729814400.300000] IP 172.17.0.2.42222 > 93.184.216.34.443: Flags [P.], seq 1:500, ack 1, win 502, length 500
    Client Hello, length 500, Server Name: multiline.example
[1729814400.310000] [NEW] tcp 6 120 SYN_SENT src=172.17.0.2 dst=93.184.216.34 sport=42222 dport=443 [UNREPLIED] src=93.184.216.34 dst=172.17.0.2 sport=443 dport=42222
[1729814400.400000] IP6 2001:db8::2.53125 > 2001:4860:4860::8888.53: 123+ A? ipv6.example. (28)
"#;

    let session = "destroy-session-0003";
    let out = env.run_ctl_stdin(
        &[
            "m5",
            "egress-capture",
            "transform",
            "--session",
            session,
            "-",
        ],
        sample_input.as_bytes(),
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdin transform failed: {out:?}"
    );

    let stdout = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = stdout
        .lines()
        .map(|l| l.trim())
        .filter(|l| l.starts_with('{'))
        .collect();
    assert_eq!(
        lines.len(),
        3,
        "應有 3 筆事件（DESTROY 補短連線、多行 ClientHello TCP、IPv6 DNS）: {stdout}"
    );

    let mut records: Vec<EgressHostEventRecord> = Vec::new();
    for line in &lines {
        let rec: EgressHostEventRecord = serde_json::from_str(line).expect("must parse");
        records.push(rec);
    }

    // 1. 只有 DESTROY 的短連線
    let destroy_rec = records
        .iter()
        .find(|r| r.container_addr == "172.17.0.2:41111")
        .expect("DESTROY 補短連線必須轉出");
    assert_eq!(destroy_rec.remote_addr, "203.0.113.10:443");
    assert_eq!(destroy_rec.proto, "tcp");
    assert_eq!(destroy_rec.sni, None);

    // 2. 多行 ClientHello 合併
    let multiline_rec = records
        .iter()
        .find(|r| r.container_addr == "172.17.0.2:42222")
        .expect("多行 ClientHello 連線必須轉出");
    assert_eq!(multiline_rec.sni, Some("multiline.example".to_string()));
    assert_eq!(multiline_rec.proto, "tcp");

    // 3. IPv6 DNS 查詢
    let ipv6_rec = records
        .iter()
        .find(|r| r.dns_qname.as_deref() == Some("ipv6.example"))
        .expect("IPv6 DNS 查詢必須轉出");
    assert_eq!(ipv6_rec.container_addr, "[2001:db8::2]:53125");
    assert_eq!(ipv6_rec.remote_addr, "[2001:4860:4860::8888]:53");
}
