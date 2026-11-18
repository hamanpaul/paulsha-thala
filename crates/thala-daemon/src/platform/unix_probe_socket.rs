#![cfg(unix)]
#![allow(unsafe_code)]
//! docker API 探針的 TCP 連線（M5 出關整合修正包 P8a，owner R83）：連線失敗也要拿到本地位址。
//!
//! 本檔由 `container.rs` 以 `#[path]` 引入（與 `unix_disk.rs` 相同）：unsafe 只留在 `platform/` 之下
//! （`tests/lint.rs` 的 `unsafe_only_in_platform_modules`），不在 `platform/mod.rs` 增列模組宣告。
//!
//! `std::net::TcpStream::connect_timeout` 在失敗時會關掉 socket，拿不到本地位址；被拒正是探針最常見的結果
//! （host 端沒開 2375／2376），而 host 擷取仍會記到這條連線。因此改用非阻塞 connect：
//! 1. 先 bind 到同家族的萬用位址、埠 0：核心立即配發來源埠，且之後連線失敗也不會釋放（`SOCK_BINDPORT_LOCK`）；
//! 2. connect 回傳（`EINPROGRESS`、成功或立即失敗）後立刻 `getsockname`：來源 IP 在送出 SYN 前就由路由選定；
//! 3. 取不到來源 IP 時（例如核心在失敗後清掉），以 UDP socket 對同一目標 connect（不送封包）問路由選定的來源 IP；
//! 4. 等待連線完成（poll＋`SO_ERROR`）後關閉。

use std::io;
use std::mem::size_of;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6, UdpSocket};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::time::Duration;

/// 對 `address` 發一次有期限的 TCP 連線，回傳 `(是否連上, 本地位址)`。
///
/// 本地位址是這條連線在網路上的來源 `IP:port`（host 擷取的容器端位址）；沒有送出任何封包
/// （socket 建立失敗，或核心沒有配發來源埠）時為 None。
pub(crate) fn connect_with_local(address: SocketAddr, timeout: Duration) -> (bool, Option<SocketAddr>) {
    let family = match address {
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
        return (false, None);
    }
    // SAFETY: `raw` is a freshly created descriptor that nothing else owns; OwnedFd closes it on drop.
    let socket = unsafe { OwnedFd::from_raw_fd(raw) };
    let fd = socket.as_raw_fd();
    let wildcard = match address {
        SocketAddr::V4(_) => SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
        SocketAddr::V6(_) => SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)),
    };
    let (bind_storage, bind_length) = raw_address(&wildcard);
    // SAFETY: `bind_storage` holds a valid socket address of `bind_length` bytes for this family and
    // outlives the call. A failed bind only means the port is assigned by connect instead.
    let _ = unsafe {
        libc::bind(
            fd,
            (&bind_storage as *const libc::sockaddr_storage).cast::<libc::sockaddr>(),
            bind_length,
        )
    };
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
    let in_progress =
        started != 0 && io::Error::last_os_error().raw_os_error() == Some(libc::EINPROGRESS);
    let local = local_address(fd).and_then(|local| {
        if local.port() == 0 {
            return None;
        }
        if !local.ip().is_unspecified() {
            return Some(local);
        }
        route_source_ip(address).map(|ip| SocketAddr::new(ip, local.port()))
    });
    let connected = if started == 0 {
        true
    } else if in_progress {
        wait_connected(fd, timeout)
    } else {
        false
    };
    drop(socket);
    (connected, local)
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
