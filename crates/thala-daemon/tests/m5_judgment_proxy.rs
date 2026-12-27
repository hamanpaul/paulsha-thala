//! WP14-27：`thala-judgment-proxy` 本體（規格 §10.6 第 1～4 點；F-JPX1、F-JPX7 代理端）。
#![cfg(all(target_os = "linux", feature = "test-support"))]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use thala_daemon::judgment_provider::proxy::{bind_and_self_check_for_test, serve_for_test};
use thala_domain::judgment_provider::{JudgmentProxyEventRecord, JudgmentProxyRefusalReason};

type Resolver = Arc<dyn Fn(&str, u16) -> std::io::Result<Vec<SocketAddr>> + Send + Sync>;

struct SharedBuf(Arc<Mutex<Vec<u8>>>);

impl Write for SharedBuf {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn my_uid() -> u32 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|l| l.starts_with("Uid:")).unwrap();
    line.split_whitespace().nth(2).unwrap().parse().unwrap()
}

struct Harness {
    addr: SocketAddr,
    out: Arc<Mutex<Vec<u8>>>,
}

fn start(allowed_uid: u32, resolver: Resolver, allow_non_public: bool) -> Harness {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let out = Arc::new(Mutex::new(Vec::new()));
    let sink: Arc<Mutex<SharedBuf>> = Arc::new(Mutex::new(SharedBuf(out.clone())));
    let reader = Arc::new(|| std::fs::read_to_string("/proc/net/tcp").ok());
    std::thread::spawn(move || {
        serve_for_test(
            listener,
            allowed_uid,
            10,
            reader,
            resolver,
            allow_non_public,
            sink,
        )
    });
    Harness { addr, out }
}

fn fixed(addrs: Vec<SocketAddr>) -> Resolver {
    Arc::new(move |_, _| Ok(addrs.clone()))
}

fn exchange(addr: SocketAddr, request: &[u8]) -> String {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(6)))
        .unwrap();
    let _ = stream.write_all(request);
    let mut buf = Vec::new();
    let _ = stream.read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

