"""R101-F15 host regressions: upgrade-image / rollback-image chain the capture session.

Shell functions and local files only; Docker, sudo, conntrack and tshark are replaced by stubs.
The real egress-capture.sh stop/seal logic, capture-integrity.py and capture-chain.py are executed.
"""
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch

CTL = Path(__file__).resolve().parents[2] / 'scripts/container/thala-ctl.d'
LABELS = json.dumps({'org.opencontainers.image.revision': 'a' * 40, 'thala.flavor': 'prod',
                     'thala.daemon-protocol': '1', 'thala.monitor-wire': '1',
                     'thala.schema-range': '0..=6'})

PRELUDE = r'''
source "{ctl}/common.sh"
source "{ctl}/egress-capture.sh"
source "{ctl}/{script}"
export THALA_HOST_ROOT="{root}" THALA_CONTAINER=fixture THALA_CTL=ctl THALA_STATE_VOLUME=fixture-state
R="{root}"; EGRESS="$R/audit/egress"; mkdir -p "$EGRESS"
sleep() {{ :; }}
# ---- host/Docker stubs: only the edges; the capture scripts themselves run for real ----
docker() {{
  echo "docker $*" >> "$R/calls"
  case "$*" in
    *'{{{{.Id}}}}'*) cat "$R/cid";;
    *State.Health*) echo healthy;;
    *thala.control-evidence*) echo m5-control-2;;
    *json*.Config.Labels*) echo '{labels}';;
    *installer-run*) echo fixture;;
    *State.Running*) echo true;;
    *Config.Image*) echo old;;
    'inspect fixture-rollback-previous') return 1;;
    run*) echo '{{}}';;
    *) return 0;;
  esac
}}
thala_ctl_egress_capture_container_addr() {{ echo 172.17.0.3; }}
thala_ctl_egress_capture_ipv4_only() {{ return 0; }}
thala_ctl_egress_pid_alive() {{ [[ ! -f "$R/capture-dead" ]]; }}
thala_ctl_egress_capture_signal() {{
  [[ "$1" == TERM ]] || return 0
  touch "$R/capture-dead"
  local s; s=$(sed -n 's/^session=//p' "$EGRESS/.state")
  for src in conntrack docker0; do printf 'complete\n' > "$EGRESS/$s.jsonl.$src.drained"; done
}}
thala_ctl_egress_capture_check_tools() {{ :; }}
# Start a session through the real receipt writer; identity comes from the stubbed container id.
thala_ctl_egress_capture_start() {{
  [[ ! -f "$R/start-fails" ]] || {{ echo 'FAILED 無法啟動 conntrack 擷取'; return 4; }}
  local n s
  n=$(find "$EGRESS" -maxdepth 1 -name '*.jsonl' | wc -l)
  s="S$((n + 1))"
  : > "$EGRESS/$s.jsonl"
  for src in conntrack docker0; do : > "$EGRESS/$s.jsonl.$src.stderr"; done
  rm -f "$R/capture-dead"
  thala_ctl_egress_integrity start "$EGRESS/$s.jsonl" "$CAPTURE_PID" || return 4
  printf 'session=%s\ncontainer_addr=172.17.0.3\npids=%s %s\nstarted_unix=1\n' "$s" "$CAPTURE_PID" "$CAPTURE_PID" > "$EGRESS/.state"
  echo "OK egress-capture 已啟動 session=$s"
}}
drain_json() {{
  if [[ -f "$R/jobs" ]]; then jobs=1; else jobs=0; fi
  if [[ -f "$R/no-drain" ]]; then gates='[]'; else gates='[{{"reason":"drain","opened_seq":5,"closed_seq":null,"detail":"upgrade"}}]'; fi
  printf '{{"active_jobs":%s,"pending_git_operations":0,"gates":%s}}\n' "$jobs" "$gates"
}}
ctl() {{
  echo "ctl $*" >> "$R/calls"
  case "$*" in
    'exec trial freeze status') if [[ -f "$R/freeze" ]]; then echo 'freeze=abc'; else echo none; fi;;
    'exec drain status --json') printf 'OK 命令完成\n'; drain_json | sed 's/^/  /';;
    'exec drain --reason upgrade'*) echo opened=true;;
    'exec drain --reopen')
      {{ [[ -f "$EGRESS/.state" ]] && echo state=yes || echo state=no; \
        ls "$EGRESS"/*.chain.json >/dev/null 2>&1 && echo chain=yes || echo chain=no; }} > "$R/at-reopen"
      echo OK;;
    'm5 rc-subset') return "${{RC_SUBSET:-0}}";;
    'exec doctor --strict') return "${{DOCTOR:-0}}";;
    volume-key) echo 'OK volume_set=fixture state=complete';;
    up*) [[ -z "${{FAIL_UP:-}}" ]] || {{ echo 'FAILED up'; return 4; }}
         echo new-container > "$R/cid"; echo OK;;
    *) echo OK;;
  esac
}}
'''


