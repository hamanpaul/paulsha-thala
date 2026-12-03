//! F-EGR10～12：WP8 的 store／取樣／host 歸因半邊；provider 半邊待 WP14。
//!
//! 一般 CI 跑 `cargo test -p thala-daemon --features test-support --test
//! m5_isolation_egress m5_egress_provider -- --nocapture`，包含缺代理、錯配、拒絕與缺 host 證據反例。
//! WP18 root/host 入口（host 須有免密 sudo、conntrack、tshark、docker0；image 須已在本機且含 python3）：
//! `THALA_EGRESS_ROOT_ACCEPTANCE=1 THALA_EGRESS_TEST_IMAGE=<image> cargo test
//! -p thala-daemon --features test-support --test m5_isolation_egress
//! m5_egress_provider::m5_egr -- --ignored --test-threads=1 --nocapture`
//! 一般 CI 明列 ignored；以 --ignored 執行時，缺 opt-in、工具、權限或封包皆失敗。
//!
//! root 場次使用真 Docker 子程序、真 UID、真 /proc/net 與正式 host capture，不手寫 host 事件。
//! F-EGR10 root 只驗代理 UID 上游歸因（依真 socket 注入代理事件）；它沒有執行
//! WP14 shadow worker／CONNECT 代理，呼叫鏈的普通 store 測試亦不作 runtime 證據。
//! WP14 合併後須以其 JevJudgmentPort::for_test + fake TLS endpoint 補驗呼叫→代理→host 完整鏈，
//! F-EGR12 的 302→transport_error 與 host_not_allowed→零上游封包亦屬 WP14 半邊。

use super::{egr_job, egr_job_two, egr_two_job_store, hex_v4, proc_row, proc_text};
use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Command};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use thala_daemon::trial_sampler::{
    container_egress_verdict, job_egress_verdict, load_host_events, sample_proc_net,
};
use thala_domain::capability::ShadowInputRecord;
use thala_domain::digest::Digest;
use thala_domain::ids::{ClaimId, Seq};
use thala_domain::judgment::{JudgmentInput, JudgmentPoint, JudgmentRequest};
use thala_domain::judgment_provider::{
    JudgmentCallOutcomeKind, JudgmentProviderCallRecord, JudgmentProviderKind,
    JudgmentProxyEventRecord, JudgmentProxyRefusalReason, JEV_ENDPOINT_HOST,
};
use thala_domain::persona::Persona;
use thala_domain::trial::{EgressHostEventRecord, EgressVerdict};

fn hosts() -> BTreeSet<String> {
    BTreeSet::from([JEV_ENDPOINT_HOST.into()])
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn proxy(local: &str, remote: &str, window: (u64, u64)) -> JudgmentProxyEventRecord {
    JudgmentProxyEventRecord {
        event_id: String::new(),
        peer_addr: "127.0.0.1:42000".into(),
        peer_uid: Some(23_013),
        target: Some(format!("{JEV_ENDPOINT_HOST}:443")),
        refusal: None,
        upstream_local_addr: Some(local.into()),
        upstream_remote_addr: Some(remote.into()),
        opened_unix_ms: window.0,
        closed_unix_ms: window.1,
        bytes_up: 1,
        bytes_down: 0,
        recorded_seq: Seq(0),
    }
}

fn call(
    connection: &rusqlite::Connection,
    event: &JudgmentProxyEventRecord,
) -> JudgmentProviderCallRecord {
    let request = JudgmentRequest {
        point: JudgmentPoint::AgentModelSelection,
        claim: Some(ClaimId::from("egr-claim-1")),
        input: JudgmentInput::AgentSelection {
            persona: Persona::Builder,
            eligible: Vec::new(),
        },
    };
    let input = thala_store::write::record_shadow_input(
        connection,
        &ShadowInputRecord {
            id: String::new(),
            claim: ClaimId::from("egr-claim-1"),
            job: None,
            request_digest: Digest::of(&request),
            request,
            actual: serde_json::json!("model-x"),
            feature_schema_revision: "f1".into(),
            recorded_unix: event.opened_unix_ms / 1000,
            recorded_seq: Seq(0),
        },
    )
    .unwrap()
    .unwrap();
    JudgmentProviderCallRecord {
        call_id: String::new(),
        provider_id: "jev".into(),
        kind: JudgmentProviderKind::Jev,
        shadow: input.id,
        attempt: 1,
        outcome: JudgmentCallOutcomeKind::Answer,
        http_status: Some(200),
        started_unix_ms: event.opened_unix_ms,
        finished_unix_ms: event.closed_unix_ms,
        local_addr: Some(event.peer_addr.clone()),
        proxy_event: Some(event.event_id.clone()),
        endpoint_host: JEV_ENDPOINT_HOST.into(),
        model: "jev-latest".into(),
        input_tokens: None,
        output_tokens: None,
        cost_micros: 0,
        cost_estimated: true,
        deferral: None,
        recorded_seq: Seq(0),
    }
}

fn assert_chain(
    connection: &rusqlite::Connection,
    event: JudgmentProxyEventRecord,
) -> JudgmentProxyEventRecord {
    let event = thala_store::write::record_judgment_proxy_event(connection, &event).unwrap();
    let valid = call(connection, &event);
    for invalid in [
        JudgmentProviderCallRecord {
            proxy_event: None,
            ..valid.clone()
        },
        JudgmentProviderCallRecord {
            proxy_event: Some("missing-proxy".into()),
            ..valid.clone()
        },
        JudgmentProviderCallRecord {
            local_addr: Some("127.0.0.1:1".into()),
            ..valid.clone()
        },
    ] {
        assert!(
            thala_store::write::record_judgment_provider_call(connection, &invalid).is_err(),
            "missing or mismatched call→proxy must be rejected"
        );
    }
    thala_store::write::record_judgment_provider_call(connection, &valid).unwrap();
    let calls = thala_store::facts::load_judgment_provider_calls(connection).unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].proxy_event.as_deref(),
        Some(event.event_id.as_str())
    );
    assert_eq!(
        calls[0].local_addr.as_deref(),
        Some(event.peer_addr.as_str())
    );
    let loaded = thala_store::facts::load_judgment_proxy_events(connection).unwrap();
    assert_eq!(loaded, vec![event.clone()]);
    event
}