fn events(harness: &Harness, count: usize) -> Vec<JudgmentProxyEventRecord> {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let text = String::from_utf8(harness.out.lock().unwrap().clone()).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        if lines.len() >= count || Instant::now() > deadline {
            assert_eq!(lines.len(), count, "每請求恰一行事件：{text}");
            return lines
                .iter()
                .enumerate()
                .map(|(index, line)| {
                    let mut value: serde_json::Value = serde_json::from_str(line).unwrap();
                    let object = value.as_object_mut().unwrap();
                    assert!(!object.contains_key("event_id"));
                    assert!(!object.contains_key("recorded_seq"));
                    object.insert("event_id".into(), format!("jpx-{index}").into());
                    object.insert("recorded_seq".into(), 1.into());
                    serde_json::from_value(value).expect("符合 JudgmentProxyEventRecord")
                })
                .collect();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn refusal(event: &JudgmentProxyEventRecord) -> &JudgmentProxyRefusalReason {
    event.refusal.as_ref().expect("應被拒絕")
}

const NO_UPSTREAM: fn() -> Resolver = || fixed(Vec::new());

#[test]
fn m5_jpx1_proxy_allows_only_jev_endpoint_443() {
    let harness = start(my_uid(), NO_UPSTREAM(), false);
    let cases: &[(&str, &str)] = &[
        ("CONNECT evil.example:443 HTTP/1.1\r\n\r\n", "HTTP/1.1 403"),
        ("CONNECT 1.2.3.4:443 HTTP/1.1\r\n\r\n", "HTTP/1.1 403"),
        ("CONNECT [::1]:443 HTTP/1.1\r\n\r\n", "HTTP/1.1 403"),
        (
            "CONNECT api.typesafe.ai:8443 HTTP/1.1\r\n\r\n",
            "HTTP/1.1 403",
        ),
        (
            "CONNECT API.TYPESAFE.AI:443 HTTP/1.1\r\n\r\n",
            "HTTP/1.1 403",
        ),
        (
            "CONNECT api.typesafe.ai.:443 HTTP/1.1\r\n\r\n",
            "HTTP/1.1 403",
        ),
        (
            "GET http://api.typesafe.ai/ HTTP/1.1\r\n\r\n",
            "HTTP/1.1 405",
        ),
    ];
    let mut recorded = Vec::new();
    for (index, (request, status)) in cases.iter().enumerate() {
        let reply = exchange(harness.addr, request.as_bytes());
        assert!(reply.starts_with(status), "{request:?} → {reply:?}");
        // 代理先關閉連線再寫事件。每個請求的兩項結果都到齊後，才送下一個。
        recorded = events(&harness, index + 1);
    }
    assert_eq!(
        recorded[0].refusal,
        Some(JudgmentProxyRefusalReason::HostNotAllowed)
    );
    assert_eq!(
        recorded[1].refusal,
        Some(JudgmentProxyRefusalReason::IpLiteral)
    );
    assert_eq!(
        recorded[2].refusal,
        Some(JudgmentProxyRefusalReason::IpLiteral)
    );
    assert_eq!(
        recorded[3].refusal,
        Some(JudgmentProxyRefusalReason::PortNotAllowed { port: 8443 })
    );
    assert_eq!(
        recorded[4].refusal,
        Some(JudgmentProxyRefusalReason::HostNotAllowed)
    );
    assert_eq!(
        recorded[5].refusal,
        Some(JudgmentProxyRefusalReason::HostNotAllowed)
    );
    assert_eq!(
        recorded[6].refusal,
        Some(JudgmentProxyRefusalReason::MethodNotConnect)
    );
    for event in &recorded {
        assert_eq!(event.peer_uid, Some(my_uid()));
        assert!(event.upstream_remote_addr.is_none());
        assert!(event.peer_addr.starts_with("127.0.0.1:"));
        assert!(event.closed_unix_ms >= event.opened_unix_ms);
    }
    assert_eq!(recorded[0].target.as_deref(), Some("evil.example:443"));
}

#[test]
fn m5_jpx1_proxy_rejects_malformed_and_wrong_peer() {
    // 5 KiB 請求頭
    let harness = start(my_uid(), NO_UPSTREAM(), false);
    let mut big = b"CONNECT api.typesafe.ai:443 HTTP/1.1\r\nX: ".to_vec();
    big.extend(std::iter::repeat(b'a').take(5 * 1024));
    big.extend_from_slice(b"\r\n\r\n");
    let _ = exchange(harness.addr, &big);
    // 3 秒未完成：不送終止符
    let started = Instant::now();
    let _ = exchange(harness.addr, b"CONNECT api.typesafe.ai:443 HTTP/1.1\r\n");
    assert!(started.elapsed() >= Duration::from_secs(2));
    let recorded = events(&harness, 2);
    assert_eq!(
        refusal(&recorded[0]),
        &JudgmentProxyRefusalReason::MalformedRequest
    );
    assert_eq!(
        refusal(&recorded[1]),
        &JudgmentProxyRefusalReason::MalformedRequest
    );

    // 對端 uid 不符：立即關閉、不讀請求
    let other = start(my_uid() + 1, NO_UPSTREAM(), false);
    let reply = exchange(other.addr, b"CONNECT api.typesafe.ai:443 HTTP/1.1\r\n\r\n");
    assert_eq!(reply, "");
    let recorded = events(&other, 1);
    assert_eq!(
        refusal(&recorded[0]),
        &JudgmentProxyRefusalReason::PeerUidNotAllowed { uid: my_uid() }
    );
    assert_eq!(recorded[0].peer_uid, Some(my_uid()));
    assert!(recorded[0].target.is_none());

    // 查無對端：PeerUnresolved（重讀 3 次後）
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let out = Arc::new(Mutex::new(Vec::new()));
    let sink: Arc<Mutex<SharedBuf>> = Arc::new(Mutex::new(SharedBuf(out.clone())));
    let reads = Arc::new(AtomicUsize::new(0));
    let counter = reads.clone();
    let reader = Arc::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
        Some(String::new())
    });
    std::thread::spawn(move || {
        serve_for_test(listener, my_uid(), 10, reader, NO_UPSTREAM(), false, sink)
    });
    assert_eq!(
        exchange(addr, b"CONNECT api.typesafe.ai:443 HTTP/1.1\r\n\r\n"),
        ""
    );
    let harness = Harness { addr, out };
    let recorded = events(&harness, 1);
    assert_eq!(
        refusal(&recorded[0]),
        &JudgmentProxyRefusalReason::PeerUnresolved
    );
    assert_eq!(recorded[0].peer_uid, None);
    assert_eq!(reads.load(Ordering::SeqCst), 4, "首讀＋重讀 3 次");
}

