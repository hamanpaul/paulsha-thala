#!/usr/bin/env python3
"""Offline integration guards; container acceptance remains a separate gate."""
import copy
import json
from dataclasses import replace
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

from m5_t0_journey import Config, Journey, JourneyError, verify_cleanup_gate, verify_fault, verify_history


class JourneyRegressions(unittest.TestCase):
    def test_j22_readonly_precondition_ignores_closed_projection_but_refuses_live_store_work(self):
        import m5_trial_driver as driver
        with TemporaryDirectory() as raw:
            path=Path(raw)/'state.db'
            with sqlite3.connect(path) as db:
                db.executescript('''CREATE TABLE claims(claim_id TEXT,closure_kind TEXT);
                CREATE TABLE jobs(claim_id TEXT,job_id TEXT,attempt INTEGER,state TEXT,terminal_collected INTEGER);
                INSERT INTO claims VALUES('cohort','done');
                INSERT INTO jobs VALUES('cohort','j-1',1,'terminal',1);''')
            def read():
                before=path.read_bytes()
                reply=subprocess.run([sys.executable,'-I','-c',driver.T0_FAULT_IDLE_READBACK,
                    str(path),'inject'],capture_output=True,text=True,check=True,timeout=10)
                self.assertEqual(path.read_bytes(),before)
                return json.loads(reply.stdout)
            self.assertEqual(read(),{'active_claims':[],'uncollected_jobs':[]})
            with sqlite3.connect(path) as db:
                db.execute("INSERT INTO claims VALUES('other',NULL)")
            self.assertEqual(read()['active_claims'],['other'])
            with sqlite3.connect(path) as db:
                db.execute("UPDATE claims SET closure_kind='done'")
                db.execute("UPDATE jobs SET terminal_collected=0")
            self.assertEqual(read()['uncollected_jobs'],[['j-1',1]])

    def test_j21_pushes_real_local_git_and_reads_the_same_tip_through_scoped_fake_gh(self):
        with TemporaryDirectory() as raw, patch.dict('os.environ', {'PATH':os.defpath}, clear=True):
            root=Path(raw)/'thala-m5-t0-13-reg'
            root.mkdir()
            repo=root/'repo'
            env=dict(os.environ,GIT_CONFIG_NOSYSTEM='1',GIT_CONFIG_GLOBAL='/dev/null')
            def git(*args):
                return subprocess.run(['git',*args],env=env,capture_output=True,check=True).stdout
            git('init','-b','m5-trial',str(repo))
            (repo/'fixture').write_text('T0 local push regression')
            git('-C',str(repo),'add','fixture')
            git('-C',str(repo),'-c','user.name=Claude Opus 5.5',
                '-c','user.email=noreply@anthropic.com','commit','-m',
                'test: T0 fixture\n\nCo-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>')
            source_tip=git('-C',str(repo),'rev-parse','HEAD').decode().strip()
            runtime=SimpleNamespace(run_root=root,name='thala-m5-t0-13-reg-runtime',
                                    run_id='13-reg',docker_env=env)
            fixture=Path(__file__).with_name('fixtures')/'m5-t0/gh-fixture.json'
            shutil.copyfile(fixture,root/'gh-fixture.json')
            def docker(*args,**kwargs):
                if args[4]=='mkdir':
                    (root/'remote.git').mkdir()
                    return b''
                if args[4]=='chown':return b''
                self.assertEqual(args[4],'git')
                mapped=[x.replace('/git/repo',str(repo)).replace('/claim/m5-t0/remote.git',
                        str(root/'remote.git')) for x in args[5:]]
                return git(*mapped)
            adapter=SimpleNamespace(runtime=runtime,_docker=docker,
                cli=lambda *args:json.dumps({'bypass':{'clean':{}}}))
            journey=Journey(Config('13-reg','R','T',output=root/'journey-output'),'F-T0-1')
            result=journey.push_and_audit(adapter)
            self.assertEqual(result['tip'],source_tip)
            self.assertEqual(git('--git-dir='+str(root/'remote.git'),'rev-parse','m5-trial').decode().strip(),source_tip)
            calls=[json.loads(line) for line in (root/'gh-calls.jsonl').read_text().splitlines()]
            self.assertTrue(calls[-1]['accepted'])

    def test_final_cleanup_preserves_the_upgrade_recovery_snapshot_before_saving_again(self):
        with TemporaryDirectory() as raw, patch.dict('os.environ', {}, clear=True):
            root=Path(raw)
            (root/'failure-evidence').mkdir()
            (root/'failure-evidence/fake-jev-curl.py').write_text('first snapshot')
            (root/'failure-evidence/fake-jev-curl.py').chmod(0o555)
            def snapshot():
                (root/'failure-evidence').mkdir()
                (root/'failure-evidence/new').write_text('second snapshot')
                return []
            runtime=SimpleNamespace(run_id='13-reg',run_root=root,registered_containers={},
                registered_volumes={},attempted_creates={('container','owned'):'attempted'},
                _save_failure_evidence=snapshot,cleanup=lambda:[])
            journey=Journey(Config('13-reg','R','T',output=root/'journey-output'), 'B-11')
            journey.runtimes.append(runtime)
            result=journey.execute(lambda j:None)
            self.assertTrue(result['passed'])
            self.assertEqual((root/'failure-evidence-recovery/fake-jev-curl.py').read_text(),'first snapshot')
            self.assertEqual((root/'failure-evidence/new').read_text(),'second snapshot')

    def test_generator_maps_envelope_as_manual_retry_before_freeze_digest_is_computed(self):
        from m5_t0_journey import JourneyAdapter
        from m5_t0_adapter import RuntimeAdapter
        with TemporaryDirectory() as raw:
            root=Path(raw)
            runtime=SimpleNamespace(run_root=root,host_root=root/'host',name='thala-m5-t0-reg-runtime')
            adapter=JourneyAdapter(runtime,thala_ctl=root/'ctl')
            template={'freeze':{'command_map':[]}}
            args=('exec','-i','--user','thala-core',runtime.name,
                  '/usr/local/libexec/thala-m5-fake-freeze','--config','/etc/thala/daemon.json')
            with patch.object(RuntimeAdapter,'_docker',return_value=b'generated') as command:
                self.assertEqual(adapter._docker(*args,input_bytes=json.dumps(template).encode()),b'generated')
            sent=json.loads(command.call_args.kwargs['input_bytes'])
            mapping={row['command']:row['kinds'] for row in sent['freeze']['command_map']}
            self.assertEqual(mapping['exec trial envelope suspend'],['manual_retry'])
            self.assertEqual(mapping['exec trial envelope resume'],['manual_retry'])
            self.assertEqual(mapping['exec release status'],[])
            self.assertEqual(template['freeze']['command_map'],[])
            self.assertTrue((root/'journey-freeze-input.json').is_file())

    def test_upgrade_transport_allows_all_three_pinned_images_and_rejects_foreign_images(self):
        from m5_t0_upgrade import Images
        with TemporaryDirectory() as raw, patch.dict('os.environ', {}, clear=True):
            root=Path(raw)
            (root/'config/m5-exit').mkdir(parents=True)
            (root/'config/m5-exit/freeze.json').write_text('{"rc_build_id":"old"}')
            (root/'deny').mkdir()
            (root/'deny/docker').write_text('#!/bin/sh\nexit 9\n')
            (root/'deny/docker').chmod(0o700)
            real=root/'real-docker'
            real.write_text('#!/bin/sh\necho pinned-image\n')
            real.chmod(0o700)
            images=Images('a'*40,'sha256:'+'1'*64,'sha256:'+'2'*64,'sha256:'+'3'*64)
            runtime=SimpleNamespace(run_id='13-reg-j23',run_root=root,config_dir=root/'config',
                                    docker=str(real),docker_env={'PATH':os.defpath})
            adapter=SimpleNamespace(runtime=runtime,_guard_dir=lambda:str(root/'deny'))
            upgrade=SimpleNamespace(env={})
            def run(**callbacks):
                for image in (images.release,images.test,images.prod):
                    reply=subprocess.run(['docker','image','inspect',image],env=upgrade.env,
                                         capture_output=True,text=True,timeout=10)
                    self.assertEqual(reply.returncode,0,reply.stderr)
                reply=subprocess.run(['docker','image','inspect','foreign'],env=upgrade.env,
                                     capture_output=True,text=True,timeout=10)
                self.assertEqual(reply.returncode,9)
                return {'passed':True}
            upgrade.run=run
            journey=Journey(Config('13-reg','R','T',upgrade_release='RP',upgrade_test='TP',
                                   upgrade_prod='PP',output=root/'journey-output'), 'B-11')
            with patch.object(journey,'step',side_effect=lambda name,action:action()), \
                 patch.object(journey,'setup',return_value=adapter), \
                 patch('m5_t0_journey.pin_images',return_value=images), \
                 patch('m5_t0_journey.Upgrade',return_value=upgrade):
                self.assertTrue(journey.upgrade()['passed'])

    def test_j18_binds_fixture_signoff_to_the_actual_ended_manual_span(self):
        with TemporaryDirectory() as raw, patch.dict('os.environ', {}, clear=True):
            root=Path(raw)
            (root/'m5-exit').mkdir()
            (root/'m5-exit/signoffs.json').write_text('[]')
            adapter=SimpleNamespace(runtime=SimpleNamespace(config_dir=root))
            result=dict(suspend='OK span=span-56 cause=manual intake=closed',
                        resume='OK span=span-56 ended signoff=T0 rehearsal owner signoff intake=open')
            journey=Journey(Config('13-reg','R','T',output=root/'journey-output'), 'F-T0-1')
            with patch('m5_t0_envelope.manual_suspend_resume',return_value=result):
                journey.manual_envelope(adapter,{'envelope':{}})
            signoffs=json.loads((root/'m5-exit/signoffs.json').read_text())
            self.assertEqual(signoffs[0]['subject_ref'],'span-56')
            self.assertEqual(signoffs[0]['signoff_id'],'T0 rehearsal owner signoff')
            self.assertEqual(signoffs[0]['subject'],'manual_suspension')

    def test_j17_uses_formal_refusal_then_classifies_workload_approvals(self):
        with TemporaryDirectory() as raw, patch.dict('os.environ', {}, clear=True):
            root = Path(raw)
            (root/'host/audit').mkdir(parents=True)
            (root/'config/m5-exit').mkdir(parents=True)
            (root/'config/m5-exit/signoffs.json').write_text('[]')
            ops = [dict(op_id='suspend', command='exec trial envelope suspend',
                        claim=None, flag_names=['--reason']),
                   dict(op_id='resume', command='exec trial envelope resume', claim=None,
                        flag_names=['--note', '--signoff', '--control-group-stdin'])]
            (root/'host/audit/ops.jsonl').write_text(''.join(json.dumps(x)+'\n' for x in ops))
            before = {'blockers': [], 'operator_audit': {'unclassified': {'op_ids': ['approval']}}}
            runtime = SimpleNamespace(run_root=root, host_root=root/'host', config_dir=root/'config',
                                      name='thala-m5-t0-13-reg-runtime')
            adapter = SimpleNamespace(runtime=runtime,
                cli=Mock(side_effect=[json.dumps(before),json.dumps({'operator_audit':'clean'})]),
                host=Mock(return_value=SimpleNamespace(returncode=3, stdout='',
                    stderr='REFUSED thala 命令拒絕\n  REFUSED\n  (c) operator_audit=Unclassified { op_ids: ["approval"] }\n')),
                _docker=Mock(return_value=b'[]'))
            journey = Journey(Config('13-reg','R','T',output=root/'journey-output'), 'F-T0-1')
            with patch('m5_t0_journey.classify_approval_ops', return_value=[{'signoff_id':'approval'}]):
                result = journey.classify_approvals(adapter)
            self.assertEqual(result['classified'],1)
            self.assertIn('--finalize',adapter.host.call_args.args)
            self.assertEqual(json.loads((root/'j17-unclassified-report.json').read_text()),before)
            self.assertTrue((root/'j17-refusal.json').is_file())

    def test_snapshot_import_failure_preserves_original_error_without_result_json(self):
        import io
        import tarfile
        import m5_t0_report as report
        with TemporaryDirectory() as raw:
            root = Path(raw)
            archive = io.BytesIO()
            with tarfile.open(fileobj=archive, mode='w:gz'):
                pass
            runtime = SimpleNamespace(run_id='reg', name='thala-m5-t0-reg-runtime', run_root=root)
            adapter = SimpleNamespace(runtime=runtime, _docker=Mock(side_effect=[
                RuntimeError('No module named m5_t0_adapter'), archive.getvalue()]))
            result = report.run_snapshot_suite(adapter)
            self.assertFalse(result['passed'])
            self.assertIn('No module named m5_t0_adapter', result['execution_error'])
            self.assertIn('No module named m5_t0_adapter',
                          (root/'report-snapshot-execution-error.txt').read_text())

    def test_j13_fake_quota_uses_the_unique_discovered_subscription_for_harvest(self):
        from m5_t0_blockers_core import bind_discovered_subscriptions, BlockerError
        raw = {'source':'t0-fake-readiness', 'quotas':[{
            'agent_model':{'harness':'claude','model':'haiku'},
            'subscription':'t0-fake-claude','weekly_remaining_pct':100}]}
        native = [{'agent_model':{'harness':'claude','model':'haiku'}, 'subscription':'claude'}]
        result, bindings = bind_discovered_subscriptions(raw, native)
        self.assertEqual(result['quotas'][0]['subscription'], 'claude')
        self.assertEqual(raw['quotas'][0]['subscription'], 't0-fake-claude')
        self.assertEqual(result['quotas'][0]['weekly_remaining_pct'], 100)
        self.assertEqual(len(bindings), 1)
        for rows in ([], native + [dict(native[0], subscription='ambiguous')]):
            with self.assertRaises(BlockerError):
                bind_discovered_subscriptions(raw, rows)

    def test_positive_baseline_stages_a_complete_importable_snapshot_driver(self):
        import m5_t0_report as report
        with TemporaryDirectory(prefix='thala-m5-t0-import-reg-') as raw:
            root = Path(raw)
            modules = root / 'container-modules'
            modules.mkdir()
            (root / 'host/audit').mkdir(parents=True)
            (root / 'host/audit/ops.jsonl').write_text('')
            runtime = SimpleNamespace(run_root=root, host_root=root/'host',
                name='thala-m5-t0-import-reg-runtime', run_id='import-reg', source_tree='a'*40)
            def docker(*args, **kwargs):
                if args[0] == 'cp' and args[2].endswith('.py'):
                    shutil.copyfile(args[1], modules / Path(args[2]).name)
                return b''
            adapter = SimpleNamespace(runtime=runtime, _docker=docker)
            with patch.object(report, 'run_rc_subset', return_value=root/'rc-subset'), \
                 patch.object(report, 'finalize_evidence', return_value={'out':str(root/'final')}), \
                 patch.object(report, 'verify_finalized'):
                report.complete_positive_baseline(adapter, release_image='R')
            imported = subprocess.run([sys.executable, '-I', '-c',
                'import sys; sys.path.insert(0,sys.argv[1]); import m5_t0_report', str(modules)],
                capture_output=True, text=True, timeout=10)
            self.assertEqual(imported.returncode, 0, imported.stderr)

    def test_isolated_rehearsal_entry_reaches_shared_validation_without_docker(self):
        driver = Path(__file__).with_name('m5_trial_driver.py')
        with TemporaryDirectory() as raw:
            result = subprocess.run([sys.executable, '-I', str(driver), '--mode', 'rehearsal',
                '--fake', '--out', raw, '--smoke', '--parallel-window-secs', '1800'],
                capture_output=True, text=True,
                env={'PATH': os.environ.get('PATH', os.defpath)}, timeout=10)
        self.assertEqual(result.returncode, 3, result.stderr)
        self.assertIn('--smoke', result.stderr)

    def test_real_driver_argv_refuses_protected_out_paths_and_symlinks_before_any_write(self):
        driver = Path(__file__).with_name('m5_trial_driver.py')
        with TemporaryDirectory() as raw:
            root = Path(raw)
            home = root / 'home'
            host = home / 'thala-host'
            credentials = home / '.thala-cred-src'
            host.mkdir(parents=True)
            credentials.mkdir()
            sentinel = host / 'keep.txt'
            sentinel.write_text('host fixture remains untouched')
            alias_host = root / 'host-alias'
            alias_credentials = root / 'credential-alias'
            alias_host.symlink_to(host, target_is_directory=True)
            alias_credentials.symlink_to(credentials, target_is_directory=True)
            outputs = (host / 'direct-new', credentials / 'direct-new',
                       alias_host / 'symlink-new', alias_credentials / 'symlink-new')
            env = {'PATH': os.environ.get('PATH', os.defpath), 'HOME': str(home)}
            for output in outputs:
                with self.subTest(output=str(output)):
                    result = subprocess.run([sys.executable, '-I', str(driver),
                        '--mode', 'rehearsal', '--fake', '--release-image', 'R',
                        '--test-image', 'T', '--run-id', '13-out-guard', '--smoke',
                        '--parallel-window-secs', '120', '--out', str(output)],
                        capture_output=True, text=True, env=env, timeout=10)
                    self.assertEqual(result.returncode, 3, result.stderr)
                    self.assertIn('REFUSED --out', result.stderr)
                    self.assertFalse(output.exists(), f'拒絕前不應建立 {output}')
            self.assertEqual(sentinel.read_text(), 'host fixture remains untouched')

    def test_real_driver_argv_refuses_existing_output_directories_and_file_links_without_writes(self):
        driver = Path(__file__).with_name('m5_trial_driver.py')
        with TemporaryDirectory() as raw:
            root = Path(raw)
            home = root / 'home'
            protected = home / 'thala-host'
            protected.mkdir(parents=True)
            env = {'PATH': os.environ.get('PATH', os.defpath), 'HOME': str(home)}
            for kind in ('empty', 'nonempty-symlink', 'nonempty-hardlink'):
                with self.subTest(kind=kind):
                    output = root / ('out-' + kind)
                    output.mkdir()
                    target = protected / ('target-' + kind)
                    target.write_text('protected fixture remains untouched')
                    if kind.endswith('symlink'):
                        (output / 'progress.md').symlink_to(target)
                    elif kind.endswith('hardlink'):
                        os.link(target, output / 'progress.md')
                    before = target.read_bytes()
                    entries = sorted((p.name, p.is_symlink(), p.read_bytes() if p.is_file() else None)
                                     for p in output.iterdir())
                    result = subprocess.run([sys.executable, '-I', str(driver),
                        '--mode', 'rehearsal', '--fake', '--release-image', 'R',
                        '--test-image', 'T', '--run-id', '13-out-leaf-guard', '--smoke',
                        '--parallel-window-secs', '120', '--out', str(output)],
                        capture_output=True, text=True, env=env, timeout=10)
                    self.assertEqual(result.returncode, 3, result.stderr)
                    self.assertIn('REFUSED --out', result.stderr)
                    self.assertIn('事先不存在', result.stderr)
                    self.assertEqual(target.read_bytes(), before)
                    self.assertEqual(sorted((p.name, p.is_symlink(), p.read_bytes() if p.is_file() else None)
                                            for p in output.iterdir()), entries)

    def test_real_driver_argv_checks_existing_output_directory_even_when_empty(self):
        driver = Path(__file__).with_name('m5_trial_driver.py')
        with TemporaryDirectory() as raw:
            root = Path(raw)
            output = root / 'empty-output'
            output.mkdir()
            result = subprocess.run([sys.executable, '-I', str(driver), '--mode', 'rehearsal',
                '--fake', '--release-image', 'R', '--test-image', 'T', '--run-id', '13-empty-out',
                '--smoke', '--parallel-window-secs', '120', '--out', str(output)],
                capture_output=True, text=True, env={'PATH': os.environ.get('PATH', os.defpath)}, timeout=10)
            self.assertEqual(result.returncode, 3, result.stderr)
            self.assertIn('事先不存在', result.stderr)
            self.assertEqual(list(output.iterdir()), [])

    def test_real_driver_argv_rejects_output_replaced_after_creation_before_any_write(self):
        driver = Path(__file__).with_name('m5_t0.py')
        helper = r'''import os, sys
sys.path.insert(0, os.path.dirname(sys.argv[1]))
from m5_t0_journey import Journey
from m5_t0 import main
target_leaf, replacement = sys.argv[2], sys.argv[3]
def execute(self, action):
    path = self.config.output / target_leaf
    if replacement == 'hardlink':
        os.link(path, sys.argv[4])
    else:
        path.unlink()
        path.symlink_to(sys.argv[4])
    if target_leaf == 'progress.md':
        self.note('must not write')
    else:
        self.write_result()
    raise AssertionError('replacement was not rejected')
Journey.execute = execute
raise SystemExit(main(['--case','F-T0-1','--release','R','--test','T','--run-id','13-replaced',
    '--smoke','--parallel-window-secs','120','--out',sys.argv[5]]))
'''
        for leaf in ('progress.md', '13-replaced.json'):
            for replacement in ('symlink', 'hardlink'):
                with self.subTest(leaf=leaf, replacement=replacement), TemporaryDirectory() as raw:
                    root = Path(raw)
                    output = root / 'out'
                    target = root / 'protected-target'
                    alias = root / 'hardlink-alias'
                    target.write_text('untouched canary')
                    result = subprocess.run([sys.executable, '-I', '-c', helper, str(driver), leaf,
                        replacement, str(target if replacement == 'symlink' else alias), str(output)], capture_output=True, text=True,
                        env={'PATH': os.environ.get('PATH', os.defpath)}, timeout=10)
                    self.assertEqual(result.returncode, 3, result.stdout + result.stderr)
                    self.assertIn('身分或連結數已變更', result.stderr)
                    self.assertEqual(target.read_text(), 'untouched canary')
                    self.assertTrue((output / leaf).is_symlink() if replacement == 'symlink'
                                    else alias.stat().st_nlink == 2 and alias.read_bytes() == b'')

    def test_output_writers_do_not_follow_symlinks_replaced_after_creation(self):
        with TemporaryDirectory() as raw, patch.dict('os.environ', {}, clear=True):
            root = Path(raw)
            output = root / 'out'
            journey = Journey(Config('13-out-race-guard', 'R', 'T', output=output), 'F-T0-1')
            link = output / 'progress.md'
            target = root / 'target-progress'
            target.write_text('protected fixture remains untouched')
            link.unlink()
            link.symlink_to(target)
            with self.assertRaises(JourneyError):
                journey.note('late symlink')
            self.assertTrue(link.is_symlink())
            self.assertEqual(target.read_text(), 'protected fixture remains untouched')

    def test_real_driver_argv_keeps_output_on_open_directory_fd_after_parent_swap(self):
        driver = Path(__file__).with_name('m5_t0.py')
        helper = r'''import os, sys
sys.path.insert(0, os.path.dirname(sys.argv[1]))
from m5_t0_journey import Journey
from m5_t0 import main
output, protected = sys.argv[-2:]
def execute(self, action):
    moved = output + '-original-inode'
    os.rename(output, moved)
    os.symlink(protected, output)
    self.note('fd anchored after parent swap')
    self.write_result()
    self.progress_output.close()
    self.result_output.close()
    os.close(self.output_directory_fd)
    self.output_directory_fd = None
    return {'passed': True}
Journey.execute = execute
raise SystemExit(main(['--case','F-T0-1','--release','R','--test','T','--run-id','13-dirfd',
    '--smoke','--parallel-window-secs','120','--out',output]))
'''
        with TemporaryDirectory() as raw:
            root = Path(raw)
            home = root / 'home'
            protected = home / 'thala-host'
            protected.mkdir(parents=True)
            output = root / 'out'
            env = {'PATH': os.environ.get('PATH', os.defpath), 'HOME': str(home)}
            result = subprocess.run([sys.executable, '-I', '-c', helper, str(driver),
                str(output), str(protected)], capture_output=True, text=True, env=env, timeout=10)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertTrue(output.is_symlink())
            original = root / 'out-original-inode'
            self.assertEqual(original.stat().st_uid, os.getuid())
            self.assertEqual(original.stat().st_mode & 0o777, 0o700)
            self.assertIn('fd anchored after parent swap', (original / 'progress.md').read_text())
            evidence = json.loads((original / '13-dirfd.json').read_text())
            self.assertEqual(evidence['run_id'], '13-dirfd')
            self.assertEqual(list(protected.iterdir()), [])

    def test_t0_fault_changes_only_fixture_transport_and_rejects_foreign_runtime(self):
        import m5_trial_driver as driver
        original = driver.INJECTION_SUPPORT.read_text()
        with patch.dict('os.environ', {}, clear=True):
            self.assertEqual(driver._injection_source(driver.INJECTION_SUPPORT), original)
        with patch.dict('os.environ', {'THALA_M5_T0_RUN_ID': '13-reg',
                'THALA_CONTAINER': 'thala-m5-t0-13-reg-runtime'}, clear=True):
            source = driver._injection_source(driver.INJECTION_SUPPORT)
            self.assertIn("assert wrapper == Path('/claim/m5-t0/bin/claude')", source)
            self.assertIn("scenario.update(model='claude-sonnet-5-5'", source)
            self.assertIn("wait_for_release_file=value['release']", source)
            compile(source, 't0-injection', 'exec')
        with patch.dict('os.environ', {'THALA_M5_T0_RUN_ID': '13-reg',
                'THALA_CONTAINER': 'thala-runtime'}, clear=True):
            with self.assertRaises(driver._Failure):
                driver._injection_source(driver.INJECTION_SUPPORT)

    def test_formal_window_and_short_smoke_are_separate_and_scenario_is_rejected(self):
        config = Config("13-reg", "R", "T")
        with patch.dict('os.environ', {}, clear=True):
            config.validate()
            replace(config, parallel_window_secs=120, smoke=True).validate()
            for broken in (replace(config, parallel_window_secs=120), replace(config, smoke=True),
                           replace(config, run_id="08-r24-20261113T190942Z-other")):
                with self.assertRaises(JourneyError):
                    broken.validate()
        with patch.dict('os.environ', {'THALA_M5_RC_SCENARIO': ''}, clear=True):
            with self.assertRaises(JourneyError):
                config.validate()

    def test_step_failure_stops_later_work_but_saves_and_cleans_owned_runtime(self):
        with TemporaryDirectory() as raw, patch.dict('os.environ', {}, clear=True):
            journey = Journey(Config("13-reg", "R", "T", output=Path(raw)/"journey-output"), "F-T0-1")
            order = []
            runtime = SimpleNamespace(run_id="13-reg", run_root=Path(raw),
                registered_containers={"owned": "id"}, registered_volumes={}, attempted_creates={},
                _save_failure_evidence=Mock(side_effect=lambda: order.append("snapshot") or []))
            def cleanup():
                order.append("cleanup")
                runtime.registered_containers.clear()
                return []
            runtime.cleanup = cleanup
            journey.runtimes.append(runtime)
            def action(j):
                j.step("failure", lambda: (_ for _ in ()).throw(JourneyError("specific reason")))
                order.append("must not happen")
            result = journey.execute(action)
            self.assertFalse(result["passed"])
            self.assertEqual(order, ["snapshot", "cleanup"])
            self.assertIn("specific reason", result["error"])

    def test_cleanup_failure_cannot_be_reported_as_a_passing_case(self):
        with TemporaryDirectory() as raw, patch.dict('os.environ', {}, clear=True):
            journey = Journey(Config("13-reg", "R", "T", output=Path(raw)/"journey-output"), "F-T0-2")
            runtime = SimpleNamespace(run_id="13-reg", run_root=Path(raw),
                registered_containers={}, registered_volumes={"owned-volume": "token"},
                attempted_creates={}, _save_failure_evidence=lambda: [],
                cleanup=lambda: ["owned-volume removal failed"])
            journey.runtimes.append(runtime)
            result = journey.execute(lambda j: None)
            self.assertFalse(result["passed"])
            self.assertIn("removal failed", result["cleanup"][0]["cleanup_errors"][0])

    def test_cleanup_gate_requires_all_four_counts_even_when_verdict_says_pass(self):
        gate = {"verdict": "pass", "view": dict(orphan_worktrees=0,
            residual_local_branches=0, residual_temporary_refs=0,
            candidate_refs_unaccounted=0, candidate_refs_retained=3, active_jobs=0)}
        verify_cleanup_gate(gate)
        for field in ("orphan_worktrees", "residual_local_branches",
                      "residual_temporary_refs", "candidate_refs_unaccounted", "active_jobs"):
            broken = copy.deepcopy(gate)
            broken["view"][field] = 1
            with self.subTest(field=field), self.assertRaises(JourneyError):
                verify_cleanup_gate(broken)

    def test_history_requires_same_freeze_content_and_closed_cohort_after_supersede(self):
        before = {"freezes": [["digest", 1, '{"fixture":true}']],
                  "claims": [["c1", "done"], ["c2", "done"], ["c3", "done"]]}
        after = copy.deepcopy(before)
        after["freezes"][0][1] = 0
        verify_history(before, after)
        for mutated in (dict(after, claims=after["claims"][:2]),
                        dict(after, freezes=[["digest", 0, '{}']]), before):
            with self.assertRaises(JourneyError):
                verify_history(before, mutated)

    def test_fault_record_must_prove_real_injection_and_all_convergence_facts(self):
        record = dict(scenario="selection_mismatch", claim="fault", lane_id="lane",
                      precondition_met=True, injected_unix=1, converged_unix=2,
                      exit_gate="pass", lost_jobs=0, witness_consistent=True,
                      operator_audit_clean=True)
        verify_fault([record])
        for field, value in (("precondition_met", False), ("converged_unix", None),
                             ("lost_jobs", 1), ("witness_consistent", False),
                             ("operator_audit_clean", False)):
            with self.subTest(field=field), self.assertRaises(JourneyError):
                verify_fault([dict(record, **{field: value})])


if __name__ == "__main__":
    unittest.main()
