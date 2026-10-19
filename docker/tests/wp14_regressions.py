#!/usr/bin/env python3
"""Host regressions for false-green container evidence; no Docker or real HOME."""

import copy
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


def load_driver():
    path = Path(__file__).with_name('wp14.py')
    spec = importlib.util.spec_from_file_location('wp14', path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class EvidenceTests(unittest.TestCase):
    def test_missing_driver_is_not_acceptance(self):
        self.assertTrue(Path(__file__).with_name('wp14.py').is_file(),
                        'WP14 executable driver has not been implemented')

    def test_libtest_zero_filtered_ignored_and_missing_body_are_not_green(self):
        driver = load_driver()
        names = ['c5_model_identity', 'c5_unknown_identity']
        good = ('test c5_model_identity ... ok\ntest c5_unknown_identity ... ok\n'
                'test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;\n')
        driver.check_libtest(names, good)
        for bad in (good.replace('2 passed', '0 passed'),
                    good.replace('0 ignored', '1 ignored'),
                    good.replace('c5_unknown_identity ... ok', 'unrelated ... ok'),
                    good.replace('... ok', '... FAILED', 1), good + good):
            with self.subTest(bad=bad), self.assertRaises(AssertionError):
                driver.check_libtest(names, bad)

    def test_daemon_core_hot_restart_cannot_change_job_identity(self):
        driver = load_driver()
        before = dict(job_id='j', attempt=1, generation=3, runtime_instance_id='old',
                      pid=41, process_start_time=42, nonce='n', collected=0)
        driver.same_job(before, before)
        for key in ('job_id', 'attempt', 'generation', 'runtime_instance_id',
                    'pid', 'process_start_time', 'nonce'):
            changed = copy.deepcopy(before)
            changed[key] = 'changed'
            with self.subTest(key=key), self.assertRaises(AssertionError):
                driver.same_job(before, changed)

    def test_recreate_requires_durable_absence_and_uid_clear_before_retry(self):
        driver = load_driver()
        before = dict(job_id='j', attempt=1, runtime_instance_id='old')
        after = dict(job_id='j', attempt=2, runtime_instance_id='new', created_seq=30)
        exit_row = dict(reason='runtime_instance_changed', observed_seq=20)
        lease = dict(processes_cleared_seq=21, released_seq=29)
        driver.confirm_retry(before, after, exit_row, lease)
        for bad_after, bad_exit, bad_lease in (
                ({**after, 'runtime_instance_id': 'old'}, exit_row, lease),
                ({**after, 'attempt': 3}, exit_row, lease),
                ({**after, 'created_seq': 19}, exit_row, lease),
                (after, {**exit_row, 'reason': 'tree_exited'}, lease),
                (after, exit_row, {**lease, 'processes_cleared_seq': None}),
                (after, exit_row, {**lease, 'processes_cleared_seq': 31})):
            with self.subTest(after=bad_after, lease=bad_lease), self.assertRaises(AssertionError):
                driver.confirm_retry(before, bad_after, bad_exit, bad_lease)


@unittest.skipUnless(os.name == 'posix', 'host thala-ctl requires bash on Linux')
class UpgradeTests(unittest.TestCase):
    # Removing --resume-fresh (or the original installer label) breaks a real
    # thala-ctl up parser after the old container has already been removed.
    def run_upgrade(self, fail_doctor=False, bad_labels=False):
        root = Path(__file__).resolve().parents[2]
        with tempfile.TemporaryDirectory(prefix='thala-wp14-upgrade-') as directory:
            work = Path(directory)
            trace = work / 'trace'
            ctl = work / 'ctl'
            ctl.write_text('''#!/usr/bin/env bash
set -eu
printf '%s\\n' "$*" >> "$TRACE"
case "$1" in
up)
  shift
  source "$REPO/scripts/container/thala-ctl.d/up.sh"
  thala_ctl_usage() { echo "FAILED $*"; exit 2; }
  thala_ctl_require() { :; }
  thala_ctl_preflight_check() { :; }
  thala_ctl_disk_guard_check() { :; }
  thala_ctl_refuse_9p() { :; }
  thala_ctl_refuse_test_image() { :; }
  thala_ctl_volumes() { :; }
  thala_ctl_stable_dir() { mkdir -p "$1"; }
  thala_ctl_run_args() { THALA_CTL_RUN_ARGS=(); }
  thala_ctl_mount_args() { THALA_CTL_MOUNT_ARGS=(); }
  thala_ctl_wait_healthy() { :; }
  thala_ctl_read_volume_key() { printf 'key\\ncomplete\\n'; }
  thala_ctl_ok() { echo "OK $*"; }
  thala_ctl_up "$@";;
exec)
  if [[ "$*" == *'doctor --strict'* && "$FAIL_DOCTOR" == 1 ]]; then exit 3; fi
  echo OK;;
*) echo OK;;
esac
''')
            ctl.chmod(0o755)
            docker = work / 'docker'
            docker.write_text('''#!/usr/bin/env bash
set -eu
printf 'docker %s\\n' "$*" >> "$TRACE"
case "$1" in
image)
  if [[ "$BAD_LABELS" == 1 ]]; then echo '{}'; else
    echo '{"org.opencontainers.image.revision":"0123456789012345678901234567890123456789","thala.daemon-protocol":"1","thala.schema-range":"5..=5","thala.monitor-wire":"2","thala.flavor":"ci-release"}'
  fi;;
run) echo '{"codex":"fixture-1","claude":"fixture-1"}';;
inspect)
  [[ "$*" == *--format* ]] || exit 1
  if [[ "$*" == *installer-run* ]]; then echo wp14-owner; else echo thala-ci-old; fi;;
*) :;;
esac
''')
            docker.chmod(0o755)
            result = subprocess.run(
                ['bash', str(root / 'scripts/container/thala-ctl.d/upgrade-image.sh'),
                 'thala-ci-new'], capture_output=True, text=True,
                env={'PATH': f'{work}:/usr/bin:/bin', 'HOME': str(work),
                     'THALA_CTL': str(ctl), 'THALA_HOST_ROOT': str(work / 'host'),
                     'THALA_CONTAINER': 'thala-wp14-upgrade', 'REPO': str(root),
                     'TRACE': str(trace), 'FAIL_DOCTOR': str(int(fail_doctor)),
                     'BAD_LABELS': str(int(bad_labels))})
            return result, trace.read_text().splitlines()

    def test_s17c_10_image_upgrade_full_flow_reuses_label_and_checks_doctor(self):
        result, trace = self.run_upgrade()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn('up --resume-fresh --installer-run wp14-owner', trace)
        self.assertIn('exec doctor --strict', trace)
        self.assertIn('exec drain --reopen', trace)
        self.assertLess(trace.index('exec drain --reason upgrade --wait --timeout 120'),
                        next(i for i, value in enumerate(trace) if value.startswith('docker stop ')))

    def test_s17c_10_image_upgrade_doctor_failure_preserves_drain(self):
        result, trace = self.run_upgrade(fail_doctor=True)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('exec doctor --strict', trace)
        self.assertNotIn('exec drain --reopen', trace)

    def test_s17c_10_image_upgrade_rejects_missing_contract_labels_before_stop(self):
        result, trace = self.run_upgrade(bad_labels=True)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertFalse(any(value.startswith('docker stop ') for value in trace), trace)


if __name__ == '__main__':
    unittest.main()
