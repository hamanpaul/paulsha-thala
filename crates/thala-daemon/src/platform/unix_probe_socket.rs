#![cfg(unix)]
#![allow(unsafe_code)]
//! docker API 探針的 TCP 連線（M5 出關整合修正包 P8a，owner R83）：送出 SYN 之前就取得本地位址，連線結束後
//! 仍把本地埠握在手上，直到外連判定的探針時窗結束。
//!
//! 本檔由 `container.rs` 以 `#[path]` 引入（與 `unix_disk.rs` 相同）：unsafe 只留在 `platform/` 之下
//! （`tests/lint.rs` 的 `unsafe_only_in_platform_modules`），不在 `platform/mod.rs` 增列模組宣告。
//!
//! `std::net::TcpStream::connect_timeout` 在 connect 之前拿不到本地位址、失敗時又會關掉 socket；而定期探針
//! 必須先把樣本同步寫進 store，才可以送出封包（編排者裁決，R83）。因此分三步：
//! 1. [`PreparedProbe::bind_for`]：以 UDP socket 對目標 connect（不送封包）問路由選定的來源 IP；先以埠 0 bind
//!    一個暫時 socket 取得核心配發的臨時埠，關掉後再以**明確的埠**把探針 socket bind 到同一個 `IP:port`。
//!    明確埠會讓核心設 `SOCK_BINDPORT_LOCK`：連線被拒、逾時中止或關閉連線狀態之後，埠仍綁在這個 socket 上，
//!    不會像埠 0 那樣在 socket 進入 CLOSE 時被釋放。探針 socket 不設 `SO_REUSEADDR`／`SO_REUSEPORT`，
//!    其他 socket（不論 UID）在它關閉前都無法 bind 或自動配發到這個埠（sol 審查 F1）；
//! 2. 呼叫端寫完樣本，[`PreparedProbe::connect`] 才非阻塞 connect，以 poll＋`SO_ERROR` 等待結果；
//! 3. 未連上時以 `connect(AF_UNSPEC)` 中止連線嘗試（不再重送 SYN、仍保留 bind），回傳 [`HeldProbe`]；呼叫端把它
//!    留到探針時窗結束才 drop（關閉 socket、釋放埠）。

use std::io;
use std::mem::size_of;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6, UdpSocket};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::time::Duration;

/// 以明確埠重新 bind 時，臨時埠在兩步之間被別人拿走的重試次數。
const BIND_ATTEMPTS: usize = 3;

/// 已 bind 到來源位址、尚未送出任何封包的探針 socket。
pub(crate) struct PreparedProbe {
    socket: OwnedFd,
    local: SocketAddr,
}

/// 連線已結束（連上、被拒或逾時中止）但仍 bind 在本地位址的探針 socket；drop 時關閉並釋放埠。
pub(crate) struct HeldProbe {
    _socket: OwnedFd,
}

impl PreparedProbe {
    /// 建立對 `address` 的 TCP socket 並以明確埠 bind 到路由選定的來源 IP。路由選不出來源 IP（例如沒有路由）、
    /// socket 或 bind 失敗時回 None：這時 connect 也送不出封包，不需要樣本。
    pub(crate) fn bind_for(address: SocketAddr) -> Option<Self> {
        let source = route_source_ip(address)?;
        for _ in 0..BIND_ATTEMPTS {
            // 暫時 socket 只用來取得臨時埠：它從未 connect，關閉時埠立即釋放。
            let port = {
                let ephemeral = bound_socket(SocketAddr::new(source, 0))?;
                local_address(ephemeral.as_raw_fd())?.port()
            };
            if port == 0 {
                return None;
            }
            let Some(socket) = bound_socket(SocketAddr::new(source, port)) else {
                continue;
            };
            let local = local_address(socket.as_raw_fd())
                .filter(|local| local.port() == port && !local.ip().is_unspecified())?;
            return Some(Self { socket, local });
        }
        None
    }

    /// 這條連線在網路上的來源 `IP:port`（host 擷取的容器端位址）。
    pub(crate) fn local(&self) -> SocketAddr {
        self.local
    }

