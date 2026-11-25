#!/usr/bin/env python3
"""Conntrack NEW/DESTROY event listener for the M5 host egress capture.

It replaces `conntrack -E -e NEW,DESTROY -o timestamp --orig-src ADDR`. conntrack 1.4.8 applies
`--buffer-size` to a netlink socket that does not receive events; the event socket keeps
net.core.rmem_default (about 208 KB), overflows after a few hundred events (ENOBUFS) and the
whole capture session becomes invalid evidence. This listener owns the event socket, forces its
receive buffer and proves the size on that same descriptor before it subscribes.

Output: one line per event of a TCP/UDP flow whose original source is ADDR, in the text shape the
capture decoder already parses:
    [<unix seconds>.<micros>]<TAB>[NEW|DESTROY] <tcp|udp> <number> src=<a> dst=<b> sport=<n> dport=<n>
Anything that could mean lost or unreadable events is written to stderr; the capture treats a
non-empty stderr as incomplete evidence. A normal TERM/INT stop exits 0 with nothing on stderr.
"""
import argparse
import errno
import ipaddress
import signal
import socket
import struct
import sys
import time

NETLINK_NETFILTER = 12
# Multicast group bits: NFNLGRP_CONNTRACK_NEW = 1, NFNLGRP_CONNTRACK_DESTROY = 3 (bit = group - 1).
GROUPS = (1 << 0) | (1 << 2)
SO_RCVBUFFORCE = 33
RECEIVE_BUFFER = 64 * 1024 * 1024
DATAGRAM_LIMIT = 1024 * 1024
NFNL_SUBSYS_CTNETLINK = 1
IPCTNL_MSG_CT_NEW = 0
IPCTNL_MSG_CT_DELETE = 2
NLMSG_NOOP, NLMSG_ERROR, NLMSG_DONE, NLMSG_OVERRUN = 1, 2, 3, 4
NLMSG_HEADER = struct.Struct('=IHHII')
NLA_HEADER = struct.Struct('=HH')
NLA_TYPE_MASK = 0x3fff  # strip NLA_F_NESTED and NLA_F_NET_BYTEORDER
NFGENMSG_LENGTH = 4
CTA_TUPLE_ORIG = 1
CTA_TUPLE_IP, CTA_TUPLE_PROTO = 1, 2
CTA_IP_V4_SRC, CTA_IP_V4_DST, CTA_IP_V6_SRC, CTA_IP_V6_DST = 1, 2, 3, 4
CTA_PROTO_NUM, CTA_PROTO_SRC_PORT, CTA_PROTO_DST_PORT = 1, 2, 3
PORT_PROTOCOLS = {6: 'tcp', 17: 'udp'}


class Malformed(ValueError):
    """A netlink message or attribute that cannot be read as a conntrack event."""


def attributes(data):
    """Parse one level of netlink attributes into {type: payload}."""
    parsed = {}
    offset = 0
    while offset < len(data):
        if len(data) - offset < NLA_HEADER.size:
            raise Malformed('truncated attribute header')
        length, kind = NLA_HEADER.unpack_from(data, offset)
        if length < NLA_HEADER.size or offset + length > len(data):
            raise Malformed('attribute length out of range')
        parsed[kind & NLA_TYPE_MASK] = data[offset + NLA_HEADER.size:offset + length]
        offset += (length + 3) & ~3
    return parsed


def parse_event(message_type, payload):
    """Return (event, proto, number, src, dst, sport, dport), or None for a flow without ports."""
    if message_type >> 8 != NFNL_SUBSYS_CTNETLINK:
        raise Malformed('message is not from the conntrack subsystem')
    kind = message_type & 0xff
    if kind == IPCTNL_MSG_CT_NEW:
        event = 'NEW'
    elif kind == IPCTNL_MSG_CT_DELETE:
        event = 'DESTROY'
    else:
        raise Malformed('unexpected conntrack message type')
    if len(payload) < NFGENMSG_LENGTH:
        raise Malformed('truncated nfgenmsg')
    original = attributes(payload[NFGENMSG_LENGTH:]).get(CTA_TUPLE_ORIG)
    if original is None:
        raise Malformed('event has no original tuple')
    tuple_parts = attributes(original)
    proto = attributes(tuple_parts.get(CTA_TUPLE_PROTO, b''))
    number = proto.get(CTA_PROTO_NUM)
    if number is None or len(number) != 1:
        raise Malformed('event has no protocol number')
    name = PORT_PROTOCOLS.get(number[0])
    if name is None:
        return None  # ICMP and other protocols without ports are a deliberate skip.
    source_port, dest_port = proto.get(CTA_PROTO_SRC_PORT), proto.get(CTA_PROTO_DST_PORT)
    if source_port is None or dest_port is None or len(source_port) != 2 or len(dest_port) != 2:
        raise Malformed('event has no ports')
    address = attributes(tuple_parts.get(CTA_TUPLE_IP, b''))
    if CTA_IP_V4_SRC in address and CTA_IP_V4_DST in address:
        source, dest, size = address[CTA_IP_V4_SRC], address[CTA_IP_V4_DST], 4
    elif CTA_IP_V6_SRC in address and CTA_IP_V6_DST in address:
        source, dest, size = address[CTA_IP_V6_SRC], address[CTA_IP_V6_DST], 16
    else:
        raise Malformed('event has no addresses')
    if len(source) != size or len(dest) != size:
        raise Malformed('address length')
    return (event, name, number[0], str(ipaddress.ip_address(source)), str(ipaddress.ip_address(dest)),
            struct.unpack('!H', source_port)[0], struct.unpack('!H', dest_port)[0])


