"""P13 regressions: local files and shell functions only, no Docker invocation."""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[2]
CTL = ROOT / 'scripts/container/thala-ctl.d'
spec = importlib.util.spec_from_file_location('capture', CTL / 'capture-integrity.py')
capture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(capture)


def shell(script):
    return subprocess.run(['bash', '-c', script], capture_output=True, text=True, timeout=5)


class P13(unittest.TestCase):
    def test_egress_state_uses_first_value_and_rereads_changes(self):
        with tempfile.TemporaryDirectory() as root:
            result = shell(fr"""set -euo pipefail
source "{CTL}/egress-capture.sh"
f="{root}/.state"
printf '%s\n' 'not_session=other' 'session=  x=a\b  ' 'session=ignored' 'pids=23 45' > "$f"
thala_ctl_egress_state_field "$f" session current
thala_ctl_egress_state_field "$f" pids pids
printf '<%s><%s>' "$current" "$pids"
printf 'session=\nsession=y\n' > "$f"
thala_ctl_egress_state_field "$f" session current
thala_ctl_egress_state_field "$f" pids pids
printf '<%s><%s>' "$current" "$pids"
printf 'session=next' > "$f"
thala_ctl_egress_state_field "$f" session current
printf '<%s>' "$current"
""")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout, r'<  x=a\b  ><23 45><><><next>')
            self.assertEqual(result.stderr, '')

    def test_egress_unusual_state_preserves_pipeline_output_and_errors(self):
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / '.state'
            for payload in (None, b'session=x\0y\n', b'x' * 5000 + b'\nsession=z=a\n',
                            b'session=first\nsession=bad\xff\n'):
                if payload is not None:
                    path.write_bytes(payload)
                with self.subTest(payload_size=len(payload or b'')):
                    result = shell(fr"""set -euo pipefail
source "{CTL}/egress-capture.sh"
f="{path}"
expected="$(grep -E '^session=' "$f" 2>"$f.expected" | head -n 1 | cut -d= -f2- || true)"
thala_ctl_egress_state_field "$f" session current 2>"$f.actual"
[[ "$expected" == "$current" ]] && cmp "$f.expected" "$f.actual"
""")
                    self.assertEqual(result.returncode, 0, result.stderr)

    def test_rollback_rejects_incompatible_evidence_contract(self):
        result = shell(f'source "{CTL}/common.sh"; thala_ctl_control_evidence_compatible old')
        self.assertEqual(result.returncode, 3)

    def test_watch_external_call_has_deadline(self):
        start = time.monotonic()
        result = shell(f'source "{CTL}/m5.sh"; THALA_M5_DEADLINE_SECS=0.1; slow() {{ sleep 2; }}; thala_ctl_m5_deadline slow')
        self.assertEqual(result.returncode, 124, result.stderr)
        self.assertLess(time.monotonic()-start, 1.5)

    def test_deadline_does_not_emit_function_import_errors(self):
        result = shell(f'''source "{CTL}/m5.sh"; source "{CTL}/sync-creds.sh"
fixture() {{ printf 'payload'; return 7; }}
thala_ctl_m5_deadline fixture''')
        self.assertEqual(result.returncode, 7, result.stderr)
        self.assertEqual(result.stdout, 'payload')
        self.assertNotIn('error importing function definition', result.stderr)
        self.assertNotIn('syntax error', result.stderr)

    def test_deadline_target_can_call_heredoc_function(self):
        result = shell(f'''source "{CTL}/common.sh"; source "{CTL}/m5.sh"; source "{CTL}/sync-creds.sh"
caller() {{ thala_ctl_gib_bytes 1; }}
thala_ctl_m5_deadline caller''')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), '1073741824')
        self.assertNotIn('error importing function definition', result.stderr)

    def test_deadline_preserves_library_paths_and_fixture_overrides(self):
        with tempfile.TemporaryDirectory() as tmp:
            library = Path(tmp) / "library 12 \n'one.sh"
            library.write_text("""override() { printf original; }
first() {
  cat <<EOF
first $1
EOF
}
second() {
  cat <<EOF
second $1
EOF
}
""")
            # 同一檔案內的兩個 heredoc 要能重載，仍以呼叫端覆寫的函式為準。
            result = subprocess.run(['bash', '-c', """
set -euo pipefail
source "$1"
source "$2"
override() { printf 'override\\n'; }
caller() { first "$1"; second "$2"; override; return 17; }
thala_ctl_m5_deadline caller 'a b' 'c d'
""", '_', CTL / 'm5.sh', library], capture_output=True, text=True, timeout=5)
            self.assertEqual(result.returncode, 17, result.stderr)
            self.assertEqual(result.stdout, 'first a b\nsecond c d\noverride\n')
            self.assertEqual(result.stderr, '')

    def test_deadline_still_times_out_with_heredoc_functions_loaded(self):
        start = time.monotonic()
        result = shell(f'''source "{CTL}/m5.sh"; source "{CTL}/sync-creds.sh"
THALA_M5_DEADLINE_SECS=0.1; slow() {{ sleep 2; }}; thala_ctl_m5_deadline slow''')
        self.assertEqual(result.returncode, 124, result.stderr)
        self.assertLess(time.monotonic()-start, 1.5)
        self.assertNotIn('error importing function definition', result.stderr)

    def test_deadline_temp_files_live_in_private_dir_and_are_cleaned(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = shell(f'''export TMPDIR="{tmp}"; source "{CTL}/m5.sh"; source "{CTL}/sync-creds.sh"
fixture() {{ find "$TMPDIR" -mindepth 1 -printf '%y %m %P\\n'; }}
thala_ctl_m5_deadline fixture''')
            self.assertEqual(result.returncode, 0, result.stderr)
            rows = [line.split(' ', 2) for line in result.stdout.splitlines()]
            dirs = [r for r in rows if r[0] == 'd' and '/' not in r[2]]
            self.assertEqual(len(dirs), 1, result.stdout)
            self.assertEqual(dirs[0][1], '700')
            for kind, _mode, name in rows:
                self.assertTrue(name == dirs[0][2] or name.startswith(dirs[0][2] + '/'), result.stdout)
            self.assertGreaterEqual(len(rows), 3, result.stdout)
            self.assertEqual(os.listdir(tmp), [])

    def test_deadline_cleans_private_dir_on_timeout(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = shell(f'''export TMPDIR="{tmp}"; source "{CTL}/m5.sh"
THALA_M5_DEADLINE_SECS=0.1; slow() {{ sleep 2; }}; thala_ctl_m5_deadline slow''')
            self.assertEqual(result.returncode, 124, result.stderr)
            self.assertEqual(os.listdir(tmp), [])

    def test_deadline_ignores_predictable_sibling_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            victim = Path(tmp) / 'victim'
            victim.write_text('keep')
            (Path(tmp) / 'FIXED.body').symlink_to(victim)
            (Path(tmp) / 'FIXED.hd').write_text('evil\n')
            result = shell(f'''export TMPDIR="{tmp}"; source "{CTL}/m5.sh"
mktemp() {{ if [[ "$1" == -d ]]; then command mkdir -m 700 "$TMPDIR/FIXED"; else : > "$TMPDIR/FIXED"; fi
  echo "$TMPDIR/FIXED"; }}
fixture() {{ printf ok; }}
thala_ctl_m5_deadline fixture''')
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout, 'ok')
            self.assertEqual(victim.read_text(), 'keep')
            self.assertEqual((Path(tmp) / 'FIXED.hd').read_text(), 'evil\n')

    def test_deadline_fails_fast_when_private_dir_unavailable(self):
        result = shell(f'''source "{CTL}/m5.sh"; export TMPDIR=/nonexistent-dir
fixture() {{ printf ran; }}
thala_ctl_m5_deadline fixture''')
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stdout, '')

    def test_watch_resamples_functions_and_isolates_each_deadline(self):
        import json
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            # 連續兩輪替換函式。每個指令都應從本次獨用的檔案載入。
            result = subprocess.run(['bash', '-c', r"""
set -euo pipefail
source "$1"
export TMPDIR="$PWD/tmp" THALA_HOST_ROOT="$PWD"
mkdir -p "$TMPDIR" docs/m5-exit/control-group
record() { printf '%s\n' "${BASH_SOURCE[0]}" >> "$THALA_HOST_ROOT/sources"; }
thala_ctl_m5_exec_stdin() { record; printf '%s' "$1"; }
thala_ctl_exec() { record; printf 'first'; }
thala_ctl_m5_min_disk() { record; echo $((119 * 1024**3)); }
thala_ctl_m5_container_count() { record; echo 2; }
docker() { record; printf 'ok'; }
thala_ctl_m5_watch_sample
thala_ctl_exec() { record; printf 'second'; }
thala_ctl_m5_min_disk() { record; echo $((120 * 1024**3)); }
thala_ctl_m5_watch_sample
""", 'test', CTL / 'm5.sh'], cwd=root, env={'PATH': os.environ['PATH'], 'HOME': tmp},
                capture_output=True, text=True, timeout=30)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout, 'WARN disk\n')
            audit = (root / 'audit/watch.jsonl').read_text()
            self.assertEqual((root / 'docs/m5-exit/watch.jsonl').read_text(), audit)
            rows = [json.loads(line) for line in audit.splitlines()]
            self.assertEqual([row['runtime'] for row in rows], ['first', 'second'])
            self.assertEqual([row.get('disk_warn') for row in rows], ['disk', None])
            sources = (root / 'sources').read_text().splitlines()
            self.assertEqual(len(sources), 14)
            self.assertEqual(len(set(sources)), len(sources))
            self.assertTrue(all(Path(name).parent.parent == root / 'tmp' for name in sources))
            self.assertEqual(os.listdir(root / 'tmp'), [])

    def test_watch_honours_deadline_override(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = subprocess.run(['bash', '-c', r"""
set -euo pipefail
source "$1"
mkdir -p docs/m5-exit/control-group
docker() { return 1; }
thala_ctl_m5_deadline() { echo "$1" >> called; }
thala_ctl_m5_watch_sample
""", 'test', CTL / 'm5.sh'], cwd=tmp,
                env={'PATH': os.environ['PATH'], 'HOME': tmp, 'TMPDIR': tmp},
                capture_output=True, text=True, timeout=10)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((Path(tmp) / 'called').read_text().splitlines(), [
                'thala_ctl_m5_exec_stdin', 'thala_ctl_exec', 'thala_ctl_exec', 'thala_ctl_exec',
                'thala_ctl_m5_min_disk', 'docker', 'thala_ctl_m5_container_count',
            ])

    def test_watch_handoff_keeps_deadlines_private_and_reloads_standalone(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = subprocess.run(['bash', '-c', r"""
set -euo pipefail
source "$1"
export TMPDIR="$PWD/tmp"
mkdir -p "$TMPDIR" docs/m5-exit/control-group
thala_ctl_m5_exec_stdin() { echo '[]'; }
thala_ctl_exec() { :; }
thala_ctl_m5_min_disk() { echo 1; }
thala_ctl_m5_container_count() { echo 1; }
docker() { :; }
record() { printf '%s %s\n' "$1" "${BASH_SOURCE[0]}" >> sources; }
thala_ctl_container_running() { record running; }
thala_ctl_disk_guard_check() { record guard; return 3; }
thala_ctl_m5_host_disk_gate_open() { record check; test -f drained; }
thala_ctl_exec_raw() { record "$*"; touch drained; }
thala_ctl_m5_watch_sample
thala_ctl_container_running() { record changed; }
thala_ctl_m5_watch_low_disk
""", 'test', CTL / 'm5.sh'], cwd=tmp, env={'PATH': os.environ['PATH'], 'HOME': tmp},
                capture_output=True, text=True, timeout=30)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stderr.count('WARN disk handoff'), 2)
            root = Path(tmp)
            calls = (root / 'sources').read_text().splitlines()
            names, files = zip(*(call.rsplit(' ', 1) for call in calls))
            self.assertEqual(names, ('running', 'guard', 'check', 'drain --reason host-disk',
                                     'check', 'changed', 'guard', 'check'))
            self.assertEqual(len(set(files)), len(files))
            self.assertEqual(os.listdir(root / 'tmp'), [])

    def test_watch_low_disk_keeps_heartbeat(self):
        result = shell(f'''source "{CTL}/m5.sh"
thala_ctl_container_running() {{ return 0; }}
thala_ctl_disk_guard_check() {{ return 3; }}
thala_ctl_m5_host_disk_gate_open() {{ return 0; }}
thala_ctl_m5_watch_low_disk
printf 'heartbeat alive'
''')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('heartbeat alive', result.stdout)

    def test_upgrade_ip_change_does_not_reopen_dispatch(self):
        result = shell(f'''source "{CTL}/upgrade-image.sh"
THALA_HOST_ROOT=/tmp/p13-fixture
thala_ctl_egress_capture_complete() {{ return 1; }}
thala_ctl_upgrade_capture_ready session && echo REOPENED
''')
        self.assertEqual(result.returncode, 3)
        self.assertNotIn('REOPENED', result.stdout)

    def fixture(self, root):
        path = Path(root) / 'session.jsonl'
        path.write_text('')
        for source in ('conntrack', 'docker0'):
            Path(str(path) + f'.{source}.stderr').write_text('')
        capture.receipt('start', path, ['container', '172.17.0.2'], [os.getpid()])
        return path

    def test_capture_seal_preserves_raw_bytes_and_canonical_array(self):
        ident = ['container', '172.17.0.2']
        with tempfile.TemporaryDirectory() as root:
            path = self.fixture(root)
            for source in ('conntrack', 'docker0'):
                Path(f'{path}.{source}.drained').write_text('complete\n')
            # 同時涵蓋跨區塊的多位元字元、超長紀錄、重複鍵、空行及不同換行符號。
            small = '{"session":"session","n":0,"n":2}'
            big = json.dumps({'session': 'session', 'nested': [{'測試': '葉' * 50000}]},
                             ensure_ascii=False)
            raw = ('\r\n' + ((small + '\r\n') * 2048) + big + '\u2028' + small
                   + '\x0b \r' + small + '\x1e' + small).encode()
            path.write_bytes(raw)
            expected = [json.loads(line) for line in raw.decode().splitlines() if line.strip()]
            canonical = json.dumps(expected, sort_keys=True, ensure_ascii=False, separators=(',', ':')).encode()
            self.assertTrue(capture.receipt('check', path, ident))
            self.assertTrue(capture.receipt('seal', path, ident))
            receipt = Path(f'{path}.integrity.json')
            data = json.loads(receipt.read_bytes())
            self.assertEqual(data['events_sha256'], hashlib.sha256(raw).hexdigest())
            self.assertEqual(data['events_digest'], hashlib.sha256(canonical).hexdigest())
            self.assertTrue(capture.receipt('verify', path, []))
            path.write_bytes(raw + b'\xff')
            self.assertFalse(capture.receipt('verify', path, []))
            self.assertEqual(json.loads(receipt.read_bytes()), data)
            self.assertFalse(capture.receipt('check', path, ident))
            data = json.loads(receipt.read_bytes())
            self.assertEqual(data['invalid'], ['sealed capture changed', 'capture event parse failed'])
            self.assertEqual(data['events_digest'], hashlib.sha256(b'[]').hexdigest())

    def test_capture_parse_failure_discards_previous_events_and_errors(self):
        ident = ['container', '172.17.0.2']
        for bad in [b'{', b'\xff']:
            for first in [b'{"session":"other"}', b'null', b'{"session":"\\ud800"}']:
                with self.subTest(first=first, bad=bad), tempfile.TemporaryDirectory() as root:
                    path = self.fixture(root)
                    path.write_bytes(first + b'\n' + b'{"session":"session"}\n' * 8000 + bad)
                    self.assertFalse(capture.receipt('check', path, ident))
                    data = json.loads(Path(f'{path}.integrity.json').read_bytes())
                    self.assertEqual(data['invalid'], ['capture event parse failed'])
                    self.assertEqual(data['events_digest'], hashlib.sha256(b'[]').hexdigest())

    def test_capture_session_and_encoding_errors_keep_priority(self):
        ident = ['container', '172.17.0.2']
        with tempfile.TemporaryDirectory() as root:
            path = self.fixture(root)
            path.write_bytes(b'null')
            with self.assertRaises(AttributeError):
                capture.receipt('check', path, ident)
            path.write_bytes(b'{"session":"session","value":"\\ud800"}')
            with self.assertRaises(UnicodeEncodeError):
                capture.receipt('check', path, ident)
            # 第一筆 session 不符，後面的非物件仍要計入摘要，但不用再取其 session。
            path.write_bytes(b'{}\nnull')
            self.assertFalse(capture.receipt('check', path, ident))
            data = json.loads(Path(f'{path}.integrity.json').read_bytes())
            self.assertEqual(data['invalid'], ['event session mismatch'])
            self.assertEqual(data['events_digest'], hashlib.sha256(b'[{},null]').hexdigest())

    def test_capture_seal_and_verify_use_less_memory_than_the_event_file(self):
        import tracemalloc
        with tempfile.TemporaryDirectory() as root:
            path = self.fixture(root)
            for source in ('conntrack', 'docker0'):
                Path(f'{path}.{source}.drained').write_text('complete\n')
            line = json.dumps({'session': 'session', 'value': 'x' * 512}).encode() + b'\n'
            path.write_bytes(line * 8192)
            size = path.stat().st_size
            for action in ['check', 'seal', 'verify']:
                with self.subTest(action=action):
                    tracemalloc.start()
                    try:
                        self.assertTrue(capture.receipt(action, path, ['container', '172.17.0.2']))
                        self.assertLess(tracemalloc.get_traced_memory()[1], size)
                    finally:
                        tracemalloc.stop()

    def verdict(self, root, complete=True):
        # 只替換 Docker 與收據有效性判定。使用正式鏈結讀取、輸入組裝和退出碼。
        return subprocess.run(['bash', '-c', """
set -euo pipefail
source "$1/common.sh"
source "$1/egress-capture.sh"
THALA_HOST_ROOT="$2" THALA_CONTAINER=test
thala_ctl_egress_capture_complete() { return "$status_fixture"; }
docker() { cat > "$THALA_HOST_ROOT/stdin"; echo ok; return 100; }
status_fixture="$3"
thala_ctl_egress_verdict --session current
""", '_', CTL, root, '0' if complete else '1'], capture_output=True, timeout=15)

    def test_capture_verdict_keeps_bytes_across_blocks_and_sessions(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            directory = root / 'audit/egress'
            directory.mkdir(parents=True)
            parts = []
            for name in ('first', 'second', 'current'):
                path = directory / f'{name}.jsonl'
                row = '{"session":"bad","session":"' + name + '","sni":"分段🚲","dns_qname":null}'
                long_row = json.dumps({'session': name, 'extra': '☃' * 40000}, ensure_ascii=False)
                lines = (row + '\r\n') * 750 + '\u2028' + long_row + '\r\t\v' + row
                path.write_text(lines)
                receipt = {'session': name, 'checked': 123}
                Path(f'{path}.integrity.json').write_text(json.dumps(receipt))
                part = {'session': name, 'events': [json.loads(row)] * 750 + [json.loads(long_row), json.loads(row)],
                        'integrity': receipt}
                if parts:
                    part['link'] = {'previous_session': parts[-1]['session'], 'source': '回滾'}
                    Path(f'{path}.chain.json').write_text(json.dumps(part['link']))
                parts.append(part)
            expected = dict(parts[-1], previous=parts[:-1])
            for complete, payload in ((True, expected),
                                      (False, {'session': 'current', 'events': [], 'integrity': None})):
                with self.subTest(complete=complete):
                    result = self.verdict(root, complete)
                    self.assertEqual((result.returncode, result.stderr), (0, b''))
                    self.assertEqual((root / 'stdin').read_bytes(), (json.dumps(payload) + '\n').encode())

    def test_capture_verdict_reports_read_then_json_then_session_errors_before_docker(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            directory = root / 'audit/egress'
            directory.mkdir(parents=True)
            path = directory / 'current.jsonl'
            wrong = b'{"session":"other"}\n' * 4096
            for suffix in (b'', b'{\n', b'{\n\xff', b'\xf0\x9f', b'[]\n'):
                with self.subTest(suffix=suffix):
                    path.write_bytes(wrong + suffix)
                    try:
                        events = [json.loads(line) for line in path.read_text().splitlines() if line.strip()]
                        if any(not isinstance(e, dict) or e.get('session') != 'current' for e in events):
                            raise ValueError('session mismatch')
                    except ValueError as error:
                        expected = ('host egress evidence unreadable: ' + str(error) + '\n').encode()
                    else:
                        self.fail('應拒絕損壞的外連證據')
                    for complete in (True, False):
                        result = self.verdict(root, complete)
                        self.assertEqual((result.returncode, result.stderr), (4, expected))
                        self.assertFalse((root / 'stdin').exists())

    def test_capture_verdict_missing_and_empty_previous_session(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            directory = root / 'audit/egress'
            directory.mkdir(parents=True)
            for name in ('first', 'current'):
                (directory / f'{name}.jsonl.integrity.json').write_text('{}')
            link = {'previous_session': 'first'}
            (directory / 'current.jsonl.chain.json').write_text(json.dumps(link))
            (directory / 'current.jsonl').write_text('\r\n\t ')
            result = self.verdict(root)
            self.assertEqual((result.returncode, result.stderr), (0, b''))
            part = {'session': 'first', 'events': [], 'integrity': {}}
            expected = dict(part, session='current', link=link, previous=[part])
            self.assertEqual((root / 'stdin').read_bytes(), (json.dumps(expected) + '\n').encode())

    def test_capture_verdict_rejects_an_empty_session_list(self):
        import sys
        with tempfile.TemporaryDirectory() as root:
            for complete in ('true', 'false'):
                result = subprocess.run([sys.executable, '-S', CTL / 'capture-integrity.py', 'request', root, complete],
                                        capture_output=True, timeout=5)
                self.assertEqual((result.returncode, result.stdout, result.stderr),
                                 (4, b'', b'host egress evidence unreadable: no capture session\n'))

    def test_capture_verdict_memory_stays_below_one_session(self):
        import tracemalloc
        with tempfile.TemporaryDirectory() as tmp, open(os.devnull, 'w') as sink:
            root = Path(tmp)
            names = ['current', 'old']
            for name in names:
                path = root / f'{name}.jsonl'
                line = json.dumps({'session': name, 'value': 'x' * 512}).encode() + b'\n'
                path.write_bytes(line * 8192)
                Path(f'{path}.integrity.json').write_text('{}')
            size = path.stat().st_size
            for complete in (True, False):
                with self.subTest(complete=complete):
                    tracemalloc.start()
                    try:
                        capture.verdict_request(root, complete, names, sink)
                        self.assertLess(tracemalloc.get_traced_memory()[1], size)
                    finally:
                        tracemalloc.stop()

    def test_capture_verdict_pending_error_keeps_path_checks(self):
        from unittest.mock import patch
        with tempfile.TemporaryDirectory() as root:
            path = self.fixture(root)
            for source in ('conntrack', 'docker0'):
                Path(f'{path}.{source}.drained').write_text('complete\n')
            self.assertTrue(capture.receipt('seal', path, ['container', '172.17.0.2']))
            pending = Path(f'{path}.docker0.stderr.pending')
            real_stat = os.stat

            for error in (PermissionError('pending'), OSError('pending')):
                with self.subTest(error=type(error).__name__):
                    calls = []

                    def denied(file, *args, **kwargs):
                        if os.fspath(file) == str(pending):
                            calls.append(file)
                            if len(calls) == 1:
                                raise error
                        return real_stat(file, *args, **kwargs)

                    with patch.object(os, 'stat', denied):
                        # 模擬只發生一次的錯誤，依執行環境的 Path.exists 核對。
                        try:
                            exists = pending.exists()
                        except OSError:
                            calls.clear()
                            with self.assertRaises(type(error)):
                                capture.receipt('verify', path, [])
                        else:
                            calls.clear()
                            self.assertEqual(capture.receipt('verify', path, []), not exists)
                    self.assertEqual(len(calls), 1)
            pending.touch()
            self.assertFalse(capture.receipt('verify', path, []))
            pending.unlink()
            pending.symlink_to(pending)
            self.assertTrue(capture.receipt('verify', path, []))

    def test_capture_identity_change_invalidates_session(self):
        with tempfile.TemporaryDirectory() as root:
            path = self.fixture(root)
            self.assertFalse(capture.receipt('check', path, ['different', '172.17.0.3']))
            self.assertFalse(capture.receipt('seal', path, ['container', '172.17.0.2']))

    def test_capture_loss_marker_survives_stop(self):
        with tempfile.TemporaryDirectory() as root:
            path = self.fixture(root)
            Path(str(path)+'.docker0.stderr').write_text('packets dropped')
            self.assertFalse(capture.receipt('check', path, ['container', '172.17.0.2']))
            Path(str(path)+'.docker0.stderr').write_text('')
            self.assertFalse(capture.receipt('seal', path, ['container', '172.17.0.2']))

    def test_seal_without_drain_proof_is_permanently_invalid(self):
        with tempfile.TemporaryDirectory() as root:
            path = self.fixture(root)
            self.assertFalse(capture.receipt('seal', path, ['container', '172.17.0.2']))
            for source in ('conntrack', 'docker0'):
                Path(str(path)+f'.{source}.drained').write_text('complete\n')
            self.assertFalse(capture.receipt('seal', path, ['container', '172.17.0.2']))

    def test_seal_does_not_certify_stop_tail(self):
        import json
        with tempfile.TemporaryDirectory() as root:
            path = self.fixture(root)
            self.assertTrue(capture.receipt('check', path, ['container', '172.17.0.2']))
            checked = json.loads(Path(str(path)+'.integrity.json').read_text())['checked_unix_ms']
            for source in ('conntrack', 'docker0'):
                Path(str(path)+f'.{source}.drained').write_text('complete\n')
            time.sleep(0.02)
            self.assertTrue(capture.receipt('seal', path, ['container', '172.17.0.2']))
            data = json.loads(Path(str(path)+'.integrity.json').read_text())
            self.assertEqual(data['ended_unix_ms'], checked)
            self.assertEqual(data['checked_unix_ms'], checked)

    def test_stop_requiring_kill_persists_invalid_receipt(self):
        import json
        with tempfile.TemporaryDirectory() as root:
            path = self.fixture(root)
            state = Path(root) / '.state'
            state.write_text('session=session\npids=101 102\n')
            result = shell(f"""source "{CTL}/egress-capture.sh"
THALA_HOST_ROOT='{root}'
# stop uses audit/egress; point it at the isolated receipt fixture.
mkdir -p '{root}/audit'
ln -s '{root}' '{root}/audit/egress'
thala_ctl_require() {{ :; }}
thala_ctl_ok() {{ :; }}
thala_ctl_failed() {{ exit 3; }}
thala_ctl_egress_capture_ipv4_only() {{ return 0; }}
thala_ctl_egress_pid_alive() {{ [[ ! -f '{root}/killed' ]]; }}
thala_ctl_egress_capture_signal() {{ [[ "$1" != KILL ]] || touch '{root}/killed'; }}
sleep() {{ :; }}
thala_ctl_egress_integrity() {{ python3 '{CTL}/capture-integrity.py' "$1" "$2" container 172.17.0.2; }}
thala_ctl_egress_capture_stop
""")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue((Path(root)/'killed').exists())
            data = json.loads(Path(str(path)+'.integrity.json').read_text())
            self.assertTrue(data['invalid'])
            self.assertFalse(capture.receipt('verify', path, []))


if __name__ == '__main__':
    unittest.main()