#[test]
fn m5_jpx1_proxy_resolved_address_checks() {
    let public_then_private: Vec<SocketAddr> = vec![
        "8.8.8.8:443".parse().unwrap(),
        "10.0.0.5:443".parse().unwrap(),
    ];
    for list in [
        vec!["127.0.0.1:443".parse().unwrap()],
        vec!["10.0.0.1:443".parse().unwrap()],
        public_then_private,
    ] {
        let harness = start(my_uid(), fixed(list), false);
        let reply = exchange(
            harness.addr,
            b"CONNECT api.typesafe.ai:443 HTTP/1.1\r\n\r\n",
        );
        assert!(reply.starts_with("HTTP/1.1 403"), "{reply:?}");
        let recorded = events(&harness, 1);
        assert_eq!(
            refusal(&recorded[0]),
            &JudgmentProxyRefusalReason::ResolvedAddressNotPublic
        );
        assert!(recorded[0].upstream_remote_addr.is_none());
    }
    // 任一位址不公網 → 對任何位址都不連線（含清單內的本機 listener）
    let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
    upstream.set_nonblocking(true).unwrap();
    let list = vec![
        upstream.local_addr().unwrap(),
        "10.0.0.5:443".parse().unwrap(),
    ];
    let harness = start(my_uid(), fixed(list), false);
    let _ = exchange(
        harness.addr,
        b"CONNECT api.typesafe.ai:443 HTTP/1.1\r\n\r\n",
    );
    let _ = events(&harness, 1);
    assert!(upstream.accept().is_err(), "不得有任何連線");
}

#[test]
fn m5_jpx1_proxy_resolves_once_and_tunnels_bytes() {
    let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
    let upstream_addr = upstream.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = upstream.accept().unwrap();
        let mut got = [0_u8; 5];
        stream.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"hello");
        stream.write_all(b"world!!").unwrap();
    });
    // rebinding：第二次解析會回內部位址，但代理只應解析一次。
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let resolver: Resolver = Arc::new(move |host, port| {
        assert_eq!((host, port), ("api.typesafe.ai", 443));
        if counter.fetch_add(1, Ordering::SeqCst) == 0 {
            Ok(vec![upstream_addr])
        } else {
            Ok(vec!["10.0.0.5:443".parse().unwrap()])
        }
    });
    let harness = start(my_uid(), resolver, true);
    let mut stream = TcpStream::connect(harness.addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(6)))
        .unwrap();
    stream
        .write_all(b"CONNECT api.typesafe.ai:443 HTTP/1.1\r\nHost: api.typesafe.ai:443\r\n\r\n")
        .unwrap();
    let status = b"HTTP/1.1 200 Connection Established\r\n\r\n";
    let mut head = vec![0_u8; status.len()];
    stream.read_exact(&mut head).unwrap();
    assert_eq!(head, status);
    stream.write_all(b"hello").unwrap();
    let mut reply = Vec::new();
    stream.read_to_end(&mut reply).unwrap();
    assert_eq!(reply, b"world!!");
    server.join().unwrap();
    drop(stream);

    let recorded = events(&harness, 1);
    let event = &recorded[0];
    assert!(event.refusal.is_none());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        event.upstream_remote_addr.as_deref(),
        Some(upstream_addr.to_string().as_str())
    );
    assert!(event.upstream_local_addr.is_some());
    assert_eq!(event.target.as_deref(), Some("api.typesafe.ai:443"));
    assert_eq!(event.bytes_up, 5);
    assert_eq!(event.bytes_down, 7);
}

#[test]
fn m5_wp14_proxy_self_check_exit_3() {
    // 注入的 LISTEN 列 uid≠self → 退出碼 3。
    let reader = |port: u16, uid: u32| {
        let row = format!(
            "   0: 0100007F:{port:04X} 00000000:0000 0A 00000000:00000000 00:00000000 00000000 {uid} 0 1 1 0 100 0 0 10 0\n"
        );
        move || Some(format!("header\n{row}"))
    };
    let probe = TcpListener::bind("127.0.0.1:0").unwrap();
    let free_port = probe.local_addr().unwrap().port();
    drop(probe);
    assert_eq!(
        bind_and_self_check_for_test(free_port, 23_014, Arc::new(reader(free_port, 1000))).err(),
        Some(3)
    );
    assert!(bind_and_self_check_for_test(0, 23_014, Arc::new(|| None)).is_err());
    // EADDRINUSE → 3
    let busy = TcpListener::bind("127.0.0.1:0").unwrap();
    let busy_port = busy.local_addr().unwrap().port();
    assert_eq!(
        bind_and_self_check_for_test(busy_port, my_uid(), Arc::new(|| None)).err(),
        Some(3)
    );
    // 真實 binary：self-uid 與實際不符 → 退出碼 3
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_thala-judgment-proxy"))
        .args([
            "--port",
            "0",
            "--allowed-uid",
            "23013",
            "--self-uid",
            &(my_uid() + 1).to_string(),
            "--max-conn-secs",
            "20",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(3));
    // 缺參數 → 2
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_thala-judgment-proxy"))
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(2));
    // 自檢通過（注入列 uid＝self）
    let good = bind_and_self_check_for_test(free_port, 23_014, Arc::new(reader(free_port, 23_014)));
    assert!(good.is_ok());
}