fn job_verdict(
    connection: &rusqlite::Connection,
    job: &thala_domain::job::JobRef,
    window: (u64, u64),
    events: &[EgressHostEventRecord],
    proxies: &[JudgmentProxyEventRecord],
    ips: &BTreeSet<String>,
) -> EgressVerdict {
    job_egress_verdict(
        connection,
        job,
        window,
        events,
        &BTreeSet::from(["job.invalid".into()]),
        ips,
        proxies,
        &hosts(),
    )
    .unwrap()
}

fn container_verdict(
    connection: &rusqlite::Connection,
    window: (u64, u64),
    events: &[EgressHostEventRecord],
    proxies: &[JudgmentProxyEventRecord],
) -> Vec<EgressVerdict> {
    container_egress_verdict(
        connection,
        window,
        events,
        proxies,
        &hosts(),
        &hosts(),
        23_013,
        &[],
    )
    .unwrap()
}

#[test]
fn m5_egr10_store_chain_and_attribution_counterexamples() {
    let connection = egr_two_job_store();
    let window = (1000, 2000);
    let remote = "203.0.113.8:443";
    sample_proc_net(
        &connection,
        true,
        "tcp",
        &proc_text(&[
            proc_row(
                &hex_v4([172, 17, 0, 2], 41001),
                &hex_v4([192, 0, 2, 1], 443),
                "01",
                24100,
            ),
            proc_row(
                &hex_v4([172, 17, 0, 2], 41002),
                &hex_v4([192, 0, 2, 2], 443),
                "01",
                24101,
            ),
            proc_row(
                &hex_v4([172, 17, 0, 2], 41003),
                &hex_v4([203, 0, 113, 8], 443),
                "01",
                23014,
            ),
        ]),
        1500,
    )
    .unwrap();
    let event = assert_chain(&connection, proxy("172.17.0.2:41003", remote, window));
    let host = EgressHostEventRecord {
        observed_unix_ms: 1500,
        container_addr: "172.17.0.2:41003".into(),
        remote_addr: remote.into(),
        proto: "tcp".into(),
        sni: Some(JEV_ENDPOINT_HOST.into()),
        dns_qname: None,
        session: "unit".into(),
    };
    for job in [egr_job(), egr_job_two()] {
        let verdict = |proxies: &[JudgmentProxyEventRecord], events: &[EgressHostEventRecord]| {
            job_verdict(&connection, &job, window, events, proxies, &BTreeSet::new())
        };
        assert_eq!(
            verdict(std::slice::from_ref(&event), std::slice::from_ref(&host)),
            EgressVerdict::Clean
        );
        let mut wrong_address = event.clone();
        wrong_address.upstream_local_addr = Some("172.17.0.2:1".into());
        let mut wrong_time = event.clone();
        wrong_time.opened_unix_ms = 3001;
        wrong_time.closed_unix_ms = 4000;
        let mut refused = event.clone();
        refused.refusal = Some(JudgmentProxyRefusalReason::HostNotAllowed);
        for proxies in [vec![], vec![wrong_address], vec![wrong_time], vec![refused]] {
            assert!(
                matches!(verdict(&proxies, std::slice::from_ref(&host)), EgressVerdict::Violation { job:Some(ref found), .. } if *found == job)
            );
        }
        assert_eq!(
            verdict(std::slice::from_ref(&event), &[]),
            EgressVerdict::NoHostEvidence
        );
    }
    assert!(container_verdict(&connection, window, &[host], &[event]).is_empty());
}