def datagram_events(data):
    """Yield parse_event() results for every conntrack message in one netlink datagram."""
    offset = 0
    while offset < len(data):
        if len(data) - offset < NLMSG_HEADER.size:
            raise Malformed('truncated netlink header')
        length, message_type, _flags, _sequence, _port = NLMSG_HEADER.unpack_from(data, offset)
        if length < NLMSG_HEADER.size or offset + length > len(data):
            raise Malformed('netlink message length out of range')
        if message_type in (NLMSG_ERROR, NLMSG_OVERRUN):
            raise Malformed('netlink error or overrun message')
        if message_type not in (NLMSG_NOOP, NLMSG_DONE):
            yield parse_event(message_type, data[offset + NLMSG_HEADER.size:offset + length])
        offset += (length + 3) & ~3


def format_line(now_micros, event):
    """`now_micros` is integer microseconds since the epoch (no float rounding in the timestamp)."""
    name, proto, number, source, dest, source_port, dest_port = event
    seconds, micros = divmod(now_micros, 1_000_000)
    return (f'[{seconds}.{micros:06d}]\t[{name}] {proto} {number} '
            f'src={source} dst={dest} sport={source_port} dport={dest_port}\n')


def open_socket():
    sock = socket.socket(socket.AF_NETLINK, socket.SOCK_RAW, NETLINK_NETFILTER)
    sock.setsockopt(socket.SOL_SOCKET, SO_RCVBUFFORCE, RECEIVE_BUFFER)
    actual = sock.getsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF)
    if actual < RECEIVE_BUFFER:
        raise OSError(errno.ENOBUFS, f'event socket receive buffer is {actual}, below {RECEIVE_BUFFER}')
    sock.bind((0, GROUPS))
    return sock


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('--orig-src', required=True, help='only report flows whose original source is this address')
    wanted = str(ipaddress.ip_address(parser.parse_args().orig_src))

    def stop(*_):
        raise SystemExit(0)
    signal.signal(signal.SIGTERM, stop)
    signal.signal(signal.SIGINT, stop)
    # Like conntrack: when the decoder goes away, die on SIGPIPE instead of printing a traceback.
    signal.signal(signal.SIGPIPE, signal.SIG_DFL)
    try:
        sock = open_socket()
    except OSError as error:
        print(f'conntrack-events: cannot open the event socket: {error}', file=sys.stderr, flush=True)
        return 1
    out = sys.stdout
    while True:
        try:
            data, _ancillary, flags, sender = sock.recvmsg(DATAGRAM_LIMIT)
        except OSError as error:
            if error.errno == errno.EINTR:
                continue
            # ENOBUFS means the kernel dropped events: the session is incomplete evidence.
            print(f'conntrack-events: receive failed, events may be lost: {error}', file=sys.stderr, flush=True)
            if error.errno == errno.ENOBUFS:
                continue
            return 1
        now = time.time_ns() // 1000
        if flags & socket.MSG_TRUNC:
            print('conntrack-events: truncated datagram, events lost', file=sys.stderr, flush=True)
            continue
        if sender[0] != 0:
            print('conntrack-events: ignored a datagram that is not from the kernel', file=sys.stderr, flush=True)
            continue
        try:
            for event in datagram_events(data):
                if event is not None and event[3] == wanted:
                    out.write(format_line(now, event))
        except Malformed as error:
            print(f'conntrack-events: unreadable event: {error}', file=sys.stderr, flush=True)
        out.flush()


if __name__ == '__main__':
    sys.exit(main())