// ---------------------------------------------------------------------------
// WP14-28：daemon 代理監管（規格 §10.6 第 1、2(a)、4 點；F-JPX5、F-JPX7 非 root 半邊）。
// 非 root：以同 UID 執行代理，並把 proxy_uid 注入為本程序 UID（比對值由測試決定）。
// ---------------------------------------------------------------------------

use std::net::TcpListener as StdTcpListener;
use std::path::{Path, PathBuf};
use std::sync::Mutex as StdMutex;

use thala_daemon::judgment_provider::{spawn_proxy_supervisor_for_test, ProxySupervisorReceipt};
use thala_domain::projection::{DoctorEntry, DoctorKind};

type Doctors = Arc<StdMutex<Vec<DoctorEntry>>>;

fn proxy_binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_thala-judgment-proxy"))
}

fn free_port() -> u16 {
    let listener = StdTcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

fn prepared_database(dir: &Path) -> PathBuf {
    let path = dir.join("state.sqlite");
    let receipt = thala_store::connection::open_for_migration(&path, None, None).unwrap();
    drop(receipt);
    path
}

fn wait_until(limit: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        if condition() {
            return true;
        }
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn has_doctor(doctors: &Doctors, kind: DoctorKind) -> bool {
    doctors
        .lock()
        .unwrap()
        .iter()
        .any(|entry| entry.kind == kind)
}

fn spawn_supervisor(
    binary: &Path,
    port: u16,
    proxy_uid: u32,
    database: &Path,
    doctors: &Doctors,
) -> ProxySupervisorReceipt {
    spawn_proxy_supervisor_for_test(
        binary,
        port,
        my_uid(),
        proxy_uid,
        database,
        Arc::clone(doctors),
    )
    .expect("supervisor thread must start even when the binary is unavailable")
}

#[test]
fn m5_jpx5_proxy_down_never_falls_back_to_direct() {
    let dir = tempfile::tempdir().unwrap();
    let database = prepared_database(dir.path());
    let doctors: Doctors = Arc::new(StdMutex::new(Vec::new()));
    let port = free_port();
    let supervisor = spawn_supervisor(&proxy_binary(), port, my_uid(), &database, &doctors);

    assert!(
        wait_until(Duration::from_secs(10), || supervisor.proxy_ok()),
        "代理應經監管啟動並通過 listener 自檢"
    );

    supervisor.kill_proxy_for_test();
    assert!(
        wait_until(Duration::from_secs(5), || !supervisor.proxy_ok()),
        "代理被殺後 proxy_ok 必須為 false（worker 據此延後，不直連）"
    );
    // 退避期間埠上沒有任何 listener：curl 只會遇到連線被拒，不會有直連 fallback。
    assert!(
        std::net::TcpStream::connect(("127.0.0.1", port)).is_err(),
        "退避期間不得有任何 listener"
    );
    assert!(
        wait_until(Duration::from_secs(5), || has_doctor(
            &doctors,
            DoctorKind::JudgmentProxyRefused
        )),
        "代理退出應記 doctor JudgmentProxyRefused"
    );

    assert!(
        wait_until(Duration::from_secs(15), || supervisor.proxy_ok()),
        "退避後監管應重啟代理，恢復後呼叫續做"
    );
    supervisor.shutdown();
}

#[test]
fn m5_jpx7_listener_owner_checked_before_every_call() {
    let dir = tempfile::tempdir().unwrap();
    let database = prepared_database(dir.path());
    let binary = proxy_binary();

    // 自檢讀到的 LISTEN 列 uid 不是 proxy_uid → 代理以退出碼 3 結束，proxy_ok 恆為 false。
    let doctors: Doctors = Arc::new(StdMutex::new(Vec::new()));
    let port = free_port();
    let mismatch = spawn_supervisor(&binary, port, my_uid().wrapping_add(1), &database, &doctors);
    assert!(
        wait_until(Duration::from_secs(10), || has_doctor(
            &doctors,
            DoctorKind::JudgmentProxyRefused
        )),
        "uid 不符應記 doctor JudgmentProxyRefused"
    );
    for _ in 0..10 {
        assert!(!mismatch.proxy_ok(), "uid 不符時不得視為代理可用");
        std::thread::sleep(Duration::from_millis(20));
    }
    mismatch.shutdown();

    // 他人佔住埠 → 代理 bind 失敗（退出碼 3）；佔用解除後監管重啟，呼叫續做。
    let doctors: Doctors = Arc::new(StdMutex::new(Vec::new()));
    let port = free_port();
    let occupier = StdTcpListener::bind(("127.0.0.1", port)).unwrap();
    let blocked = spawn_supervisor(&binary, port, my_uid(), &database, &doctors);
    assert!(
        wait_until(Duration::from_secs(10), || has_doctor(
            &doctors,
            DoctorKind::JudgmentProxyRefused
        )),
        "埠被佔用時應記 doctor JudgmentProxyRefused"
    );
    assert!(!blocked.proxy_ok(), "佔用期間 proxy_ok 必須為 false");
    drop(occupier);
    assert!(
        wait_until(Duration::from_secs(15), || blocked.proxy_ok()),
        "佔用解除後代理應重啟並通過自檢"
    );
    blocked.shutdown();
    jpx7_root_half_foreign_uid_occupier(&binary, &database);
}

#[test]
fn m5_wp14_supervisor_writes_proxy_events_and_refusals() {
    let dir = tempfile::tempdir().unwrap();
    let database = prepared_database(dir.path());
    let doctors: Doctors = Arc::new(StdMutex::new(Vec::new()));
    let port = free_port();
    let supervisor = spawn_supervisor(&proxy_binary(), port, my_uid(), &database, &doctors);
    assert!(wait_until(Duration::from_secs(10), || supervisor.proxy_ok()));

    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .write_all(b"CONNECT evil.example:443 HTTP/1.1\r\n\r\n")
        .unwrap();
    let mut reply = String::new();
    let _ = stream.read_to_string(&mut reply);
    assert!(reply.starts_with("HTTP/1.1 403"), "{reply:?}");

    let read_events = || {
        let connection = thala_store::connection::open_checked(
            &database,
            &thala_daemon::cli::current_schema_range(),
            false,
        )
        .unwrap();
        thala_store::facts::load_judgment_proxy_events(&connection).unwrap()
    };
    assert!(
        wait_until(Duration::from_secs(5), || read_events().len() == 1),
        "每個代理請求應寫入一列 judgment_proxy_events"
    );
    let events = read_events();
    assert_eq!(
        events[0].refusal,
        Some(thala_domain::judgment_provider::JudgmentProxyRefusalReason::HostNotAllowed)
    );
    assert!(events[0].event_id.starts_with("jpx-"));
    assert!(events[0].recorded_seq.0 > 0);
    assert!(
        wait_until(Duration::from_secs(5), || has_doctor(
            &doctors,
            DoctorKind::JudgmentProxyRefused
        )),
        "拒絕請求應記 doctor JudgmentProxyRefused"
    );
    supervisor.shutdown();
}

#[test]
fn m5_jpx5_missing_binary_reports_doctor_and_stays_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let database = prepared_database(dir.path());
    let doctors: Doctors = Arc::new(StdMutex::new(Vec::new()));
    let missing = dir.path().join("no-such-thala-judgment-proxy");
    let supervisor = spawn_supervisor(&missing, free_port(), my_uid(), &database, &doctors);
    assert!(
        wait_until(Duration::from_secs(5), || has_doctor(
            &doctors,
            DoctorKind::JudgmentProxyRefused
        )),
        "binary 缺失應記 doctor"
    );
    assert!(!supervisor.proxy_ok(), "binary 缺失時代理維持不可用");
    supervisor.shutdown();
}

// ---------------------------------------------------------------------------
// WP14-33：Linux root 半邊（規格 F-JPV2、F-JPX2、F-JPX7；需真 UID 切換）。
// 閘控：THALA_JUDGMENT_ROOT_ACCEPTANCE=1 且以 root 執行；不成立時印 NOT RUN 後返回。
// 實跑由編排者負責；非 root 路徑只保證可編譯與閘控正確。
// ---------------------------------------------------------------------------

use serde_json::json;
use thala_daemon::config::{runtime_paths_from, DaemonConfig};
use thala_daemon::judgment_provider::proxy::listener_owned_by;
use thala_daemon::judgment_provider::JudgmentRuntimeReceipt;
use thala_daemon::platform::unix::run_as_uid;

const JUDGMENT_UID: u32 = 23013;
const PROXY_UID: u32 = 23014;
const CORE_UID: u32 = 23003;
const FORGE_UID: u32 = 23011;
const LEASE_UID: u32 = 24100;
const FAKE_KEY: &[u8] = b"fake-judgment-key-0123456789";
const EVIL_CONNECT: &[u8] = b"CONNECT evil.example:443 HTTP/1.1\r\n\r\n";

fn root_half_ready(fixture: &str) -> bool {
    if std::env::var("THALA_JUDGMENT_ROOT_ACCEPTANCE").as_deref() != Ok("1") {
        eprintln!("NOT RUN: {fixture} root 半邊略過（需設定 THALA_JUDGMENT_ROOT_ACCEPTANCE=1）");
        return false;
    }
    if !thala_daemon::platform::unix::is_root() {
        eprintln!("NOT RUN: {fixture} root 半邊略過（需以 root 執行）");
        return false;
    }
    true
}

/// 以指定 UID 的子程序連線並交換一次請求；子程序內不 panic，錯誤以 io::Error 回報。
fn client_exchange_as(uid: u32, addr: SocketAddr, request: &'static [u8]) -> String {
    run_as_uid(uid, uid, move || -> std::io::Result<String> {
        let mut stream = TcpStream::connect(addr)?;
        stream.set_read_timeout(Some(Duration::from_secs(6)))?;
        let _ = stream.write_all(request);
        let mut buf = Vec::new();
        let _ = stream.read_to_end(&mut buf);
        Ok(String::from_utf8_lossy(&buf).into_owned())
    })
    .unwrap_or_else(|error| panic!("uid {uid} 子程序連線失敗：{error}"))
}

fn proxy_event_count(database: &Path) -> usize {
    read_proxy_events(database).len()
}

fn read_proxy_events(database: &Path) -> Vec<JudgmentProxyEventRecord> {
    let connection = thala_store::connection::open_checked(
        database,
        &thala_daemon::cli::current_schema_range(),
        false,
    )
    .unwrap();
    thala_store::facts::load_judgment_proxy_events(&connection).unwrap()
}

/// 127.0.0.1 與任何位址上 LISTEN 於 `port` 的列（`/proc/net/tcp`、`tcp6` 皆掃）。
fn listen_addresses(port: u16) -> Vec<String> {
    let mut found = Vec::new();
    for file in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        for line in text.lines() {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 4 || fields[3] != "0A" {
                continue;
            }
            let Some((address, local_port)) = fields[1].split_once(':') else {
                continue;
            };
            if u16::from_str_radix(local_port, 16) == Ok(port) {
                found.push(format!("{file}:{address}"));
            }
        }
    }
    found
}