// finding #4：正式擷取中 conntrack NEW／DESTROY 列沒有 SNI，tshark 另列同五元組的 ClientHello。
// 合法代理連線的無名列必須與名稱列關聯，不得因遠端 IP 不在 job 白名單而誤判 job／容器層違規。
#[test]
fn m5_egr10_unnamed_conntrack_rows_join_connection_name() {
    let connection = egr_two_job_store();
    let window = (1000, 2000);
    let remote = "203.0.113.8:443";
    sample_proc_net(
        &connection,
        true,
        "tcp",
        &proc_text(&[
            proc_row(
                &hex_v4([172, 17, 0, 2], 41001),
                &hex_v4([192, 0, 2, 1], 443),
                "01",
                24100,
            ),
            proc_row(
                &hex_v4([172, 17, 0, 2], 41002),
                &hex_v4([192, 0, 2, 2], 443),
                "01",
                24101,
            ),
            proc_row(
                &hex_v4([172, 17, 0, 2], 41003),
                &hex_v4([203, 0, 113, 8], 443),
                "01",
                23014,
            ),
        ]),
        1500,
    )
    .unwrap();
    let event = thala_store::write::record_judgment_proxy_event(
        &connection,
        &proxy("172.17.0.2:41003", remote, window),
    )
    .unwrap();
    let row = |at: u64, container: &str, remote: &str, sni: Option<&str>| EgressHostEventRecord {
        observed_unix_ms: at,
        container_addr: container.into(),
        remote_addr: remote.into(),
        proto: "tcp".into(),
        sni: sni.map(Into::into),
        dns_qname: None,
        session: "unit".into(),
    };
    let events = vec![
        row(1400, "172.17.0.2:41003", remote, None), // conntrack NEW（無名）
        row(1405, "172.17.0.2:41003", remote, Some(JEV_ENDPOINT_HOST)), // tshark ClientHello
        row(1900, "172.17.0.2:41003", remote, None), // conntrack DESTROY（無名）
    ];
    for job in [egr_job(), egr_job_two()] {
        assert_eq!(
            job_verdict(
                &connection,
                &job,
                window,
                &events,
                std::slice::from_ref(&event),
                &BTreeSet::new()
            ),
            EgressVerdict::Clean
        );
    }
    assert!(
        container_verdict(&connection, window, &events, std::slice::from_ref(&event)).is_empty()
    );
    // 反例：同樣無名、沒有任何名稱證據的連線仍以 IP 白名單判定（不得被關聯遮蔽）。
    let unnamed = vec![row(1400, "172.17.0.2:41004", "198.51.100.9:443", None)];
    assert!(matches!(
        job_verdict(&connection, &egr_job(), window, &unnamed, &[], &BTreeSet::new()),
        EgressVerdict::Violation { job: Some(ref found), .. } if *found == egr_job()
    ));
}

#[test]
fn m5_egr11_unmatched_provider_is_never_clean() {
    let connection = egr_two_job_store();
    let host = EgressHostEventRecord {
        observed_unix_ms: 1500,
        container_addr: "172.17.0.2:41003".into(),
        remote_addr: "203.0.113.8:443".into(),
        proto: "tcp".into(),
        sni: Some(JEV_ENDPOINT_HOST.into()),
        dns_qname: None,
        session: "unit".into(),
    };
    sample_proc_net(
        &connection,
        true,
        "tcp",
        &proc_text(&[proc_row(
            &hex_v4([172, 17, 0, 2], 41003),
            &hex_v4([203, 0, 113, 8], 443),
            "01",
            24100,
        )]),
        1500,
    )
    .unwrap();
    assert!(
        matches!(job_verdict(&connection, &egr_job(), (1000,2000), std::slice::from_ref(&host), &[], &BTreeSet::new()),
        EgressVerdict::Violation { job:Some(job), .. } if job == egr_job())
    );
    assert!(matches!(
        container_verdict(&connection, (1000, 2000), &[host], &[]).as_slice(),
        [EgressVerdict::JudgmentProxyBypass { .. }]
    ));
}

#[test]
fn m5_egr12_daemon_violation_and_missing_host_evidence() {
    let connection = egr_two_job_store();
    let host = EgressHostEventRecord {
        observed_unix_ms: 1500,
        container_addr: "172.17.0.2:41003".into(),
        remote_addr: "192.0.2.8:443".into(),
        proto: "tcp".into(),
        sni: Some("outside.invalid".into()),
        dns_qname: None,
        session: "unit".into(),
    };
    assert!(matches!(
        container_verdict(&connection, (1000, 2000), &[host], &[]).as_slice(),
        [EgressVerdict::Violation { job: None, .. }]
    ));
    assert_eq!(
        container_verdict(&connection, (1000, 2000), &[], &[]),
        vec![EgressVerdict::NoHostEvidence]
    );
}

struct Capture {
    root: tempfile::TempDir,
    container: String,
}