    /// 對 `address` 發起連線並在 `timeout` 內等待結果，回傳是否連上與仍握著本地埠的 socket。未連上時中止
    /// 連線嘗試（逾時的 SYN 不再重送）；socket 仍 bind 在本地位址，直到回傳的 [`HeldProbe`] 被 drop。
    pub(crate) fn connect(self, address: SocketAddr, timeout: Duration) -> (bool, HeldProbe) {
        let fd = self.socket.as_raw_fd();
        let (storage, length) = raw_address(&address);
        // SAFETY: `storage` holds a valid socket address of `length` bytes for this family and outlives
        // the call.
        let started = unsafe {
            libc::connect(
                fd,
                (&storage as *const libc::sockaddr_storage).cast::<libc::sockaddr>(),
                length,
            )
        };
        let connected = started == 0
            || (io::Error::last_os_error().raw_os_error() == Some(libc::EINPROGRESS)
                && wait_connected(fd, timeout));
        if !connected {
            abort_connect(fd);
        }
        (
            connected,
            HeldProbe {
                _socket: self.socket,
            },
        )
    }
}

/// 建立非阻塞 TCP socket 並 bind 到 `local`（不設 `SO_REUSEADDR`／`SO_REUSEPORT`）；失敗回 None。
fn bound_socket(local: SocketAddr) -> Option<OwnedFd> {
    let family = match local {
        SocketAddr::V4(_) => libc::AF_INET,
        SocketAddr::V6(_) => libc::AF_INET6,
    };
    // SAFETY: socket(2) takes no pointer arguments; a negative return is handled below.
    let raw = unsafe {
        libc::socket(
            family,
            libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            0,
        )
    };
    if raw < 0 {
        return None;
    }
    // SAFETY: `raw` is a freshly created descriptor that nothing else owns; OwnedFd closes it on drop.
    let socket = unsafe { OwnedFd::from_raw_fd(raw) };
    let (storage, length) = raw_address(&local);
    // SAFETY: `storage` holds a valid socket address of `length` bytes for this family and outlives the
    // call.
    let bound = unsafe {
        libc::bind(
            socket.as_raw_fd(),
            (&storage as *const libc::sockaddr_storage).cast::<libc::sockaddr>(),
            length,
        )
    };
    (bound == 0).then_some(socket)
}

/// `connect(AF_UNSPEC)`：中止仍在進行的連線嘗試。明確 bind 的位址與埠（`SOCK_BINDADDR_LOCK`／
/// `SOCK_BINDPORT_LOCK`）不因此釋放；SYN_SENT 中止時不送 RST。失敗不影響結果，略過。
fn abort_connect(fd: RawFd) {
    // SAFETY: an all-zero sockaddr is a valid value of this plain C struct.
    let mut unspec: libc::sockaddr = unsafe { std::mem::zeroed() };
    unspec.sa_family = libc::AF_UNSPEC as libc::sa_family_t;
    // SAFETY: `unspec` is a valid sockaddr of the advertised size and outlives the call.
    let _ = unsafe {
        libc::connect(
            fd,
            &unspec,
            size_of::<libc::sockaddr>() as libc::socklen_t,
        )
    };
}

/// 一次有期限的連線，回傳 `(是否連上, 本地位址)`，結束時釋放埠；不需要先寫樣本的呼叫端（單元測試）使用。
#[cfg(test)]
pub(crate) fn connect_with_local(address: SocketAddr, timeout: Duration) -> (bool, Option<SocketAddr>) {
    match PreparedProbe::bind_for(address) {
        Some(probe) => {
            let local = probe.local();
            (probe.connect(address, timeout).0, Some(local))
        }
        None => (false, None),
    }
}

/// 等待非阻塞 connect 完成；逾時、被中斷或 `SO_ERROR` 非 0 皆為未連上。
fn wait_connected(fd: RawFd, timeout: Duration) -> bool {
    let mut entry = libc::pollfd {
        fd,
        events: libc::POLLOUT,
        revents: 0,
    };
    let millis = libc::c_int::try_from(timeout.as_millis()).unwrap_or(libc::c_int::MAX);
    // SAFETY: `entry` points to exactly one valid pollfd for the duration of the call.
    let ready = unsafe { libc::poll(&mut entry, 1, millis) };
    if ready <= 0 {
        return false;
    }
    let mut error: libc::c_int = 0;
    let mut length = size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: `error` and `length` point to writable storage of the advertised size.
    let status = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_ERROR,
            (&mut error as *mut libc::c_int).cast::<libc::c_void>(),
            &mut length,
        )
    };
    status == 0 && error == 0
}