/// 以 `LEASE_UID` 在 127.0.0.1:port LISTEN；`hold` 檔存在期間持續佔埠，父程序刪除後釋放。
/// `hold` 所在目錄須可穿越（0755），讓 24100 能 stat 該檔。
struct ForeignOccupier {
    hold: PathBuf,
    worker: std::thread::JoinHandle<std::io::Result<i32>>,
}

fn occupy_port_as_lease_uid(directory: &Path, port: u16) -> ForeignOccupier {
    let hold = directory.join("occupy.hold");
    std::fs::write(&hold, b"hold").unwrap();
    let child_hold = hold.clone();
    let worker = std::thread::spawn(move || {
        run_as_uid(LEASE_UID, LEASE_UID, move || -> std::io::Result<i32> {
            let _listener = StdTcpListener::bind(("127.0.0.1", port))?;
            let deadline = Instant::now() + Duration::from_secs(120);
            while child_hold.exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(0)
        })
    });
    ForeignOccupier { hold, worker }
}

impl ForeignOccupier {
    fn release(self) {
        std::fs::remove_file(&self.hold).unwrap();
        let _ = self.worker.join();
    }
}

fn judgment_daemon_config(
    root: &Path,
    providers: Vec<serde_json::Value>,
    routes: serde_json::Value,
) -> DaemonConfig {
    let paths = runtime_paths_from(&root.join("home"), &root.join("data"));
    serde_json::from_value(json!({
        "paths": paths,
        "repo_dir": root.join("repo"),
        "harness_tables": [],
        "persona_uids": {},
        "same_uid_execution_enabled": false,
        "discovery_concurrency": 1,
        "launch_quota_max_age_secs": 3600,
        "job_timeout_secs": {},
        "gate_timeout_secs": 60,
        "straggler_grace_secs": 1,
        "kill_grace_secs": 1,
        "retention_secs": 3600,
        "tick_interval_ms": 100,
        "worktree_capacity": 2,
        "job_git_identity": ["Test Agent", "agent@example.invalid"],
        "powershell_bin": "pwsh",
        "inherited_env": {},
        "toolchain_executables": {},
        "judgment_providers": providers,
        "shadow_routes": routes
    }))
    .expect("daemon config")
}