fn prepare_ops_audit(root: &Path) {
    let audit = root.join("audit");
    fs::create_dir_all(&audit).unwrap();
    let ops = audit.join("ops.jsonl");
    fs::OpenOptions::new()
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

impl Capture {
    // finding #5：host capture 只收目標容器的來源，因此必須指定真實存在、執行中的目標容器名稱。
    fn start(container: &str) -> Self {
        let capture = Self {
            root: tempfile::tempdir().unwrap(),
            container: container.to_owned(),
        };
        prepare_ops_audit(capture.root.path());
        let out = capture.ctl("start");
        assert!(out.status.success(), "host capture prerequisites: {out:?}");
        capture
    }
    fn ctl(&self, action: &str) -> std::process::Output {
        Command::new("bash")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container/thala-ctl"))
            .args(["m5", "egress-capture", action])
            .env("THALA_HOST_ROOT", self.root.path())
            .env("THALA_CONTAINER", &self.container)
            .env("HOME", self.root.path())
            .env_remove("THALA_HOST_ENV")
            .current_dir(self.root.path())
            .output()
            .unwrap()
    }
    fn events(&self, locals: &[String]) -> Vec<EgressHostEventRecord> {
        load_host_events(&self.root.path().join("audit/egress"))
            .unwrap()
            .into_iter()
            .filter(|event| locals.contains(&event.container_addr))
            .collect()
    }
}
impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.ctl("stop");
    }
}

