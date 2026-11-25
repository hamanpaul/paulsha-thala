//! WP8-10: Host egress-capture lifecycle (start, stop, status).
//! PATH stub capture tools / sudo; root acceptance is explicitly opt-in for WP18.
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

fn wait_for(condition: impl Fn() -> bool, timeout: std::time::Duration, label: &str) {
    let deadline = std::time::Instant::now() + timeout;
    while !condition() {
        assert!(
            std::time::Instant::now() < deadline,
            "{label}: condition did not become true before timeout"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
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

        // Isolate capture tools from the host PATH.
        let standard_tools = [
            "bash", "sh", "python3", "python", "date", "cut", "grep", "sed", "find", "touch",
            "chmod", "kill", "sleep", "awk", "mktemp", "rm", "mv", "wc", "head", "tail", "cat",
            "uname", "basename", "dirname", "which", "mkdir", "tr", "env", "setsid", "flock",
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

        // 目標容器解析：位址與執行狀態可由環境覆寫做反例。
        create_executable(
            &bin_dir.join("docker"),
            r#"#!/usr/bin/env bash
if [[ -n "${THALA_EGRESS_STUB_LOG:-}" ]]; then
  printf 'docker %s\n' "$*" >>"$THALA_EGRESS_STUB_LOG"
fi
if [[ "$*" == *"{{.Id}}"* ]]; then
  echo fixture-container-id
  exit 0
fi
if [[ "$*" == *"State.Running"* ]]; then
  echo "${THALA_EGRESS_STUB_RUNNING:-true}"
  exit 0
fi
if [[ "$*" == *"GlobalIPv6Address"* ]]; then
  [[ "${THALA_EGRESS_STUB_IPV6_INSPECT_FAIL:-0}" != 1 ]] || exit 1
  echo "${THALA_EGRESS_STUB_IPV6_ADDR:-}"
  exit 0
fi
if [[ "$*" == *'"bridge"'* ]]; then
  echo "${THALA_EGRESS_STUB_CONTAINER_ADDR-172.17.0.2}"
  exit 0
fi
if [[ "${1:-}" == exec && -n "${THALA_EGRESS_STUB_INPUT:-}" ]]; then
  cat >"$THALA_EGRESS_STUB_INPUT"
  if [[ -n "${THALA_EGRESS_STUB_EXEC_OUTPUT:-}" ]]; then
    printf '%s\n' "$THALA_EGRESS_STUB_EXEC_OUTPUT"
    exit "${THALA_EGRESS_STUB_EXEC_STATUS:-0}"
  fi
  exit 103
fi
exit 1
"#,
        );

        // net.core.rmem_default 的讀寫替身：值存在檔案裡，寫入可由環境注入失敗。
        create_executable(
            &bin_dir.join("sysctl"),
            r#"#!/usr/bin/env bash
printf 'tool %s %s\n' "$0" "$*" >>"$THALA_EGRESS_STUB_LOG"
state="$(dirname "$0")/../sysctl-rmem-default"
[[ -f "$state" ]] || echo "${THALA_EGRESS_STUB_RMEM_DEFAULT:-212992}" >"$state"
case "$*" in
  "-n net.core.rmem_default") cat "$state" ;;
  "-q -w net.core.rmem_default="*)
    [[ "${THALA_EGRESS_STUB_SYSCTL_FAIL:-0}" != 1 ]] || exit 1
    echo "${3#net.core.rmem_default=}" >"$state" ;;
  *) exit 2 ;;
esac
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
if [[ -n "${THALA_EGRESS_STUB_CONNTRACK_STDERR:-}" ]]; then
  printf '%s\n' "$THALA_EGRESS_STUB_CONNTRACK_STDERR" >&2
fi
exec python3 -c 'import os, signal, socket, time
_netlink = []
if os.environ.get("THALA_EGRESS_STUB_CONNTRACK_NO_NETLINK") != "1":
    for _ in range(2):
        _sock = socket.socket(socket.AF_NETLINK, socket.SOCK_RAW, 12)
        _sock.bind((0, 0))
        _netlink.append(_sock)
def stop(*_):
    line = os.environ.get("THALA_EGRESS_STUB_CONNTRACK_STOP_LINE", "conntrack v1.4.8 (conntrack-tools): 4 flow events have been shown.")
    os.write(2, (line + "\n").encode())
    raise SystemExit(0)
signal.signal(signal.SIGTERM, stop)
signal.signal(signal.SIGINT, stop)
while True: time.sleep(1)'
"#,
        );

        create_executable(
            &bin_dir.join("tshark"),
            r#"#!/usr/bin/env bash
printf 'tool %s %s\n' "$0" "$*" >>"$THALA_EGRESS_STUB_LOG"
if [[ "$*" == *"--version"* ]]; then
  echo "TShark (Wireshark) 4.2.0"
  exit 0
fi
if [[ -n "${THALA_EGRESS_STUB_TSHARK_STDERR_HEX:-}" ]]; then
  python3 -c 'import os,sys; sys.stderr.buffer.write(bytes.fromhex(os.environ["THALA_EGRESS_STUB_TSHARK_STDERR_HEX"]) + b"\n")'
elif [[ -n "${THALA_EGRESS_STUB_TSHARK_STDERR_PREFIX:-}" ]]; then
  printf '%s' "$THALA_EGRESS_STUB_TSHARK_STDERR_PREFIX" >&2
  sleep "${THALA_EGRESS_STUB_TSHARK_STDERR_DELAY:-0.2}"
  printf '%s\n' "${THALA_EGRESS_STUB_TSHARK_STDERR_SUFFIX:-}" >&2
elif [[ -n "${THALA_EGRESS_STUB_TSHARK_STDERR:-}" ]]; then
  if [[ "${THALA_EGRESS_STUB_TSHARK_STDERR_NO_NEWLINE:-0}" == 1 ]]; then
    printf '%s' "$THALA_EGRESS_STUB_TSHARK_STDERR" >&2
  else
    printf '%s\n' "$THALA_EGRESS_STUB_TSHARK_STDERR" >&2
  fi
fi
exec python3 -c 'import signal, time
def stop(*_): raise SystemExit(0)
signal.signal(signal.SIGTERM, stop)
signal.signal(signal.SIGINT, stop)
while True: time.sleep(1)'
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
            .env("HOME", self._root_dir.path())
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
            .env("HOME", self._root_dir.path())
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

fn capture_complete_after_stop(env: &StubEnv, session: &str) -> bool {
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../scripts/container/thala-ctl.d/egress-capture.sh");
    let jsonl = env
        .thala_host_root
        .join("audit/egress")
        .join(format!("{session}.jsonl"));
    Command::new("/bin/bash")
        .arg("-c")
        .arg("source \"$1\"; thala_ctl_egress_capture_complete \"$2\" \"$3\"")
        .arg("test")
        .arg(script)
        .arg(jsonl)
        .arg(session)
        .env("THALA_HOST_ROOT", &env.thala_host_root)
        .status()
        .unwrap()
        .success()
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
    // M5 v8：只輸出目標容器來源的 flow；事件 socket 的緩衝以啟動瞬間暫時調高 rmem_default 加大
    // （conntrack 1.4.8 的 --buffer-size 設到的不是事件 socket，不得再依賴它）。
    assert!(
        lines
            .iter()
            .any(|line| line.contains(" conntrack ") && line.contains("--orig-src ")),
        "conntrack 必須帶 --orig-src <容器位址>: {log}"
    );
    assert!(
        !lines.iter().any(|line| line.contains("--buffer-size")),
        "不得依賴無效的 --buffer-size: {log}"
    );
    let position = |needle: &str| lines.iter().position(|line| line.contains(needle));
    let raised = position("sysctl -q -w net.core.rmem_default=67108864")
        .unwrap_or_else(|| panic!("啟動 conntrack 前必須調高 rmem_default: {log}"));
    let spawned = position("conntrack -E").unwrap_or_else(|| panic!("conntrack 未啟動: {log}"));
    let restored = position("sysctl -q -w net.core.rmem_default=212992")
        .unwrap_or_else(|| panic!("啟動後必須還原 rmem_default: {log}"));
    assert!(
        raised < spawned && spawned < restored,
        "順序必須是 調高 → 啟動 conntrack → 還原: {log}"
    );
    assert!(
        lines.iter().any(|line| {
            line.starts_with("sudo -n ")
                && line.contains(" tshark ")
                && line.split_whitespace().any(|arg| arg == "-Q")
                && line.contains("-i docker0")
                && line.contains("host 172.17.0.2")
                && line.contains("-T fields")
                && line.contains("tls.handshake.type == 1")
                && line.contains("-e tls.handshake.extensions_server_name")
                && line.contains("-e dns.qry.name")
                && line.contains("tcp port 53")
                && line.contains("udp port 53")
        }),
        "docker0 必須只收 TLS ClientHello 與 TCP/UDP 53: {log}"
    );
    assert!(
        lines.iter().all(|line| !line.contains("-i eth0")),
        "不得擷取 eth0：dockerd 上游 DNS 無法歸到目標容器（§9.3(1) 擷取範圍）: {log}"
    );
    assert!(
        lines
            .iter()
            // sysctl 的 -w 是「寫入設定值」，不是擷取工具的 payload 旗標。
            .filter(|line| !line.contains("sysctl "))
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

    // 2. Missing tshark -> FAILED, exit code 4
    {
        let env = StubEnv::new();
        fs::remove_file(env.bin_dir.join("tshark")).unwrap();
        let out = env.run_ctl(&["m5", "egress-capture", "start"]);
        assert_eq!(
            out.status.code(),
            Some(4),
            "missing tshark must fail with code 4"
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        let combined = format!("{stdout}\n{stderr}");
        assert!(
            combined.contains("FAILED"),
            "output must indicate FAILED: {combined}"
        );
        assert!(
            combined.contains("tshark") || combined.contains("apt install"),
            "output must mention tshark or install hint: {combined}"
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
        first_line.contains("conntrack") && first_line.to_ascii_lowercase().contains("tshark"),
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
        2,
        "必須只有 conntrack、docker0 兩條擷取（限定目標容器）: {pids:?}"
    );
    assert!(
        state_content.contains("container_addr=172.17.0.2"),
        ".state must freeze the target container address: {state_content}"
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
    let tshark_lines = env.argv_log().matches(" tshark ").count();
    let out_idem = env.run_ctl(&["m5", "egress-capture", "start"]);
    assert_eq!(out_idem.status.code(), Some(0), "{out_idem:?}");
    let stdout_idem = String::from_utf8_lossy(&out_idem.stdout);
    assert!(
        stdout_idem.starts_with("OK"),
        "idempotent start must return OK: {stdout_idem}"
    );
    assert_eq!(
        env.argv_log().matches(" tshark ").count(),
        tshark_lines,
        "冪等 start 不得再啟動 tshark"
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

/// M5 v8：無法調高 rmem_default 時拒絕啟動，不得以小緩衝開始擷取。
#[test]
fn m5_v8_capture_refuses_start_when_rmem_default_cannot_be_raised() {
    let env = StubEnv::new();
    let out = env.run_ctl_env(
        &["m5", "egress-capture", "start"],
        &[("THALA_EGRESS_STUB_SYSCTL_FAIL", "1")],
    );
    assert_ne!(out.status.code(), Some(0), "{out:?}");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("net.core.rmem_default"), "{text}");
    let log = fs::read_to_string(&env.stub_log).unwrap();
    assert!(!log.contains("conntrack -E"), "不得啟動 conntrack: {log}");
    assert!(
        !env.thala_host_root.join("audit/egress/.state").exists(),
        "不得留下執行中的 session"
    );
}

/// M5 v8：conntrack 沒有在期限內建立 netlink socket 時拒絕啟動，並還原 rmem_default。
#[test]
fn m5_v8_capture_refuses_start_without_netlink_socket_and_restores_rmem_default() {
    let env = StubEnv::new();
    let out = env.run_ctl_env(
        &["m5", "egress-capture", "start"],
        &[("THALA_EGRESS_STUB_CONNTRACK_NO_NETLINK", "1")],
    );
    assert_ne!(out.status.code(), Some(0), "{out:?}");
    let log = fs::read_to_string(&env.stub_log).unwrap();
    let position = |needle: &str| log.lines().position(|line| line.contains(needle));
    let raised = position("sysctl -q -w net.core.rmem_default=67108864").expect("raised");
    let restored = position("sysctl -q -w net.core.rmem_default=212992").expect("restored");
    assert!(raised < restored, "{log}");
    assert!(
        !env.thala_host_root.join("audit/egress/.state").exists(),
        "不得留下執行中的 session"
    );
}

/// M5 v8：rmem_default 本來就夠大時不動它。
#[test]
fn m5_v8_capture_leaves_large_rmem_default_untouched() {
    let env = StubEnv::new();
    let out = env.run_ctl_env(
        &["m5", "egress-capture", "start"],
        &[("THALA_EGRESS_STUB_RMEM_DEFAULT", "134217728")],
    );
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let log = fs::read_to_string(&env.stub_log).unwrap();
    assert!(!log.contains("sysctl -q -w"), "{log}");
    let stop = env.run_ctl(&["m5", "egress-capture", "stop"]);
    assert_eq!(stop.status.code(), Some(0), "{stop:?}");
}

#[test]
fn m5_egr_capture_filters_only_exact_known_stderr_lines() {
    for (name, tshark_stderr, expected_complete, retained) in [
        (
            "known-lines",
            "Running as user \"root\" and group \"root\". This could be dangerous.\nCapturing on 'docker0'",
            true,
            "",
        ),
        (
            "other-error",
            "Running as user \"root\" and group \"root\". This could be dangerous.\nCapturing on 'docker0'\ntshark failed unexpectedly\ncapture device vanished",
            false,
            "tshark failed unexpectedly\ncapture device vanished\n",
        ),
        (
            "near-match",
            "Capturing on 'docker0'.",
            false,
            "Capturing on 'docker0'.\n",
        ),
        // M5 v8：主機有 adb 時，tshark 列舉 extcap 介面會讓 androiddump 印一行警告；與 docker0 擷取無關。
        (
            "extcap-warning",
            "Running as user \"root\" and group \"root\". This could be dangerous.\n ** (androiddump:3156081) 19:45:38.217630 [androiddump WARNING] ./extcap/androiddump.c:1209 -- register_interfaces(): Error while getting Bluetooth application process id by <shell:ps -A | grep com.*android.bluetooth> (0x6317f3f0c304 len=0)\nCapturing on 'docker0'",
            true,
            "",
        ),
        // extcap 的錯誤等級、或程式名與方括號內不一致的偽造行，都不是已知資訊行。
        (
            "extcap-error",
            " ** (androiddump:1) 19:45:38.217630 [androiddump ERROR] ./extcap/androiddump.c:1 -- main(): fatal",
            false,
            " ** (androiddump:1) 19:45:38.217630 [androiddump ERROR] ./extcap/androiddump.c:1 -- main(): fatal\n",
        ),
        (
            "extcap-forged",
            " ** (tshark:1) 19:45:38.217630 [androiddump WARNING] capture device vanished",
            false,
            " ** (tshark:1) 19:45:38.217630 [androiddump WARNING] capture device vanished\n",
        ),
    ] {
        let env = StubEnv::new();
        let out = env.run_ctl_env(
            &["m5", "egress-capture", "start"],
            &[
                (
                    "THALA_EGRESS_STUB_CONNTRACK_STDERR",
                    "conntrack v1.4.8 (conntrack-tools): 17 flow events have been shown.",
                ),
                ("THALA_EGRESS_STUB_TSHARK_STDERR", tshark_stderr),
            ],
        );
        assert_eq!(out.status.code(), Some(0), "{name}: {out:?}");

        let state = fs::read_to_string(env.thala_host_root.join("audit/egress/.state")).unwrap();
        let session = state
            .lines()
            .find_map(|line| line.strip_prefix("session="))
            .unwrap();
        let docker0_stderr = env
            .thala_host_root
            .join("audit/egress")
            .join(format!("{session}.jsonl.docker0.stderr"));
        wait_for(
            || expected_complete || fs::metadata(&docker0_stderr).unwrap().len() > 0,
            std::time::Duration::from_secs(5),
            &format!("{name}: stderr was not observed in time"),
        );
        let out = env.run_ctl(&["m5", "egress-capture", "status"]);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_eq!(
            stdout.contains("running=true"),
            expected_complete,
            "{name}: {stdout}"
        );

        let out = env.run_ctl(&["m5", "egress-capture", "stop"]);
        assert_eq!(out.status.code(), Some(0), "{name}: {out:?}");
        let egress_dir = env.thala_host_root.join("audit/egress");
        for source in ["conntrack", "docker0"] {
            let stderr = fs::read_to_string(egress_dir.join(format!("{session}.jsonl.{source}.stderr")))
                .unwrap();
            if source == "docker0" {
                assert_eq!(stderr, retained, "{name}: unexpected preserved stderr");
            } else {
                assert!(stderr.is_empty(), "{name}: {stderr:?}");
            }
        }
        assert_eq!(
            capture_complete_after_stop(&env, session),
            expected_complete,
            "{name}: completeness must persist after stop"
        );
    }
}

#[test]
fn m5_egr_capture_preserves_tshark_near_match_bytes_and_verdict_fails_closed() {
    for (name, diagnostic) in [
        (
            "same-line-error",
            b"Capturing on 'docker0' failed: 'Permission denied'".as_slice(),
        ),
        ("invalid-utf8", b"Capturing on 'docker0'\xff'".as_slice()),
    ] {
        let env = StubEnv::new();
        let diagnostic_hex = diagnostic
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let out = env.run_ctl_env(
            &["m5", "egress-capture", "start"],
            &[("THALA_EGRESS_STUB_TSHARK_STDERR_HEX", &diagnostic_hex)],
        );
        assert!(out.status.success(), "{name}: {out:?}");

        let dir = env.thala_host_root.join("audit/egress");
        let state = fs::read_to_string(dir.join(".state")).unwrap();
        let session = state
            .lines()
            .find_map(|line| line.strip_prefix("session="))
            .unwrap();
        let status = env.run_ctl(&["m5", "egress-capture", "status"]);
        assert!(
            String::from_utf8_lossy(&status.stdout).contains("running=false"),
            "{name}: stderr diagnostic must fail status: {:?}",
            status.stdout
        );

        let input = env._root_dir.path().join("verdict-input.json");
        let verdict = env.run_ctl_env(
            &["m5", "egress-verdict", "--session", session],
            &[
                ("THALA_EGRESS_STUB_INPUT", input.to_str().unwrap()),
                ("THALA_EGRESS_STUB_EXEC_OUTPUT", "REFUSED NoHostEvidence"),
                ("THALA_EGRESS_STUB_EXEC_STATUS", "103"),
            ],
        );
        assert_eq!(verdict.status.code(), Some(3), "{name}: {verdict:?}");
        assert!(
            String::from_utf8_lossy(&verdict.stdout).contains("REFUSED NoHostEvidence"),
            "{name}: {:?}",
            verdict.stdout
        );
        let payload: serde_json::Value =
            serde_json::from_slice(&fs::read(&input).unwrap()).unwrap();
        assert_eq!(
            payload["events"],
            serde_json::json!([]),
            "{name}: {payload}"
        );

        let stopped = env.run_ctl(&["m5", "egress-capture", "stop"]);
        assert!(stopped.status.success(), "{name}: {stopped:?}");
        assert_eq!(
            fs::read(dir.join(format!("{session}.jsonl.docker0.stderr"))).unwrap(),
            [diagnostic, &b"\n"[..]].concat(),
            "{name}: raw diagnostic bytes must be retained"
        );
        assert!(!capture_complete_after_stop(&env, session), "{name}");
    }
}

#[test]
fn m5_egr_capture_rejects_malformed_conntrack_stop_summary() {
    let env = StubEnv::new();
    let malformed = "conntrack v1.4.8 (conntrack-tools): 17 flow events have been shown. extra";
    let out = env.run_ctl_env(
        &["m5", "egress-capture", "start"],
        &[("THALA_EGRESS_STUB_CONNTRACK_STOP_LINE", malformed)],
    );
    assert!(out.status.success(), "{out:?}");
    let dir = env.thala_host_root.join("audit/egress");
    let state = fs::read_to_string(dir.join(".state")).unwrap();
    let session = state
        .lines()
        .find_map(|line| line.strip_prefix("session="))
        .unwrap();
    let stopped = env.run_ctl(&["m5", "egress-capture", "stop"]);
    assert!(stopped.status.success(), "{stopped:?}");
    assert_eq!(
        fs::read(dir.join(format!("{session}.jsonl.conntrack.stderr"))).unwrap(),
        format!("{malformed}\n").as_bytes(),
        "malformed stop summary must be preserved"
    );
    assert!(!capture_complete_after_stop(&env, session));
}

#[test]
fn m5_egr_capture_unterminated_error_fails_status_and_egress_verdict_closed() {
    let env = StubEnv::new();
    let out = env.run_ctl_env(
        &["m5", "egress-capture", "start"],
        &[
            (
                "THALA_EGRESS_STUB_TSHARK_STDERR",
                "capture failed without newline",
            ),
            ("THALA_EGRESS_STUB_TSHARK_STDERR_NO_NEWLINE", "1"),
        ],
    );
    assert!(out.status.success(), "{out:?}");
    let dir = env.thala_host_root.join("audit/egress");
    let state = fs::read_to_string(dir.join(".state")).unwrap();
    let session = state
        .lines()
        .find_map(|line| line.strip_prefix("session="))
        .unwrap();
    let pending = dir.join(format!("{session}.jsonl.docker0.stderr.pending"));
    let stderr = dir.join(format!("{session}.jsonl.docker0.stderr"));

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !pending.exists() && fs::metadata(&stderr).unwrap().len() == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "stderr fragment was not observed"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let status = env.run_ctl(&["m5", "egress-capture", "status"]);
    let status_stdout = String::from_utf8_lossy(&status.stdout);
    assert!(status_stdout.contains("running=false"), "{status_stdout}");

    let input = env._root_dir.path().join("verdict-input.json");
    let verdict = env.run_ctl_env(
        &["m5", "egress-verdict", "--session", session],
        &[
            ("THALA_EGRESS_STUB_INPUT", input.to_str().unwrap()),
            ("THALA_EGRESS_STUB_EXEC_OUTPUT", "REFUSED NoHostEvidence"),
            ("THALA_EGRESS_STUB_EXEC_STATUS", "103"),
        ],
    );
    assert_eq!(verdict.status.code(), Some(3), "{verdict:?}");
    assert!(String::from_utf8_lossy(&verdict.stdout).contains("REFUSED NoHostEvidence"));
    let payload: serde_json::Value = serde_json::from_slice(&fs::read(input).unwrap()).unwrap();
    assert_eq!(payload["events"], serde_json::json!([]), "{payload}");
}

#[test]
fn m5_egr_capture_unterminated_benign_prefix_expires_into_stderr() {
    let env = StubEnv::new();
    let prefix = "Capturing on 'docker";
    let out = env.run_ctl_env(
        &["m5", "egress-capture", "start"],
        &[
            ("THALA_EGRESS_STUB_TSHARK_STDERR", prefix),
            ("THALA_EGRESS_STUB_TSHARK_STDERR_NO_NEWLINE", "1"),
        ],
    );
    assert!(out.status.success(), "{out:?}");
    let dir = env.thala_host_root.join("audit/egress");
    let state = fs::read_to_string(dir.join(".state")).unwrap();
    let session = state
        .lines()
        .find_map(|line| line.strip_prefix("session="))
        .unwrap();
    let pending = dir.join(format!("{session}.jsonl.docker0.stderr.pending"));
    let stderr = dir.join(format!("{session}.jsonl.docker0.stderr"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    while pending.exists() || fs::metadata(&stderr).unwrap().len() == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "pending prefix did not expire"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(fs::read(stderr).unwrap(), prefix.as_bytes());
    let status = env.run_ctl(&["m5", "egress-capture", "status"]);
    assert!(
        String::from_utf8_lossy(&status.stdout).contains("running=false"),
        "timed out unconfirmed prefix must fail completeness: {:?}",
        status.stdout
    );
}

#[test]
fn m5_egr_capture_benign_line_prefix_waits_for_newline_without_failing() {
    let env = StubEnv::new();
    let out = env.run_ctl_env(
        &["m5", "egress-capture", "start"],
        &[
            (
                "THALA_EGRESS_STUB_TSHARK_STDERR_PREFIX",
                "Capturing on 'docker",
            ),
            ("THALA_EGRESS_STUB_TSHARK_STDERR_SUFFIX", "0'"),
            ("THALA_EGRESS_STUB_TSHARK_STDERR_DELAY", "1"),
        ],
    );
    assert!(out.status.success(), "{out:?}");
    let dir = env.thala_host_root.join("audit/egress");
    let state = fs::read_to_string(dir.join(".state")).unwrap();
    let session = state
        .lines()
        .find_map(|line| line.strip_prefix("session="))
        .unwrap();
    let pending = dir.join(format!("{session}.jsonl.docker0.stderr.pending"));
    let stderr = dir.join(format!("{session}.jsonl.docker0.stderr"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !pending.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "benign prefix was not observed"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let interim = env.run_ctl(&["m5", "egress-capture", "status"]);
    assert!(
        String::from_utf8_lossy(&interim.stdout).contains("running=false"),
        "unconfirmed stderr prefix must not pass completeness: {:?}",
        interim.stdout
    );
    while pending.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "benign line did not complete"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let final_status = env.run_ctl(&["m5", "egress-capture", "status"]);
    assert!(
        String::from_utf8_lossy(&final_status.stdout).contains("running=true"),
        "completed exact benign line should remain benign: {:?}",
        final_status.stdout
    );
    assert_eq!(fs::read(stderr).unwrap(), b"");
}

// F-EGR8 / finding #9：即使另一條管線仍存活，少一個 PID 或任何 stderr 都不能回報 running。
#[test]
fn m5_egr8_capture_status_requires_both_pipelines_and_empty_stderr_stub() {
    for (source, dead) in [
        ("conntrack", true),
        ("docker0", true),
        ("conntrack", false),
        ("docker0", false),
    ] {
        let env = StubEnv::new();
        let out = env.run_ctl(&["m5", "egress-capture", "start"]);
        assert!(out.status.success(), "{out:?}");
        let dir = env.thala_host_root.join("audit/egress");
        let state = fs::read_to_string(dir.join(".state")).unwrap();
        let session = state
            .lines()
            .find_map(|s| s.strip_prefix("session="))
            .unwrap();
        if dead {
            let pids = state.lines().find_map(|s| s.strip_prefix("pids=")).unwrap();
            let mut pids: Vec<_> = pids.split_whitespace().collect();
            let index = usize::from(source == "docker0");
            // 真正終止該管線的程序群組，保留另一條擷取。
            let out = Command::new("/bin/kill")
                .args(["-TERM", "--", &format!("-{}", pids[index])])
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            pids[index] = "2147483647"; // 已結束 PID；避免依賴孤兒程序的回收時序。
            fs::write(
                dir.join(".state"),
                state.replace(
                    state.lines().find(|s| s.starts_with("pids=")).unwrap(),
                    &format!("pids={}", pids.join(" ")),
                ),
            )
            .unwrap();
        } else {
            fs::write(
                dir.join(format!("{session}.jsonl.{source}.stderr")),
                "capture lost events\n",
            )
            .unwrap();
        }
        let out = env.run_ctl(&["m5", "egress-capture", "status"]);
        assert!(out.status.success(), "{out:?}");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("running=false"),
            "{source} dead={dead}: {stdout}"
        );
        let out = env.run_ctl(&["m5", "egress-capture", "start"]);
        assert_eq!(
            out.status.code(),
            Some(4),
            "incomplete capture must not report an idempotent successful start: {out:?}"
        );
    }
}

// F-EGR8 / finding #9：正式 decoder 因壞行結束，或工具靜默結束，stop 後仍不可洗成完整證據。
#[test]
fn m5_egr8_capture_pipeline_failure_survives_stop_stub() {
    for (tool, malformed) in [
        ("conntrack", true),
        ("tshark", true),
        ("conntrack", false),
        ("tshark", false),
    ] {
        let env = StubEnv::new();
        let trigger = env._root_dir.path().join("fail");
        create_executable(
            &env.bin_dir.join(tool),
            &format!(
                r#"#!/usr/bin/env bash
if [[ "$*" == *--version* ]]; then echo '{tool} test'; exit 0; fi
# 真的 conntrack 啟動時會建立 netfilter 的 netlink socket；start 以此判斷可以還原 rmem_default。
if [[ '{tool}' == conntrack ]]; then
  python3 -c 'import os, socket, time; p = os.getppid(); s = [socket.socket(socket.AF_NETLINK, socket.SOCK_RAW, 12) for _ in range(2)]; [x.bind((0, 0)) for x in s]; exec("while os.getppid() == p: time.sleep(0.2)")' &
fi
trap 'exit 0' TERM INT
while [[ ! -f '{}' ]]; do sleep 0.01; done
if [[ '{}' == true ]]; then
  if [[ '{tool}' == conntrack ]]; then
    echo '[NEW] tcp 6 src=172.17.0.2 dst=203.0.113.9 sport=40000 dport=443'
  else
    echo 'invalid tshark fields'
  fi
fi
exit 0
"#,
                trigger.display(),
                malformed
            ),
        );
        let out = env.run_ctl(&["m5", "egress-capture", "start"]);
        assert!(out.status.success(), "{out:?}");
        let dir = env.thala_host_root.join("audit/egress");
        let state = fs::read_to_string(dir.join(".state")).unwrap();
        let session = state
            .lines()
            .find_map(|s| s.strip_prefix("session="))
            .unwrap();
        fs::write(trigger, "").unwrap();
        let source = if tool == "tshark" { "docker0" } else { tool };
        let stderr = dir.join(format!("{session}.jsonl.{source}.stderr"));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while fs::metadata(&stderr).unwrap().len() == 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "{tool} malformed={malformed}: unexpected exit must persist incomplete evidence"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let out = env.run_ctl(&["m5", "egress-capture", "stop"]);
        assert!(out.status.success(), "{out:?}");
        assert!(
            fs::metadata(stderr).unwrap().len() > 0,
            "stop must retain incomplete evidence"
        );
    }
}

// finding #5：目標容器位址無法解析時拒絕擷取，不退回全機（host／其他容器）擷取。
#[test]
fn m5_egr_capture_refuses_unresolved_target_container_stub() {
    let cases = [
        ("false", "172.17.0.2"),
        ("true", ""),
        ("true", "172.17.0.2;rm"),
        ("true", "2001:db8::2"),
    ];
    for (running, addr) in cases {
        let env = StubEnv::new();
        let out = env.run_ctl_env(
            &["m5", "egress-capture", "start"],
            &[
                ("THALA_EGRESS_STUB_RUNNING", running),
                ("THALA_EGRESS_STUB_CONTAINER_ADDR", addr),
            ],
        );
        assert_eq!(
            out.status.code(),
            Some(4),
            "running={running} addr={addr:?} must fail closed: {out:?}"
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.starts_with("FAILED"), "{stdout}");
        assert!(
            !env.thala_host_root.join("audit/egress/.state").exists(),
            "refused start must not leave a capture session"
        );
        let log = env.argv_log();
        assert!(
            !log.contains(" conntrack ") && !log.contains(" tshark "),
            "no capture tool may start without a resolved target: {log}"
        );
    }
}

// F-EGR8 / finding #10：未支援 IPv6 時，雙棧目標不能只擷取 IPv4 後宣稱完整。
#[test]
fn m5_egr8_ipv6_target_refuses_capture_stub() {
    for (addr, inspect_fail) in [("2001:db8::2", "0"), ("::ffff:172.17.0.2", "0"), ("", "1")] {
        let env = StubEnv::new();
        let out = env.run_ctl_env(
            &["m5", "egress-capture", "start"],
            &[
                ("THALA_EGRESS_STUB_IPV6_ADDR", addr),
                ("THALA_EGRESS_STUB_IPV6_INSPECT_FAIL", inspect_fail),
            ],
        );
        assert_eq!(out.status.code(), Some(4), "{addr}: {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("IPv6")
                || String::from_utf8_lossy(&out.stderr).contains("IPv6"),
            "refusal must explain IPv6 coverage: {out:?}"
        );
        let dir = env.thala_host_root.join("audit/egress");
        assert!(!dir.join(".state").exists());
        assert!(!fs::read_dir(dir).unwrap().any(|entry| entry
            .unwrap()
            .path()
            .extension()
            .is_some_and(|e| e == "jsonl")));
        let log = env.argv_log();
        assert!(
            !log.contains(" conntrack ") && !log.contains(" tshark "),
            "{log}"
        );
    }
}

// 只 stub Docker／擷取工具；正式 host 入口與 domain 判定均執行，不代表 root 網路實測。
#[test]
fn m5_egr8_ipv6_visible_during_session_persists_no_host_evidence_stub() {
    use std::collections::BTreeSet;
    use thala_domain::ids::JobId;
    use thala_domain::job::JobRef;
    use thala_domain::trial::{egress_verdict, EgressSampleRecord, EgressVerdict};

    let env = StubEnv::new();
    let out = env.run_ctl(&["m5", "egress-capture", "start"]);
    assert!(out.status.success(), "{out:?}");
    let dir = env.thala_host_root.join("audit/egress");
    let state = fs::read_to_string(dir.join(".state")).unwrap();
    let session = state
        .lines()
        .find_map(|s| s.strip_prefix("session="))
        .unwrap();
    let event = EgressHostEventRecord {
        observed_unix_ms: 2000,
        container_addr: "172.17.0.2:40000".into(),
        remote_addr: "203.0.113.9:443".into(),
        proto: "tcp".into(),
        sni: Some("allowed.example".into()),
        dns_qname: None,
        session: session.into(),
    };
    let jsonl = dir.join(format!("{session}.jsonl"));
    let raw = format!("{}\n", serde_json::to_string(&event).unwrap());
    fs::write(&jsonl, &raw).unwrap();
    let input = env._root_dir.path().join("stdin");
    let job = JobRef {
        job: JobId::from("ipv6-session"),
        attempt: 1,
    };
    let samples = [EgressSampleRecord {
        job: Some(job.clone()),
        proto: "tcp".into(),
        socket_state: "01".into(),
        observed_unix_ms: 2000,
        remote_addr: event.remote_addr.clone(),
        uid: Some(23100),
        local_addr: Some(event.container_addr.clone()),
    }];
    // 正常 IPv4 session 有可判 Clean 的事件；IPv6 出現後，即使恢復 IPv4 或 stop 也不得恢復完整。
    for (ipv6, expected) in [
        ("", EgressVerdict::Clean),
        ("2001:db8::2", EgressVerdict::NoHostEvidence),
        ("", EgressVerdict::NoHostEvidence),
        ("", EgressVerdict::NoHostEvidence),
    ] {
        let out = env.run_ctl_env(
            &["m5", "egress-verdict", "--session", session],
            &[
                ("THALA_EGRESS_STUB_IPV6_ADDR", ipv6),
                ("THALA_EGRESS_STUB_INPUT", input.to_str().unwrap()),
            ],
        );
        assert_eq!(out.status.code(), Some(3), "{out:?}");
        let envelope: serde_json::Value =
            serde_json::from_slice(&fs::read(&input).unwrap()).unwrap();
        let events: Vec<EgressHostEventRecord> =
            serde_json::from_value(envelope["events"].clone()).unwrap();
        assert_eq!(
            egress_verdict(
                &job,
                (1000, 3000),
                &samples,
                &events,
                &BTreeSet::from(["allowed.example".into()]),
                &BTreeSet::new(),
                &[],
                &BTreeSet::new()
            ),
            expected
        );
        assert_eq!(
            fs::read_to_string(&jsonl).unwrap(),
            raw,
            "retain raw evidence"
        );
        if !ipv6.is_empty() {
            let out = env.run_ctl(&["m5", "egress-capture", "status"]);
            assert!(
                String::from_utf8_lossy(&out.stdout).contains("running=false"),
                "{out:?}"
            );
        } else if expected == EgressVerdict::NoHostEvidence {
            let out = env.run_ctl(&["m5", "egress-capture", "stop"]);
            assert!(out.status.success(), "{out:?}");
        }
    }
    assert!(
        fs::read_to_string(dir.join(format!("{session}.jsonl.docker0.stderr")))
            .unwrap()
            .contains("IPv6")
    );
}

/// F-EGR8 解析器單元測試：手寫短 TCP 與 QUIC UDP 443 fixture 餵給 transform，
/// 驗證固定欄位集合、proto、sni 與時間轉換，作為離線單元層保護。
#[test]
fn m5_egr8_transform_short_connection_and_quic_parser_unit() {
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

    // Exercise the F-EGR8 verdict contract without host privileges or Docker. DNS routed to the
    // bridge gateway is still checked by hostname; the clean subcase must omit both host records
    // that carry the blocked name.
    let blocked = "wp18-capture.invalid";
    let mut verdict_events = records;
    verdict_events.extend([
        EgressHostEventRecord {
            observed_unix_ms: 1729814400020,
            container_addr: "172.17.0.2:45679".into(),
            remote_addr: "172.17.0.1:53".into(),
            proto: "udp".into(),
            sni: None,
            dns_qname: Some(blocked.into()),
            session: session.into(),
        },
        EgressHostEventRecord {
            observed_unix_ms: 1729814400030,
            container_addr: "172.17.0.2:45680".into(),
            remote_addr: "172.17.0.1:443".into(),
            proto: "tcp".into(),
            sni: Some(blocked.into()),
            dns_qname: None,
            session: session.into(),
        },
    ]);
    assert_live_capture_verdict(&verdict_events, (1729814400010, 1729814400090), blocked);
}

#[test]
fn m5_egr8_transform_rejects_events_without_original_timestamps() {
    let env = StubEnv::new();
    let stamped =
        "[1729814400.010000] [NEW] tcp 6 src=172.17.0.2 dst=93.184.216.34 sport=45678 dport=443\n";
    let unstamped_events = [
        "[NEW] tcp 6 src=172.17.0.2 dst=203.0.113.10 sport=41111 dport=443\n",
        "[DESTROY] udp 17 src=172.17.0.2 dst=203.0.113.10 sport=41111 dport=443\n",
        "IP 172.17.0.2.53125 > 192.0.2.53.53: 123+ A? example.com. (28)\n",
        "IP 172.17.0.2.42222 > 93.184.216.34.443: Client Hello, Server Name: example.com\n",
    ];
    let input_path = env._root_dir.path().join("unstamped.txt");
    for prefix in ["", stamped] {
        for event in unstamped_events {
            let input = format!("{prefix}{event}");
            fs::write(&input_path, &input).unwrap();
            for source in ["-", input_path.to_str().unwrap()] {
                let out = env.run_ctl_stdin(
                    &[
                        "m5",
                        "egress-capture",
                        "transform",
                        "--session",
                        "missing-timestamp",
                        source,
                    ],
                    input.as_bytes(),
                );
                assert!(
                    !out.status.success(),
                    "missing timestamps must not borrow the conversion clock or a previous event's time: {input:?}, {out:?}"
                );
                assert!(
                    !String::from_utf8_lossy(&out.stdout)
                        .lines()
                        .any(|line| line.trim_start().starts_with('{')),
                    "a rejected batch must emit no partial evidence: {out:?}"
                );
            }
        }
    }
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

// Finding #3: exercise the real start pipeline and Rust reader/verdict, replacing only
// privileged capture tools. Historical timestamps catch conversion-time substitution;
// delayed output while tools stay alive catches buffering until EOF.
#[test]
fn m5_egr8_start_streams_schema_timestamps_sni_and_dns_stub() {
    use thala_daemon::trial_sampler::load_host_events;

    let env = StubEnv::new();
    let input = env._root_dir.path().join("capture-input");
    fs::create_dir(&input).unwrap();
    fs::write(input.join("conntrack"), concat!(
        "[1729814400.010000] [NEW] tcp 6 120 SYN_SENT src=172.17.0.2 dst=203.0.113.10 sport=45678 dport=443\n",
        "[1729814400.090000] [DESTROY] tcp 6 src=172.17.0.2 dst=203.0.113.10 sport=45678 dport=443\n",
        "[1729814400.080000] [NEW] udp 17 30 src=172.17.0.2 dst=198.51.100.1 sport=54321 dport=443\n",
        "[1729814400.081000] [NEW] udp 17 30 src=172.17.0.2 dst=198.51.100.1 sport=0 dport=443\n",
        // 反例：同時段的其他容器與 host 本機外連，不得成為目標容器的證據。
        "[1729814400.082000] [NEW] tcp 6 120 SYN_SENT src=172.17.0.3 dst=203.0.113.77 sport=45679 dport=443\n",
        "[1729814400.083000] [NEW] tcp 6 120 SYN_SENT src=192.0.2.2 dst=203.0.113.78 sport=45680 dport=443\n",
    )).unwrap();
    // Actual tshark -T fields layout, including empty IPv4/IPv6 and TCP/UDP columns.
    fs::write(
        input.join("docker0"),
        concat!(
        "1729814400.020999999\t172.17.0.2\t\t45678\t\t203.0.113.10\t\t443\t\tblocked.example\t\n",
        "1729814400.030000000\t172.17.0.2\t\t\t53125\t1.1.1.1\t\t\t53\t\tudp.example\n",
        "1729814400.040000000\t\t2001:db8::2\t53126\t\t\t2001:db8::53\t53\t\t\ttcp6.example\n",
        // 反例：其他容器的 DNS 查詢（BPF 已排除，解析端仍必須再排除）。
        "1729814400.045000000\t172.17.0.3\t\t\t53128\t1.1.1.1\t\t\t53\t\tother.example\n",
    ),
    )
    .unwrap();
    for tool in ["conntrack", "tshark"] {
        create_executable(
            &env.bin_dir.join(tool),
            &format!(
                r#"#!/usr/bin/env bash
printf 'tool %s %s\n' "$0" "$*" >>"$THALA_EGRESS_STUB_LOG"
if [[ "$*" == *"--version"* ]]; then echo '{tool} test-version'; exit 0; fi
if [[ '{tool}' == conntrack ]]; then
  python3 -c 'import os, socket, time; p = os.getppid(); s = [socket.socket(socket.AF_NETLINK, socket.SOCK_RAW, 12) for _ in range(2)]; [x.bind((0, 0)) for x in s]; exec("while os.getppid() == p: time.sleep(0.2)")' &
fi
trap 'exit 0' TERM INT
while [[ ! -f "$THALA_EGRESS_FIXTURE/go" ]]; do sleep 0.01; done
echo 'capture diagnostic, never JSON or payload' >&2
if [[ '{tool}' == conntrack ]]; then
  cat "$THALA_EGRESS_FIXTURE/conntrack"
elif [[ "$*" == *'-i docker0'* ]]; then
  cat "$THALA_EGRESS_FIXTURE/docker0"
fi
while true; do sleep 1; done
"#
            ),
        );
    }
    let out = env.run_ctl_env(
        &["m5", "egress-capture", "start"],
        &[("THALA_EGRESS_FIXTURE", input.to_str().unwrap())],
    );
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    fs::write(input.join("go"), "").unwrap();
    let egress = env.thala_host_root.join("audit/egress");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let events = loop {
        let events = load_host_events(&egress).expect("start must write only fixed-schema JSONL");
        if events.len() >= 5 {
            break events;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "capture must stream before stop: {events:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    // 目標容器 172.17.0.2 的 conntrack flow 起點 3 筆 + docker0 2 筆；其餘來源全部排除。
    assert_eq!(
        events.len(),
        5,
        "only target-container flow starts and name evidence are retained"
    );
    assert!(
        events
            .iter()
            .all(|e| e.container_addr.starts_with("172.17.0.2:")),
        "host、其他容器與 dockerd 上游流量不得進入目標容器證據: {events:?}"
    );
    assert!(events
        .iter()
        .all(|e| (1729814400010..=1729814400090).contains(&e.observed_unix_ms)));
    assert!(events
        .iter()
        .any(|e| e.observed_unix_ms == 1729814400010 && e.proto == "tcp"));
    assert!(
        !events
            .iter()
            .any(|e| e.observed_unix_ms == 1729814400090 && e.proto == "tcp"),
        "a DESTROY after a matching NEW must not be emitted as a separate event"
    );
    assert!(events.iter().any(
        |e| e.observed_unix_ms == 1729814400020 && e.sni.as_deref() == Some("blocked.example")
    ));
    assert!(events
        .iter()
        .any(|e| e.proto == "udp" && e.remote_addr == "198.51.100.1:443"));
    assert!(events
        .iter()
        .any(|e| e.proto == "udp" && e.container_addr == "172.17.0.2:0"));
    assert!(events
        .iter()
        .any(|e| e.dns_qname.as_deref() == Some("udp.example")
            && e.proto == "udp"
            && e.container_addr == "172.17.0.2:53125"));
    for excluded in ["tcp6.example", "other.example", "upstream.example"] {
        assert!(
            !events
                .iter()
                .any(|e| e.dns_qname.as_deref() == Some(excluded)),
            "{excluded} 不屬於目標容器，不得被擷取: {events:?}"
        );
    }
    assert_live_capture_verdict(&events, (1729814400000, 1729814400100), "blocked.example");
    assert_capture_argv(&env.argv_log());
    let log = env.argv_log();
    assert!(
        log.contains("-o timestamp"),
        "conntrack must supply event timestamps: {log}"
    );
    assert!(
        log.contains("-e tls.handshake.extensions_server_name"),
        "SNI must be decoded: {log}"
    );
    assert!(
        log.contains("-e frame.time_epoch"),
        "packet timestamps must be preserved: {log}"
    );
    let diagnostics: Vec<_> = fs::read_dir(&egress)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "stderr"))
        .collect();
    assert_eq!(diagnostics.len(), 2);
    for path in diagnostics {
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(fs::read_to_string(path)
            .unwrap()
            .contains("capture diagnostic"));
    }
}

fn assert_live_capture_verdict(
    events: &[EgressHostEventRecord],
    window: (u64, u64),
    blocked: &str,
) {
    use std::collections::BTreeSet;
    use thala_domain::ids::JobId;
    use thala_domain::job::JobRef;
    use thala_domain::trial::{egress_verdict, EgressSampleRecord, EgressVerdict};

    let job = JobRef {
        job: JobId::from("capture-job"),
        attempt: 1,
    };
    let samples = [EgressSampleRecord {
        job: Some(job.clone()),
        proto: "tcp".into(),
        socket_state: "06".into(),
        observed_unix_ms: window.0,
        remote_addr: "203.0.113.10:443".into(),
        uid: None,
        local_addr: None,
    }];
    // IPs are deliberately allowed: only a real decoded name can catch this violation.
    let ips = events
        .iter()
        .map(|e| {
            e.remote_addr
                .rsplit_once(':')
                .unwrap()
                .0
                .trim_matches(['[', ']'])
                .to_owned()
        })
        .collect();
    let empty = BTreeSet::new();
    // 白名單包含除 blocked 以外的所有已知主機名（DNS 查詢與合法目標）
    let allow_hosts: BTreeSet<String> = events
        .iter()
        .filter_map(|e| e.sni.as_deref().or(e.dns_qname.as_deref()))
        .filter(|&h| h != blocked)
        .map(|h| h.to_owned())
        .collect();

    // §9.3(2)：job DNS 名同樣比對 allowlist；走 bridge gateway 不會豁免外連。
    // 這筆實際 DNS host event 本身應構成違規，即使沒有 SNI 或取樣樣本命中它。
    let dns_events: Vec<_> = events
        .iter()
        .filter(|event| event.dns_qname.as_deref() == Some(blocked))
        .cloned()
        .collect();
    if !dns_events.is_empty() {
        assert!(
            matches!(
                egress_verdict(
                    &job,
                    window,
                    &samples,
                    &dns_events,
                    &allow_hosts,
                    &ips,
                    &[],
                    &empty,
                ),
                EgressVerdict::Violation { ref hosts, .. } if hosts.iter().any(|host| host == blocked)
            ),
            "a blocked DNS query through the bridge gateway must remain a violation"
        );
    }

    // 1. 驗證 F-EGR8 核心契約（§12、§9.3(4)）：取樣器漏掉短連線時，
    // 若 host 紀錄未抓到該違規 hostname（或僅有白名單合法連線），判定必須為 Clean。
    // 這個子情境必須同時沒有該 hostname 的 SNI 與 DNS event。
    let clean_events: Vec<_> = events
        .iter()
        .filter(|e| e.sni.as_deref() != Some(blocked) && e.dns_qname.as_deref() != Some(blocked))
        .cloned()
        .collect();
    let verdict_clean = egress_verdict(
        &job,
        window,
        &samples,
        &clean_events,
        &allow_hosts,
        &ips,
        &[],
        &empty,
    );
    assert_eq!(
        verdict_clean,
        EgressVerdict::Clean,
        "取樣器漏掉短連線時（且 host 紀錄未抓到違規），必須判定為 Clean"
    );

    // 2. host 紀錄抓到短連線與 QUIC/UDP 封包（含白名單外 SNI）→ 判定必須為 Violation。
    let verdict = egress_verdict(
        &job,
        window,
        &samples,
        events,
        &allow_hosts,
        &ips,
        &[],
        &empty,
    );
    assert!(
        matches!(&verdict, EgressVerdict::Violation { hosts, .. } if hosts.iter().any(|h| h == blocked)),
        "decoded SNI must reach verdict: {verdict:?}"
    );
    // Historical capture cannot be reassigned to the transform/start time.
    assert_eq!(
        egress_verdict(
            &job,
            (window.1 + 1, window.1 + 1000),
            &samples,
            events,
            &empty,
            &ips,
            &[],
            &empty
        ),
        EgressVerdict::NoHostEvidence
    );
}

#[test]
fn m5_egr8_root_acceptance_is_ignored_and_requires_an_image() {
    let name = "m5_egr8_short_connection_and_quic_caught_by_host_capture";
    let executable = std::env::current_exe().unwrap();
    let listed = Command::new(&executable)
        .args([name, "--exact", "--ignored", "--list"])
        .output()
        .unwrap();
    assert!(listed.status.success());
    assert!(
        String::from_utf8_lossy(&listed.stdout)
            .lines()
            .any(|line| line == format!("{name}: test")),
        "root acceptance must be explicitly ignored, not reported as passed"
    );
    let missing_image = Command::new(executable)
        .args([name, "--exact", "--ignored", "--nocapture"])
        .env_remove("THALA_EGRESS_ROOT_ACCEPTANCE")
        .env_remove("THALA_EGRESS_TEST_IMAGE")
        .output()
        .unwrap();
    assert!(!missing_image.status.success(), "missing image must fail");
    assert!(String::from_utf8_lossy(&missing_image.stderr).contains("THALA_EGRESS_TEST_IMAGE"));
}

#[test]
fn m5_egr8_wp18_entrypoint_rejects_zero_executed_tests() {
    let root = tempfile::tempdir().unwrap();
    let executable = root.path().join("no-tests");
    create_executable(
        &executable,
        "#!/bin/sh\nprintf 'test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;\\n'\n",
    );
    // Only exercise the runner's execution-count guard; no capture evidence is fabricated.
    let cargo = root.path().join("cargo");
    create_executable(
        &cargo,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' '{}'\n",
            serde_json::json!({
                "reason": "compiler-artifact",
                "target": {"name": "m5_egress_capture_scripts", "kind": ["test"]},
                "executable": executable,
            })
        ),
    );
    let driver =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docker/tests/m5-isolation-egress.sh");
    assert!(driver.is_file(), "WP18 acceptance entrypoint must exist");
    let out = Command::new("bash")
        .arg(driver)
        .args(["prod", "ci-release", "ci-test"])
        .env("PATH", format!("{}:/usr/bin:/bin", root.path().display()))
        .output()
        .unwrap();
    assert!(!out.status.success(), "zero executed tests must fail");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("expected one executed acceptance test"),
        "runner must reject the libtest result: {out:?}"
    );
}

// F-EGR8 Linux root acceptance:
// 依據規格 §12、§9.3(4) 與 WP8 交付範圍：
// fake 發 <100 ms 的 TCP 連線與 UDP 443 封包到白名單外 → host 紀錄抓到、判 Violation（取樣器漏掉時判 Clean）。
// 需要 root、真容器與 host capture 工具，由 WP18／CI root 步驟明確啟用；
// 一般測試明確 ignore；以 --ignored 執行時缺條件必須失敗。
//
// 執行方式（在具備 conntrack、tshark、sudo 與 docker0 的 host）：
// bash docker/tests/m5-isolation-egress.sh PROD_IMAGE CI_RELEASE_IMAGE CI_TEST_IMAGE
// 或 THALA_EGRESS_TEST_IMAGE=<local-image-with-python3>
// cargo test -p thala-daemon --test m5_egress_capture_scripts m5_egr8_short_connection_and_quic_caught_by_host_capture -- --ignored --exact --nocapture
#[test]
#[ignore = "需 Linux root 擷取權限、Docker bridge、conntrack/tshark 與本地 Python3 image；由 WP18 執行 docker/tests/m5-isolation-egress.sh"]
fn m5_egr8_short_connection_and_quic_caught_by_host_capture() {
    use std::io::Read;
    use std::time::{Duration, Instant};
    use thala_daemon::trial_sampler::load_host_events;

    let image = std::env::var("THALA_EGRESS_TEST_IMAGE")
        .expect("THALA_EGRESS_TEST_IMAGE: WP18 must provide a local Python3 image");
    assert!(!image.trim().is_empty(), "THALA_EGRESS_TEST_IMAGE is empty");
    assert!(
        Command::new("docker")
            .args(["image", "inspect", &image])
            .output()
            .unwrap()
            .status
            .success(),
        "acceptance image must already exist locally"
    );
    let gateway = Command::new("docker")
        .args([
            "network",
            "inspect",
            "bridge",
            "--format",
            "{{(index .IPAM.Config 0).Gateway}}",
        ])
        .output()
        .unwrap();
    assert!(gateway.status.success(), "{gateway:?}");
    let gateway = String::from_utf8(gateway.stdout).unwrap().trim().to_owned();
    let root = tempfile::tempdir().unwrap();
    let names = egress_container_names(
        std::env::var("THALA_M5_T0_RUN_ID").ok().as_deref(),
        std::env::var("THALA_CONTAINER").ok().as_deref(),
        std::process::id(),
    )
    .expect("T0 egress resource scope must be valid before creating containers");
    let [target, other, _] = names;
    let mut containers = ContainerCleanup(Vec::new());
    start_sleeper(&image, &target);
    containers.0.push(target.clone());
    start_sleeper(&image, &other);
    containers.0.push(other.clone());
    initialize_receipt_store(&target);
    let target_ip = container_bridge_ip(&target);
    let other_ip = container_bridge_ip(&other);
    let out = real_capture_ctl(root.path(), &target, "start");
    assert!(
        out.status.success(),
        "host tools/sudo must be ready: {out:?}"
    );
    struct StopCapture<'a>(&'a Path, &'a str);
    impl Drop for StopCapture<'_> {
        fn drop(&mut self) {
            let _ = real_capture_ctl(self.0, self.1, "stop");
        }
    }
    let stop = StopCapture(root.path(), &target);
    let listener = std::net::TcpListener::bind((gateway.as_str(), 443))
        .expect("host bridge port 443 must be free");
    listener.set_nonblocking(true).unwrap();
    let server = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream
                        .set_read_timeout(Some(Duration::from_secs(3)))
                        .unwrap();
                    let mut hello = [0; 16384];
                    assert!(
                        stream.read(&mut hello).unwrap() > 0,
                        "real TLS ClientHello required"
                    );
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "container did not connect");
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => panic!("host listener: {e}"),
            }
        }
    });
    // Allow privileged capture tools to attach before the single traffic emission.
    std::thread::sleep(Duration::from_secs(2));
    let start_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let blocked = "wp18-capture.invalid";
    let traffic = Command::new("docker").args([
        "exec", &target, "python3", "-c", r#"
import socket, ssl, sys
host, name = sys.argv[1:3]
with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp:
    udp.sendto(b'wp18-quic-observation', (host, 443))
    qname = b''.join(bytes([len(p)]) + p.encode() for p in name.split('.')) + b'\x00'
    udp.sendto(bytes.fromhex('123401000001000000000000') + qname + bytes.fromhex('00010001'), (host, 53))
with socket.create_connection((host, 443), timeout=3) as tcp:
    try:
        ssl.create_default_context().wrap_socket(tcp, server_hostname=name)
    except ssl.SSLError:
        pass  # Local listener consumes ClientHello; no certificate or API is used.
"#, &gateway, blocked,
    ]).output().unwrap();
    // 反例：同一個 bridge 上的其他容器送出 UDP 443，不得出現在目標容器的紀錄。
    let other_traffic = Command::new("docker")
        .args([
            "exec",
            &other,
            "python3",
            "-c",
            "import socket, sys\nwith socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp:\n    udp.sendto(b'wp18-other', (sys.argv[1], 443))\n",
            &gateway,
        ])
        .output()
        .unwrap();
    assert!(other_traffic.status.success(), "{other_traffic:?}");
    server.join().unwrap();
    assert!(
        traffic.status.success(),
        "real container traffic failed: {traffic:?}"
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    let egress = root.path().join("audit/egress");
    let events = loop {
        let events = load_host_events(&egress).expect("live capture schema");
        if events.iter().any(|e| e.sni.as_deref() == Some(blocked))
            && events
                .iter()
                .any(|e| e.proto == "udp" && e.remote_addr == format!("{gateway}:443"))
            && events
                .iter()
                .any(|e| e.dns_qname.as_deref() == Some(blocked))
        {
            break events;
        }
        assert!(
            Instant::now() < deadline,
            "real TCP/SNI, UDP443 and DNS must all be captured: {events:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    let end_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    assert_live_capture_verdict(&events, (start_ms, end_ms), blocked);
    let out = real_capture_ctl(root.path(), &target, "stop");
    assert!(out.status.success(), "stop: {out:?}");
    let final_events = load_host_events(&egress).expect("stopped capture schema");
    assert!(final_events
        .iter()
        .any(|e| e.sni.as_deref() == Some(blocked)));
    assert!(
        final_events
            .iter()
            .all(|e| e.container_addr.starts_with(&format!("{target_ip}:"))),
        "只能記到目標容器 {target_ip}: {final_events:?}"
    );
    assert!(
        !final_events
            .iter()
            .any(|e| e.container_addr.starts_with(&format!("{other_ip}:"))),
        "其他容器 {other_ip} 的外連不得進入目標容器紀錄: {final_events:?}"
    );
    drop(stop);
}

// F-EGR8 / finding #10：WP18 需提供已啟用 IPv6 的預設 Docker bridge 與本地 image。
// 本測試不修改 host 網路設定；缺條件時 --ignored 執行必須失敗。
// THALA_EGRESS_TEST_IMAGE=<image> cargo test -p thala-daemon --test m5_egress_capture_scripts \
//   m5_egr8_ipv6_target_refuses_host_capture -- --ignored --exact --nocapture
#[test]
#[ignore = "需 Linux root 擷取權限、雙棧 Docker bridge 與本地 Python3 image；留 WP18 實跑"]
fn m5_egr8_ipv6_target_refuses_host_capture() {
    let image = std::env::var("THALA_EGRESS_TEST_IMAGE")
        .expect("THALA_EGRESS_TEST_IMAGE: WP18 must provide a local Python3 image");
    let [_, _, target] = egress_container_names(
        std::env::var("THALA_M5_T0_RUN_ID").ok().as_deref(),
        std::env::var("THALA_CONTAINER").ok().as_deref(),
        std::process::id(),
    )
    .expect("T0 egress resource scope must be valid before creating containers");
    start_sleeper(&image, &target);
    let _containers = ContainerCleanup(vec![target.clone()]);
    assert!(
        !container_bridge_ip(&target).is_empty(),
        "dual-stack target needs IPv4"
    );
    let ipv6 = Command::new("docker")
        .args([
            "inspect",
            "--format",
            r#"{{with index .NetworkSettings.Networks "bridge"}}{{.GlobalIPv6Address}}{{end}}"#,
            &target,
        ])
        .output()
        .unwrap();
    assert!(ipv6.status.success(), "{ipv6:?}");
    let ipv6 = String::from_utf8(ipv6.stdout).unwrap();
    ipv6.trim()
        .parse::<std::net::Ipv6Addr>()
        .expect("WP18 must enable IPv6 on the default bridge before this acceptance");
    let root = tempfile::tempdir().unwrap();
    let out = real_capture_ctl(root.path(), &target, "start");
    struct StopCapture<'a>(&'a Path, &'a str);
    impl Drop for StopCapture<'_> {
        fn drop(&mut self) {
            let _ = real_capture_ctl(self.0, self.1, "stop");
        }
    }
    let _stop = StopCapture(root.path(), &target);
    assert_eq!(
        out.status.code(),
        Some(4),
        "IPv6 target must be refused: {out:?}"
    );
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("IPv6")
            || String::from_utf8_lossy(&out.stderr).contains("IPv6"),
        "{out:?}"
    );
    let dir = root.path().join("audit/egress");
    assert!(!dir.join(".state").exists());
    assert!(!fs::read_dir(dir).unwrap().any(|entry| entry
        .unwrap()
        .path()
        .extension()
        .is_some_and(|e| e == "jsonl")));
}

// T0-08: only the resource namespace changes; the real capture validator stays unchanged.
fn egress_container_names(
    run_id: Option<&str>,
    container: Option<&str>,
    pid: u32,
) -> Result<[String; 3], &'static str> {
    // The official B-11 command supplies THALA_CONTAINER. Derive its scope so
    // that callers need no extra flag to avoid the legacy WP18 namespace.
    let container_run = match container.and_then(|name| name.strip_prefix("thala-m5-t0-")) {
        Some(tail) => Some(
            tail.strip_suffix("-runtime")
                .ok_or("invalid T0 runtime name")?,
        ),
        None => None,
    };
    if matches!((run_id, container_run), (Some(explicit), Some(derived)) if explicit != derived) {
        return Err("T0 run id and container must agree");
    }
    let prefix = if let Some(run_id) = run_id.or(container_run) {
        if run_id.is_empty()
            || run_id.len() > 64
            || run_id.starts_with('-')
            || run_id.ends_with('-')
            || !run_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return Err("THALA_M5_T0_RUN_ID must be a T0 run id");
        }
        format!("thala-m5-t0-{run_id}-egress")
    } else {
        "wp18-egress".to_owned()
    };
    Ok(["target", "other", "ipv6"].map(|purpose| format!("{prefix}-{purpose}-{pid}")))
}

#[test]
fn m5_t0_08_egress_resources_use_run_scope() {
    assert_eq!(
        egress_container_names(Some("08-sibling"), None, 42).unwrap(),
        [
            "thala-m5-t0-08-sibling-egress-target-42",
            "thala-m5-t0-08-sibling-egress-other-42",
            "thala-m5-t0-08-sibling-egress-ipv6-42",
        ]
    );
    assert_eq!(
        egress_container_names(None, None, 42).unwrap(),
        [
            "wp18-egress-target-42",
            "wp18-egress-other-42",
            "wp18-egress-ipv6-42"
        ]
    );
    for invalid in [
        "",
        "-run",
        "run-",
        "../run",
        "run other",
        "run/other",
        "run\n",
    ] {
        assert!(
            egress_container_names(Some(invalid), None, 42).is_err(),
            "{invalid:?}"
        );
    }
    assert!(egress_container_names(Some(&"x".repeat(65)), None, 42).is_err());
    assert_eq!(
        egress_container_names(None, Some("thala-m5-t0-08-sibling-runtime"), 42).unwrap(),
        egress_container_names(Some("08-sibling"), None, 42).unwrap(),
    );
    assert!(egress_container_names(
        Some("other-run"),
        Some("thala-m5-t0-08-sibling-runtime"),
        42
    )
    .is_err());
    assert!(egress_container_names(None, Some("thala-m5-t0-08-wrong-suffix"), 42).is_err());
}

// 需 root 驗收用：以命名容器作為目標，流量一律經 docker exec 從目標容器網路命名空間送出。
fn start_sleeper(image: &str, name: &str) {
    let out = Command::new("docker")
        .args([
            "run",
            "-d",
            "--name",
            name,
            "--pull=never",
            "--network=bridge",
            "--cap-drop=ALL",
            "--security-opt",
            "no-new-privileges",
            "--entrypoint",
            "python3",
            image,
            "-c",
            "import time\ntime.sleep(600)\n",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "start {name}: {out:?}");
}

fn container_bridge_ip(name: &str) -> String {
    let out = Command::new("docker")
        .args([
            "inspect",
            "--format",
            r#"{{with index .NetworkSettings.Networks "bridge"}}{{.IPAddress}}{{end}}"#,
            name,
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "inspect {name}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

struct ContainerCleanup(Vec<String>);
impl Drop for ContainerCleanup {
    fn drop(&mut self) {
        for name in &self.0 {
            let _ = Command::new("docker").args(["rm", "-f", name]).output();
        }
    }
}

fn prepare_ops_audit(root: &Path) {
    let audit = root.join("audit");
    fs::create_dir_all(&audit).unwrap();
    let ops = audit.join("ops.jsonl");
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(ops)
        .unwrap();
}

fn initialize_receipt_store(container: &str) {
    let output = Command::new("docker")
        .args([
            "exec",
            "--user",
            "thala-core",
            container,
            "thala-core",
            "--config",
            "/opt/thala/daemon.default.json",
            "--init",
            "--volume-set-key",
            "00000000000000000000000000000000",
        ])
        .output()
        .expect("initialize disposable receipt store");
    assert!(
        output.status.success(),
        "initialize disposable receipt store: {output:?}"
    );
}

fn real_capture_ctl(root: &Path, container: &str, action: &str) -> std::process::Output {
    prepare_ops_audit(root);
    Command::new("bash")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container/thala-ctl"))
        .args(["m5", "egress-capture", action])
        .env("THALA_HOST_ROOT", root)
        .env("THALA_CONTAINER", container)
        .env("HOME", root)
        .env_remove("THALA_HOST_ENV")
        .current_dir(root)
        .output()
        .unwrap()
}