fn jev_provider_row(provider_id: &str) -> serde_json::Value {
    json!({
        "provider_id": provider_id,
        "kind": "jev",
        "model": "jev-latest",
        "qualification": {
            "model_rev": "jev-latest",
            "criteria_rev": "c1",
            "schema_rev": "s1",
            "domain": "thala",
            "dataset_rev": "d1"
        },
        "question_revision": "q1",
        "credential_file": "jev/key",
        "points": ["agent_model_selection"],
        "timeout_ms": 20_000,
        "connect_timeout_ms": 5_000,
        "max_attempts": 2,
        "max_calls_per_hour": 120,
        "monthly_cost_cap_micros": 5_000_000,
        "per_call_upper_bound_micros": 20_000
    })
}

/// F-JPV2 root 半邊：daemon（root）物化的金鑰檔對任何 job／Core／judgment UID 都不可讀。
#[test]
fn m5_jpv2_judgment_key_unreadable_by_job_core_and_judgment_uid() {
    if !root_half_ready("F-JPV2") {
        return;
    }
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let root = tempfile::tempdir().unwrap();
    // 根目錄可穿越：子程序的讀取失敗只能來自物化檔與其目錄本身的權限。
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    let source = root.path().join("source");
    std::fs::create_dir_all(source.join("jev")).unwrap();
    std::fs::write(source.join("jev").join("key"), FAKE_KEY).unwrap();
    let cache = root.path().join("cache");

    let mut config = judgment_daemon_config(
        root.path(),
        vec![jev_provider_row("jev")],
        json!({"agent_model_selection": "jev"}),
    );
    config.paths.credential_source_dir = source.to_string_lossy().into_owned();
    config.paths.credential_cache_dir = cache.to_string_lossy().into_owned();
    config.shadow_poll_secs = 1;
    let state = Path::new(&config.paths.state_db);
    std::fs::create_dir_all(state.parent().unwrap()).unwrap();
    drop(thala_store::connection::open_path(state).unwrap());

    let runtime = JudgmentRuntimeReceipt::start(
        &config,
        &Default::default(),
        &root.path().join("absent-judgment-proxy"),
    )
    .expect("start");
    let key = cache.join("jev").join("key");
    let materialized = wait_until(Duration::from_secs(10), || key.exists());
    runtime.shutdown();
    assert!(materialized, "daemon（root）應物化金鑰檔");

    let file_meta = std::fs::symlink_metadata(&key).unwrap();
    assert_eq!(file_meta.mode() & 0o777, 0o400, "物化檔須為 0400");
    assert_eq!(
        (file_meta.uid(), file_meta.gid()),
        (0, 0),
        "物化檔須 root:root"
    );
    let dir_meta = std::fs::symlink_metadata(cache.join("jev")).unwrap();
    assert_eq!(dir_meta.mode() & 0o777, 0o700, "物化目錄須為 0700");
    assert_eq!(
        (dir_meta.uid(), dir_meta.gid()),
        (0, 0),
        "物化目錄須 root:root"
    );

    for uid in [LEASE_UID, CORE_UID, JUDGMENT_UID] {
        let target = key.clone();
        let errno = run_as_uid(uid, uid, move || -> std::io::Result<i32> {
            Ok(match std::fs::File::open(&target) {
                Ok(_) => 0,
                Err(error) => error.raw_os_error().unwrap_or(-1),
            })
        })
        .expect("子程序讀取");
        assert_eq!(errno, libc::EACCES, "uid {uid} 不得讀到物化金鑰");
    }
    assert!(std::fs::File::open(&key).is_ok(), "root 讀取為正向對照");
}

