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
    for (request, status) in cases {
        let reply = exchange(harness.addr, request.as_bytes());
        assert!(reply.starts_with(status), "{request:?} → {reply:?}");
    }
    let recorded = events(&harness, cases.len());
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
