//! CONNECT 代理所需的無 I/O 判定（規格 §10.6 第 2、3 點；I-JP8）。

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4};

/// 依 Linux `/proc/net/tcp` 的小端 IPv4 表示，找出指定 ESTABLISHED 對端 socket 的 UID。
pub fn peer_uid_from_proc_net_tcp(
    text: &str,
    peer: SocketAddrV4,
    listen: SocketAddrV4,
) -> Option<u32> {
    text.lines().find_map(|line| {
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.len() < 8 || !fields[0].ends_with(':') || fields[3] != "01" {
            return None;
        }
        let local = parse_proc_socket_v4(fields[1])?;
        let remote = parse_proc_socket_v4(fields[2])?;
        if local == peer && remote == listen {
            fields[7].parse().ok()
        } else {
            None
        }
    })
}

/// 僅在恰有一筆 loopback LISTEN 列且 UID 相符時通過。
pub fn listener_owned_by(text: &str, port: u16, uid: u32) -> bool {
    let expected = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
    let matches: Vec<_> = text
        .lines()
        .filter_map(|line| {
            let fields: Vec<_> = line.split_whitespace().collect();
            if fields.len() < 8 || !fields[0].ends_with(':') || fields[3] != "0A" {
                return None;
            }
            (parse_proc_socket_v4(fields[1])? == expected).then(|| fields[7].parse::<u32>().ok())
        })
        .collect();
    matches.as_slice() == [Some(uid)]
}

/// 任一解析位址屬於規格列出的特殊用途／非公網範圍即拒絕；空清單也 fail closed。
pub fn resolved_addresses_public(addrs: &[SocketAddr]) -> bool {
    !addrs.is_empty()
        && addrs.iter().all(|addr| match addr {
            SocketAddr::V4(addr) => ipv4_is_public(*addr.ip()),
            SocketAddr::V6(addr) => ipv6_is_public(*addr.ip()),
        })
}

fn parse_proc_socket_v4(value: &str) -> Option<SocketAddrV4> {
    let (address, port) = value.split_once(':')?;
    if address.len() != 8 || port.len() != 4 {
        return None;
    }
    let address = u32::from_str_radix(address, 16).ok()?.to_le_bytes();
    let port = u16::from_str_radix(port, 16).ok()?;
    Some(SocketAddrV4::new(Ipv4Addr::from(address), port))
}

fn ipv4_is_public(ip: Ipv4Addr) -> bool {
    const DENIED: &[([u8; 4], u8)] = &[
        ([0, 0, 0, 0], 8),
        ([10, 0, 0, 0], 8),
        ([100, 64, 0, 0], 10),
        ([127, 0, 0, 0], 8),
        ([169, 254, 0, 0], 16),
        ([172, 16, 0, 0], 12),
        ([192, 0, 0, 0], 24),
        ([192, 0, 2, 0], 24),
        ([192, 168, 0, 0], 16),
        ([198, 18, 0, 0], 15),
        ([198, 51, 100, 0], 24),
        ([203, 0, 113, 0], 24),
        ([224, 0, 0, 0], 4),
        ([240, 0, 0, 0], 4),
    ];
    !DENIED
        .iter()
        .any(|(network, prefix)| ipv4_in_prefix(ip, *network, *prefix))
}

fn ipv4_in_prefix(ip: Ipv4Addr, network: [u8; 4], prefix: u8) -> bool {
    let mask = u32::MAX << (32 - prefix);
    (u32::from(ip) & mask) == (u32::from(Ipv4Addr::from(network)) & mask)
}