/// F-JPX2 root 半邊：真代理（23014）只放行 judgment UID（23013）的對端；其他 UID 與 root 立即關閉。
#[test]
fn m5_jpx2_proxy_rejects_non_judgment_peer_uid() {
    if !root_half_ready("F-JPX2") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let database = prepared_database(dir.path());
    let doctors: Doctors = Arc::new(StdMutex::new(Vec::new()));
    let port = free_port();
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let supervisor = spawn_proxy_supervisor_for_test(
        &proxy_binary(),
        port,
        JUDGMENT_UID,
        PROXY_UID,
        &database,
        Arc::clone(&doctors),
    )
    .expect("supervisor");
    assert!(
        wait_until(Duration::from_secs(10), || supervisor.proxy_ok()),
        "代理應以 23014 啟動並通過自檢"
    );

    // 代理不綁 0.0.0.0／::：LISTEN 只能是 127.0.0.1。
    assert_eq!(
        listen_addresses(port),
        vec!["/proc/net/tcp:0100007F".to_owned()],
        "代理只能 LISTEN 於 127.0.0.1"
    );

    let rejected = [LEASE_UID, FORGE_UID, CORE_UID, 0];
    for uid in rejected {
        let reply = client_exchange_as(uid, addr, EVIL_CONNECT);
        assert_eq!(reply, "", "uid {uid} 必須在讀取請求前被關閉");
    }
    assert!(
        wait_until(Duration::from_secs(8), || proxy_event_count(&database) >= 4),
        "每個拒絕的連線都應寫入一列事件"
    );
    let recorded = read_proxy_events(&database);
    assert_eq!(recorded.len(), 4, "{recorded:?}");
    for (event, uid) in recorded.iter().zip(rejected) {
        assert_eq!(
            event.refusal,
            Some(JudgmentProxyRefusalReason::PeerUidNotAllowed { uid })
        );
        assert_eq!(event.peer_uid, Some(uid));
        assert!(event.target.is_none(), "拒絕於讀請求前，target 必須為 NULL");
    }

    // judgment UID 放行：進入 CONNECT 判定後才被 host 規則拒絕（403）。
    let reply = client_exchange_as(JUDGMENT_UID, addr, EVIL_CONNECT);
    assert!(reply.starts_with("HTTP/1.1 403"), "{reply:?}");
    assert!(
        wait_until(Duration::from_secs(8), || proxy_event_count(&database) == 5),
        "放行的連線也應寫入一列事件"
    );
    let accepted = &read_proxy_events(&database)[4];
    assert_eq!(accepted.peer_uid, Some(JUDGMENT_UID));
    assert_eq!(
        accepted.refusal,
        Some(JudgmentProxyRefusalReason::HostNotAllowed)
    );
    assert_eq!(accepted.target.as_deref(), Some("evil.example:443"));
    supervisor.shutdown();
}

