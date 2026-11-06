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