class HostCase(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        (self.root / 'audit/egress').mkdir(parents=True)
        (self.root / 'cid').write_text('old-container\n')
        (self.root / 'image-upgrade.json').write_text(json.dumps(dict(previous_image='old', backup='b.sqlite')))
        self.addCleanup(self.tmp.cleanup)
        # A long-lived pid stands in for the capture pipeline (the receipt records its start time).
        self.capture = subprocess.Popen(['sleep', '600'])
        self.addCleanup(self.capture.wait)
        self.addCleanup(self.capture.kill)

    def bash(self, script, body, env=None):
        text = PRELUDE.format(ctl=CTL, script=script, root=self.root, labels=LABELS) + body
        return subprocess.run(['bash', '-c', text], capture_output=True, text=True,
                              env=dict(os.environ, CAPTURE_PID=str(self.capture.pid), **(env or {})), timeout=120)

    @property
    def egress(self):
        return self.root / 'audit/egress'

    def calls(self):
        return (self.root / 'calls').read_text()

    def receipt(self, session):
        return json.loads((self.egress / f'{session}.jsonl.integrity.json').read_text())

    def start_capture(self, freeze=True):
        result = self.bash('upgrade-image.sh', 'thala_ctl_egress_capture_start')
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        if freeze:
            (self.root / 'freeze').touch()

    def upgrade(self, env=None):
        return self.bash('upgrade-image.sh', 'thala_ctl_upgrade_image new', env)

    def rollback(self, env=None):
        return self.bash('rollback-image.sh', 'thala_ctl_rollback_image old --accept-loss', env)

    def verify(self, session):
        return subprocess.run(['python3', str(CTL / 'capture-integrity.py'), 'verify',
                               str(self.egress / f'{session}.jsonl')]).returncode == 0


class Chain(HostCase):
    # ---- 1. active capture: seal old, start new on the new container, write the chain record ----
    def check_chained(self, result):
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        old, new = self.receipt('S1'), self.receipt('S2')
        self.assertEqual(old['invalid'], [], '舊 session 必須正常結束，不得標 invalid')
        self.assertIsNotNone(old['ended_unix_ms'])
        self.assertTrue(self.verify('S1'))
        self.assertEqual(old['container_id'], 'old-container')
        self.assertEqual(new['container_id'], 'new-container', '新 session 綁定新容器身分')
        self.assertEqual(new['invalid'], [])
        link = json.loads((self.egress / 'S2.jsonl.chain.json').read_text())
        self.assertEqual((link['previous_session'], link['session']), ('S1', 'S2'))
        self.assertEqual(link['previous_ended_unix_ms'], old['ended_unix_ms'])
        self.assertEqual(link['started_unix_ms'], new['started_unix_ms'])
        self.assertEqual((link['previous_container_id'], link['container_id']), ('old-container', 'new-container'))
        self.assertEqual(link['drain_basis']['sealed']['active_jobs'], 0)
        self.assertEqual(link['drain_basis']['resumed']['active_jobs'], 0)
        self.assertEqual(link['reason'], self.reason)
        self.assertFalse((self.egress / '.chain-pending.json').exists())
        self.assertTrue((self.egress / '.state').exists())
        # Drain is released only after the new session is running and chained.
        self.assertEqual((self.root / 'at-reopen').read_text().split(), ['state=yes', 'chain=yes'])

    reason = 'upgrade-image'

    def test_upgrade_with_active_capture_chains_sessions(self):
        self.start_capture()
        self.check_chained(self.upgrade())

    def test_rollback_with_active_capture_chains_sessions(self):
        self.reason = 'rollback-image'
        self.start_capture()
        self.check_chained(self.rollback())

    def test_chain_order_seal_before_replace_and_resume_after_subset(self):
        self.start_capture()
        self.assertEqual(self.upgrade().returncode, 0)
        calls = self.calls()
        order = [calls.index(marker) for marker in
                 ('ctl exec drain status --json', 'docker stop', 'ctl up', 'ctl exec doctor --strict',
                  'ctl m5 rc-subset', 'ctl exec drain --reopen')]
        self.assertEqual(order, sorted(order), calls)

    # ---- 2. new session cannot start: keep Drain, correct next step ----
    def check_start_failure(self, run):
        self.start_capture()
        (self.root / 'start-fails').touch()
        result = run()
        self.assertNotEqual(result.returncode, 0)
        first = result.stdout.splitlines()[0]
        self.assertTrue(first.startswith(('FAILED', 'REFUSED')), result.stdout)
        self.assertIn('chain-resume', result.stdout)
        self.assertNotIn('ctl exec drain --reopen', self.calls(), '新 session 就緒前不得解除 Drain')
        self.assertTrue((self.egress / '.chain-pending.json').exists())
        self.assertEqual(self.receipt('S1')['invalid'], [])
        # The advertised next step really recovers the chain once the capture tools work again.
        (self.root / 'start-fails').unlink()
        resumed = self.bash('upgrade-image.sh', 'thala_ctl_egress_capture_chain_resume')
        self.assertEqual(resumed.returncode, 0, resumed.stdout + resumed.stderr)
        self.assertTrue((self.egress / 'S2.jsonl.chain.json').exists())
        self.assertFalse((self.egress / '.chain-pending.json').exists())

    def test_upgrade_new_session_start_failure_keeps_drain(self):
        self.check_start_failure(self.upgrade)

    def test_rollback_new_session_start_failure_keeps_drain(self):
        self.check_start_failure(self.rollback)

    # ---- failures before/after the replacement keep Drain and chain on retry ----
    def test_subset_failure_keeps_pending_then_retry_resumes_without_resealing(self):
        self.start_capture()
        result = self.upgrade({'RC_SUBSET': '3'})
        self.assertEqual(result.returncode, 4, result.stdout)
        self.assertIn('chain-resume', result.stdout)
        self.assertNotIn('drain --reopen', self.calls())
        self.assertTrue((self.egress / '.chain-pending.json').exists())
        stops = self.calls().count('docker stop')
        retry = self.upgrade()
        self.assertEqual(retry.returncode, 0, retry.stdout + retry.stderr)
        self.assertEqual(self.receipt('S1')['invalid'], [])
        self.assertTrue((self.egress / 'S2.jsonl.chain.json').exists())
        self.assertEqual(self.calls().count('docker stop'), stops + 1, '重試時不得重新封存（沒有 active session）')

    def test_rollback_restore_hint_includes_chain_resume(self):
        self.start_capture()
        result = self.rollback({'FAIL_UP': '1'})
        self.assertEqual(result.returncode, 4, result.stdout)
        self.assertIn('chain-resume', result.stdout)
        self.assertNotIn('ctl exec drain --reopen', self.calls())

    # ---- refusals happen before anything is stopped ----
    def check_refused_before_stop(self, run, setup):
        self.start_capture()
        setup()
        result = run()
        self.assertEqual(result.returncode, 3, result.stdout + result.stderr)
        self.assertTrue(result.stdout.startswith('REFUSED'), result.stdout)
        self.assertNotIn('docker stop', self.calls())
        self.assertTrue((self.egress / '.state').exists(), '沒有封存')
        self.assertFalse((self.egress / '.chain-pending.json').exists())
        self.assertEqual(self.receipt('S1')['ended_unix_ms'], None)

    def test_active_jobs_refuse_even_with_force(self):
        for run in (self.upgrade, lambda: self.bash('upgrade-image.sh', 'thala_ctl_upgrade_image new --force')):
            self.tearDown_and_reset()
            self.check_refused_before_stop(run, lambda: (self.root / 'jobs').touch())

    def test_missing_drain_gate_refuses(self):
        self.check_refused_before_stop(self.upgrade, lambda: (self.root / 'no-drain').touch())

    def test_rollback_refuses_without_drain_proof(self):
        self.check_refused_before_stop(self.rollback, lambda: (self.root / 'jobs').touch())

    def test_already_invalid_session_refuses_before_stop(self):
        def taint():
            (self.egress / 'S1.jsonl.docker0.stderr').write_text('packets dropped')
        self.check_refused_before_stop(self.upgrade, taint)

    # ---- pending 與 active successor 並存：不得再次封存 ----
    def check_link_failure_then_retry(self, run):
        self.start_capture()
        # 新 session 啟動成功，但串接紀錄寫入失敗：留下 .state=S2 與 pending(previous=S1)。
        blocker = self.egress / 'S2.jsonl.chain.json'
        blocker.mkdir()
        first = run()
        self.assertNotEqual(first.returncode, 0, first.stdout)
        self.assertTrue((self.egress / '.chain-pending.json').exists())
        self.assertIn('session=S2', (self.egress / '.state').read_text())
        blocker.rmdir()
        stops = self.calls().count('docker stop')
        retry = run()
        self.assertEqual(retry.returncode, 3, retry.stdout + retry.stderr)
        self.assertTrue(retry.stdout.startswith('REFUSED'), retry.stdout)
        self.assertIn('chain-resume', retry.stdout)
        self.assertEqual(self.calls().count('docker stop'), stops, '不得再次停止容器')
        self.assertFalse((self.root / 'capture-dead').exists(), '不得停掉活躍的 successor session')
        self.assertTrue((self.egress / '.state').exists())
        self.assertIsNone(self.receipt('S2')['ended_unix_ms'])
        self.assertEqual(self.receipt('S2')['invalid'], [])
        # 被指出的下一步確實能補完串接。
        resumed = self.bash('upgrade-image.sh', 'thala_ctl_egress_capture_chain_resume')
        self.assertEqual(resumed.returncode, 0, resumed.stdout + resumed.stderr)
        self.assertTrue((self.egress / 'S2.jsonl.chain.json').is_file())
        self.assertFalse((self.egress / '.chain-pending.json').exists())

    def test_upgrade_retry_after_link_failure_does_not_reseal(self):
        self.check_link_failure_then_retry(self.upgrade)

    def test_rollback_retry_after_link_failure_does_not_reseal(self):
        self.check_link_failure_then_retry(self.rollback)

    def tearDown_and_reset(self):
        for item in self.root.iterdir():
            shutil.rmtree(item) if item.is_dir() else item.unlink()
        (self.root / 'audit/egress').mkdir(parents=True)
        (self.root / 'cid').write_text('old-container\n')
        (self.root / 'image-upgrade.json').write_text(json.dumps(dict(previous_image='old', backup='b.sqlite')))

    # ---- 3. no active capture: nothing about the chain runs ----
    def test_without_capture_behaviour_is_unchanged(self):
        for run in (self.upgrade, self.rollback):
            self.tearDown_and_reset()
            result = run()
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            calls = self.calls()
            self.assertNotIn('drain status', calls)
            self.assertIn('ctl exec drain --reopen', calls)
            self.assertEqual(list(self.egress.iterdir()), [])

    def test_frozen_without_capture_still_refuses(self):
        (self.root / 'freeze').touch()
        result = self.upgrade()
        self.assertEqual(result.returncode, 3)
        self.assertIn('缺少 active capture', result.stdout)
        self.assertNotIn('docker stop', self.calls())


class Verdict(HostCase):
    """`m5 egress-verdict --session <last>` follows the chain records and hands every session to the CLI."""

    def run_verdict(self, session='S2'):
        # docker exec -i: keep what the container CLI would read on stdin.
        body = (
            'docker() { if [[ "$1" == exec ]]; then cat > "$R/stdin.json"; echo ok; return 100; fi; '
            'echo "docker $*" >> "$R/calls"; case "$*" in *"{{.Id}}"*) cat "$R/cid";; *) return 0;; esac; }\n'
            f'thala_ctl_egress_verdict --session {session}'
        )
        return self.bash('upgrade-image.sh', body)

    def chained_host(self):
        self.start_capture()
        self.assertEqual(self.upgrade().returncode, 0)
        # Seal the second session too, as T4 does before finalization.
        stop = self.bash('upgrade-image.sh', 'thala_ctl_egress_capture_stop')
        self.assertEqual(stop.returncode, 0, stop.stdout + stop.stderr)
        self.assertTrue(self.verify('S2'))

    def test_chain_is_delivered_oldest_first_with_links(self):
        self.chained_host()
        result = self.run_verdict()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        sent = json.loads((self.root / 'stdin.json').read_text())
        self.assertEqual(sent['session'], 'S2')
        self.assertEqual([part['session'] for part in sent['previous']], ['S1'])
        self.assertNotIn('link', sent['previous'][0])
        self.assertEqual(sent['link']['previous_session'], 'S1')
        self.assertEqual(sent['integrity']['container_id'], 'new-container')
        self.assertEqual(sent['previous'][0]['integrity']['container_id'], 'old-container')

    def test_invalid_earlier_session_sends_no_evidence(self):
        self.chained_host()
        path = self.egress / 'S1.jsonl.integrity.json'
        receipt = json.loads(path.read_text())
        receipt['invalid'] = ['capture identity changed']
        path.write_text(json.dumps(receipt))
        self.assertEqual(self.run_verdict().returncode, 0)
        sent = json.loads((self.root / 'stdin.json').read_text())
        self.assertEqual((sent['events'], sent['integrity']), ([], None))
        self.assertNotIn('previous', sent)

    def test_verdict_while_new_session_is_active_keeps_sealed_receipts_untouched(self):
        # 試跑中的定期判定：升級成功、S2 仍在擷取。已封存的 S1 不得被改寫成 identity changed。
        self.start_capture()
        self.assertEqual(self.upgrade().returncode, 0)
        sealed = (self.egress / 'S1.jsonl.integrity.json').read_bytes()
        result = self.run_verdict()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual((self.egress / 'S1.jsonl.integrity.json').read_bytes(), sealed)
        self.assertTrue(self.verify('S1'))
        sent = json.loads((self.root / 'stdin.json').read_text())
        self.assertEqual([part['session'] for part in sent['previous']], ['S1'])
        self.assertEqual(sent['previous'][0]['integrity']['invalid'], [])
        self.assertEqual(sent['integrity']['invalid'], [])
        self.assertIsNone(sent['integrity']['ended_unix_ms'])

    def test_single_session_request_shape_is_unchanged(self):
        self.start_capture()
        stop = self.bash('upgrade-image.sh', 'thala_ctl_egress_capture_stop')
        self.assertEqual(stop.returncode, 0, stop.stdout + stop.stderr)
        self.assertEqual(self.run_verdict('S1').returncode, 0)
        sent = json.loads((self.root / 'stdin.json').read_text())
        self.assertEqual(sorted(sent), ['events', 'integrity', 'session'])


class Finalize(unittest.TestCase):
    """The formal wrapper must hand every session and chain record to both report modes."""

    def load(self):
        spec = importlib.util.spec_from_file_location('finalize_f15', CTL / 'm5-finalize.py')
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        return module

    def run_wrapper(self, pending=False, symlink=False):
        module = self.load()
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / 'source'
            source.mkdir()
            subprocess.check_call(['git', '-C', str(source), 'init', '-qb', 'evidence'])
            for key, value in (('user.name', 'owner'), ('user.email', 'owner@example.invalid')):
                subprocess.check_call(['git', '-C', str(source), 'config', key, value])
            (source / 'signoffs.json').write_text('[]')
            subprocess.check_call(['git', '-C', str(source), 'add', '.'])
            subprocess.check_call(['git', '-C', str(source), 'commit', '-qm', 'owner'])
            Path(str(source) + '.private-raw').mkdir()
            host = root / 'host'
            egress = host / 'audit/egress'
            egress.mkdir(parents=True)
            (host / 'audit/ops.jsonl').write_text('')
            (egress / 'S1.jsonl').write_text('')
            (egress / 'S2.jsonl.chain.json').write_text('{}')
            if pending:
                (egress / '.chain-pending.json').write_text('{}')
            if symlink:
                (egress / 'S3.jsonl.chain.json').symlink_to(egress / 'S2.jsonl.chain.json')
            remote = Path(tempfile.mkdtemp(prefix='m5-finalize.'))
            report_commands = []

            def fake(*args, **kwargs):
                if args[0] == 'git':
                    return subprocess.run(args, check=True, **kwargs)
                if args[1] == 'cp':
                    src, dst = (Path(arg.split(':', 1)[1]) if arg.startswith('fixture:') else Path(arg) for arg in args[2:])
                    shutil.copytree(src, dst) if src.is_dir() else shutil.copy2(src, dst)
                elif 'mktemp' in args:
                    return subprocess.CompletedProcess(args, 0, stdout=str(remote) + '\n')
                elif 'm5-finalize' in args:
                    index = args.index('m5-finalize')
                    report_commands.append((args[index + 2], args[index - 1], args[index + 4:]))
                    out = Path(args[index + 1])
                    if args[index + 2] == '--finalize':
                        (out / 'report.md').write_text('report')
                        import hashlib
                        (out / 'manifest.json').write_text(json.dumps({
                            str(f.relative_to(out)): hashlib.sha256(f.read_bytes()).hexdigest()
                            for f in out.rglob('*') if f.is_file() and '.git' not in f.relative_to(out).parts}))
                elif 'rm' in args:
                    shutil.rmtree(remote, ignore_errors=True)
                return subprocess.CompletedProcess(args, 0, stdout='')

            env = dict(THALA_M5_EVIDENCE_DIR=str(source), THALA_M5_FINAL_OUT=str(root / 'published'),
                       THALA_CONTAINER='fixture', THALA_HOST_ROOT=str(host))
            try:
                with patch.dict(os.environ, env), patch.object(module, 'run', fake):
                    module.main()
            finally:
                shutil.rmtree(remote, ignore_errors=True)
            return report_commands

    def test_both_report_modes_receive_the_staged_host_egress(self):
        commands = self.run_wrapper()
        self.assertEqual([mode for mode, _, _ in commands], ['--evidence-draft', '--finalize'])
        for mode, script, extra in commands:
            self.assertIn('--host-egress "$4"', script, mode)
            self.assertTrue(extra and extra[0].endswith('/host-egress'), (mode, extra))

    def test_pending_chain_blocks_finalization(self):
        with self.assertRaises(ValueError):
            self.run_wrapper(pending=True)

    def test_chain_record_must_be_a_regular_file(self):
        with self.assertRaises(ValueError):
            self.run_wrapper(symlink=True)


if __name__ == '__main__':
    unittest.main()
