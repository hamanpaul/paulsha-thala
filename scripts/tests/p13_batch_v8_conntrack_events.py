"""M5 v8：thala-ctl.d/conntrack-events.py 的訊息解析（不開 socket、不需要 root）。"""
import importlib.util
import ipaddress
import struct
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / 'container/thala-ctl.d/conntrack-events.py'
spec = importlib.util.spec_from_file_location('conntrack_events', SCRIPT)
events = importlib.util.module_from_spec(spec)
spec.loader.exec_module(events)

NESTED, NET_ORDER = 0x8000, 0x4000


def attr(kind, payload):
    data = struct.pack('=HH', 4 + len(payload), kind) + payload
    return data + b'\0' * (-len(data) % 4)


def tuple_orig(src, dst, proto, sport=None, dport=None, flags=NESTED):
    version6 = ipaddress.ip_address(src).version == 6
    ip = attr(3 if version6 else 1, ipaddress.ip_address(src).packed) + attr(4 if version6 else 2, ipaddress.ip_address(dst).packed)
    parts = attr(1, bytes([proto]))
    if sport is not None:
        parts += attr(2 | NET_ORDER, struct.pack('!H', sport)) + attr(3 | NET_ORDER, struct.pack('!H', dport))
    return attr(1 | flags, attr(1 | flags, ip) + attr(2 | flags, parts))


def message(kind, body, family=2):
    payload = struct.pack('=BBH', family, 0, 0) + body
    return struct.pack('=IHHII', 16 + len(payload), (1 << 8) | kind, 0, 0, 0) + payload


class Parse(unittest.TestCase):
    def test_new_and_destroy_tcp_udp_with_flagged_attribute_types(self):
        new = message(0, tuple_orig('172.17.0.2', '203.0.113.9', 6, 40000, 443) + attr(3, b'\x00\x00\x00\x78'))
        destroy = message(2, tuple_orig('172.17.0.2', '198.51.100.7', 17, 5353, 53, flags=0))
        got = list(events.datagram_events(new + destroy))
        self.assertEqual(got, [('NEW', 'tcp', 6, '172.17.0.2', '203.0.113.9', 40000, 443),
                               ('DESTROY', 'udp', 17, '172.17.0.2', '198.51.100.7', 5353, 53)])

    def test_ports_are_network_byte_order(self):
        got = list(events.datagram_events(message(0, tuple_orig('10.0.0.1', '10.0.0.2', 6, 1, 256))))
        self.assertEqual(got[0][5:], (1, 256))

    def test_ipv6_tuple(self):
        got = list(events.datagram_events(message(0, tuple_orig('2001:db8::1', '2001:db8::2', 6, 1234, 443), family=10)))
        self.assertEqual(got, [('NEW', 'tcp', 6, '2001:db8::1', '2001:db8::2', 1234, 443)])

    def test_protocol_without_ports_is_skipped_not_an_error(self):
        self.assertEqual(list(events.datagram_events(message(0, tuple_orig('172.17.0.2', '203.0.113.9', 1)))), [None])

    def test_control_messages_are_ignored_and_padding_is_handled(self):
        noop = struct.pack('=IHHII', 16, 1, 0, 0, 0)
        done = struct.pack('=IHHII', 16, 3, 0, 0, 0)
        new = message(0, tuple_orig('172.17.0.2', '203.0.113.9', 6, 40000, 443))
        self.assertEqual(len(list(events.datagram_events(noop + new + done))), 1)

    def test_unreadable_input_raises_instead_of_being_dropped_silently(self):
        good = message(0, tuple_orig('172.17.0.2', '203.0.113.9', 6, 40000, 443))
        cases = {
            'truncated header': good[:10],
            'length past datagram': struct.pack('=IHHII', 4096, (1 << 8), 0, 0, 0),
            'netlink error': struct.pack('=IHHII', 20, 2, 0, 0, 0) + b'\0\0\0\0',
            'overrun': struct.pack('=IHHII', 16, 4, 0, 0, 0),
            'other subsystem': struct.pack('=IHHII', 20, (2 << 8), 0, 0, 0) + b'\0\0\0\0',
            'update type': message(1, tuple_orig('172.17.0.2', '203.0.113.9', 6, 40000, 443)),
            'no tuple': message(0, attr(3, b'\0\0\0\0')),
            'tcp without ports': message(0, tuple_orig('172.17.0.2', '203.0.113.9', 6)),
            'bad attribute length': message(0, struct.pack('=HH', 2, 1)),
        }
        for name, data in cases.items():
            with self.subTest(name), self.assertRaises(events.Malformed):
                list(events.datagram_events(data))

    def test_line_matches_the_capture_decoder(self):
        import re
        line = events.format_line(1795619312955194, ('NEW', 'tcp', 6, '172.17.0.2', '203.0.113.9', 40000, 443))
        self.assertTrue(line.endswith('\n'))
        # 與 egress-capture.sh 解碼端相同的兩個樣式。
        self.assertEqual(re.match(r'^\s*\[(\d+\.\d+)\]', line).group(1), '1795619312.955194')
        flow = re.search(r'\[(NEW|DESTROY)\]\s+(tcp|udp)\b.*?\bsrc=(\S+)\s+dst=(\S+)\s+sport=(\d+)\s+dport=(\d+)', line)
        self.assertEqual(flow.groups(), ('NEW', 'tcp', '172.17.0.2', '203.0.113.9', '40000', '443'))

    def test_decoder_patterns_in_capture_script_are_the_ones_tested_here(self):
        text = (SCRIPT.parent / 'egress-capture.sh').read_text()
        self.assertIn(r"\[(NEW|DESTROY)\]\s+(tcp|udp)\b.*?\bsrc=(\S+)\s+dst=(\S+)\s+sport=(\d+)\s+dport=(\d+)", text)
        self.assertIn(r"^\s*\[(\d+\.\d+)\]", text)


if __name__ == '__main__':
    unittest.main()