fn ipv6_is_public(ip: Ipv6Addr) -> bool {
    let bytes = ip.octets();
    let exact_denied = [Ipv6Addr::UNSPECIFIED, Ipv6Addr::LOCALHOST];
    if exact_denied.contains(&ip) {
        return false;
    }
    // IPv4-mapped addresses are rejected as IPv6, even when their embedded IPv4 is public.
    let denied_prefixes: &[([u8; 16], u8)] = &[
        (Ipv6Addr::from(0xffff_u128 << 32).octets(), 96),
        (
            Ipv6Addr::from(0x0064_ff9b_0000_0000_0000_0000_0000_0000_u128).octets(),
            96,
        ),
        (
            Ipv6Addr::from(0x0064_ff9b_0001_0000_0000_0000_0000_0000_u128).octets(),
            48,
        ),
        (
            Ipv6Addr::from(0x0100_0000_0000_0000_0000_0000_0000_0000_u128).octets(),
            64,
        ),
        (
            Ipv6Addr::from(0x2001_0000_0000_0000_0000_0000_0000_0000_u128).octets(),
            23,
        ),
        (
            Ipv6Addr::from(0x2001_0db8_0000_0000_0000_0000_0000_0000_u128).octets(),
            32,
        ),
        (
            Ipv6Addr::from(0x2002_0000_0000_0000_0000_0000_0000_0000_u128).octets(),
            16,
        ),
        (
            Ipv6Addr::from(0xfc00_0000_0000_0000_0000_0000_0000_0000_u128).octets(),
            7,
        ),
        (
            Ipv6Addr::from(0xfe80_0000_0000_0000_0000_0000_0000_0000_u128).octets(),
            10,
        ),
        (
            Ipv6Addr::from(0xff00_0000_0000_0000_0000_0000_0000_0000_u128).octets(),
            8,
        ),
    ];
    !denied_prefixes
        .iter()
        .any(|(network, prefix)| ipv6_in_prefix(bytes, *network, *prefix))
}

fn ipv6_in_prefix(ip: [u8; 16], network: [u8; 16], prefix: u8) -> bool {
    let whole_bytes = usize::from(prefix / 8);
    let remaining_bits = prefix % 8;
    ip[..whole_bytes] == network[..whole_bytes]
        && (remaining_bits == 0
            || (ip[whole_bytes] & (u8::MAX << (8 - remaining_bits)))
                == (network[whole_bytes] & (u8::MAX << (8 - remaining_bits))))
}

#[cfg_attr(
    not(any(target_os = "linux", feature = "test-support")),
    allow(unused_imports)
)]
pub use server::*;

/// 代理伺服器本體（規格 §10.6 第 1～4 點）。測試掛鉤只以 `test-support` 函式參數存在。
#[cfg_attr(
    not(any(target_os = "linux", feature = "test-support")),
    allow(dead_code)
)]
mod server {
    use std::io::{self, Read, Write};
    #[cfg(target_os = "linux")]
    use std::net::ToSocketAddrs;
    use std::net::{Shutdown, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use serde_json::json;
    use thala_domain::judgment_provider::{judgment_proxy_verdict, JudgmentProxyRefusalReason};

    use super::{listener_owned_by, peer_uid_from_proc_net_tcp, resolved_addresses_public};

    const MAX_CONNECTIONS: usize = 4;
    const MAX_HEAD_BYTES: usize = 4 * 1024;
    const HEAD_DEADLINE: Duration = Duration::from_secs(2);
    const PEER_REREADS: usize = 3;
    const PEER_REREAD_INTERVAL: Duration = Duration::from_millis(10);
    #[cfg(target_os = "linux")]
    const EXIT_USAGE: i32 = 2;
    const EXIT_SELF_CHECK: i32 = 3;

    type ProcReader = Arc<dyn Fn() -> Option<String> + Send + Sync>;
    type Resolver = Arc<dyn Fn(&str, u16) -> io::Result<Vec<SocketAddr>> + Send + Sync>;
    type Sink = Arc<Mutex<dyn Write + Send>>;

    struct Ctx {
        allowed_uid: u32,
        max_conn: Duration,
        connect_timeout: Duration,
        proc_reader: ProcReader,
        resolver: Resolver,
        allow_non_public: bool,
        sink: Sink,
        active: AtomicUsize,
    }

    struct Event {
        peer_addr: String,
        peer_uid: Option<u32>,
        target: Option<String>,
        refusal: Option<JudgmentProxyRefusalReason>,
        upstream_local_addr: Option<String>,
        upstream_remote_addr: Option<String>,
        opened_unix_ms: u64,
        bytes_up: u64,
        bytes_down: u64,
    }

    struct ActiveGuard<'a>(&'a AtomicUsize);