struct Traffic(Child);
impl Drop for Traffic {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

// Test-only traffic generator. Each child drops supplementary groups and all UID/GID slots before
// opening its socket. Pipes keep all sockets live until /proc is captured; no public endpoint is used.
const TRAFFIC: &str = r#"
import json, os, socket, ssl, sys
gateway = sys.argv[1]
uids = [int(x) for x in sys.argv[2].split(',')]
names = sys.argv[3].split(',')
port = int(sys.argv[4])
children, locals = [], []
for uid, name in zip(uids, names):
    rd, wr = os.pipe()
    pid = os.fork()
    if pid == 0:
        os.close(rd)
        if uid != os.getuid():
            os.setgroups([]); os.setgid(uid); os.setuid(uid)
        raw = socket.create_connection((gateway, port), timeout=5)
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        ctx.check_hostname = False; ctx.verify_mode = ssl.CERT_NONE
        stream = ctx.wrap_socket(raw, server_hostname=name, do_handshake_on_connect=False)
        stream.setblocking(False)
        try: stream.do_handshake()
        except ssl.SSLWantReadError: pass
        address = '%s:%s' % stream.getsockname()
        os.write(wr, (address+'\n').encode()); os.close(wr)
        sys.stdin.buffer.read(1)
        os._exit(0)
    os.close(wr)
    with os.fdopen(rd) as pipe: locals.append(pipe.readline().strip())
    children.append(pid)
short_locals = []
short_elapsed_ms = None
if len(sys.argv) > 5 and sys.argv[5] == 'short':
    import time
    uid = uids[0]
    rd, wr = os.pipe()
    pid = os.fork()
    if pid == 0:
        os.close(rd)
        if uid != os.getuid():
            os.setgroups([]); os.setgid(uid); os.setuid(uid)
        started = time.monotonic()
        raw = socket.create_connection((gateway, port), timeout=5)
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        ctx.check_hostname = False; ctx.verify_mode = ssl.CERT_NONE
        stream = ctx.wrap_socket(raw, server_hostname=names[0], do_handshake_on_connect=False)
        stream.setblocking(False)
        try: stream.do_handshake()
        except ssl.SSLWantReadError: pass
        address = '%s:%s' % stream.getsockname()
        stream.close()
        elapsed_ms = (time.monotonic() - started) * 1000
        os.write(wr, ('%s\t%.3f\n' % (address, elapsed_ms)).encode()); os.close(wr)
        os._exit(0)
    os.close(wr)
    with os.fdopen(rd) as pipe:
        address, elapsed = pipe.readline().strip().split('\t')
        short_locals.append(address)
        short_elapsed_ms = float(elapsed)
    _, status = os.waitpid(pid, 0)
    if status: raise RuntimeError('short-flow child failed')
print(json.dumps({'locals':locals + short_locals, 'short_locals':short_locals, 'short_elapsed_ms':short_elapsed_ms, 'tcp':open('/proc/net/tcp').read()}), flush=True)
for pid in children:
    _, status = os.waitpid(pid, 0)
    if status: raise RuntimeError('traffic child failed')
"#;

#[test]
fn m5_egr10_cross_process_sampler_uses_live_kernel_sockets() {
    // 普通 CI 先驗證相同 traffic driver 的程序同步、真 /proc 解析與清理。
    // 同 UID 不證明租約隔離；不同 UID 與 host capture 留給上列 root 入口。
    let root = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let uid = std::fs::metadata(root.path()).unwrap();
    use std::os::unix::fs::MetadataExt;
    let uid = uid.uid();
    let mut traffic = Traffic(
        Command::new("python3")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", root.path())
            .current_dir(root.path())
            .args([
                "-c",
                TRAFFIC,
                "127.0.0.1",
                &format!("{uid},{uid}"),
                "job.invalid,job.invalid",
                &listener.local_addr().unwrap().port().to_string(),
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::inherit())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut peers = Vec::new();
    while peers.len() < 2 {
        match listener.accept() {
            Ok((peer, _)) => peers.push(peer),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(
                    Instant::now() < deadline,
                    "traffic driver failed to open both sockets"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("listener: {error}"),
        }
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let stdout = traffic.0.stdout.take().unwrap();
    std::thread::spawn(move || {
        use std::io::BufRead;
        let line = std::io::BufReader::new(stdout)
            .lines()
            .next()
            .unwrap()
            .unwrap();
        let _ = tx.send(line);
    });
    let output: serde_json::Value = serde_json::from_str(
        &rx.recv_timeout(Duration::from_secs(5))
            .expect("live snapshot missing"),
    )
    .unwrap();
    let locals: Vec<String> = serde_json::from_value(output["locals"].clone()).unwrap();
    assert_eq!(locals.len(), 2);
    assert_ne!(
        locals[0], locals[1],
        "distinct processes must own distinct sockets"
    );
    let connection = egr_two_job_store();
    connection
        .execute(
            "UPDATE uid_leases SET uid=?1, gid=?1 WHERE lease_id='lease-1'",
            [uid],
        )
        .unwrap();
    let at = now();
    sample_proc_net(
        &connection,
        true,
        "tcp",
        output["tcp"].as_str().unwrap(),
        at,
    )
    .unwrap();
    let samples = thala_store::facts::load_egress_samples(&connection).unwrap();
    assert_eq!(
        samples
            .iter()
            .filter(|row| row.job == Some(egr_job())
                && row.uid == Some(uid)
                && row.socket_state == "ESTABLISHED"
                && row.remote_addr == listener.local_addr().unwrap().to_string())
            .count(),
        2
    );
    assert_eq!(
        job_verdict(
            &connection,
            &egr_job(),
            (at, at),
            &[],
            &[],
            &BTreeSet::new()
        ),
        EgressVerdict::NoHostEvidence
    );
    traffic.0.stdin.take();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = traffic.0.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        assert!(
            Instant::now() < deadline,
            "traffic children failed to exit on EOF"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(unix)]
#[test]
fn m5_jpx3_test_hook_omits_proxy_and_redirect_is_not_followed() {
    use std::os::unix::fs::PermissionsExt;

    use thala_daemon::judgment_provider::{JevJudgmentPort, JudgmentProviderPort};
    use thala_domain::judgment::JudgmentReply;
    use thala_domain::judgment_provider::JudgmentOutboundRecord;
    use thala_domain::persona::Persona;

    let root = tempfile::tempdir().expect("tempdir");
    let body_dir = root.path().join("body");
    std::fs::create_dir(&body_dir).expect("body dir");
    let key_path = root.path().join("key");
    std::fs::write(&key_path, "SENTINELabcdefgh1234\n").expect("fake key");
    let argv_path = root.path().join("argv");
    let curl_path = root.path().join("fake-curl");
    let curl_script = format!(
        "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$@\" > '{}'\ncat >/dev/null\nprintf '\\n127.0.0.1:43210 200 302'\n",
        argv_path.display()
    );
    std::fs::write(&curl_path, curl_script).expect("fake curl");
    let mut permissions = std::fs::metadata(&curl_path).unwrap().permissions();
    permissions.set_mode(0o700);
    std::fs::set_permissions(&curl_path, permissions).unwrap();
    let provider_record: thala_domain::judgment_provider::JudgmentProviderRecord =
        serde_json::from_value(serde_json::json!({
            "provider_id":"jev-test", "kind":"jev", "model":"jev-latest",
            "qualification":{"model_rev":"jev-latest","criteria_rev":"c1","schema_rev":"s1","domain":"thala","dataset_rev":"d1"},
            "question_revision":"m5-q-1", "credential_file":"jev/key",
            "points":["agent_model_selection"], "timeout_ms":10000,
            "connect_timeout_ms":5000, "max_attempts":2, "max_calls_per_hour":120,
            "monthly_cost_cap_micros":5000000, "per_call_upper_bound_micros":20000
        }))
        .expect("valid JEV record");
    let provider = JevJudgmentPort::for_test(
        provider_record,
        &curl_path,
        &body_dir,
        &key_path,
        vec!["omit_proxy".into()],
        None,
    );
    let (reply, call) = provider.ask(
        "jpx3-shadow",
        &JudgmentOutboundRecord::AgentModelSelection {
            persona: Persona::Builder,
            eligible: vec![thala_domain::judgment_provider::JudgmentModelRef {
                harness: thala_domain::agent::HarnessKind::Codex,
                model: "gpt-6.1-sol".into(),
            }],
        },
        1,
        2_000,
    );
    assert!(
        reply == JudgmentReply::Unavailable,
        "{reply:?}; call={call:?}; argv={:?}",
        std::fs::read_to_string(&argv_path)
    );
    assert_eq!(call.outcome, JudgmentCallOutcomeKind::TransportError);
    let argv = std::fs::read_to_string(argv_path).expect("captured curl argv");
    assert!(!argv.lines().any(|arg| arg == "--proxy"));
    assert!(!argv.contains("127.0.0.1:39443"));
    assert!(!argv.lines().any(|arg| arg == "--proxytunnel"));
    assert!(argv.lines().any(|arg| arg == "--max-redirs"));
    assert!(argv.lines().any(|arg| arg == "0"));
}

#[test]
fn m5_egr_root_acceptance_is_ignored_and_requires_opt_in() {
    let executable = std::env::current_exe().unwrap();
    for (name, gate) in [
        (
            "m5_egress_provider::m5_egr10_provider_egress_attributed_to_daemon_not_job",
            "THALA_JUDGMENT_ROOT_ACCEPTANCE",
        ),
        (
            "m5_egress_provider::m5_egr11_provider_host_without_proxy_event_is_flagged",
            "THALA_EGRESS_ROOT_ACCEPTANCE",
        ),
        (
            "m5_egress_provider::m5_egr12_daemon_egress_outside_provider_host_detected",
            "THALA_JUDGMENT_ROOT_ACCEPTANCE",
        ),
        (
            "m5_egress_provider::m5_jpx3_direct_bypass_detected_by_sampler_and_host",
            "THALA_JUDGMENT_ROOT_ACCEPTANCE",
        ),
    ] {
        let listed = Command::new(&executable)
            .args([name, "--exact", "--ignored", "--list"])
            .output()
            .unwrap();
        assert!(listed.status.success());
        assert!(
            String::from_utf8_lossy(&listed.stdout)
                .lines()
                .any(|line| line == format!("{name}: test")),
            "{name} must be explicitly ignored, not reported as passed"
        );
        for opt_in in [None, Some("0")] {
            let mut command = Command::new(&executable);
            command
                .args([name, "--exact", "--ignored", "--nocapture"])
                .env_remove("THALA_EGRESS_TEST_IMAGE");
            if let Some(value) = opt_in {
                command.env("THALA_EGRESS_ROOT_ACCEPTANCE", value);
            } else {
                command.env_remove("THALA_EGRESS_ROOT_ACCEPTANCE");
            }
            let output = command.output().unwrap();
            let output_text = String::from_utf8_lossy(&output.stderr);
            if gate == "THALA_JUDGMENT_ROOT_ACCEPTANCE" {
                assert!(
                    output.status.success(),
                    "{name} must skip without WP14 opt-in"
                );
                assert!(
                    output_text.contains("NOT RUN:") && output_text.contains(gate),
                    "{name} must report the skip before Docker: {output:?}"
                );
            } else {
                assert!(
                    !output.status.success(),
                    "{name} must reject missing host capture opt-in: {opt_in:?}"
                );
                assert!(
                    output_text.contains(gate),
                    "{name} must reject missing opt-in before Docker: {output:?}"
                );
            }
        }
    }
}

fn judgment_root_acceptance_ready() -> bool {
    for (name, ready, reason) in [
        (
            "THALA_JUDGMENT_ROOT_ACCEPTANCE",
            std::env::var("THALA_JUDGMENT_ROOT_ACCEPTANCE").as_deref() == Ok("1"),
            "需設定 THALA_JUDGMENT_ROOT_ACCEPTANCE=1",
        ),
        (
            "THALA_EGRESS_ROOT_ACCEPTANCE",
            std::env::var("THALA_EGRESS_ROOT_ACCEPTANCE").as_deref() == Ok("1"),
            "需設定 THALA_EGRESS_ROOT_ACCEPTANCE=1",
        ),
        (
            "THALA_EGRESS_TEST_IMAGE",
            std::env::var_os("THALA_EGRESS_TEST_IMAGE").is_some(),
            "需指定本地 THALA_EGRESS_TEST_IMAGE",
        ),
    ] {
        if !ready {
            eprintln!("NOT RUN: {reason}（{name}）");
            return false;
        }
    }
    if !thala_daemon::platform::unix::is_root() {
        eprintln!("NOT RUN: 需 root 執行 WP14 host 驗收");
        return false;
    }
    true
}

fn root_case(
    uids: &[u32],
    names: &[&str],
    check: impl FnOnce(&rusqlite::Connection, &[EgressHostEventRecord], &[String], (u64, u64), &str),
) {
    assert_eq!(
        std::env::var("THALA_EGRESS_ROOT_ACCEPTANCE").as_deref(),
        Ok("1"),
        "WP18 host 擷取驗收需設定 THALA_EGRESS_ROOT_ACCEPTANCE=1；WP14 provider 半邊待驗"
    );
    let image = std::env::var("THALA_EGRESS_TEST_IMAGE").expect("local Python3 image required");
    let inspect = Command::new("docker")
        .args(["image", "inspect", &image])
        .output()
        .unwrap();
    assert!(
        inspect.status.success(),
        "image must exist locally: {inspect:?}"
    );
    let network = Command::new("docker")
        .args([
            "network",
            "inspect",
            "bridge",
            "--format",
            "{{(index .IPAM.Config 0).Gateway}}",
        ])
        .output()
        .unwrap();
    assert!(network.status.success(), "{network:?}");
    let gateway = String::from_utf8(network.stdout).unwrap().trim().to_owned();
    let listener =
        TcpListener::bind((gateway.as_str(), 443)).expect("docker bridge port 443 must be free");
    listener.set_nonblocking(true).unwrap();
    let container_name = format!("thala-egr-{}-{}", std::process::id(), now());
    struct Remove(String);
    impl Drop for Remove {
        fn drop(&mut self) {
            let _ = Command::new("docker").args(["rm", "-f", &self.0]).output();
        }
    }
    let _remove = Remove(container_name.clone());
    // 目標容器先存在，正式 capture 才能解析它的 bridge 位址；流量以 docker exec 從它的網路命名空間送出。
    let created = Command::new("docker")
        .args([
            "run",
            "-d",
            "--pull=never",
            "--name",
            &container_name,
            "--network=bridge",
            "--user=0",
            "--cap-drop=ALL",
            "--cap-add=SETUID",
            "--cap-add=SETGID",
            "--security-opt=no-new-privileges",
            "--entrypoint",
            "python3",
            &image,
            "-c",
            "import time\ntime.sleep(600)\n",
        ])
        .output()
        .unwrap();
    assert!(created.status.success(), "target container: {created:?}");
    initialize_receipt_store(&container_name);
    let capture = Capture::start(&container_name);
    std::thread::sleep(Duration::from_secs(2));
    let window_start = now();
    let mut traffic = Traffic(
        Command::new("docker")
            .args([
                "exec",
                "-i",
                &container_name,
                "python3",
                "-c",
                TRAFFIC,
                &gateway,
                &uids
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(","),
                &names.join(","),
                "443",
                if uids == [23_013] { "short" } else { "hold" },
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::inherit())
            .spawn()
            .unwrap(),
    );
    // Consume real ClientHellos but keep server sockets open through the snapshot and assertions.
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut peers = Vec::new();
    while peers.len() < uids.len() {
        match listener.accept() {
            Ok((mut peer, _)) => {
                peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut hello = [0; 16384];
                assert!(
                    peer.read(&mut hello).unwrap() > 0,
                    "TLS ClientHello required"
                );
                peers.push(peer);
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(Instant::now() < deadline, "missing traffic child");
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) => panic!("listener: {error}"),
        }
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let stdout = traffic.0.stdout.take().unwrap();
    std::thread::spawn(move || {
        use std::io::BufRead;
        let line = std::io::BufReader::new(stdout)
            .lines()
            .next()
            .unwrap()
            .unwrap();
        let _ = tx.send(line);
    });
    let output: serde_json::Value = serde_json::from_str(
        &rx.recv_timeout(Duration::from_secs(10))
            .expect("/proc snapshot missing"),
    )
    .unwrap();
    let locals: Vec<String> = serde_json::from_value(output["locals"].clone()).unwrap();
    let short_locals: Vec<String> = serde_json::from_value(output["short_locals"].clone()).unwrap();
    assert_eq!(locals.len(), uids.len() + short_locals.len());
    if uids == [23_013] {
        assert_eq!(short_locals.len(), 1);
        assert!(output["short_elapsed_ms"].as_f64().unwrap() < 100.0);
    }
    let connection = egr_two_job_store();
    sample_proc_net(
        &connection,
        true,
        "tcp",
        output["tcp"].as_str().unwrap(),
        now(),
    )
    .unwrap();
    let samples = thala_store::facts::load_egress_samples(&connection).unwrap();
    for uid in uids {
        assert!(
            samples
                .iter()
                .any(|sample| sample.uid == Some(*uid)
                    && sample.remote_addr == format!("{gateway}:443")),
            "real UID {uid} socket missing: {samples:?}"
        );
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let events = loop {
        let events = capture.events(&locals);
        if names.iter().all(|name| {
            events
                .iter()
                .any(|event| event.sni.as_deref() == Some(name))
        }) {
            break events;
        }
        assert!(
            Instant::now() < deadline,
            "real SNI capture missing: {events:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    check(
        &connection,
        &events,
        &locals,
        (window_start, now()),
        &gateway,
    );
    traffic.0.stdin.take();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = traffic.0.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        assert!(
            Instant::now() < deadline,
            "traffic children failed to terminate"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let stop = capture.ctl("stop");
    assert!(stop.status.success(), "capture stop: {stop:?}");
}

#[test]
#[ignore = "WP18：需 THALA_JUDGMENT_ROOT_ACCEPTANCE=1、THALA_EGRESS_ROOT_ACCEPTANCE=1、root、本地 Python3 image、Docker 與 host 擷取權限"]
fn m5_egr10_provider_egress_attributed_to_daemon_not_job() {
    if !judgment_root_acceptance_ready() {
        return;
    }
    root_case(
        &[24100, 24101, 23014],
        &["job.invalid", "job.invalid", JEV_ENDPOINT_HOST],
        |connection, events, locals, window, gateway| {
            // The container's proxy-UID socket is the upstream leg. Store the matching
            // provider-call→proxy-event edge and require the host event's container address
            // to close the attribution chain.
            let event = assert_chain(
                connection,
                proxy(&locals[2], &format!("{gateway}:443"), window),
            );
            assert!(
                events.iter().any(|host| {
                    host.sni.as_deref() == Some(JEV_ENDPOINT_HOST)
                        && host.container_addr == locals[2]
                        && host.remote_addr == format!("{gateway}:443")
                }),
                "provider upstream must match a captured host event: {events:?}"
            );
            for job in [egr_job(), egr_job_two()] {
                assert_eq!(
                    job_verdict(
                        connection,
                        &job,
                        window,
                        events,
                        std::slice::from_ref(&event),
                        &BTreeSet::new()
                    ),
                    EgressVerdict::Clean
                );
                assert!(matches!(
                    job_verdict(connection, &job, window, events, &[], &BTreeSet::new()),
                    EgressVerdict::Violation { .. }
                ));
            }
        },
    );
}

#[test]
#[ignore = "需 THALA_JUDGMENT_ROOT_ACCEPTANCE=1、root、THALA_EGRESS_ROOT_ACCEPTANCE=1、本地 Python3 image、Docker 與 host 擷取權限"]
fn m5_jpx3_direct_bypass_detected_by_sampler_and_host() {
    if !judgment_root_acceptance_ready() {
        return;
    }
    root_case(
        &[23_013],
        &[JEV_ENDPOINT_HOST],
        |connection, events, locals, window, _gateway| {
            let samples = thala_store::facts::load_egress_samples(connection).unwrap();
            assert!(
                samples.iter().any(|sample| {
                    sample.uid == Some(23_013)
                        && sample.remote_addr.ends_with(":443")
                        && !sample.remote_addr.starts_with("127.")
                }),
                "sampler must observe a direct judgment-UID socket: {samples:?}"
            );
            let bypass_sources: BTreeSet<_> = events
                .iter()
                .filter(|event| event.sni.as_deref() == Some(JEV_ENDPOINT_HOST))
                .map(|event| event.container_addr.as_str())
                .collect();
            assert!(
                bypass_sources.len() >= 2 && bypass_sources.iter().all(|addr| locals.contains(&addr.to_string())),
                "host capture must observe both the held flow and <100 ms bypass replay: {events:?}"
            );
            assert!(container_verdict(connection, window, events, &[])
                .iter()
                .any(|verdict| matches!(verdict, EgressVerdict::JudgmentProxyBypass { .. })));
        },
    );
}

#[test]
#[ignore = "WP18：需 THALA_EGRESS_ROOT_ACCEPTANCE=1、本地 Python3 image、Docker 與 host root 擷取權限"]
fn m5_egr11_provider_host_without_proxy_event_is_flagged() {
    root_case(
        &[24100],
        &[JEV_ENDPOINT_HOST],
        |connection, events, _, window, gateway| {
            assert!(
                matches!(job_verdict(connection, &egr_job(), window, events, &[], &BTreeSet::from([gateway.into()])), EgressVerdict::Violation { job:Some(job), .. } if job == egr_job())
            );
        },
    );
    // The job child and its container have ended before the independent judgment-UID connection.
    root_case(
        &[23013],
        &[JEV_ENDPOINT_HOST],
        |connection, events, _, window, _| {
            assert!(container_verdict(connection, window, events, &[])
                .iter()
                .any(|verdict| matches!(verdict, EgressVerdict::JudgmentProxyBypass { .. })));
        },
    );
}

#[test]
#[ignore = "WP18：需 THALA_JUDGMENT_ROOT_ACCEPTANCE=1、THALA_EGRESS_ROOT_ACCEPTANCE=1、root、本地 Python3 image、Docker 與 host 擷取權限"]
fn m5_egr12_daemon_egress_outside_provider_host_detected() {
    if !judgment_root_acceptance_ready() {
        return;
    }
    root_case(
        &[0],
        &["outside.invalid"],
        |connection, events, _, window, _| {
            eprintln!("HALF: WP8 daemon/capture verdict; 302 transport_error and CONNECT host_not_allowed pending WP14");
            assert!(matches!(
                container_verdict(connection, window, events, &[]).as_slice(),
                [EgressVerdict::Violation { job: None, .. }]
            ));
            assert_eq!(
                container_verdict(connection, window, &[], &[]),
                vec![EgressVerdict::NoHostEvidence]
            );
        },
    );
}