/// `getsockname`；無法解碼的家族回 None。
fn local_address(fd: RawFd) -> Option<SocketAddr> {
    // SAFETY: an all-zero sockaddr_storage is a valid value of this plain C struct.
    let mut storage: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut length = size_of::<libc::sockaddr_storage>() as libc::socklen_t;
    // SAFETY: `storage` and `length` are writable, and `length` advertises the size of `storage`.
    let status = unsafe {
        libc::getsockname(
            fd,
            (&mut storage as *mut libc::sockaddr_storage).cast::<libc::sockaddr>(),
            &mut length,
        )
    };
    if status != 0 {
        return None;
    }
    socket_address(&storage)
}

/// 路由對 `address` 選定的來源 IP：UDP socket 的 connect 只選路由、不送封包。
fn route_source_ip(address: SocketAddr) -> Option<IpAddr> {
    let wildcard = match address {
        SocketAddr::V4(_) => SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
        SocketAddr::V6(_) => SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)),
    };
    let socket = UdpSocket::bind(wildcard).ok()?;
    socket.connect(address).ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_unspecified()).then_some(ip)
}

/// `SocketAddr` → C 的 socket 位址與長度。
fn raw_address(address: &SocketAddr) -> (libc::sockaddr_storage, libc::socklen_t) {
    // SAFETY: an all-zero sockaddr_storage is a valid value of this plain C struct.
    let mut storage: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let length = match address {
        SocketAddr::V4(v4) => {
            // SAFETY: sockaddr_storage is large enough and suitably aligned for any socket address
            // type, including sockaddr_in; the reference does not outlive `storage`.
            let raw = unsafe {
                &mut *(&mut storage as *mut libc::sockaddr_storage).cast::<libc::sockaddr_in>()
            };
            raw.sin_family = libc::AF_INET as libc::sa_family_t;
            raw.sin_port = v4.port().to_be();
            raw.sin_addr = libc::in_addr {
                s_addr: u32::from_ne_bytes(v4.ip().octets()),
            };
            size_of::<libc::sockaddr_in>()
        }
        SocketAddr::V6(v6) => {
            // SAFETY: sockaddr_storage is large enough and suitably aligned for sockaddr_in6; the
            // reference does not outlive `storage`.
            let raw = unsafe {
                &mut *(&mut storage as *mut libc::sockaddr_storage).cast::<libc::sockaddr_in6>()
            };
            raw.sin6_family = libc::AF_INET6 as libc::sa_family_t;
            raw.sin6_port = v6.port().to_be();
            raw.sin6_flowinfo = v6.flowinfo();
            raw.sin6_addr.s6_addr = v6.ip().octets();
            raw.sin6_scope_id = v6.scope_id();
            size_of::<libc::sockaddr_in6>()
        }
    };
    (storage, length as libc::socklen_t)
}

/// C 的 socket 位址 → `SocketAddr`（只認 IPv4／IPv6）。
fn socket_address(storage: &libc::sockaddr_storage) -> Option<SocketAddr> {
    match libc::c_int::from(storage.ss_family) {
        libc::AF_INET => {
            // SAFETY: `ss_family` says the storage holds a sockaddr_in, which fits in and is no more
            // strictly aligned than sockaddr_storage.
            let raw = unsafe {
                &*(storage as *const libc::sockaddr_storage).cast::<libc::sockaddr_in>()
            };
            Some(SocketAddr::V4(SocketAddrV4::new(
                Ipv4Addr::from(raw.sin_addr.s_addr.to_ne_bytes()),
                u16::from_be(raw.sin_port),
            )))
        }
        libc::AF_INET6 => {
            // SAFETY: `ss_family` says the storage holds a sockaddr_in6, which fits in and is no more
            // strictly aligned than sockaddr_storage.
            let raw = unsafe {
                &*(storage as *const libc::sockaddr_storage).cast::<libc::sockaddr_in6>()
            };
            Some(SocketAddr::V6(SocketAddrV6::new(
                Ipv6Addr::from(raw.sin6_addr.s6_addr),
                u16::from_be(raw.sin6_port),
                raw.sin6_flowinfo,
                raw.sin6_scope_id,
            )))
        }
        _ => None,
    }
}