/// F-JPX7 root 半邊：他 UID（24100）佔住埠 → 代理退出並記 doctor；釋放後監管重啟、代理恢復。
fn jpx7_root_half_foreign_uid_occupier(binary: &Path, database: &Path) {
    if !root_half_ready("F-JPX7") {
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    let hold_dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(hold_dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    let port = free_port();
    let occupier = occupy_port_as_lease_uid(hold_dir.path(), port);
    assert!(
        wait_until(Duration::from_secs(10), || {
            std::fs::read_to_string("/proc/net/tcp")
                .map(|text| listener_owned_by(&text, port, LEASE_UID))
                .unwrap_or(false)
        }),
        "24100 應已在 127.0.0.1 LISTEN"
    );
    let doctors: Doctors = Arc::new(StdMutex::new(Vec::new()));
    let blocked = spawn_proxy_supervisor_for_test(
        binary,
        port,
        JUDGMENT_UID,
        PROXY_UID,
        database,
        Arc::clone(&doctors),
    )
    .expect("supervisor");
    assert!(
        wait_until(Duration::from_secs(10), || has_doctor(
            &doctors,
            DoctorKind::JudgmentProxyRefused
        )),
        "他 UID 佔埠時應記 doctor JudgmentProxyRefused"
    );
    assert!(!blocked.proxy_ok(), "他 UID 佔埠期間 proxy_ok 必須為 false");
    occupier.release();
    assert!(
        wait_until(Duration::from_secs(15), || blocked.proxy_ok()),
        "釋放後監管應以 23014 重啟代理並通過自檢"
    );
    blocked.shutdown();
}

/// F-JPX2（非 root）：`/proc/net/tcp` 前兩次查無、第三次查到 → 放行（N6：PeerUnresolved 重讀計入）。
#[test]
fn m5_jpx2_peer_resolved_on_third_read_is_allowed() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy_addr = listener.local_addr().unwrap();
    let out = Arc::new(Mutex::new(Vec::new()));
    let sink: Arc<Mutex<SharedBuf>> = Arc::new(Mutex::new(SharedBuf(out.clone())));
    let client_port: Arc<Mutex<Option<u16>>> = Arc::new(Mutex::new(None));
    let reads = Arc::new(AtomicUsize::new(0));
    let (reads_seen, port_seen) = (reads.clone(), client_port.clone());
    let uid = my_uid();
    let proxy_port = proxy_addr.port();
    let reader = Arc::new(move || {
        let call = reads_seen.fetch_add(1, Ordering::SeqCst);
        if call < 2 {
            return Some(String::new());
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let known = *port_seen.lock().unwrap();
            if let Some(port) = known {
                return Some(format!(
                    "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid\n   1: 0100007F:{port:04X} 0100007F:{proxy_port:04X} 01 00000000:00000000 00:00000000 00000000 {uid} 0 1 1 0 100 0 0 10 0\n"
                ));
            }
            if Instant::now() > deadline {
                return Some(String::new());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    std::thread::spawn(move || {
        serve_for_test(listener, uid, 10, reader, NO_UPSTREAM(), false, sink)
    });

    let mut stream = TcpStream::connect(proxy_addr).unwrap();
    *client_port.lock().unwrap() = Some(stream.local_addr().unwrap().port());
    stream
        .set_read_timeout(Some(Duration::from_secs(8)))
        .unwrap();
    stream.write_all(EVIL_CONNECT).unwrap();
    let mut reply = String::new();
    let _ = stream.read_to_string(&mut reply);
    assert!(reply.starts_with("HTTP/1.1 403"), "{reply:?}");

    assert_eq!(reads.load(Ordering::SeqCst), 3, "第三次查到即停止重讀");
    let harness = Harness {
        addr: proxy_addr,
        out,
    };
    let recorded = events(&harness, 1);
    assert_eq!(recorded[0].peer_uid, Some(uid));
    assert_eq!(
        recorded[0].refusal,
        Some(JudgmentProxyRefusalReason::HostNotAllowed)
    );
}