    impl Drop for ActiveGuard<'_> {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    fn now_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0)
    }

    #[cfg(target_os = "linux")]
    fn read_proc_net_tcp() -> Option<String> {
        std::fs::read_to_string("/proc/net/tcp").ok()
    }

    #[cfg(target_os = "linux")]
    fn system_resolver(host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
        Ok((host, port).to_socket_addrs()?.collect())
    }

    /// bind 127.0.0.1:`port`，並以 `/proc/net/tcp` 自檢 LISTEN 列恰一列且 uid＝`self_uid`；失敗回退出碼 3。
    fn bind_and_self_check(
        port: u16,
        self_uid: u32,
        proc_reader: &ProcReader,
    ) -> Result<TcpListener, i32> {
        let listener = TcpListener::bind(("127.0.0.1", port)).map_err(|_| EXIT_SELF_CHECK)?;
        let bound = listener.local_addr().map_err(|_| EXIT_SELF_CHECK)?.port();
        let text = proc_reader().ok_or(EXIT_SELF_CHECK)?;
        if listener_owned_by(&text, bound, self_uid) {
            Ok(listener)
        } else {
            Err(EXIT_SELF_CHECK)
        }
    }

    #[cfg(feature = "test-support")]
    pub fn bind_and_self_check_for_test(
        port: u16,
        self_uid: u32,
        proc_reader: ProcReader,
    ) -> Result<TcpListener, i32> {
        bind_and_self_check(port, self_uid, &proc_reader)
    }

    #[cfg(feature = "test-support")]
    pub fn serve_for_test(
        listener: TcpListener,
        allowed_uid: u32,
        max_conn_secs: u64,
        proc_reader: ProcReader,
        resolver: Resolver,
        allow_non_public: bool,
        sink: Sink,
    ) {
        let ctx = Ctx {
            allowed_uid,
            max_conn: Duration::from_secs(max_conn_secs),
            connect_timeout: Duration::from_secs(max_conn_secs.saturating_sub(5).max(1)),
            proc_reader,
            resolver,
            allow_non_public,
            sink,
            active: AtomicUsize::new(0),
        };
        serve(listener, Arc::new(ctx));
    }

    /// binary 入口：回傳退出碼（2＝用法錯誤、3＝bind／自檢失敗）。
    #[cfg(target_os = "linux")]
    pub fn run_from_args(args: &[String]) -> i32 {
        let Some((port, allowed_uid, self_uid, max_conn_secs)) = parse_args(args) else {
            eprintln!(
                "用法：thala-judgment-proxy --port <埠> --allowed-uid <uid> --self-uid <uid> --max-conn-secs <秒>"
            );
            return EXIT_USAGE;
        };
        let reader: ProcReader = Arc::new(read_proc_net_tcp);
        let listener = match bind_and_self_check(port, self_uid, &reader) {
            Ok(listener) => listener,
            Err(code) => {
                eprintln!("thala-judgment-proxy：bind 或 listener 自檢失敗");
                return code;
            }
        };
        let ctx = Ctx {
            allowed_uid,
            max_conn: Duration::from_secs(max_conn_secs),
            connect_timeout: Duration::from_secs(max_conn_secs.saturating_sub(5).max(1)),
            proc_reader: reader,
            resolver: Arc::new(system_resolver),
            allow_non_public: false,
            sink: Arc::new(Mutex::new(io::stdout())),
            active: AtomicUsize::new(0),
        };
        serve(listener, Arc::new(ctx));
        0
    }

    #[cfg(target_os = "linux")]
    fn parse_args(args: &[String]) -> Option<(u16, u32, u32, u64)> {
        let (mut port, mut allowed, mut own, mut secs) = (None, None, None, None);
        let mut iter = args.iter();
        while let Some(flag) = iter.next() {
            let value = iter.next()?;
            match flag.as_str() {
                "--port" => port = Some(value.parse::<u16>().ok()?),
                "--allowed-uid" => allowed = Some(value.parse::<u32>().ok()?),
                "--self-uid" => own = Some(value.parse::<u32>().ok()?),
                "--max-conn-secs" => secs = Some(value.parse::<u64>().ok().filter(|s| *s > 0)?),
                _ => return None,
            }
        }
        Some((port?, allowed?, own?, secs?))
    }

    fn serve(listener: TcpListener, ctx: Arc<Ctx>) {
        loop {
            while ctx.active.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
                std::thread::sleep(Duration::from_millis(10));
            }
            match listener.accept() {
                Ok((stream, _)) => {
                    ctx.active.fetch_add(1, Ordering::SeqCst);
                    let ctx = ctx.clone();
                    std::thread::spawn(move || {
                        let _guard = ActiveGuard(&ctx.active);
                        handle(&ctx, stream);
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }

    fn v4(addr: io::Result<SocketAddr>) -> Option<SocketAddrV4> {
        match addr.ok()? {
            SocketAddr::V4(addr) => Some(addr),
            SocketAddr::V6(_) => None,
        }
    }

    fn lookup_peer_uid(ctx: &Ctx, peer: SocketAddrV4, listen: SocketAddrV4) -> Option<u32> {
        for attempt in 0..=PEER_REREADS {
            if attempt > 0 {
                std::thread::sleep(PEER_REREAD_INTERVAL);
            }
            if let Some(uid) =
                (ctx.proc_reader)().and_then(|text| peer_uid_from_proc_net_tcp(&text, peer, listen))
            {
                return Some(uid);
            }
        }
        None
    }

    fn emit(ctx: &Ctx, event: Event) {
        let line = json!({
            "peer_addr": event.peer_addr,
            "peer_uid": event.peer_uid,
            "target": event.target,
            "refusal": event.refusal,
            "upstream_local_addr": event.upstream_local_addr,
            "upstream_remote_addr": event.upstream_remote_addr,
            "opened_unix_ms": event.opened_unix_ms,
            "closed_unix_ms": now_ms().max(event.opened_unix_ms),
            "bytes_up": event.bytes_up,
            "bytes_down": event.bytes_down,
        });
        if let Ok(mut sink) = ctx.sink.lock() {
            // 單次寫入整行（含換行），避免讀取端看到未完成的 JSON 行。
            let _ = sink.write_all(format!("{line}\n").as_bytes());
            let _ = sink.flush();
        }
    }

    fn respond(client: &mut TcpStream, status: &str) {
        let _ = client.set_write_timeout(Some(Duration::from_secs(2)));
        let _ = client.write_all(
            format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        );
        let _ = client.shutdown(Shutdown::Both);
    }

    /// 讀到 `\r\n\r\n` 為止（≤4 KiB、2 秒內）；回傳 (請求頭, 其後多讀的位元組)。
    fn read_head(client: &mut TcpStream) -> Option<(Vec<u8>, Vec<u8>)> {
        let deadline = Instant::now() + HEAD_DEADLINE;
        let mut buf = Vec::with_capacity(MAX_HEAD_BYTES + 1);
        let mut chunk = [0_u8; 1024];
        loop {
            if let Some(index) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
                let rest = buf.split_off(index + 4);
                return Some((buf, rest));
            }
            if buf.len() > MAX_HEAD_BYTES {
                return None;
            }
            let remaining = deadline.checked_duration_since(Instant::now())?;
            client
                .set_read_timeout(Some(remaining.max(Duration::from_millis(1))))
                .ok()?;
            match client.read(&mut chunk) {
                Ok(0) => return None,
                Ok(count) => buf.extend_from_slice(&chunk[..count]),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return None,
            }
        }
    }

    fn event_target(head: &[u8]) -> Option<String> {
        let line = head.split(|byte| *byte == b'\r').next()?;
        let target = line.split(|byte| *byte == b' ').nth(1)?;
        let cleaned: String = target
            .iter()
            .filter(|byte| (0x20..=0x7e).contains(*byte))
            .take(255)
            .map(|byte| char::from(*byte))
            .collect();
        (!cleaned.is_empty()).then_some(cleaned)
    }

    fn handle(ctx: &Ctx, mut client: TcpStream) {
        let mut event = Event {
            peer_addr: client
                .peer_addr()
                .map(|addr| addr.to_string())
                .unwrap_or_default(),
            peer_uid: None,
            target: None,
            refusal: None,
            upstream_local_addr: None,
            upstream_remote_addr: None,
            opened_unix_ms: now_ms(),
            bytes_up: 0,
            bytes_down: 0,
        };
        if let (Some(peer), Some(listen)) = (v4(client.peer_addr()), v4(client.local_addr())) {
            event.peer_uid = lookup_peer_uid(ctx, peer, listen);
        }
        // 對端驗證先於讀任何請求位元組；不符即關閉，不回應。
        let peer_refusal = match event.peer_uid {
            None => Some(JudgmentProxyRefusalReason::PeerUnresolved),
            Some(uid) if uid != ctx.allowed_uid => {
                Some(JudgmentProxyRefusalReason::PeerUidNotAllowed { uid })
            }
            Some(_) => None,
        };
        if let Some(reason) = peer_refusal {
            event.refusal = Some(reason);
            let _ = client.shutdown(Shutdown::Both);
            return emit(ctx, event);
        }
        let Some((head, leftover)) = read_head(&mut client) else {
            event.refusal = Some(JudgmentProxyRefusalReason::MalformedRequest);
            respond(&mut client, "403 Forbidden");
            return emit(ctx, event);
        };
        event.target = event_target(&head);
        let (host, port) = match judgment_proxy_verdict(event.peer_uid, ctx.allowed_uid, &head) {
            Ok(target) => target,
            Err(reason) => {
                if reason == JudgmentProxyRefusalReason::MalformedRequest {
                    event.target = None;
                }
                let status = if reason == JudgmentProxyRefusalReason::MethodNotConnect {
                    "405 Method Not Allowed"
                } else {
                    "403 Forbidden"
                };
                event.refusal = Some(reason);
                respond(&mut client, status);
                return emit(ctx, event);
            }
        };
        // 只解析一次；空清單或解析失敗一律 fail closed。
        let addrs = (ctx.resolver)(&host, port).unwrap_or_default();
        if addrs.is_empty() || (!ctx.allow_non_public && !resolved_addresses_public(&addrs)) {
            event.refusal = Some(JudgmentProxyRefusalReason::ResolvedAddressNotPublic);
            respond(&mut client, "403 Forbidden");
            return emit(ctx, event);
        }
        // 只對已驗證的 SocketAddr 連線，不再以主機名連線。
        let upstream = addrs.iter().find_map(|addr| {
            TcpStream::connect_timeout(addr, ctx.connect_timeout)
                .ok()
                .map(|stream| (stream, *addr))
        });
        let Some((upstream, remote)) = upstream else {
            respond(&mut client, "502 Bad Gateway");
            return emit(ctx, event);
        };
        event.upstream_local_addr = upstream.local_addr().ok().map(|addr| addr.to_string());
        event.upstream_remote_addr = Some(remote.to_string());
        if client
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .is_ok()
        {
            let (up, down) = tunnel(&client, &upstream, &leftover, ctx.max_conn);
            event.bytes_up = up;
            event.bytes_down = down;
        }
        let _ = client.shutdown(Shutdown::Both);
        let _ = upstream.shutdown(Shutdown::Both);
        emit(ctx, event)
    }

    fn tunnel(
        client: &TcpStream,
        upstream: &TcpStream,
        leftover: &[u8],
        max_conn: Duration,
    ) -> (u64, u64) {
        let deadline = Instant::now() + max_conn;
        let mut up_bytes = 0_u64;
        if !leftover.is_empty() {
            if (&*upstream).write_all(leftover).is_err() {
                return (0, 0);
            }
            up_bytes = leftover.len() as u64;
        }
        std::thread::scope(|scope| {
            let up = scope.spawn(|| pump(client, upstream, deadline, false));
            let down = pump(upstream, client, deadline, true);
            (up_bytes + up.join().unwrap_or(0), down)
        })
    }

    /// 單向轉送；來源 EOF 後半關閉目的端寫入。`full_close`：結束時雙方全關，喚醒另一方向。
    fn pump(src: &TcpStream, dst: &TcpStream, deadline: Instant, full_close: bool) -> u64 {
        let mut total = 0_u64;
        let mut buf = [0_u8; 8192];
        let _ = src.set_read_timeout(Some(Duration::from_millis(500)));
        let (mut reader, mut writer) = (src, dst);
        while Instant::now() < deadline {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(count) => {
                    if writer.write_all(&buf[..count]).is_err() {
                        break;
                    }
                    total += count as u64;
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                    ) => {}
                Err(_) => break,
            }
        }
        if full_close || Instant::now() >= deadline {
            let _ = src.shutdown(Shutdown::Both);
            let _ = dst.shutdown(Shutdown::Both);
        } else {
            let _ = dst.shutdown(Shutdown::Write);
        }
        total
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};

    use super::{listener_owned_by, peer_uid_from_proc_net_tcp, resolved_addresses_public};

    fn socket(ip: [u8; 4], port: u16) -> SocketAddrV4 {
        SocketAddrV4::new(Ipv4Addr::from(ip), port)
    }

    fn proc_row(local: SocketAddrV4, remote: SocketAddrV4, state: &str, uid: u32) -> String {
        let local_hex = format!(
            "{:02X}{:02X}{:02X}{:02X}:{:04X}",
            local.ip().octets()[3],
            local.ip().octets()[2],
            local.ip().octets()[1],
            local.ip().octets()[0],
            local.port()
        );
        let remote_hex = format!(
            "{:02X}{:02X}{:02X}{:02X}:{:04X}",
            remote.ip().octets()[3],
            remote.ip().octets()[2],
            remote.ip().octets()[1],
            remote.ip().octets()[0],
            remote.port()
        );
        format!("  0: {local_hex} {remote_hex} {state} 00000000:00000000 00:00000000 00000000 {uid} 0 12345\n")
    }

    fn addr(ip: &str) -> SocketAddr {
        SocketAddr::new(ip.parse().expect("valid test IP address"), 443)
    }

    #[test]
    fn m5_wp14_proxy_address_classes() {
        let denied = [
            "::ffff:10.0.0.1",
            "::ffff:8.8.8.8",
            "64:ff9b::a00:1",
            "100.64.0.1",
            "198.18.0.1",
            "0.0.0.1",
            "224.0.0.1",
            "fe80::1",
            "10.0.0.5",
        ];
        for ip in denied {
            assert!(!resolved_addresses_public(&[addr(ip)]), "must reject {ip}");
        }
        assert!(!resolved_addresses_public(&[
            addr("8.8.8.8"),
            addr("10.0.0.5")
        ]));
        assert!(resolved_addresses_public(&[addr("8.8.8.8")]));
        assert!(!resolved_addresses_public(&[]));
    }

    #[test]
    fn m5_wp14_proxy_proc_net_tcp_parsing() {
        let peer = socket([127, 0, 0, 1], 40_000);
        let listen = socket([127, 0, 0, 1], 39_443);
        let row = proc_row(peer, listen, "01", 23_013);
        assert_eq!(peer_uid_from_proc_net_tcp(&row, peer, listen), Some(23_013));
        let other_uid = proc_row(peer, listen, "01", 23_014);
        assert_eq!(
            peer_uid_from_proc_net_tcp(&other_uid, peer, listen),
            Some(23_014)
        );
        assert_eq!(
            peer_uid_from_proc_net_tcp(&proc_row(peer, listen, "02", 23_013), peer, listen),
            None
        );
        assert_eq!(peer_uid_from_proc_net_tcp("", peer, listen), None);

        let listener = proc_row(listen, socket([0, 0, 0, 0], 0), "0A", 23_014);
        assert!(listener_owned_by(&listener, listen.port(), 23_014));
        assert!(!listener_owned_by(&listener, listen.port(), 23_013));
        let two_listeners = format!("{listener}{listener}");
        assert!(!listener_owned_by(&two_listeners, listen.port(), 23_014));
        let malformed_uid = listener.replace("23014", "invalid");
        assert!(!listener_owned_by(&malformed_uid, listen.port(), 23_014));
        assert!(!listener_owned_by("", listen.port(), 23_014));
    }
}
